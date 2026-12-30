//! `AppState`: the services behind the routes (`app.AppState`). The profile, Q&A bank and company
//! list are kept in memory and read again after every change.
//!
//! The parts the manager needs too (the database, the files, the harvester, the NATO texts) live in
//! [`Core`], which is cheap to clone, so the manager's callbacks can hold their own copy without a
//! reference cycle back to the state that owns the manager.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde_json::{Map, Value, json};

use giga_core::ai::TextModel;
use giga_core::automation_config::{AutomationConfig, read_automation_config};
use giga_core::childenv::ChildEnv;
use giga_core::config::{Companies, Profile, QaBank, load_config};
use giga_core::db::JobDb;
use giga_core::jsonfile::atomic_write_json;
use giga_core::models::Job;
use giga_core::paths::Root;
use giga_core::pyjson::py_type_name;
use giga_core::sync::{lock_or_recover, lock_or_recover_read, lock_or_recover_write};
use giga_core::{Error, Result};
use giga_engine::Toolbox;
use giga_engine::host::Host;
use giga_jobs::harvester::Fetch;
use giga_jobs::playbooks::py_resolve;

use crate::api::AutoApi;
use crate::static_files::StaticFiles;

/// `setup_problem(profile)`, replaceable in tests (the Python tests patch `web_app.setup_problem`).
pub type SetupCheck = fn(&ChildEnv, &Profile) -> String;

/// The config files as last read.
#[derive(Debug, Clone, Default)]
pub struct Loaded {
    pub profile: Profile,
    pub qa_bank: QaBank,
    pub companies: Companies,
    /// `Path(profile["cv_root"]).expanduser().resolve()`.
    pub cv_root: PathBuf,
}

impl Loaded {
    /// `load_json(...)` of the three files and `cv_root`, as `AppState.__init__` / `reload_config`.
    /// A profile without `cv_root` is Python's `KeyError` (the app does not start).
    pub fn read(root: &Root, env: &ChildEnv) -> Result<Self> {
        let dir = root.config_dir();
        let profile = Profile::from_value(load_config(&dir, "profile.json")?);
        let qa_bank = QaBank::from_value(load_config(&dir, "qa_bank.json")?);
        let companies = Companies::from_value(load_config(&dir, "companies.json")?);
        let cv_root = match profile.get("cv_root") {
            Some(Value::String(s)) => py_resolve(&env.expand_user(s)),
            Some(other) => {
                return Err(Error::Internal(format!(
                    "argument should be a str or an os.PathLike object where __fspath__ returns a str, not '{}'",
                    py_type_name(other)
                )));
            }
            None => return Err(Error::Internal("'cv_root'".into())),
        };
        Ok(Self { profile, qa_bank, companies, cv_root })
    }
}

/// The services the routes and the manager's callbacks share. Every field is cheap to clone.
#[derive(Clone)]
pub struct Core {
    pub root: Root,
    pub db: JobDb,
    pub env: ChildEnv,
    pub text: Arc<dyn TextModel>,
    pub fetch: Arc<dyn Fetch>,
    pub loaded: Arc<RwLock<Loaded>>,
}

impl Core {
    /// The current profile.
    pub fn profile(&self) -> Profile {
        lock_or_recover_read(&self.loaded).profile.clone()
    }

    pub fn qa_bank(&self) -> QaBank {
        lock_or_recover_read(&self.loaded).qa_bank.clone()
    }

    pub fn companies(&self) -> Companies {
        lock_or_recover_read(&self.loaded).companies.clone()
    }

    pub fn cv_root(&self) -> PathBuf {
        lock_or_recover_read(&self.loaded).cv_root.clone()
    }

    /// `CV_DIR`: the folder CVs uploaded on the page go to.
    pub fn cv_dir(&self) -> PathBuf {
        self.root.cv_upload_dir()
    }

    /// `reload_config()`: read the config files again.
    pub fn reload_config(&self) -> Result<()> {
        let fresh = Loaded::read(&self.root, &self.env)?;
        *lock_or_recover_write(&self.loaded) = fresh;
        Ok(())
    }

    /// `reload_qa_bank()`: a run may just have saved an answer.
    pub fn reload_qa_bank(&self) -> Result<()> {
        let qa_bank = QaBank::from_value(load_config(&self.root.config_dir(), "qa_bank.json")?);
        lock_or_recover_write(&self.loaded).qa_bank = qa_bank;
        Ok(())
    }

    /// `get_automation_cfg()`: the profile's `automation` block, then config/automation.json.
    pub fn automation_cfg(&self) -> AutomationConfig {
        read_automation_config(&self.profile(), &self.root.config_dir())
    }

    /// `harvest(mode, min_score)`: search every source, store the matches, reroute CVs if they changed
    /// meanwhile. `{"harvested", "inserted", "updated", "per_company", "errors"}`.
    pub fn harvest(&self, mode: &str, min_score: i64) -> Result<Map<String, Value>> {
        self.reload_config()?;
        let used = self.profile();
        let companies = giga_jobs::setup::with_own_searches(&self.companies(), &used);
        let result = giga_jobs::harvester::harvest_all(self.fetch.as_ref(), &companies, &used, mode, min_score, 8);
        let saved = self.db.upsert_jobs(&result.jobs)?;
        let now = self.profile();
        if ["cvs", "master_cv"].iter().any(|k| now.get(k) != used.get(k)) {
            self.db.reroute_cvs(&now.cvs().cloned().unwrap_or_default(), &now.master_cv())?;
        }
        let answer = json!({
            "harvested": result.count,
            "inserted": saved.inserted,
            "updated": saved.updated,
            "per_company": result.per_company,
            "errors": result.errors,
        });
        Ok(answer.as_object().cloned().unwrap_or_default())
    }

    /// `discover_queries()`: the searches that need the signed-in browser (LinkedIn Easy Apply,
    /// Kariyer.net and Indeed presets, with the user's own titles), each with its `portal`.
    pub fn discover_queries(&self) -> Vec<Map<String, Value>> {
        let profile = self.profile();
        let companies = giga_jobs::setup::with_own_searches(&self.companies(), &profile);
        let indeed = giga_jobs::setup::indeed_searches(&self.companies(), &profile);
        let mut out = Vec::new();
        let groups = [
            ("linkedin", companies.sources("linkedin_easy_apply_queries")),
            ("kariyer", companies.sources("kariyer_queries")),
            ("indeed", indeed.as_slice()),
        ];
        for (portal, queries) in groups {
            for query in queries {
                // `{**query, "portal": portal}`; a query that is not an object cannot be searched.
                if let Some(map) = query.as_object() {
                    let mut entry = map.clone();
                    entry.insert("portal".into(), json!(portal));
                    out.push(entry);
                }
            }
        }
        out
    }

    /// `prepare_nato(job)`: the NATO texts. `Error::Value("The vacancy page has no job description. It
    /// may have been taken down.")` when the page is empty.
    pub fn prepare_nato(&self, job: &Job) -> Result<String> {
        let posting = giga_jobs::harvester::fetch_nato_posting(self.fetch.as_ref(), &job.url)?;
        if posting.is_empty() {
            return Err(Error::value("The vacancy page has no job description. It may have been taken down."));
        }
        giga_jobs::advice::prepare_nato_application(self.text.as_ref(), job, &posting, &self.profile())
    }
}

/// Everything a route may use. Dereferences to [`Core`] (`state.db`, `state.profile()`, ...).
pub struct AppState {
    pub core: Core,
    pub tools: Toolbox,
    pub host: Arc<dyn Host>,
    pub auto: Arc<dyn AutoApi>,
    pub static_files: StaticFiles,
    /// The address the server is bound to (`server_address[0]`), for the Host check.
    pub bind_host: String,
    /// `(ROOT_DIR / "data" / "screenshots").resolve()`, taken once at start as in Python.
    pub screenshots_root: PathBuf,
    /// `setup_problem` (giga_jobs::setup::setup_problem; tests replace it).
    pub setup_check: SetupCheck,
}

impl std::ops::Deref for AppState {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl AppState {
    /// A state around a core and a manager.
    pub fn new(
        core: Core,
        host: Arc<dyn Host>,
        auto: Arc<dyn AutoApi>,
        static_files: StaticFiles,
        bind_host: &str,
    ) -> Self {
        let screenshots_root = py_resolve(&core.root.screenshots_dir());
        Self {
            tools: Toolbox::new(core.env.clone()),
            core,
            host,
            auto,
            static_files,
            bind_host: bind_host.to_string(),
            screenshots_root,
            setup_check: giga_jobs::setup::setup_problem,
        }
    }

    /// `setup_problem(STATE.profile)`.
    pub fn setup_problem(&self) -> String {
        (self.setup_check)(&self.env, &self.profile())
    }

    /// `save_about_you(sent)`: under the manager's qa_file_lock, write `profile.backup.json` /
    /// `qa_bank.backup.json` (the previous files) and the new files, reload, reroute CVs if they changed.
    pub fn save_about_you(&self, sent: &Map<String, Value>) -> Result<()> {
        let (profile, previous) = {
            let _held = lock_or_recover(self.auto.qa_file_lock());
            self.reload_config()?;
            let (old_profile, old_qa) = (self.profile(), self.qa_bank());
            let (profile, qa_bank) =
                giga_jobs::setup::save_about_you(&self.env, &old_profile, &old_qa, sent, &self.cv_dir())?;
            let dir = self.root.config_dir();
            write_pair(&dir, "profile", &profile.0, &old_profile.0)?;
            write_pair(&dir, "qa_bank", &qa_bank.0, &old_qa.0)?;
            (profile, old_profile)
        };
        let cvs_changed = ["cvs", "master_cv"].iter().any(|k| profile.get(k) != previous.get(k));
        self.reload_config()?;
        if cvs_changed {
            self.db.reroute_cvs(&profile.cvs().cloned().unwrap_or_default(), &profile.master_cv())?;
        }
        Ok(())
    }
}

/// `<name>.backup.json` gets the previous contents, then `<name>.json` the new ones.
fn write_pair(dir: &Path, name: &str, data: &Map<String, Value>, previous: &Map<String, Value>) -> Result<()> {
    atomic_write_json(&dir.join(format!("{name}.backup.json")), previous)?;
    atomic_write_json(&dir.join(format!("{name}.json")), data)
}
