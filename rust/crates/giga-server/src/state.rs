//! `AppState`: the services behind the routes (`app.AppState`). The profile, Q&A bank and company
//! list are kept in memory and read again after every change.

use std::sync::{Arc, RwLock};

use serde_json::{Map, Value};

use giga_core::Result;
use giga_core::ai::TextModel;
use giga_core::automation_config::AutomationConfig;
use giga_core::childenv::ChildEnv;
use giga_core::config::{Companies, Profile, QaBank};
use giga_core::db::JobDb;
use giga_core::models::Job;
use giga_core::paths::Root;
use giga_engine::Toolbox;
use giga_engine::host::Host;
use giga_jobs::harvester::Fetch;

use crate::api::AutoApi;
use crate::static_files::StaticFiles;

/// The config files as last read.
#[derive(Debug, Clone, Default)]
pub struct Loaded {
    pub profile: Profile,
    pub qa_bank: QaBank,
    pub companies: Companies,
    /// `Path(profile["cv_root"]).expanduser().resolve()`.
    pub cv_root: std::path::PathBuf,
}

/// Everything a route may use.
pub struct AppState {
    pub root: Root,
    pub db: JobDb,
    pub env: ChildEnv,
    pub tools: Toolbox,
    pub host: Arc<dyn Host>,
    pub text: Arc<dyn TextModel>,
    pub fetch: Arc<dyn Fetch>,
    pub auto: Arc<dyn AutoApi>,
    pub static_files: StaticFiles,
    /// The address the server is bound to (`server_address[0]`), for the Host check.
    pub bind_host: String,
    pub loaded: RwLock<Loaded>,
}

impl AppState {
    /// The current profile.
    pub fn profile(&self) -> Profile {
        giga_core::sync::lock_or_recover_read(&self.loaded).profile.clone()
    }

    pub fn qa_bank(&self) -> QaBank {
        giga_core::sync::lock_or_recover_read(&self.loaded).qa_bank.clone()
    }

    pub fn companies(&self) -> Companies {
        giga_core::sync::lock_or_recover_read(&self.loaded).companies.clone()
    }

    /// `load_json(name)` for profile.json, qa_bank.json and companies.json, and `cv_root`.
    pub fn reload_config(&self) -> Result<()> {
        todo!("WP5: AppState.reload_config")
    }

    /// `reload_qa_bank()`: a run may just have saved an answer.
    pub fn reload_qa_bank(&self) -> Result<()> {
        todo!("WP5: AppState.reload_qa_bank")
    }

    /// `get_automation_cfg()`: the profile's `automation` block, then config/automation.json.
    pub fn automation_cfg(&self) -> AutomationConfig {
        todo!("WP5: AppState.get_automation_cfg")
    }

    /// `harvest(mode, min_score)`: search every source, store the matches, reroute CVs if they changed
    /// meanwhile. `{"harvested", "inserted", "updated", "per_company", "errors"}`.
    pub fn harvest(&self, mode: &str, min_score: i64) -> Result<Map<String, Value>> {
        let _ = (mode, min_score);
        todo!("WP5: AppState.harvest")
    }

    /// `discover_queries()`: the searches that need the signed-in browser (LinkedIn Easy Apply and
    /// Kariyer.net presets, with the user's own titles), each with its `portal`.
    pub fn discover_queries(&self) -> Vec<Map<String, Value>> {
        todo!("WP5: AppState.discover_queries")
    }

    /// `prepare_nato(job)`: the NATO texts. `Error::Value("The vacancy page has no job description. It
    /// may have been taken down.")` when the page is empty.
    pub fn prepare_nato(&self, job: &Job) -> Result<String> {
        let _ = job;
        todo!("WP5: AppState.prepare_nato")
    }

    /// `save_about_you(sent)`: under the manager's qa_file_lock, write `profile.backup.json` /
    /// `qa_bank.backup.json` (the previous files) and the new files, reload, reroute CVs if they changed.
    pub fn save_about_you(&self, sent: &Map<String, Value>) -> Result<()> {
        let _ = sent;
        todo!("WP5: AppState.save_about_you")
    }
}
