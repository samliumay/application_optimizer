//! The manager's tests, ported from tests/test_autopilot.py, test_auto_applier.py (manager flows),
//! test_fixes.py, test_setup.py and test_characterisation.py.
//!
//! Everything runs in a temporary folder with the real database (giga-core), a fake [`Host`] (no
//! program is ever looked up or started), an [`FnWorker`] in place of the AI engine and simple
//! stand-ins for the giga-jobs helpers ([`FakeJobs`], [`FakePages`]), so these tests pin the
//! manager's own rules: the queue, the gates, Stop, the daily cap, "never apply twice".

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use giga_core::Result;
use giga_core::automation_config::AutomationConfig;
use giga_core::childenv::ChildEnv;
use giga_core::config::{Profile, QaBank};
use giga_core::db::JobDb;
use giga_core::jsonfile::{atomic_write_json, read_json_object};
use giga_core::models::{Job, NewJob};
use giga_core::paths::Root;
use giga_core::state::{CareerPage, ProfileChange};
use giga_core::sync::lock_or_recover;
use giga_core::time::unix_now;
use giga_engine::agy::GuardCommand;
use giga_engine::browser::WorkerResult;
use giga_engine::host::Host;
use giga_engine::status::{BrowserProfileCheck, CdpCheck, CvCheck, EngineStatus, Preflight, ToolCheck};
use giga_engine::{AiEngine, Toolbox};
use giga_jobs::playbooks::{
    APPLY_RESULT_END, APPLY_RESULT_START, ApplyPrompt, DISCOVER_RESULT_END, DISCOVER_RESULT_START,
};
use giga_jobs::profile_sync::{PROFILE_RESULT_END, PROFILE_RESULT_START, Site};

use super::*;
use crate::jobs::{JobsLib, PageStore};
use crate::worker::{FnWorker, WorkerCall};

const LIMIT: &str = "You've hit your 5-hour limit · resets 6:10pm (Europe/Istanbul)";

// ----------------------------------------------------------------------
// Fakes
// ----------------------------------------------------------------------

/// The computer, faked: every tool is "installed", no login browser, nothing locked, no popups.
struct FakeHost {
    notes: Mutex<Vec<(String, String)>>,
    cdp: Mutex<Option<String>>,
    locked: Mutex<(bool, String)>,
    engine_path: Mutex<String>,
}

impl FakeHost {
    fn new() -> Self {
        Self {
            notes: Mutex::new(Vec::new()),
            cdp: Mutex::new(None),
            locked: Mutex::new((false, String::new())),
            engine_path: Mutex::new("/fake/claude".into()),
        }
    }
}

fn engine_status(path: &str) -> EngineStatus {
    EngineStatus {
        name: "claude".into(),
        label: "Claude Code".into(),
        chosen: String::new(),
        ok: !path.is_empty(),
        path: path.into(),
        signed_in: None,
        model: "sonnet".into(),
        agy_model: String::new(),
        agy_model_set: String::new(),
        installed: IndexMap::new(),
        quota: Vec::new(),
        chrome_engine: true,
        warnings: Vec::new(),
    }
}

impl Host for FakeHost {
    fn which(&self, program: &str) -> Option<PathBuf> {
        Some(PathBuf::from(format!("/fake/{program}")))
    }
    fn choose_engine(&self, _cfg: &AutomationConfig) -> AiEngine {
        AiEngine::Claude
    }
    fn engine_status(&self, _cfg: &AutomationConfig, _check_login: bool) -> EngineStatus {
        engine_status(&lock_or_recover(&self.engine_path))
    }
    fn cdp_endpoint(&self) -> Option<String> {
        lock_or_recover(&self.cdp).clone()
    }
    fn profile_lock(&self, _profile_dir: &Path) -> (bool, String) {
        lock_or_recover(&self.locked).clone()
    }
    fn find_browser(&self, _preferred: &str) -> Option<String> {
        Some("/fake/brave".into())
    }
    fn preflight(&self, _root: &Root, _p: &Profile, _b: &str, _cfg: &AutomationConfig) -> Preflight {
        Preflight {
            ready: true,
            engine: engine_status("/fake/claude"),
            claude: ToolCheck { ok: true, path: "/fake/claude".into() },
            npx: ToolCheck { ok: true, path: "/fake/npx".into() },
            browser: ToolCheck { ok: true, path: "/fake/brave".into() },
            cdp: CdpCheck::default(),
            browser_profile: BrowserProfileCheck::default(),
            cvs: CvCheck::default(),
            warnings: Vec::new(),
        }
    }
    fn notify(&self, title: &str, message: &str) {
        lock_or_recover(&self.notes).push((title.into(), message.into()));
    }
    fn limit_reset(&self, text: &str, _engine: AiEngine, _model: &str) -> Option<f64> {
        text.contains("hit your").then(|| unix_now() + 3600.0)
    }
}

/// Simple stand-ins for the giga-jobs helpers. The apply prompt carries the job as JSON after
/// "TARGET JOB:\n", like the real one, so the fake worker knows which company it is applying to.
struct FakeJobs;

fn mentions(text: &str, terms: &[Value]) -> bool {
    let text = giga_core::text::casefold(&giga_core::text::ascii_fold(text));
    terms.iter().filter_map(Value::as_str).filter(|t| !t.trim().is_empty()).any(|t| {
        let term = giga_core::text::casefold(&giga_core::text::ascii_fold(t));
        text.match_indices(&term).any(|(i, m)| {
            let before = text[..i].chars().next_back();
            let after = text[i + m.len()..].chars().next();
            !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
        })
    })
}

impl JobsLib for FakeJobs {
    fn detect_portal(&self, job: &Job) -> String {
        let ats = job.ats.trim().to_lowercase();
        let url = job.url.trim().to_lowercase();
        let has = |s: &str| url.contains(s);
        let portal = if ats == "linkedin" || has("linkedin.com") {
            "linkedin"
        } else if ats == "kariyer" || has("kariyer.net") {
            "kariyer"
        } else if ats == "greenhouse" || has("greenhouse.io") {
            "greenhouse"
        } else if ats == "lever" || has("lever.co") {
            "lever"
        } else if ats == "ashby" {
            "ashby"
        } else {
            "generic"
        };
        portal.into()
    }
    fn build_apply_prompt(&self, a: &ApplyPrompt<'_>) -> String {
        let job =
            serde_json::to_string(&json!({"company": a.job.company, "title": a.job.title, "url": a.job.url})).unwrap();
        let mut prompt = format!("TARGET JOB:\n{job}\n\nCV_PATH: {}\nMODE: {}\n", a.cv_path, a.mode);
        if let Some(answer) = a.human_answer {
            prompt.push_str(&format!("HUMAN_ANSWER: {answer}\n"));
        }
        if !a.transcript_path.is_empty() {
            prompt.push_str(&format!("TRANSCRIPT_PATH ({}): upload when asked\n", a.transcript_path));
        }
        if !a.application_emails.is_empty() {
            prompt.push_str(&format!("APPLICATION_EMAILS: {}\n", a.application_emails.join(",")));
        }
        prompt
    }
    fn build_discover_prompt(&self, portal: &str, url: &str, name: &str, max_jobs: i64, _engine: &str) -> String {
        format!("DISCOVER {portal} {url} {name} {max_jobs}")
    }
    fn jobs_from_discovery(
        &self,
        raw: &[Value],
        portal: &str,
        target: &str,
        _name: &str,
        cap: usize,
        _p: &Profile,
    ) -> Vec<NewJob> {
        raw.iter()
            .take(cap)
            .filter_map(Value::as_object)
            .filter_map(|j| {
                let link = str_or_empty(j.get("url"));
                let url = if link.is_empty() { String::new() } else { giga_core::pyurl::urljoin(target, &link) };
                if !url.is_empty() && !url.starts_with("https://") && !url.starts_with("http://www") {
                    return None; // the real helper refuses private and non-web addresses
                }
                let title = str_or_empty(j.get("title"));
                let id = if url.is_empty() || url == target { title.clone() } else { url.clone() };
                serde_json::from_value(json!({
                    "external_id": format!("{portal}:{id}"),
                    "company": str_or_empty(j.get("company")),
                    "title": title, "url": url, "ats": portal, "location": str_or_empty(j.get("location")),
                    "region": "TR", "score": 50,
                }))
                .ok()
            })
            .collect()
    }
    /// A job with no description keeps the score the test gave it, so the tests can set the queue's
    /// order directly; a job with a description is scored by the real scorer.
    fn score(&self, job: &Job, profile: &Profile) -> giga_core::models::Score {
        if job.description.trim().is_empty() {
            let reasons = job.reasons.as_array().map(|r| r.iter().map(py_str).collect()).unwrap_or_default();
            return giga_core::models::Score {
                score: job.score,
                track: job.track.clone(),
                tier: job.tier.clone(),
                cv_path: job.cv_path.clone(),
                reasons,
            };
        }
        let input = giga_jobs::scorer::ScoreInput {
            title: &job.title,
            location: &job.location,
            description: &job.description,
            company_region: &job.region,
            company_tier: &job.tier,
            ats: &job.ats,
        };
        giga_jobs::scorer::score_and_route(&input, profile)
    }
    fn unwanted(&self, job: &Job, profile: &Profile) -> bool {
        job.status != "shortlisted"
            && (mentions(&job.company, profile.guidance_list("avoid_companies"))
                || mentions(&job.title, profile.guidance_list("avoid_words")))
    }
    fn wanted(&self, job: &Job, profile: &Profile) -> bool {
        mentions(&job.company, profile.guidance_list("want_companies"))
    }
    fn clean_page_url(&self, raw: &Value) -> Result<String> {
        let raw = str_or_empty(Some(raw));
        let url = if raw.contains("://") { raw } else { format!("https://{raw}") };
        let host = giga_core::pyurl::urlsplit(&url)?.hostname().unwrap_or_default();
        if !url.starts_with("http") || !host.contains('.') {
            return Err(Error::value("Enter the web address of a career page, such as https://company.com/careers."));
        }
        Ok(url)
    }
    fn build_check_prompt(&self, site: &Site, _p: &Profile, _a: &Map<String, Value>) -> String {
        format!("READ ONLY check of {}", site.name)
    }
    fn build_fill_prompt(&self, site: &Site, changes: &[ProfileChange]) -> String {
        let texts: Vec<&str> = changes.iter().map(|c| c.new.as_str()).collect();
        format!("FILL {}: {}", site.name, texts.join(" | "))
    }
    fn clean_changes(&self, raw: Option<&Value>) -> Vec<ProfileChange> {
        let mut out = Vec::new();
        for item in raw.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object) {
            let f = |k: &str| py_strip(&str_or_empty(item.get(k))).to_string();
            let (section, current, new, reason) = (f("section"), f("current"), f("new"), f("reason"));
            if !section.is_empty() && !new.is_empty() && new != current {
                let id = out.len() as i64 + 1;
                out.push(ProfileChange {
                    id,
                    section,
                    current,
                    new,
                    reason,
                    state: "open".into(),
                    detail: String::new(),
                });
            }
        }
        out
    }
}

/// `data/career_pages.json` as `{"pages": [...]}`, like the real store.
struct FakePages {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FakePages {
    fn load(&self) -> Vec<CareerPage> {
        let file = read_json_object(&self.path);
        file.get("pages")
            .and_then(Value::as_array)
            .map(|p| p.iter().filter_map(|v| serde_json::from_value::<CareerPage>(v.clone()).ok()).collect())
            .unwrap_or_default()
    }
    fn store(&self, pages: &[CareerPage]) -> Result<()> {
        atomic_write_json(&self.path, &json!({ "pages": pages }))
    }
}

impl PageStore for FakePages {
    fn all(&self) -> Vec<CareerPage> {
        self.load()
    }
    fn find(&self, url: &str) -> Option<CareerPage> {
        self.load().into_iter().find(|p| p.url == url)
    }
    fn save(&self, url: &str, apply_all: bool) -> Result<String> {
        let _g = lock_or_recover(&self.lock);
        let mut pages = self.load();
        match pages.iter_mut().find(|p| p.url == url) {
            Some(page) => page.apply_all = apply_all,
            None => pages.push(
                serde_json::from_value(
                    json!({"url": url, "read_at": 0, "found": 0, "new": 0, "message": "", "apply_all": apply_all}),
                )
                .map_err(Error::from)?,
            ),
        }
        self.store(&pages).map(|_| String::new())
    }
    fn change(&self, url: &str, changes: &Map<String, Value>) -> Result<()> {
        let _g = lock_or_recover(&self.lock);
        let mut pages = self.load();
        for page in pages.iter_mut().filter(|p| p.url == url) {
            let mut v = serde_json::to_value(&*page)?;
            for (k, val) in changes {
                v[k] = val.clone();
            }
            *page = serde_json::from_value(v)?;
        }
        self.store(&pages)
    }
    fn remove(&self, url: &str) -> Result<()> {
        let _g = lock_or_recover(&self.lock);
        let pages: Vec<CareerPage> = self.load().into_iter().filter(|p| p.url != url).collect();
        self.store(&pages)
    }
}

// ----------------------------------------------------------------------
// The test case (AutopilotCase / ManagerCase)
// ----------------------------------------------------------------------

type Reply_ = Arc<dyn Fn(&str, &Path) -> WorkerResult + Send + Sync>;
type Other = Arc<dyn Fn(&WorkerCall<'_>) -> WorkerResult + Send + Sync>;

/// A worker's answer. An "applied" one has a confirmation text unless `extra` sets another (an empty
/// one is not believed, see `UNCONFIRMED_SEND`).
fn result(status: &str, extra: Value) -> String {
    let mut body = json!({"status": status, "steps": ["x"]});
    if status == "applied" {
        body["confirmation_text"] = json!("Thank you for applying.");
    }
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        body[k] = v;
    }
    format!("{APPLY_RESULT_START}\n{}\n{APPLY_RESULT_END}", serde_json::to_string(&body).unwrap())
}

fn out(code: i32, stdout: &str) -> WorkerResult {
    WorkerResult { code, stdout: stdout.into(), stderr: String::new() }
}

fn answer(stdout: String) -> Reply_ {
    Arc::new(move |_, _| out(0, &stdout))
}

#[derive(Clone, Default)]
struct Shared {
    seen: Arc<Mutex<Vec<String>>>,
    prompts: Arc<Mutex<Vec<String>>>,
    replies: Arc<Mutex<HashMap<String, Reply_>>>,
    other: Arc<Mutex<Option<Other>>>,
    harvests: Arc<AtomicUsize>,
    cfg: Arc<Mutex<Map<String, Value>>>,
    profile: Arc<Mutex<Profile>>,
    nato: Arc<Mutex<Option<NatoPreparer>>>,
    queries: Arc<Mutex<Vec<Map<String, Value>>>>,
    setup: Arc<Mutex<String>>,
    timeouts: Arc<Mutex<Vec<Option<u64>>>>,
}

struct Case {
    _dir: tempfile::TempDir,
    root: PathBuf,
    cv: PathBuf,
    db: JobDb,
    s: Shared,
    host: Arc<FakeHost>,
    mgr: Arc<AutoApplyManager>,
}

impl Case {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();
        let cv = root.join("My_CV.pdf");
        std::fs::write(&cv, b"%PDF-1.4").unwrap();
        let db = JobDb::open(&root.join("data/applications.db")).unwrap();
        let s = Shared::default();
        *lock_or_recover(&s.cfg) = reply(json!({"max_per_day": 10, "max_per_run": 10}));
        *lock_or_recover(&s.profile) = Profile::from_value(json!({"master_cv": cv.to_str().unwrap()}));
        let host = Arc::new(FakeHost::new());
        let mgr = Self::manager(&root, &db, &s, &host);
        Self { _dir: dir, root, cv, db, s, host, mgr }
    }

    fn manager(root: &Path, db: &JobDb, s: &Shared, host: &Arc<FakeHost>) -> Arc<AutoApplyManager> {
        let w = s.clone();
        let worker = FnWorker(move |call: &WorkerCall<'_>| -> Result<WorkerResult> {
            if let Some(rest) = call.prompt.split_once("TARGET JOB:\n").map(|(_, r)| r) {
                let job: Value = serde_json::from_str(rest.split_once("\n\nCV_PATH").unwrap().0).unwrap();
                let company = job["company"].as_str().unwrap().to_string();
                lock_or_recover(&w.seen).push(company.clone());
                lock_or_recover(&w.prompts).push(call.prompt.to_string());
                lock_or_recover(&w.timeouts).push(call.timeout_secs);
                let reply = lock_or_recover(&w.replies).get(&company).cloned();
                return Ok(match reply {
                    Some(r) => r(call.prompt, call.screenshot_dir),
                    None => out(0, &result("applied", json!({}))),
                });
            }
            let other = lock_or_recover(&w.other).clone();
            Ok(other.map(|o| o(call)).unwrap_or_else(|| out(1, "")))
        });
        let (h, c, p, n, q, st) =
            (s.harvests.clone(), s.cfg.clone(), s.profile.clone(), s.nato.clone(), s.queries.clone(), s.setup.clone());
        let deps = ManagerDeps {
            root: Root::new(root),
            db: db.clone(),
            profile: Arc::new(move || lock_or_recover(&p).clone()),
            qa_bank: Arc::new(QaBank::default),
            automation_cfg: Arc::new(move || AutomationConfig::from_map(lock_or_recover(&c).clone())),
            qa_bank_path: root.join("qa.json"),
            harvester: Some(Arc::new(move || {
                h.fetch_add(1, Ordering::SeqCst);
                Ok(reply(json!({"inserted": 0})))
            })),
            discover_queries: Some(Arc::new(move || lock_or_recover(&q).clone())),
            nato_preparer: Some(Arc::new(move |job: &Job| match lock_or_recover(&n).clone() {
                Some(prepare) => prepare(job),
                None => Err(Error::runtime("no preparer in this test")),
            })),
            setup_check: Some(Arc::new(move || lock_or_recover(&st).clone())),
            host: host.clone(),
            worker: Some(Arc::new(worker)),
            tools: Toolbox::new(ChildEnv::from_vars(vec![("HOME".into(), root.into()), ("PATH".into(), "".into())])),
            guard: GuardCommand { program: PathBuf::from("/nonexistent/giga"), args: vec!["agy-guard".into()] },
            uniform: Arc::new(|_, _| 0.01),
        };
        let pages = FakePages { path: root.join("data/career_pages.json"), lock: Mutex::new(()) };
        AutoApplyManager::with_jobs(deps, Arc::new(FakeJobs), Some(Box::new(pages))).unwrap()
    }

    fn reply(&self, company: &str, r: Reply_) {
        lock_or_recover(&self.s.replies).insert(company.into(), r);
    }

    fn seen(&self) -> Vec<String> {
        lock_or_recover(&self.s.seen).clone()
    }

    fn job_with(&self, company: &str, score: i64, title: &str, ats: &str, url: &str) -> i64 {
        let ext = format!("{company}:{title}:{ats}");
        let job: NewJob = serde_json::from_value(json!({"external_id": ext, "company": company, "title": title,
            "ats": ats, "url": url, "score": score, "cv_path": self.cv.to_str().unwrap()}))
        .unwrap();
        self.db.upsert_jobs(&[job]).unwrap();
        self.db.list_jobs("all", "", "", 0, "", 10_000).unwrap().into_iter().find(|j| j.external_id == ext).unwrap().id
    }

    fn job(&self, company: &str, score: i64) -> i64 {
        self.job_with(company, score, "Engineer", "lever", "https://x.test/1")
    }

    fn get_job(&self, id: i64) -> Job {
        self.db.get_job(id).unwrap().unwrap()
    }

    /// A run the user started in review mode that stopped to ask them something.
    fn waiting_run(&self, job_id: i64, question: &str) -> i64 {
        let run = self
            .db
            .create_run(job_id, "lever", "draft_and_pause", "playwright_mcp", self.cv.to_str().unwrap())
            .unwrap();
        let update = giga_core::models::RunUpdate {
            status: Some("paused_question".into()),
            question_needed: Some(question.into()),
            ..Default::default()
        };
        self.db.update_run(run.id, &update).unwrap();
        run.id
    }

    fn until(&self, what: &str, check: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            if check() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("Timed out waiting for {what}. Last event: {}", self.mgr.get_status().last_event);
    }

    fn run_round(&self) {
        self.mgr.start_autopilot();
        self.until("a round", || self.mgr.autopilot_state()["phase"] == "waiting");
    }

    fn idle(&self) {
        assert!(
            self.mgr.wait_until_idle(Duration::from_secs(8)),
            "still running: {}",
            self.mgr.get_status().last_event
        );
    }

    fn statuses(&self) -> HashMap<String, String> {
        self.db.list_runs("", 50).unwrap().into_iter().map(|r| (r.company.unwrap_or_default(), r.status)).collect()
    }

    fn status_of(&self, company: &str) -> String {
        self.statuses().get(company).cloned().unwrap_or_default()
    }

    fn stop(&self) {
        self.mgr.shutdown();
        let end = Instant::now() + Duration::from_secs(5);
        while self.mgr.autopilot_thread_alive() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn apply(&self, job_id: i64, mode: &str) -> Reply {
        self.mgr.apply_single_async(&ApplyRequest {
            job_id,
            mode: mode.into(),
            cv_override: String::new(),
            engine: "playwright_mcp".into(),
            human_answer: None,
            existing_run_id: None,
        })
    }

    fn configure(&self, settings: Value) -> Reply {
        self.mgr.configure_autopilot(settings.as_object().unwrap())
    }

    fn candidates(&self) -> Vec<Job> {
        self.db.get_queue_candidates(&QueueFilter::default()).unwrap()
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        self.stop();
        self.mgr.wait_until_idle(Duration::from_secs(5));
    }
}

/// A worker that waits for `gate` before it answers "applied".
fn slow(gate: Arc<giga_core::sync::Event>) -> Reply_ {
    Arc::new(move |_, _| {
        gate.wait(Duration::from_secs(5));
        out(0, &result("applied", json!({})))
    })
}

// ----------------------------------------------------------------------
// TestAutopilot
// ----------------------------------------------------------------------

#[test]
fn harvests_then_applies_and_passes_over_jobs_that_need_the_user() {
    let c = Case::new();
    c.job("A", 90);
    c.job("B", 85);
    c.job("C", 80);
    c.job("Low", 40);
    c.reply("A", answer(result("paused_question", json!({"question_needed": "Salary?"}))));
    c.run_round();
    assert_eq!(c.s.harvests.load(Ordering::SeqCst), 1);
    assert_eq!(c.seen(), ["A", "B", "C"]);
    assert_eq!(
        c.statuses(),
        HashMap::from([("A".into(), "skipped".into()), ("B".into(), "applied".into()), ("C".into(), "applied".into())])
    );
    let next = c.mgr.autopilot_state()["next_cycle_at"].as_f64().unwrap();
    assert!((next - (unix_now() + 1800.0)).abs() < 60.0, "the next round in 30 minutes (the default)");
    assert!(c.mgr.get_status().last_event.contains("Round finished: 2 sent, 0 already applied, 1 skipped."));
    let notes = lock_or_recover(&c.host.notes).clone();
    assert_eq!(notes.len(), 1, "one popup per round, not per job: {notes:?}");
}

#[test]
fn everything_that_needs_the_user_is_skipped_with_a_reason() {
    let c = Case::new();
    let mut jobs = Vec::new();
    for (i, gate) in ["paused_question", "paused_login", "paused_captcha"].iter().enumerate() {
        jobs.push(c.job(gate, 90 - i as i64));
        c.reply(gate, answer(result(gate, json!({"question_needed": "Detail 42"}))));
    }
    c.run_round();
    assert!(c.statuses().values().all(|s| s == "skipped"));
    assert!(c.db.list_paused_runs().unwrap().is_empty());
    for id in jobs {
        let job = c.get_job(id);
        assert_eq!(job.status, "skipped");
        assert!(job.notes.contains("Detail 42"));
    }
    assert!(c.candidates().is_empty());
}

#[test]
fn review_mode_started_by_the_user_still_waits() {
    let c = Case::new();
    let job = c.job("A", 80);
    c.reply("A", answer(result("paused_login", json!({}))));
    assert_eq!(c.apply(job, "draft_and_pause")["ok"], true);
    c.until("paused_login", || c.status_of("A") == "paused_login");
    assert_eq!(c.get_job(job).status, "new");
}

#[test]
fn login_wall_blocks_that_portal_only() {
    let c = Case::new();
    for i in 0..3 {
        c.job_with(&format!("L{i}"), 95 - i, "Engineer", "linkedin", "https://x.test/1");
    }
    c.job("Lever", 70);
    c.reply("L0", answer(result("paused_login", json!({}))));
    c.run_round();
    assert_eq!(c.seen(), ["L0", "Lever"]);
    assert_eq!(c.mgr.autopilot_state()["blocked_portals"], json!({"linkedin": "paused_login"}));
}

#[test]
fn login_on_an_employer_site_does_not_block_linkedin_and_logged_out_linkedin_keeps_the_job() {
    let c = Case::new();
    let ids: Vec<i64> =
        (0..3).map(|i| c.job_with(&format!("L{i}"), 95 - i, "Engineer", "linkedin", "https://x.test/1")).collect();
    c.reply("L0", answer(result("paused_login", json!({"gate_site": "acme.wd1.myworkdayjobs.com"}))));
    c.reply("L1", answer(result("paused_login", json!({"gate_site": "www.linkedin.com"}))));
    c.run_round();
    assert_eq!(c.seen(), ["L0", "L1"]);
    assert_eq!(c.get_job(ids[0]).status, "skipped");
    assert_eq!((c.status_of("L1"), c.get_job(ids[1]).status), ("skipped".into(), "new".into()));
}

#[test]
fn switches_platform_after_three_already_applied() {
    let c = Case::new();
    for i in 0..5 {
        c.job_with(&format!("K{i}"), 95 - i, "Engineer", "kariyer", "https://x.test/1");
        c.reply(&format!("K{i}"), answer(result("already_applied", json!({}))));
    }
    c.job("Lever", 70);
    c.run_round();
    assert_eq!(c.seen(), ["K0", "K1", "K2", "Lever"]);
    assert_eq!(c.mgr.autopilot_state()["blocked_portals"], json!({"kariyer": "no_progress"}));
    assert!(c.mgr.get_status().last_event.contains("1 sent, 3 already applied"));
}

#[test]
fn closed_jobs_switch_to_kariyer_with_its_own_score() {
    let c = Case::new();
    for i in 0..4 {
        c.job_with(&format!("L{i}"), 95 - i, "Engineer", "linkedin", "https://x.test/1");
        c.reply(&format!("L{i}"), answer(result("closed", json!({}))));
    }
    c.job_with("Kariyer", 56, "Engineer", "kariyer", "https://x.test/1");
    c.job_with("Weak", 50, "Engineer", "kariyer", "https://x.test/1");
    c.job("Lever", 56);
    c.run_round();
    assert_eq!(c.seen(), ["L0", "L1", "L2", "Kariyer"]);
    assert_eq!(c.status_of("L0"), "skipped");
    assert!(c.mgr.autopilot_state()["next_cycle_at"].as_f64().unwrap() < unix_now() + 1900.0);
}

#[test]
fn job_level_failures_do_not_stop_the_round() {
    let c = Case::new();
    for i in 0..3 {
        c.job_with(&format!("L{i}"), 95 - i, "Engineer", "linkedin", "https://x.test/1");
        c.reply(&format!("L{i}"), answer(result("failed", json!({"error_message": "odd form"}))));
    }
    c.job("Lever", 70);
    c.run_round();
    assert_eq!(c.seen(), ["L0", "L1", "L2", "Lever"]);
}

#[test]
fn switches_platform_when_nothing_can_be_sent() {
    let c = Case::new();
    for i in 0..7 {
        c.job_with(&format!("L{i}"), 95 - i, "Engineer", "linkedin", "https://x.test/1");
        c.reply(&format!("L{i}"), answer(result("paused_question", json!({}))));
    }
    c.job("Lever", 70);
    c.run_round();
    let mut expected: Vec<String> = (0..5).map(|i| format!("L{i}")).collect();
    expected.push("Lever".into());
    assert_eq!(c.seen(), expected);
}

fn discover_answer(jobs: Value, status: &str) -> String {
    format!("{DISCOVER_RESULT_START}\n{}\n{DISCOVER_RESULT_END}", json!({"status": status, "jobs": jobs}))
}

#[test]
fn browser_searches_cover_linkedin_and_take_turns_on_kariyer() {
    let c = Case::new();
    let mut queries = vec![reply(json!({"portal": "linkedin", "name": "E"}))];
    queries.extend((0..3).map(|i| reply(json!({"portal": "kariyer", "name": format!("K{i}")}))));
    *lock_or_recover(&c.s.queries) = queries;
    let names = Arc::new(Mutex::new(Vec::<String>::new()));
    let n = names.clone();
    *lock_or_recover(&c.s.other) = Some(Arc::new(move |call: &WorkerCall<'_>| {
        // "DISCOVER <portal> <url> <name> <max>"
        let name = call.prompt.rsplit(' ').nth(1).unwrap_or_default().to_string();
        lock_or_recover(&n).push(name);
        out(0, &discover_answer(json!([]), "ok"))
    }));
    c.run_round();
    assert_eq!(*lock_or_recover(&names), ["E", "K0", "K1"]);
    assert_eq!(c.configure(json!({"easy_apply_first": true}))["ok"], true);
    c.until("the second search round", || lock_or_recover(&names).len() == 6);
    assert_eq!(lock_or_recover(&names)[3..], ["E", "K2", "K0"]);
}

#[test]
fn focus_changed_during_a_round_starts_a_new_search() {
    let c = Case::new();
    c.job("Slow", 80);
    let gate = Arc::new(giga_core::sync::Event::new());
    c.reply("Slow", slow(gate.clone()));
    c.mgr.start_autopilot();
    c.until("Slow", || c.seen().contains(&"Slow".to_string()));
    c.configure(json!({"easy_apply_first": true}));
    gate.set();
    c.until("a second harvest", || c.s.harvests.load(Ordering::SeqCst) == 2);
}

#[test]
fn daily_limit_and_wait_until_tomorrow() {
    let c = Case::new();
    lock_or_recover(&c.s.cfg).insert("max_per_day".into(), json!(2));
    for i in 0..4 {
        c.job(&format!("C{i}"), 90 - i);
    }
    c.run_round();
    assert_eq!(c.seen().len(), 2);
    assert!(c.mgr.get_status().last_event.contains("Daily limit"));
    let next = c.mgr.autopilot_state()["next_cycle_at"].as_f64().unwrap();
    assert!(next >= unix_now() + 59.0 && next <= unix_now() + 86_500.0);
}

#[test]
fn stops_round_after_three_failures_in_a_row() {
    let c = Case::new();
    for i in 0..5 {
        c.job(&format!("F{i}"), 90 - i);
        c.reply(&format!("F{i}"), answer("worker crashed".into()));
    }
    c.run_round();
    assert_eq!(c.seen().len(), 3);
    assert!(c.mgr.get_status().last_event.contains("Paused after 3 failures in a row"));
}

#[test]
fn turkey_focus_is_used_by_the_round() {
    let c = Case::new();
    for (company, score, place) in [("Abroad", 99, "London"), ("Ist", 80, "İSTANBUL"), ("Tr", 75, "Türkiye")] {
        let id = c.job(company, score);
        let mut job = serde_json::to_value(c.get_job(id)).unwrap();
        job["location"] = json!(place);
        c.db.upsert_jobs(&[serde_json::from_value(job).unwrap()]).unwrap();
    }
    assert_eq!(c.configure(json!({"region": "mars"}))["ok"], false);
    assert_eq!(c.configure(json!({"region": "turkey"}))["ok"], true);
    c.run_round();
    assert!(!c.seen().contains(&"Abroad".to_string()));
    assert_eq!(c.seen().len(), 2);
}

#[test]
fn company_limit_and_duplicate_listing() {
    let c = Case::new();
    c.configure(json!({"max_per_company": 2}));
    for i in 0..4 {
        c.job_with("Big", 90 - i, &format!("Role {i}"), "lever", "https://x.test/1");
    }
    c.job_with("Solo", 70, "Dev", "lever", "https://x.test/1");
    c.job_with("solo ", 69, "dev", "linkedin", "https://x.test/1");
    c.run_round();
    let mut seen: Vec<String> = c.seen().iter().map(|s| s.trim().to_lowercase()).collect();
    seen.sort();
    assert_eq!(seen, ["big", "big", "solo"]);
}

#[test]
fn answer_given_while_busy_is_queued_and_used() {
    let c = Case::new();
    let first = c.job("Ask", 90);
    c.job("Slow", 80);
    c.waiting_run(first, "Salary?");
    let gate = Arc::new(giga_core::sync::Event::new());
    c.reply("Slow", slow(gate.clone()));
    c.mgr.start_autopilot();
    c.until("Slow", || c.seen().contains(&"Slow".to_string()));
    let run = c.db.list_paused_runs().unwrap().remove(0);
    let res = c.mgr.resume_run(run.id, "50k gross", true, "resume", "auto_submit");
    assert_eq!((res["ok"].clone(), res["queued"].clone()), (json!(true), json!(true)), "{res:?}");
    assert_eq!(c.mgr.resume_run(run.id, "", true, "resume", "")["ok"], false, "a queued run must not be queued twice");
    gate.set();
    c.until("Ask applied", || c.get_job(first).status == "applied");
    let prompts = lock_or_recover(&c.s.prompts).clone();
    assert!(prompts.iter().any(|p| p.contains("TARGET JOB:\n{\"company\":\"Ask\"") && p.contains("50k gross")));
    let learned = read_json_object(&c.root.join("qa.json"));
    assert_eq!(learned["learned_answers"][0]["question"], "Salary?");
    assert_eq!(learned["learned_answers"][0]["answer"], "50k gross");
    assert_eq!(learned["learned_answers"][0]["portal"], "lever");
}

#[test]
fn answer_while_waiting_does_not_start_a_new_round() {
    let c = Case::new();
    let ask = c.job("Ask", 80);
    c.waiting_run(ask, "Q");
    c.run_round();
    c.job("New", 99);
    let run_id = c.db.list_paused_runs().unwrap()[0].id;
    assert_eq!(c.mgr.resume_run(run_id, "a", true, "resume", "auto_submit")["ok"], true);
    c.until("Ask applied", || c.status_of("Ask") == "applied");
    std::thread::sleep(Duration::from_millis(100));
    assert!(!c.seen().contains(&"New".to_string()));
}

#[test]
fn turning_off_is_remembered_and_closing_the_app_is_not() {
    let mut c = Case::new();
    c.run_round();
    c.stop();
    let again = Case::manager(&c.root, &c.db, &c.s, &c.host);
    assert!(again.settings().enabled, "closing the app keeps autopilot enabled");
    c.mgr = again;
    assert!(c.mgr.resume_autopilot_if_enabled());
    c.mgr.stop_queue(false);
    c.until("the loop to end", || !c.mgr.autopilot_thread_alive());
    assert!(!Case::manager(&c.root, &c.db, &c.s, &c.host).settings().enabled);
}

#[test]
fn off_and_on_again_during_a_job_keeps_one_loop() {
    let c = Case::new();
    c.job("Slow", 90);
    c.job("Next", 80);
    let gate = Arc::new(giga_core::sync::Event::new());
    c.reply("Slow", slow(gate.clone()));
    c.mgr.start_autopilot();
    c.until("Slow", || c.seen() == ["Slow"]);
    c.mgr.stop_queue(false);
    c.mgr.start_autopilot();
    gate.set();
    c.until("Next applied", || c.status_of("Next") == "applied");
    assert_eq!(c.seen(), ["Slow", "Next"]);
}

#[test]
fn bad_settings_are_refused() {
    let c = Case::new();
    for bad in
        [json!({"min_score": "x"}), json!({"min_score": 101}), json!({"sources": "ats"}), json!({"discover": "yes"})]
    {
        assert_eq!(c.configure(bad.clone())["ok"], false, "{bad}");
    }
}

// ----------------------------------------------------------------------
// TestNoDoubleApplications, TestNoSecondApplicationFromTheQueue
// ----------------------------------------------------------------------

#[test]
fn worker_lost_after_opening_the_form_is_never_retried() {
    let c = Case::new();
    let job = c.job("Lost", 80);
    c.reply(
        "Lost",
        Arc::new(|_, shots: &Path| {
            std::fs::write(shots.join("page-1.yml"), "x").unwrap();
            WorkerResult { code: 124, stdout: String::new(), stderr: "timeout".into() }
        }),
    );
    c.run_round();
    assert_eq!(c.status_of("Lost"), "skipped");
    assert!(c.db.list_runs("", 50).unwrap()[0].error_message.contains("may already be sent"));
    assert!(c.candidates().is_empty());
    assert_eq!(c.get_job(job).status, "skipped");
}

#[test]
fn sent_application_cannot_be_resumed() {
    let c = Case::new();
    c.job("Done", 80);
    c.run_round();
    let run = c.db.list_runs("", 50).unwrap()[0].id;
    assert_eq!(c.mgr.resume_run(run, "", true, "resume", "")["error"], "This application was already sent.");
}

#[test]
fn crash_recovery() {
    let c = Case::new();
    let job = c.job("X", 80);
    let ids: Vec<i64> = ["auto_submit", "draft_and_pause", "auto_submit"]
        .iter()
        .map(|m| c.db.create_run(job, "lever", m, "playwright_mcp", "").unwrap().id)
        .collect();
    for id in &ids[..2] {
        let update = giga_core::models::RunUpdate { status: Some("running".into()), ..Default::default() };
        c.db.update_run(*id, &update).unwrap();
    }
    assert_eq!(c.mgr.recover(), 3);
    let got: Vec<String> = ids.iter().map(|i| c.db.get_run(*i).unwrap().unwrap().status).collect();
    assert_eq!(got, ["skipped", "failed", "cancelled"]);
    assert_eq!(c.get_job(job).status, "skipped");
}

#[test]
fn second_process_cannot_use_the_browser() {
    let c = Case::new();
    let job = c.job("X", 80);
    let other =
        std::fs::OpenOptions::new().append(true).create(true).open(c.root.join("data/automation.lock")).unwrap();
    other.lock().unwrap();
    let res = c.apply(job, "draft_and_pause");
    assert_eq!(res["ok"], false);
    assert!(res["error"].as_str().unwrap().contains("already running"), "{res:?}");
    assert_eq!(c.mgr.recover(), 0);
    other.unlock().unwrap();
    assert_eq!(c.apply(job, "draft_and_pause")["ok"], true);
    c.idle();
}

#[test]
fn a_run_queued_during_the_same_job_is_cancelled() {
    let c = Case::new();
    let job = c.job("Firm", 90);
    let inside = Arc::new(giga_core::sync::Event::new());
    let release = Arc::new(giga_core::sync::Event::new());
    let (i, r) = (inside.clone(), release.clone());
    c.reply(
        "Firm",
        Arc::new(move |_, _| {
            i.set();
            r.wait(Duration::from_secs(5));
            out(0, &result("applied", json!({})))
        }),
    );
    c.mgr.start_autopilot();
    assert!(inside.wait(Duration::from_secs(5)));
    let queued = c.apply(job, "auto_submit");
    assert_eq!(queued["queued"], true, "{queued:?}");
    let run_id = queued["run_id"].as_i64().unwrap();
    release.set();
    c.until("the queued run to settle", || c.db.get_run(run_id).unwrap().unwrap().status != "queued");
    c.mgr.stop_queue(false);
    assert_eq!(c.seen().len(), 1, "the job was applied to once");
    let run = c.db.get_run(run_id).unwrap().unwrap();
    assert_eq!(run.status, "cancelled");
    assert!(run.error_message.contains("another run of this job"));
}

// ----------------------------------------------------------------------
// TestStopBeforeTheWorkerStarts (manager parts), TestRunnerChoice.test_nothing_runs_after_stop
// ----------------------------------------------------------------------

#[test]
fn nothing_runs_after_stop() {
    let c = Case::new();
    c.mgr.stop_queue(false);
    let dir = c.root.join("shots");
    match c.mgr.run_worker("P", &dir, "playwright_mcp", None) {
        Err(RunError::Stopped(m)) => assert_eq!(m, STOPPED_BEFORE_START),
        _ => panic!("the worker must not start after Stop"),
    }
    assert!(c.seen().is_empty() && lock_or_recover(&c.s.prompts).is_empty());
}

#[test]
fn a_stop_while_preparing_cancels_a_new_run_and_nothing_starts() {
    let c = Case::new();
    let job = c.job("Firm", 90);
    let calls = Arc::new(AtomicUsize::new(0));
    let k = calls.clone();
    c.reply(
        "Firm",
        Arc::new(move |_, _| {
            k.fetch_add(1, Ordering::SeqCst);
            out(0, &result("applied", json!({})))
        }),
    );
    // Stop lands between "claimed" and "worker starts": the claim no longer clears it (autopilot off
    // clears Stop only when claiming), so press it after the claim, as build_apply_prompt does in Python.
    assert!(c.mgr.claim(Claim::default()).is_none());
    c.mgr.stop.set();
    let run = c.db.create_run(job, "lever", "auto_submit", "playwright_mcp", c.cv.to_str().unwrap()).unwrap();
    let res = c
        .mgr
        .execute_apply_run(
            run.id,
            &c.get_job(job),
            "auto_submit",
            "playwright_mcp",
            c.cv.to_str().unwrap(),
            None,
            "cancelled",
        )
        .unwrap();
    c.mgr.release();
    assert_eq!(res.status, "cancelled");
    let run = c.db.get_run(run.id).unwrap().unwrap();
    assert_eq!((run.status.as_str(), run.error_message.as_str()), ("cancelled", STOPPED_BEFORE_START));
    assert_eq!(c.get_job(job).status, "new");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "the worker never ran");
}

#[test]
fn a_stop_while_preparing_keeps_a_run_waiting_for_the_user() {
    let c = Case::new();
    let job = c.job("Firm", 90);
    let run = c.waiting_run(job, "Q");
    assert!(c.mgr.claim(Claim::default()).is_none());
    c.mgr.stop.set();
    c.mgr
        .execute_apply_run(
            run,
            &c.get_job(job),
            "draft_and_pause",
            "playwright_mcp",
            c.cv.to_str().unwrap(),
            Some("42"),
            "paused_question",
        )
        .unwrap();
    c.mgr.release();
    assert_eq!(c.db.get_run(run).unwrap().unwrap().status, "paused_question");
    assert!(c.seen().is_empty());
}

#[test]
fn a_graceful_stop_lets_a_running_worker_finish() {
    let c = Case::new();
    let job = c.job("Firm", 90);
    let started = Arc::new(giga_core::sync::Event::new());
    let release = Arc::new(giga_core::sync::Event::new());
    let (s, r) = (started.clone(), release.clone());
    c.reply(
        "Firm",
        Arc::new(move |_, _| {
            s.set();
            r.wait(Duration::from_secs(5));
            out(0, &result("applied", json!({})))
        }),
    );
    assert_eq!(c.apply(job, "auto_submit")["ok"], true);
    assert!(started.wait(Duration::from_secs(5)));
    let stopped = c.mgr.stop_queue(false);
    assert_eq!(stopped["terminated_process"], false);
    release.set();
    c.idle();
    assert_eq!(c.db.list_runs("", 50).unwrap()[0].status, "applied");
}

// ----------------------------------------------------------------------
// TestUsageLimit (manager parts)
// ----------------------------------------------------------------------

#[test]
fn waits_for_the_reset_and_keeps_the_job() {
    let c = Case::new();
    let job = c.job("A", 90);
    c.job("B", 80);
    c.reply(
        "A",
        Arc::new(|_, d: &Path| {
            std::fs::write(d.join("page-1.yml"), "x").unwrap();
            out(1, LIMIT)
        }),
    );
    c.run_round();
    assert_eq!(c.seen(), ["A"]);
    assert_eq!(c.statuses(), HashMap::from([("A".into(), "cancelled".into())]));
    assert_eq!(c.candidates()[0].id, job);
    let next = c.mgr.autopilot_state()["next_cycle_at"].as_f64().unwrap();
    assert!((next - (unix_now() + 3600.0)).abs() < 5.0);
    assert!(c.mgr.get_status().last_event.contains("The Claude limit is used up. Continues at"));
    c.reply("A", answer(result("applied", json!({}))));
    c.mgr.st().next_cycle_at = 0.0;
    c.mgr.start_autopilot();
    // The run row exists a moment before the worker is called, so wait for the worker itself.
    c.until("B", || c.seen().len() == 3);
    assert_eq!(c.seen(), ["A", "A", "B"]);
}

#[test]
fn limit_after_submit_is_not_retried() {
    let c = Case::new();
    c.job("A", 80);
    c.reply(
        "A",
        Arc::new(|_, d: &Path| {
            std::fs::write(d.join("pre_submit.png"), "x").unwrap();
            out(1, LIMIT)
        }),
    );
    c.run_round();
    assert_eq!(c.db.list_human_jobs().unwrap()[0].job.human_reason, "paused_unverified");
    assert!(c.candidates().is_empty());
}

#[test]
fn unwanted_jobs() {
    let c = Case::new();
    *lock_or_recover(&c.s.profile) =
        Profile::from_value(json!({"master_cv": c.cv.to_str().unwrap(), "guidance": {"avoid_companies": ["Nope"]}}));
    c.job("Nope", 95);
    c.job("Shift", 90);
    c.job("Fine", 80);
    c.reply("Shift", answer(result("not_wanted", json!({"error_message": "shift work"}))));
    c.run_round();
    assert_eq!(c.seen(), ["Shift", "Fine"]);
    assert!(c.db.list_human_jobs().unwrap().is_empty());
}

#[test]
fn limit_keeps_everything_the_user_queued() {
    let c = Case::new();
    let jobs = [c.job("A", 10), c.job("B", 10)];
    let cv = c.cv.to_str().unwrap();
    let mut ids: Vec<i64> =
        jobs.iter().map(|j| c.db.create_run(*j, "lever", "auto_submit", "playwright_mcp", cv).unwrap().id).collect();
    ids.push(c.waiting_run(c.job("C", 10), "Q"));
    let update = giga_core::models::RunUpdate {
        status: Some("queued".into()),
        human_answer: Some("42".into()),
        ..Default::default()
    };
    c.db.update_run(ids[2], &update).unwrap();
    c.reply("A", Arc::new(|_, _| out(1, LIMIT)));
    c.mgr.drain_queued(&mut GateTracker::new()).unwrap();
    assert_eq!(c.seen(), ["A"]);
    let got: Vec<String> = ids.iter().map(|i| c.db.get_run(*i).unwrap().unwrap().status).collect();
    assert_eq!(got, ["queued", "queued", "queued"]);
    lock_or_recover(&c.s.replies).remove("A");
    c.mgr.drain_queued(&mut GateTracker::new()).unwrap();
    assert_eq!(c.seen(), ["A", "A", "B", "C"]);
    assert!(lock_or_recover(&c.s.prompts).last().unwrap().contains("HUMAN_ANSWER: 42"));
}

#[test]
fn limit_keeps_an_item_that_needs_the_user() {
    let c = Case::new();
    let run = c.waiting_run(c.job("A", 80), "Q");
    c.reply("A", Arc::new(|_, _| out(1, LIMIT)));
    assert_eq!(c.mgr.resume_run(run, "42", true, "resume", "")["ok"], true);
    c.idle();
    let run = c.db.get_run(run).unwrap().unwrap();
    assert_eq!(run.status, "paused_question");
    assert!(run.error_message.contains("Start again"), "{}", run.error_message);
}

#[test]
fn old_screenshot_says_nothing_about_a_new_attempt() {
    let c = Case::new();
    let job = c.job("A", 80);
    c.reply("A", Arc::new(|_, _| out(1, LIMIT)));
    for (engine, expected) in [("playwright_mcp", "cancelled"), ("chrome", "skipped")] {
        let run = c.db.create_run(job, "lever", "auto_submit", engine, c.cv.to_str().unwrap()).unwrap().id;
        let folder = c.mgr.screenshots_root().join(format!("run_{run}"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("pre_submit.png"), "from the first attempt").unwrap();
        let res = c
            .mgr
            .execute_apply_run(run, &c.get_job(job), "auto_submit", engine, c.cv.to_str().unwrap(), None, "cancelled")
            .unwrap();
        assert_eq!(res.status, expected, "{engine}");
    }
}

#[test]
fn autopilot_waits_for_a_finished_setup() {
    let c = Case::new();
    c.job("A", 80);
    *lock_or_recover(&c.s.setup) = "Fill in About you first.".into();
    c.run_round();
    assert!(c.seen().is_empty());
    assert!(c.mgr.get_status().last_event.contains("Fill in About you first. Checking again in a minute."));
}

#[test]
fn a_missing_engine_is_a_browser_problem() {
    let c = Case::new();
    c.job("A", 80);
    *lock_or_recover(&c.host.engine_path) = String::new();
    c.run_round();
    assert!(c.seen().is_empty());
    assert!(c.mgr.get_status().last_event.contains("The claude command was not found."));
}

#[test]
fn wanted_companies_go_first_with_a_lower_score() {
    let c = Case::new();
    *lock_or_recover(&c.s.profile) = Profile::from_value(
        json!({"master_cv": c.cv.to_str().unwrap(), "guidance": {"want_companies": ["ASELSAN", "TUSAŞ"]}}),
    );
    c.job("Good", 90);
    c.job("Aselsan", 43);
    c.job("Tusaş Motor", 41);
    c.job("Low", 50);
    c.job_with("Aselsan", 30, "Cook", "lever", "https://x.test/1");
    c.run_round();
    assert_eq!(c.seen(), ["Aselsan", "Tusaş Motor", "Good"]);
}

// ----------------------------------------------------------------------
// TestApplyYourself (manager parts)
// ----------------------------------------------------------------------

fn nato(c: &Case, title: &str, closes: &str, score: i64) -> i64 {
    let id = c.job_with("NATO (NATO)", score, title, "nato_unjobnet", "https://x.test/1");
    let mut job = serde_json::to_value(c.get_job(id)).unwrap();
    job["description"] = json!(format!("Vacancy. Closing: {closes}. Staff."));
    c.db.upsert_jobs(&[serde_json::from_value(job).unwrap()]).unwrap();
    id
}

#[test]
fn gated_jobs_are_listed_until_the_user_settles_them() {
    let c = Case::new();
    let robot = c.job_with("R", 90, "Robot", "lever", "https://x.test/1");
    let login = c.job_with("L", 80, "Login", "lever", "https://x.test/1");
    c.job_with("C", 70, "Closed", "ashby", "https://x.test/1");
    c.reply("R", answer(result("paused_captcha", json!({"error_message": "hCaptcha"}))));
    c.reply("L", answer(result("paused_login", json!({}))));
    c.reply("C", answer(result("closed", json!({}))));
    c.run_round();
    let reasons = |c: &Case| -> HashMap<String, String> {
        c.db.list_human_jobs().unwrap().into_iter().map(|j| (j.job.title, j.job.human_reason)).collect()
    };
    assert_eq!(
        reasons(&c),
        HashMap::from([("Robot".into(), "paused_captcha".into()), ("Login".into(), "paused_login".into())])
    );
    assert_eq!(c.db.list_human_jobs().unwrap()[0].job.human_detail, "hCaptcha");
    c.mgr.clear_history(false);
    assert_eq!(reasons(&c).len(), 2, "clearing history keeps the list");
    let _ = (robot, login);
}

#[test]
fn nato_is_prepared_but_never_sent() {
    let c = Case::new();
    let done = Arc::new(Mutex::new(Vec::<String>::new()));
    let d = done.clone();
    *lock_or_recover(&c.s.nato) = Some(Arc::new(move |job: &Job| {
        lock_or_recover(&d).push(job.title.clone());
        Ok("LETTER".into())
    }));
    for i in 0..4 {
        nato(&c, &format!("N{i}"), "14 Jan 2099", 60 - i);
    }
    nato(&c, "Old", "14 Dec 2020", 90);
    c.run_round();
    assert_eq!(*lock_or_recover(&done), ["N0", "N1", "N2"]);
    assert!(c.seen().is_empty());
}

#[test]
fn failed_preparation_does_not_stop_applying() {
    let c = Case::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let k = calls.clone();
    *lock_or_recover(&c.s.nato) = Some(Arc::new(move |_job: &Job| {
        k.fetch_add(1, Ordering::SeqCst);
        Err(Error::runtime("limit"))
    }));
    nato(&c, "N0", "14 Jan 2099", 60);
    nato(&c, "N1", "14 Jan 2099", 60);
    c.job("A", 80);
    c.run_round();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(c.seen(), ["A"]);
    assert!(lock_or_recover(&c.s.nato).is_some());
}

// ----------------------------------------------------------------------
// TestWorkerSandbox, TestFreshCv, TestTranscript, TestClearHistory
// ----------------------------------------------------------------------

#[test]
fn page_dumps_and_cv_copy_are_removed_but_screenshots_stay() {
    let c = Case::new();
    c.job("A", 80);
    c.reply(
        "A",
        Arc::new(|_, shots: &Path| {
            let copies = crate::worker_output::matching(shots, "*.pdf");
            assert_eq!(copies.len(), 1);
            assert!(copies[0].file_name().unwrap().to_string_lossy().starts_with("My_CV_"));
            for name in ["page-1.yml", "console-1.log", "confirmation.png"] {
                std::fs::write(shots.join(name), "x").unwrap();
            }
            out(0, &result("applied", json!({})))
        }),
    );
    c.run_round();
    let left: Vec<String> = std::fs::read_dir(c.mgr.screenshots_root().join("run_1"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["confirmation.png"]);
    assert!(c.cv.is_file());
    let run = c.db.get_run(1).unwrap().unwrap();
    assert_eq!(run.screenshots.len(), 1);
}

#[test]
fn an_updated_cv_gets_a_new_name() {
    let c = Case::new();
    let names = Arc::new(Mutex::new(Vec::<String>::new()));
    let n = names.clone();
    c.reply(
        "A",
        Arc::new(move |_, folder: &Path| {
            for p in crate::worker_output::matching(folder, "*.pdf") {
                lock_or_recover(&n).push(p.file_name().unwrap().to_string_lossy().into_owned());
            }
            out(0, &result("applied", json!({})))
        }),
    );
    let job = c.get_job(c.job("A", 80));
    for stamp in [1_700_000_000u64, 1_700_086_400] {
        let file = std::fs::File::options().write(true).open(&c.cv).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(stamp)).unwrap();
        let run = c.db.create_run(job.id, "linkedin", "auto_submit", "playwright_mcp", c.cv.to_str().unwrap()).unwrap();
        c.mgr
            .execute_apply_run(run.id, &job, "auto_submit", "playwright_mcp", c.cv.to_str().unwrap(), None, "cancelled")
            .unwrap();
    }
    let names = lock_or_recover(&names).clone();
    assert_eq!(names.len(), 2);
    assert_ne!(names[0], names[1]);
    let prompts = lock_or_recover(&c.s.prompts).clone();
    for (name, prompt) in names.iter().zip(&prompts) {
        assert!(prompt.contains(name.as_str()), "{name} in {prompt}");
        assert!(name.starts_with("My_CV_") && name.ends_with(".pdf") && name.len() == "My_CV_20231114-2213.pdf".len());
    }
}

#[test]
fn the_transcript_is_offered_only_when_there_is_one() {
    let c = Case::new();
    let copied = Arc::new(Mutex::new(Vec::<bool>::new()));
    let k = copied.clone();
    let reply: Reply_ = Arc::new(move |_, folder: &Path| {
        lock_or_recover(&k).push(folder.join("transcript.pdf").is_file());
        out(0, &result("applied", json!({})))
    });
    c.reply("A", reply.clone());
    c.reply("B", reply);
    c.job("A", 80);
    c.run_round();
    c.stop();
    let transcript = c.root.join("grades.pdf");
    std::fs::write(&transcript, b"%PDF-1.4").unwrap();
    *lock_or_recover(&c.s.profile) =
        Profile::from_value(json!({"master_cv": c.cv.to_str().unwrap(), "transcript": transcript.to_str().unwrap()}));
    let b = c.job("B", 80);
    let run = c.db.create_run(b, "lever", "auto_submit", "playwright_mcp", c.cv.to_str().unwrap()).unwrap();
    c.mgr.stop.clear();
    c.mgr
        .execute_apply_run(
            run.id,
            &c.get_job(b),
            "auto_submit",
            "playwright_mcp",
            c.cv.to_str().unwrap(),
            None,
            "cancelled",
        )
        .unwrap();
    let prompts = lock_or_recover(&c.s.prompts).clone();
    assert!(!prompts[0].contains("TRANSCRIPT_PATH ("));
    assert!(prompts[1].contains("TRANSCRIPT_PATH ("));
    assert_eq!(*lock_or_recover(&copied), [false, true]);
}

#[test]
fn clear_keeps_daily_count_and_open_items() {
    let c = Case::new();
    c.job("Sent", 90);
    c.job("Fail", 80);
    let ask = c.job("Ask", 70);
    c.waiting_run(ask, "Q");
    c.reply("Fail", answer(result("failed", json!({}))));
    c.run_round();
    assert_eq!(c.mgr.clear_history(false), 2);
    assert_eq!(c.statuses(), HashMap::from([("Ask".into(), "paused_question".into())]));
    assert_eq!(c.db.count_automated_applied_today().unwrap(), 1);
    assert_eq!(std::fs::read_dir(c.mgr.screenshots_root()).unwrap().count(), 0);
    assert_eq!(c.mgr.clear_history(false), 0);
    assert_eq!(c.mgr.clear_history(true), 1);
}

// ----------------------------------------------------------------------
// TestCareerPages (manager parts)
// ----------------------------------------------------------------------

const URL: &str = "https://www.firm.com.tr/kariyer";

fn page_jobs() -> Value {
    json!(
        ["Destek Uzmanı", "L1 Analist", "L2 Analist", "Purple Team", "Yazılım Mühendisi"]
            .iter()
            .enumerate()
            .map(
                |(i, t)| json!({"title": t, "company": "Firm", "location": "İstanbul", "url": format!("/kariyer/{i}")})
            )
            .collect::<Vec<_>>()
    )
}

impl Case {
    fn page_worker(&self, jobs: Value, status: &'static str) -> Arc<AtomicUsize> {
        let reads = Arc::new(AtomicUsize::new(0));
        let r = reads.clone();
        let prompts = self.s.prompts.clone();
        *lock_or_recover(&self.s.other) = Some(Arc::new(move |call: &WorkerCall<'_>| {
            r.fetch_add(1, Ordering::SeqCst);
            lock_or_recover(&prompts).push(call.prompt.to_string());
            out(0, &discover_answer(jobs.clone(), status))
        }));
        reads
    }

    fn add_page(&self, apply_all: bool) -> CareerPage {
        let res = self.mgr.add_career_page(&json!(URL), apply_all);
        assert_eq!(res["started"], true, "{res:?}");
        self.idle();
        self.mgr.career_pages().remove(0)
    }
}

#[test]
fn every_job_on_the_page_is_applied_to_whatever_the_score_or_company_limit() {
    let c = Case::new();
    let reads = c.page_worker(page_jobs(), "ok");
    let page = c.add_page(true);
    assert_eq!((page.found, page.new, page.message.as_str()), (5, 5, ""));
    assert!(page.read_at_secs() > 0.0);
    assert!(lock_or_recover(&c.s.prompts)[0].contains(URL));
    let jobs = c.db.list_jobs("all", "", "", 0, "", 100).unwrap();
    assert!(jobs.iter().all(|j| j.status == "shortlisted"));
    assert!(jobs.iter().any(|j| j.url == "https://www.firm.com.tr/kariyer/0"));
    c.configure(json!({"min_score": 100, "max_per_company": 1}));
    c.run_round();
    assert_eq!(c.seen(), vec!["Firm"; 5]);
    assert_eq!(reads.load(Ordering::SeqCst), 1, "read today already");
}

#[test]
fn without_apply_to_all_the_usual_limits_hold() {
    let c = Case::new();
    c.page_worker(page_jobs(), "ok");
    c.add_page(false);
    assert!(c.db.list_jobs("all", "", "", 0, "", 100).unwrap().iter().all(|j| j.status == "new"));
    c.configure(json!({"min_score": 100}));
    c.run_round();
    assert!(c.seen().is_empty());
}

#[test]
fn a_busy_browser_saves_the_page_for_the_next_round() {
    let c = Case::new();
    c.page_worker(page_jobs(), "ok");
    assert!(c.mgr.claim(Claim::default()).is_none());
    let res = c.mgr.add_career_page(&json!(URL), true);
    assert_eq!((res["ok"].clone(), res["started"].clone()), (json!(true), json!(false)));
    assert_eq!(res["note"], BUSY_ERROR);
    c.mgr.release();
    c.run_round();
    assert_eq!(c.seen().len(), 5);
}

#[test]
fn a_robot_test_on_one_company_site_does_not_block_another() {
    let c = Case::new();
    for i in 0..3 {
        c.job_with("Walled", 80, &format!("Role {i}"), "career_page", &format!("https://walled.com/{i}"));
    }
    c.job_with("Open", 60, "Engineer", "career_page", "https://open.com/1");
    c.reply("Walled", answer(result("paused_captcha", json!({}))));
    c.configure(json!({"min_score": 50, "max_per_company": 0}));
    c.run_round();
    assert_eq!(c.seen(), ["Walled", "Walled", "Open"]);
    assert_eq!(c.mgr.autopilot_state()["blocked_portals"], json!({"walled.com": "paused_captcha"}));
}

#[test]
fn a_source_filter_does_not_hide_career_pages() {
    let c = Case::new();
    c.page_worker(json!([page_jobs()[0].clone()]), "ok");
    c.add_page(true);
    c.job("Lever Firm", 80);
    c.configure(json!({"sources": ["linkedin"]}));
    c.run_round();
    assert_eq!(c.seen(), ["Firm"]);
}

#[test]
fn a_page_hit_by_the_usage_limit_is_read_in_the_next_round() {
    let c = Case::new();
    c.mgr.save_autopilot_one("last_harvest_at", json!(unix_now())); // no job search is due
    *lock_or_recover(&c.s.other) = Some(Arc::new(|_: &WorkerCall<'_>| out(1, LIMIT)));
    c.add_page(true);
    assert_eq!(c.mgr.career_pages()[0].read_at_secs(), 0.0);
    assert!(c.mgr.career_pages()[0].message.contains("limit is used up"));
    c.page_worker(page_jobs(), "ok");
    c.mgr.st().limit_until = 0.0;
    c.run_round();
    assert_eq!(c.seen().len(), 5);
}

#[test]
fn login_is_reported_and_pages_can_be_removed() {
    let c = Case::new();
    c.page_worker(json!([]), "paused_login");
    assert!(c.add_page(true).message.contains("sign in"));
    assert_eq!(c.mgr.add_career_page(&json!(""), false)["ok"], false);
    assert_eq!(c.mgr.read_career_page_async("https://other.com/x")["error"], "This career page is not saved.");
    assert_eq!(c.mgr.remove_career_page(URL)["ok"], true);
    assert!(c.mgr.career_pages().is_empty());
}

#[test]
fn a_worker_that_dies_on_a_page_is_recorded() {
    let c = Case::new();
    *lock_or_recover(&c.s.other) = Some(Arc::new(|_: &WorkerCall<'_>| out(1, "")));
    let page = c.add_page(false);
    assert!(page.message.starts_with("Could not read the page. Discovery worker exited (code 1)"), "{}", page.message);
    assert!(page.read_at_secs() > 0.0);
    let last = c.mgr.get_status().last_discover_result.unwrap();
    assert_eq!((last["status"].as_str(), last["limit"].as_str()), (Some("failed"), Some("")));
}

// ----------------------------------------------------------------------
// TestSiteProfiles, TestBrokenStateFilesDoNotCrash.test_site_profiles
// ----------------------------------------------------------------------

impl Case {
    fn run_site(&self, answer: Value, approved: Option<Vec<Value>>, code: i32) -> giga_core::state::SiteProfile {
        let prompts = self.s.prompts.clone();
        *lock_or_recover(&self.s.other) = Some(Arc::new(move |call: &WorkerCall<'_>| {
            lock_or_recover(&prompts).push(call.prompt.to_string());
            let body = if answer.as_object().is_some_and(|a| !a.is_empty()) {
                format!("{PROFILE_RESULT_START}\n{answer}\n{PROFILE_RESULT_END}")
            } else {
                String::new()
            };
            out(code, &body)
        }));
        let res = self.mgr.profile_task_async("linkedin", approved.as_deref());
        assert_eq!(res["ok"], true, "{res:?}");
        self.idle();
        self.mgr.site_profiles()["linkedin"].clone()
    }

    fn last_prompt(&self) -> String {
        lock_or_recover(&self.s.prompts).last().cloned().unwrap_or_default()
    }
}

fn site_changes() -> Value {
    json!([{"section": "Headline", "current": "Student", "new": "Security engineer", "reason": "Old"},
           {"section": "Skills", "current": "", "new": "Rust", "reason": "Missing"},
           {"section": "Empty", "new": ""}, {"section": "Same", "current": "x", "new": "x"}, "junk"])
}

#[test]
fn check_lists_changes_and_fill_sends_only_the_approved_ones() {
    let c = Case::new();
    let site = c.run_site(json!({"status": "ok", "changes": site_changes()}), None, 0);
    assert!(c.last_prompt().contains("READ ONLY"));
    let got: Vec<(i64, &str, &str)> =
        site.changes.iter().map(|ch| (ch.id, ch.section.as_str(), ch.state.as_str())).collect();
    assert_eq!(got, [(1, "Headline", "open"), (2, "Skills", "open")]);
    assert!(!site.checked_at.is_empty());
    let site = c.run_site(
        json!({"status": "ok", "results": [{"id": 1, "done": true}]}),
        Some(vec![json!({"id": 1, "new": "AI security engineer"})]),
        0,
    );
    assert!(c.last_prompt().contains("AI security engineer"));
    assert!(!c.last_prompt().contains("Rust"));
    let got: Vec<(&str, &str)> = site.changes.iter().map(|ch| (ch.new.as_str(), ch.state.as_str())).collect();
    assert_eq!(got, [("AI security engineer", "saved"), ("Rust", "open")]);
    assert_eq!(c.mgr.profile_task_async("linkedin", Some(&[json!({"id": 1, "new": "again"})]))["ok"], false);
    assert!(c.mgr.get_status().last_event.contains("LinkedIn profile: 1 of 1 changes saved"));
}

#[test]
fn a_profile_worker_that_dies_never_counts_as_saved() {
    let c = Case::new();
    c.run_site(json!({"status": "ok", "changes": site_changes()}), None, 0);
    let site = c.run_site(json!({}), Some(vec![json!({"id": 2.0, "new": "Rust"})]), 124);
    assert_eq!(site.changes[1].state, "failed");
    assert!(site.changes[1].detail.contains("Look at your profile"));
    assert_eq!(site.message, "It took too long.");
}

#[test]
fn a_login_page_keeps_the_previous_list() {
    let c = Case::new();
    c.run_site(json!({"status": "ok", "changes": site_changes()}), None, 0);
    let site = c.run_site(json!({"status": "paused_login"}), None, 0);
    assert!(site.message.contains("not signed in"));
    assert_eq!(site.changes.len(), 2);
}

#[test]
fn unknown_site_and_empty_selection_are_refused() {
    let c = Case::new();
    assert_eq!(c.mgr.profile_task_async("facebook", None)["error"], "Choose LinkedIn or Kariyer.net.");
    assert_eq!(c.mgr.profile_task_async("linkedin", Some(&[]))["error"], "Select at least one change.");
}

#[test]
fn broken_site_profiles_do_not_crash() {
    let c = Case::new();
    for content in ["[1]", r#"{"linkedin": "x", "kariyer": null}"#, "{broken"] {
        std::fs::write(c.root.join("data/site_profiles.json"), content).unwrap();
        let profiles = c.mgr.site_profiles();
        assert_eq!(profiles.keys().collect::<Vec<_>>(), ["linkedin", "kariyer"]);
        assert!(profiles["linkedin"].changes.is_empty());
    }
}

// ----------------------------------------------------------------------
// TestStatusShapes, TestAutoApplyManagerFlows (manager parts)
// ----------------------------------------------------------------------

#[test]
fn status_keys_and_daily_cap() {
    let c = Case::new();
    let status = serde_json::to_value(c.mgr.get_status()).unwrap();
    let keys: Vec<&str> = status.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "running",
            "apply_running",
            "discover_running",
            "stop_requested",
            "mode",
            "engine",
            "current_job",
            "current_run_id",
            "processed_in_batch",
            "max_in_batch",
            "last_event",
            "profile_task",
            "reading_page",
            "last_discover_result",
            "applied_today",
            "max_per_day",
            "preflight",
            "paused_runs",
            "autopilot",
        ]
    );
    let autopilot: Vec<&str> = status["autopilot"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        autopilot,
        [
            "enabled",
            "min_score",
            "kariyer_min_score",
            "sources",
            "only_shortlisted",
            "easy_apply_first",
            "region",
            "interval_minutes",
            "max_per_day",
            "max_per_company",
            "discover",
            "prepare_nato",
            "phase",
            "next_cycle_at",
            "blocked_portals",
        ]
    );
    assert_eq!(
        (status["mode"].as_str(), status["engine"].as_str(), status["last_event"].as_str()),
        (Some("draft_and_pause"), Some("playwright_mcp"), Some("Idle"))
    );
    assert_eq!(status["autopilot"]["next_cycle_at"], json!(0.0));

    assert_eq!(c.mgr.daily_cap(), 10);
    c.mgr.save_autopilot_one("max_per_day", json!(3));
    assert_eq!(c.mgr.daily_cap(), 3);
    lock_or_recover(&c.s.cfg).clear();
    c.mgr.save_autopilot_one("max_per_day", json!(0));
    assert_eq!(c.mgr.daily_cap(), 50);
    let saved = read_json_object(&c.root.join("data/autopilot.json"));
    assert_eq!(saved["max_per_day"], 0);
}

#[test]
fn apply_single_applied_updates_run_job_and_daily_count() {
    let c = Case::new();
    let job = c.job("Cloudflare", 85);
    c.reply(
        "Cloudflare",
        answer(result(
            "applied",
            json!({"filled_fields": {"Email": "ada@example.com"}, "confirmation_text": "Thank you for applying!"}),
        )),
    );
    let res = c.apply(job, "auto_submit");
    assert_eq!(res["ok"], true);
    let keys: Vec<&str> = res.keys().map(String::as_str).collect();
    assert_eq!(keys, ["ok", "run_id", "job_id", "portal", "mode", "engine", "cv_used"]);
    c.idle();
    let run = c.db.get_run(res["run_id"].as_i64().unwrap()).unwrap().unwrap();
    assert_eq!(run.status, "applied");
    assert!(!run.finished_at.is_empty());
    assert_eq!(run.confirmation_text, "Thank you for applying!");
    let job = c.get_job(job);
    assert_eq!(job.status, "applied");
    assert!(!job.applied_at.is_empty());
    assert!(job.notes.contains("Applied via playwright_mcp. Thank you for applying!"));
    assert_eq!(c.db.count_automated_applied_today().unwrap(), 1);
    let notes = lock_or_recover(&c.host.notes).clone();
    assert!(notes.is_empty(), "no popup for an applied run: {notes:?}");
}

#[test]
fn apply_single_paused_captcha_and_review() {
    let c = Case::new();
    let job = c.job_with("Kar", 85, "Engineer", "kariyer", "https://www.kariyer.net/is-ilani/test-11111");
    c.reply("Kar", answer(result("paused_captcha", json!({"error_message": "Turnstile challenge shown"}))));
    let res = c.apply(job, "draft_and_pause");
    c.idle();
    let run_id = res["run_id"].as_i64().unwrap();
    assert_eq!(c.db.get_run(run_id).unwrap().unwrap().status, "paused_captcha");
    assert_eq!(c.get_job(job).status, "new");
    assert!(c.db.list_paused_runs().unwrap().iter().any(|r| r.id == run_id));
    assert_eq!(lock_or_recover(&c.host.notes)[0].0, "Auto-Apply Paused — CAPTCHA Detected");

    let review = c.job("Review", 80);
    c.reply(
        "Review",
        Arc::new(|_, dir: &Path| {
            std::fs::write(dir.join("pre_submit.png"), b"\x89PNG").unwrap();
            out(0, &result("paused_review", json!({"screenshots": ["pre_submit.png"]})))
        }),
    );
    let res = c.apply(review, "draft_and_pause");
    c.idle();
    let run = c.db.get_run(res["run_id"].as_i64().unwrap()).unwrap().unwrap();
    assert_eq!(run.status, "paused_review");
    assert_eq!(run.screenshots.len(), 1);
    assert!(run.screenshots[0].as_str().unwrap().ends_with("pre_submit.png"));
}

#[test]
fn start_queue_enforces_max_per_day_cap() {
    let c = Case::new();
    lock_or_recover(&c.s.cfg).insert("max_per_day".into(), json!(2));
    for i in 0..4 {
        c.job(&format!("Corp{i}"), 90 - i);
    }
    let request = QueueRequest {
        mode: "auto_submit".into(),
        sources: None,
        min_score: 65,
        max_count: 4,
        only_shortlisted: false,
        cooldown_min: Some(5),
        cooldown_max: Some(5),
        engine: "playwright_mcp".into(),
        cv_override: String::new(),
    };
    let res = c.mgr.start_queue(&request);
    assert_eq!((res["ok"].clone(), res["queued"].clone()), (json!(true), json!(2)), "{res:?}");
    c.idle();
    assert_eq!(c.seen().len(), 2);
    assert_eq!(c.db.count_automated_applied_today().unwrap(), 2);
    let blocked = c.mgr.start_queue(&request);
    assert_eq!(blocked["ok"], false);
    assert_eq!(blocked["error"], "Daily auto-submit cap reached (2/2).");
}

#[test]
fn start_queue_passes_over_a_portal_after_a_login_wall() {
    for gate in ["paused_login", "paused_captcha"] {
        let c = Case::new();
        for i in 0..3 {
            c.job_with(
                &format!("Co{i}"),
                88 - i,
                "Engineer",
                "linkedin",
                &format!("https://www.linkedin.com/jobs/view/400000{i}/"),
            );
            c.reply(&format!("Co{i}"), answer(result(gate, json!({"error_message": format!("Hit {gate}")}))));
        }
        let request = QueueRequest {
            mode: "draft_and_pause".into(),
            sources: None,
            min_score: 65,
            max_count: 3,
            only_shortlisted: false,
            cooldown_min: None,
            cooldown_max: None,
            engine: "playwright_mcp".into(),
            cv_override: String::new(),
        };
        let res = c.mgr.start_queue(&request);
        assert_eq!(res["queued"], 3);
        c.idle();
        assert_eq!(c.seen().len(), 1, "{gate}");
        let runs = c.db.list_runs("", 10).unwrap();
        assert_eq!((runs.len(), runs[0].status.as_str()), (1, gate));
        assert!(c.mgr.get_status().last_event.contains("Queue finished (3 job(s) processed)."));
    }
}

#[test]
fn discover_portal_sync_inserts_and_reports() {
    let c = Case::new();
    let jobs = json!([{"title": "Siber Güvenlik Mühendisi", "company": "Havelsan", "url": "/is-ilani/havelsan-3456789"},
                      {"title": "AI Security Engineer", "company": "Anadolu", "url": "https://www.kariyer.net/is-ilani/x-9876543"}]);
    c.page_worker(jobs, "ok");
    let request = DiscoverRequest {
        portal: "kariyer".into(),
        query_url: "https://www.kariyer.net/is-ilanlari?kw=siber+guvenlik".into(),
        query_name: "Kariyer.net TR · Siber Güvenlik".into(),
        max_jobs: 10,
        engine: "playwright_mcp".into(),
    };
    let res = c.mgr.discover_portal_sync(&request);
    let keys: Vec<&str> = res.keys().map(String::as_str).collect();
    assert_eq!(keys, ["ok", "status", "portal", "query_name", "inserted", "updated", "jobs", "error"]);
    assert_eq!((res["inserted"].clone(), res["updated"].clone()), (json!(2), json!(0)));
    assert_eq!(res["jobs"].as_array().unwrap().len(), 2);
    assert!(
        lock_or_recover(&c.s.prompts)[0]
            .contains("DISCOVER kariyer https://www.kariyer.net/is-ilanlari?kw=siber+guvenlik")
    );
    let last = c.mgr.get_status().last_discover_result.unwrap();
    let keys: Vec<&str> = last.keys().map(String::as_str).collect();
    assert_eq!(keys, ["ok", "status", "portal", "query_name", "inserted", "updated", "count", "finished_at"]);
    assert!(c.mgr.get_status().last_event.contains("Discovery done (kariyer): 2 roles (2 new, 0 updated)."));

    c.page_worker(json!([]), "paused_captcha");
    let res = c.mgr.discover_portal_sync(&request);
    assert_eq!((res["ok"].clone(), res["status"].clone()), (json!(false), json!("paused_captcha")));
    assert_eq!(res["error"], "Discovery paused due to paused_captcha on kariyer.");
    assert_eq!(lock_or_recover(&c.host.notes).last().unwrap().0, "Job Discovery Paused (kariyer)");
}

#[test]
fn a_locked_profile_refuses_to_start_unless_the_login_browser_is_open() {
    let c = Case::new();
    let job = c.job("A", 80);
    *lock_or_recover(&c.host.locked) = (true, "Browser profile is currently held by active PID 7 (h-7).".into());
    let res = c.apply(job, "draft_and_pause");
    assert_eq!(
        res["error"],
        format!(
            "Browser profile is currently held by active PID 7 (h-7). {CLOSE_BROWSER_HINT} before starting auto-apply."
        )
    );
    *lock_or_recover(&c.host.cdp) = Some("http://127.0.0.1:9333".into());
    assert_eq!(c.apply(job, "draft_and_pause")["ok"], true);
    c.idle();
}

#[test]
fn mark_applied_and_skip() {
    let c = Case::new();
    let a = c.job("A", 80);
    let run = c.waiting_run(a, "Q");
    let res = c.mgr.resume_run(run, " sent it ", true, "mark_applied", "");
    assert_eq!(res, reply(json!({"ok": true, "action": "mark_applied", "run_id": run, "job_id": a})));
    let r = c.db.get_run(run).unwrap().unwrap();
    assert_eq!(
        (r.status.as_str(), r.human_answer.as_str(), r.confirmation_text.as_str()),
        ("applied", "sent it", "Marked as applied by user.")
    );
    assert!(c.get_job(a).notes.contains("Marked applied by user."));
    let b = c.job("B", 80);
    let run = c.waiting_run(b, "Q");
    assert_eq!(c.mgr.resume_run(run, "", true, "skip", "")["action"], "skip");
    assert_eq!(c.get_job(b).status, "skipped");
    assert_eq!(c.mgr.resume_run(run, "", true, "explode", "")["error"], "Unsupported resume action: explode");
    assert_eq!(c.mgr.resume_run(9999, "", true, "resume", "")["error"], "Run 9999 not found.");
}

#[test]
fn a_used_up_limit_says_when_it_resets() {
    let c = Case::new();
    assert_eq!(c.mgr.note_limit("nothing to see"), "");
    let message = c.mgr.note_limit(LIMIT);
    assert!(message.starts_with("The Claude limit is used up. It resets at "), "{message}");
    assert!(message.ends_with(". Start again after that."));
}

#[test]
fn helpers_match_python() {
    assert_eq!(append_note("", "a"), "a");
    assert_eq!(append_note("  x a y ", "a"), "x a y");
    assert_eq!(append_note("x", "a"), "x\na");
    assert_eq!(stem_and_suffix("My CV.pdf"), ("My CV", ".pdf"));
    assert_eq!(stem_and_suffix("a.tar.gz"), ("a.tar", ".gz"));
    assert_eq!(stem_and_suffix(".bashrc"), (".bashrc", ""));
    assert_eq!(stem_and_suffix("a."), ("a.", ""));
    assert_eq!(norm_engine(""), "playwright_mcp");
    assert_eq!(norm_engine(" Chrome "), "chrome");
    assert_eq!(norm_mode("bogus"), "draft_and_pause");
    assert!(same_id(Some(&json!(1.0)), 1) && same_id(Some(&json!(true)), 1) && !same_id(Some(&json!("1")), 1));
    assert!(seconds_to_tomorrow() >= 60.0 && seconds_to_tomorrow() <= 86_400.0 + 3600.0);
}

// ----------------------------------------------------------------------
// The real engine path: EngineWorker + ProcessSlot (needs WP3's runners)
// ----------------------------------------------------------------------

/// A manager with the real runners (`ManagerDeps::worker: None`) and a fake `claude` script as the
/// only program on PATH (no fallbacks), so no real engine can ever start.
fn with_fake_claude(c: &Case, script: &str) -> Arc<AutoApplyManager> {
    use std::os::unix::fs::PermissionsExt;
    let bin = c.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    std::fs::write(&claude, script).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut tools = Toolbox::new(ChildEnv::from_vars(vec![
        ("HOME".into(), c.root.clone().into()),
        ("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()).into()),
    ]));
    tools.claude_fallbacks.clear();
    tools.agy_fallbacks.clear();
    let (p, cfg) = (c.s.profile.clone(), c.s.cfg.clone());
    let deps = ManagerDeps {
        root: Root::new(&c.root),
        db: c.db.clone(),
        profile: Arc::new(move || lock_or_recover(&p).clone()),
        qa_bank: Arc::new(QaBank::default),
        automation_cfg: Arc::new(move || AutomationConfig::from_map(lock_or_recover(&cfg).clone())),
        qa_bank_path: c.root.join("qa.json"),
        harvester: None,
        discover_queries: None,
        nato_preparer: None,
        setup_check: None,
        host: c.host.clone(),
        worker: None,
        tools,
        guard: GuardCommand { program: PathBuf::from("/nonexistent/giga"), args: vec!["agy-guard".into()] },
        uniform: Arc::new(|_, _| 0.01),
    };
    let pages = FakePages { path: c.root.join("data/career_pages.json"), lock: Mutex::new(()) };
    AutoApplyManager::with_jobs(deps, Arc::new(FakeJobs), Some(Box::new(pages))).unwrap()
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn force_stop_ends_the_real_worker_and_its_whole_process_group() {
    let c = Case::new();
    let mgr = with_fake_claude(&c, "#!/bin/sh\ncat > prompt.txt\nsleep 30 &\necho $! > child.pid\nwait\n");
    let job = c.job("Firm", 90);
    let res = mgr.apply_single_async(&ApplyRequest {
        job_id: job,
        mode: "auto_submit".into(),
        cv_override: String::new(),
        engine: "playwright_mcp".into(),
        human_answer: None,
        existing_run_id: None,
    });
    assert_eq!(res["ok"], true, "{res:?}");
    let run_dir = mgr.screenshots_root().join(format!("run_{}", res["run_id"]));
    let pid_file = run_dir.join("child.pid");
    let end = Instant::now() + Duration::from_secs(10);
    while !pid_file.is_file() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid = std::fs::read_to_string(&pid_file).unwrap().trim().to_string();
    assert!(alive(&pid));
    assert!(
        std::fs::read_to_string(run_dir.join("prompt.txt")).unwrap().contains("TARGET JOB:"),
        "the prompt is on stdin"
    );
    let stopped = mgr.stop_queue(true);
    assert_eq!(stopped["terminated_process"], true);
    assert!(mgr.wait_until_idle(Duration::from_secs(15)));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!alive(&pid), "the grandchild in the worker's group is gone");
    let run = c.db.get_run(res["run_id"].as_i64().unwrap()).unwrap().unwrap();
    assert_eq!(run.status, "failed");
    assert_eq!(c.get_job(job).status, "new");
    mgr.shutdown();
}

#[test]
fn a_stop_before_the_real_worker_starts_starts_nothing() {
    let c = Case::new();
    let mgr = with_fake_claude(&c, "#!/bin/sh\ntouch started\n");
    let job = c.job("Firm", 90);
    assert!(mgr.claim(Claim::default()).is_none());
    mgr.stop_queue(true);
    let run = c.db.create_run(job, "lever", "auto_submit", "playwright_mcp", c.cv.to_str().unwrap()).unwrap();
    let res = mgr
        .execute_apply_run(
            run.id,
            &c.get_job(job),
            "auto_submit",
            "playwright_mcp",
            c.cv.to_str().unwrap(),
            None,
            "cancelled",
        )
        .unwrap();
    mgr.release();
    assert_eq!(res.status, "cancelled");
    assert!(!mgr.screenshots_root().join(format!("run_{}", run.id)).join("started").exists());
}

/// Stop pressed just after the autopilot loop checked that it is on, before its round claimed the
/// browser: the claim clears Stop (the autopilot is off by then), so the round must notice that the
/// autopilot is off and start nothing, not even what the user queued.
#[test]
fn a_stop_just_before_the_round_claims_starts_nothing() {
    let c = Case::new();
    let job = c.job("Firm", 90);
    let run = c.db.create_run(job, "lever", "auto_submit", "playwright_mcp", c.cv.to_str().unwrap()).unwrap();
    c.reply("Firm", answer(result("applied", json!({}))));
    assert_eq!(c.mgr.stop_queue(false)["ok"], true); // autopilot off, Stop set
    c.mgr.autopilot_cycle().unwrap(); // the round the loop had already decided to run
    assert!(c.seen().is_empty(), "a worker started after Stop: {:?}", c.seen());
    assert_eq!(c.db.get_run(run.id).unwrap().unwrap().status, "queued");
}

#[test]
fn nato_is_never_filled_in_by_hand() {
    let c = Case::new();
    let id = nato(&c, "N0", "14 Jan 2099", 90);
    let answer = c.apply(id, "draft_and_pause");
    assert_eq!(answer["ok"], false);
    assert_eq!(answer["error"], NATO_REFUSAL);
    assert!(c.seen().is_empty());
    assert!(c.db.list_runs("", 50).unwrap().is_empty());
}

#[test]
fn a_captcha_wait_tells_the_user_and_extends_the_time_limit() {
    let c = Case::new();
    c.job("A", 80);
    c.reply(
        "A",
        Arc::new(|_, dir: &Path| {
            std::fs::write(dir.join(WAITING_CAPTCHA_SHOT), b"png").unwrap();
            std::thread::sleep(Duration::from_millis(600));
            out(0, &result("applied", json!({})))
        }),
    );
    c.run_round();
    assert_eq!(c.status_of("A"), "applied");
    let notes = lock_or_recover(&c.host.notes).clone();
    let waits: Vec<_> = notes.iter().filter(|(title, _)| title == "Solve the CAPTCHA").collect();
    assert_eq!(waits.len(), 1, "{notes:?}");
    assert!(waits[0].1.starts_with("A · Engineer: "), "{}", waits[0].1);
    // 420 s apply limit + 120 s for the user + 60 s for an emailed code.
    assert_eq!(*lock_or_recover(&c.s.timeouts), [Some(600)]);
}

#[test]
fn no_captcha_wait_when_headless_or_turned_off() {
    let c = Case::new();
    c.job("A", 80);
    c.job("B", 70);
    *lock_or_recover(&c.s.cfg) = reply(json!({"max_per_day": 10, "max_per_run": 10, "headless": true}));
    c.reply(
        "A",
        Arc::new(|_, dir: &Path| {
            std::fs::write(dir.join(WAITING_CAPTCHA_SHOT), b"png").unwrap();
            std::thread::sleep(Duration::from_millis(400));
            out(0, &result("applied", json!({})))
        }),
    );
    c.run_round();
    assert!(lock_or_recover(&c.host.notes).iter().all(|(title, _)| title != "Solve the CAPTCHA"));
    *lock_or_recover(&c.s.cfg) =
        reply(json!({"max_per_day": 10, "max_per_run": 10, "captcha_wait_seconds": 0, "email_codes": false}));
    c.apply(c.job("C", 60), "auto_submit");
    c.idle();
    // Headless: only the emailed code's minute; both off: the plain limit.
    let timeouts = lock_or_recover(&c.s.timeouts).clone();
    assert_eq!(timeouts[..2], [Some(480), Some(480)]);
    assert_eq!(timeouts.last(), Some(&None));
}

#[test]
fn indeed_searches_take_turns_too() {
    let c = Case::new();
    let mut queries = vec![reply(json!({"portal": "linkedin", "name": "E"}))];
    queries.extend((0..3).map(|i| reply(json!({"portal": "indeed", "name": format!("I{i}")}))));
    *lock_or_recover(&c.s.queries) = queries;
    let names = Arc::new(Mutex::new(Vec::<String>::new()));
    let n = names.clone();
    *lock_or_recover(&c.s.other) = Some(Arc::new(move |call: &WorkerCall<'_>| {
        let name = call.prompt.rsplit(' ').nth(1).unwrap_or_default().to_string();
        lock_or_recover(&n).push(name);
        out(0, &discover_answer(json!([]), "ok"))
    }));
    c.run_round();
    assert_eq!(*lock_or_recover(&names), ["E", "I0", "I1"]);
    assert_eq!(c.configure(json!({"easy_apply_first": true}))["ok"], true);
    c.until("the second search round", || lock_or_recover(&names).len() == 6);
    assert_eq!(lock_or_recover(&names)[3..], ["E", "I2", "I0"]);
}

#[test]
fn opt_in_sites_are_searched_only_when_picked() {
    let c = Case::new();
    *lock_or_recover(&c.s.queries) = vec![
        reply(json!({"portal": "linkedin", "name": "E"})),
        reply(json!({"portal": "xing", "name": "X0"})),
        reply(json!({"portal": "xing", "name": "X1"})),
        reply(json!({"portal": "wellfound", "name": "W0"})),
    ];
    let names = Arc::new(Mutex::new(Vec::<String>::new()));
    let n = names.clone();
    *lock_or_recover(&c.s.other) = Some(Arc::new(move |call: &WorkerCall<'_>| {
        let name = call.prompt.rsplit(' ').nth(1).unwrap_or_default().to_string();
        lock_or_recover(&n).push(name);
        out(0, &discover_answer(json!([]), "ok"))
    }));
    c.run_round();
    assert_eq!(*lock_or_recover(&names), ["E"], "nothing picked: no opt-in site");
    assert_eq!(c.configure(json!({"sources": ["linkedin", "xing"]}))["ok"], true);
    // A change of focus starts a new search round.
    assert_eq!(c.configure(json!({"easy_apply_first": true}))["ok"], true);
    c.until("the second search round", || lock_or_recover(&names).len() == 3);
    assert_eq!(lock_or_recover(&names)[1..], ["E", "X0"], "one XING search per round, no Wellfound");
}

#[test]
fn a_login_wall_on_a_sign_in_site_blocks_it_for_the_round() {
    let c = Case::new();
    *lock_or_recover(&c.s.queries) =
        vec![reply(json!({"portal": "indeed", "name": "I0"})), reply(json!({"portal": "indeed", "name": "I1"}))];
    let names = Arc::new(Mutex::new(Vec::<String>::new()));
    let n = names.clone();
    *lock_or_recover(&c.s.other) = Some(Arc::new(move |call: &WorkerCall<'_>| {
        let name = call.prompt.rsplit(' ').nth(1).unwrap_or_default().to_string();
        lock_or_recover(&n).push(name);
        out(0, &discover_answer(json!([]), "paused_login"))
    }));
    c.run_round();
    assert_eq!(*lock_or_recover(&names), ["I0"], "the second Indeed search is not tried");
}

#[test]
fn an_answer_to_a_skipped_job_is_saved_and_the_job_tried_again() {
    let c = Case::new();
    let id = c.job("Q", 80);
    let other = c.job("R", 70);
    c.reply("Q", answer(result("paused_question", json!({"question_needed": "Do you hold a CISSP?"}))));
    c.run_round();
    let job = c.get_job(id);
    assert_eq!((job.status.as_str(), job.human_reason.as_str()), ("skipped", "paused_question"));
    assert!(job.human_detail.contains("Do you hold a CISSP?"), "{}", job.human_detail);

    assert_eq!(c.mgr.answer_skipped(id, "   ")["ok"], false, "an empty answer is refused");
    assert_eq!(c.mgr.answer_skipped(other, "Yes")["ok"], false, "a job that is not waiting is refused");
    assert_eq!(c.mgr.answer_skipped(999, "Yes")["ok"], false);
    assert_eq!(c.mgr.answer_skipped(id, " No, but CEH. ")["ok"], true);

    assert_eq!(c.get_job(id).status, "new", "back in the queue");
    let qa = read_json_object(&c.root.join("qa.json"));
    let learned = qa["learned_answers"].as_array().unwrap();
    assert_eq!(learned.len(), 1);
    assert!(learned[0]["question"].as_str().unwrap().contains("Do you hold a CISSP?"));
    assert_eq!(learned[0]["answer"], "No, but CEH.");
    assert_eq!(c.mgr.answer_skipped(id, "Again")["ok"], false, "answered once: no longer waiting");
}

#[test]
fn a_run_records_its_ai_engine() {
    let c = Case::new();
    c.job("A", 80);
    c.run_round();
    let runs = c.db.list_runs("", 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0].status.as_str(), runs[0].ai_engine.as_str()), ("applied", "claude"));
}

#[test]
fn short_rounds_apply_again_without_searching_again() {
    let c = Case::new();
    assert_eq!(c.configure(json!({"interval_minutes": 10}))["ok"], true);
    c.job("A", 90);
    c.run_round();
    let next = c.mgr.autopilot_state()["next_cycle_at"].as_f64().unwrap();
    assert!((next - (unix_now() + 600.0)).abs() < 60.0, "the next round in 10 minutes");
    assert_eq!(c.s.harvests.load(Ordering::SeqCst), 1);

    // The next round comes (10 minutes later): it applies to the new job, but the search ran less than an
    // hour ago, so it does not run again.
    c.job("B", 85);
    c.mgr.st().next_cycle_at = 0.0;
    c.mgr.start_autopilot();
    c.until("B", || c.seen().contains(&"B".to_string()));
    c.until("the round to end", || c.mgr.autopilot_state()["phase"] == "waiting");
    assert_eq!(c.s.harvests.load(Ordering::SeqCst), 1);
    for bad in [json!({"interval_minutes": 9}), json!({"interval_minutes": 61})] {
        assert_eq!(c.configure(bad.clone())["ok"], false, "{bad}");
    }
}

// ----------------------------------------------------------------------
// Sends without proof, and the queue preview
// ----------------------------------------------------------------------

/// An unattended "applied" with no confirmation text is not counted as sent: the job waits for the
/// user under "Apply yourself". "already_applied" keeps its meaning and is not a new send either.
#[test]
fn applied_without_a_confirmation_is_checked_by_the_user() {
    let c = Case::new();
    let silent = c.job("Silent", 90);
    c.job("Sent", 80);
    let before = c.job("Before", 70);
    c.reply("Silent", answer(result("applied", json!({"confirmation_text": "  "}))));
    c.reply("Before", answer(result("already_applied", json!({}))));
    c.run_round();
    let job = c.get_job(silent);
    assert_eq!((job.status.as_str(), job.human_reason.as_str()), ("skipped", "paused_unverified"));
    assert!(job.applied_at.is_empty());
    assert_eq!(job.human_detail, UNCONFIRMED_SEND);
    assert_eq!(c.status_of("Silent"), "skipped");
    assert_eq!(c.get_job(before).status, "applied", "already applied still marks the job");
    assert_eq!(c.db.count_automated_applied_today().unwrap(), 1, "only the confirmed send counts");
    assert!(c.mgr.get_status().last_event.contains("Round finished: 1 sent, 1 already applied, 1 skipped."));
}

/// In review mode the run waits for the user instead.
#[test]
fn applied_without_a_confirmation_in_review_mode_waits() {
    let c = Case::new();
    let job = c.job("Silent", 90);
    c.reply("Silent", answer(result("applied", json!({"confirmation_text": ""}))));
    let res = c.apply(job, "draft_and_pause");
    c.idle();
    let run = c.db.get_run(res["run_id"].as_i64().unwrap()).unwrap().unwrap();
    assert_eq!((run.status.as_str(), run.error_message.as_str()), ("paused_unverified", UNCONFIRMED_SEND));
    assert_eq!(c.get_job(job).status, "new");
    assert_eq!(c.db.count_automated_applied_today().unwrap(), 0);
}

/// The preview scores every job again and lists what a round would pick under the saved settings,
/// and changes nothing: no run, no saved score, no worker call.
#[test]
fn preview_rescores_and_sends_nothing() {
    let c = Case::new();
    let add = |company: &str, stored: i64, title: &str, location: &str| {
        let id = c.job_with(company, stored, title, "lever", "https://x.test/1");
        let description = "SIEM, EDR, threat intelligence and cloud security in Python.";
        c.db.connect()
            .unwrap()
            .execute("UPDATE jobs SET location = ?, description = ? WHERE id = ?", (location, description, id))
            .unwrap();
        id
    };
    let ankara = add("Ank", 40, "Security Engineer", "Ankara, Türkiye");
    add("Ist", 95, "Security Engineer", "İstanbul, Türkiye");
    add("Senior", 99, "Senior Security Engineer", "Ankara, Türkiye");
    add("Remote", 41, "Security Engineer", "Türkiye (Remote)");
    c.mgr.save_autopilot_one("min_score", json!(50));
    let picked = c.mgr.preview_queue(20).unwrap();
    let names: Vec<&str> = picked.iter().map(|j| j.company.as_str()).collect();
    assert_eq!(names, ["Ank", "Remote"]);
    assert!(picked[0].score >= 50 && picked[0].reasons.to_string().contains("+18 Ankara"), "{:?}", picked[0]);
    assert_eq!(c.get_job(ankara).score, 40, "the stored score is kept");
    assert!(c.db.list_runs("", 50).unwrap().is_empty());
    assert!(c.seen().is_empty());
    // The company limit and the roles already applied to count as in a round.
    c.db.update_job(ankara, &giga_core::models::JobUpdate { status: Some("applied".into()), ..Default::default() })
        .unwrap();
    add("Ank", 40, "Detection Engineer", "Ankara, Türkiye");
    c.mgr.save_autopilot_one("max_per_company", json!(1));
    let names: Vec<String> = c.mgr.preview_queue(20).unwrap().into_iter().map(|j| j.company).collect();
    assert_eq!(names, ["Remote"]);
}

/// A round scores the waiting jobs again before it picks: a job stored with a high score from before
/// the seniority cap (or the city rules) is not sent, and its saved score is brought up to date.
#[test]
fn a_round_scores_the_queue_again_before_picking() {
    let c = Case::new();
    let add = |company: &str, stored: i64, title: &str| {
        let id = c.job_with(company, stored, title, "lever", "https://x.test/1");
        let description = "SIEM, EDR, threat intelligence and cloud security in Python.";
        c.db.connect()
            .unwrap()
            .execute("UPDATE jobs SET location = 'Ankara, Türkiye', description = ? WHERE id = ?", (description, id))
            .unwrap();
        id
    };
    let senior = add("Old", 99, "Senior Security Engineer");
    add("Fits", 40, "Security Engineer");
    c.mgr.save_autopilot_one("min_score", json!(50));
    c.run_round();
    assert_eq!(c.seen(), ["Fits"], "the senior role is not sent on its old score");
    let old = c.get_job(senior);
    assert!(old.score < 50 && old.status == "new", "{old:?}");
}

/// With `email_applications` on, the run gets the addresses the stored ad gives (and only those); off,
/// none. The Gmail minute is added to the time limit.
#[test]
fn email_applications_take_the_address_from_the_stored_ad() {
    let c = Case::new();
    let prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let p = prompts.clone();
    let worker: Reply_ = Arc::new(move |prompt: &str, _dir: &Path| {
        lock_or_recover(&p).push(prompt.to_string());
        out(0, &result("applied", json!({"confirmation_text": "Email sent to ik@firma.com.tr"})))
    });
    let with_ad = |company: &str| {
        let id = c.job(company, 80);
        c.db.connect()
            .unwrap()
            .execute("UPDATE jobs SET description = 'CV: ik@firma.com.tr (no-reply@firma.com.tr)' WHERE id = ?", [id])
            .unwrap();
        id
    };
    c.reply("On", worker.clone());
    c.reply("Off", worker);
    *lock_or_recover(&c.s.cfg) = reply(json!({"max_per_day": 10, "max_per_run": 10, "captcha_wait_seconds": 0,
                                              "email_codes": false, "email_applications": true}));
    c.apply(with_ad("On"), "auto_submit");
    c.idle();
    *lock_or_recover(&c.s.cfg) = reply(json!({"max_per_day": 10, "max_per_run": 10, "captcha_wait_seconds": 0,
                                              "email_codes": false}));
    c.apply(with_ad("Off"), "auto_submit");
    c.idle();
    let prompts = lock_or_recover(&prompts).clone();
    assert!(prompts[0].contains("APPLICATION_EMAILS: ik@firma.com.tr\n"), "{}", prompts[0]);
    assert!(!prompts[1].contains("APPLICATION_EMAILS"), "{}", prompts[1]);
    let timeouts = lock_or_recover(&c.s.timeouts).clone();
    assert_eq!(timeouts[..2], [Some(480), None]);
}
