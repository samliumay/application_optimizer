//! `AutoApplyManager`: runs and coordinates every browser task (`core/auto_applier.py`).
//!
//! Public methods mirror the Python ones the server and the CLI call; their answers are JSON objects
//! ([`Reply`]) with exactly the Python keys, because the routes send them as they are and pick the
//! HTTP status from `ok` and the error text (`app._conflict_or_bad`).
//!
//! Internal structure to port (all in this file or private submodules of this crate):
//! `_claim`/`_release` (state lock + flock on data/automation.lock), `recover`, the autopilot loop and
//! `_autopilot_cycle` (`_drain_queued`, `_read_due_pages`, `_refresh_jobs`, `_prepare_nato`,
//! `_apply_until_done`), `_note_limit`, `_execute_apply_run` (`_mark_running`, `_copy_documents`,
//! `_settle_lost_run`, `_settle_reported_run`, `_skip_run`, `_record_sent`, `_announce_stop`,
//! `_fail_run`), `_discover`, `_read_career_page`, the site-profile tasks, `_append_learned_answer`,
//! `_resolve_cv_path`, `_playwright_target`, `_browser_problem`, `_profile_lock`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Map, Value};

use giga_core::Result;
use giga_core::automation_config::AutomationConfig;
use giga_core::config::{Profile, QaBank};
use giga_core::db::JobDb;
use giga_core::models::{Job, Run};
use giga_core::paths::Root;
use giga_core::state::{CareerPage, SiteProfile};
use giga_engine::Toolbox;
use giga_engine::agy::GuardCommand;
use giga_engine::host::Host;
use giga_engine::status::Preflight;

use crate::worker::Worker;

/// A manager's answer to "do this": `{"ok": bool, ...}` with Python's keys.
pub type Reply = Map<String, Value>;

/// `KARIYER_SEARCHES_PER_ROUND`: every browser search costs a session, so Kariyer.net searches take turns.
pub const KARIYER_SEARCHES_PER_ROUND: usize = 2;
pub const NATO_PREPARED_PER_ROUND: usize = 3;
/// `BUSY_ERROR` (the server answers 409 when an error contains "already running", "lock" or "held by").
pub const BUSY_ERROR: &str = "Another browser automation task is already running.";
pub const CLOSE_BROWSER_HINT: &str = "Close that Brave window (or reopen via 'Login Browser' for live CDP attach)";

/// `harvester()`: the public job search, `{"harvested", "inserted", ...}`.
pub type Harvester = Arc<dyn Fn() -> Result<Map<String, Value>> + Send + Sync>;
/// `discover_queries()`: `[{"name", "url", "portal"}]`.
pub type DiscoverQueries = Arc<dyn Fn() -> Vec<Map<String, Value>> + Send + Sync>;
/// `nato_preparer(job)`: the NATO texts.
pub type NatoPreparer = Arc<dyn Fn(&Job) -> Result<String> + Send + Sync>;

/// Everything the manager needs from the outside (the constructor arguments of the Python class,
/// plus the seams the Python tests patch).
pub struct ManagerDeps {
    pub root: Root,
    pub db: JobDb,
    /// The profile, read on every use (the server keeps it in memory, the CLI reads the file).
    pub profile: Arc<dyn Fn() -> Profile + Send + Sync>,
    /// The Q&A bank. `qa_bank_path` wins over it when the file exists (answers learned a moment ago).
    pub qa_bank: Arc<dyn Fn() -> QaBank + Send + Sync>,
    /// The automation settings without defaults (`read_automation_config`); the manager adds them.
    pub automation_cfg: Arc<dyn Fn() -> AutomationConfig + Send + Sync>,
    pub qa_bank_path: PathBuf,
    /// The public job search (server only; the CLI leaves the autopilot steps off).
    pub harvester: Option<Harvester>,
    /// Searches that need the signed-in browser: `{"name", "url", "portal"}` (server only).
    pub discover_queries: Option<DiscoverQueries>,
    /// The NATO texts for a job (server only).
    pub nato_preparer: Option<NatoPreparer>,
    /// `setup_problem(profile)` (server only).
    pub setup_check: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// The computer: which, engine status, CDP, profile lock, browser, preflight, notify, limits.
    pub host: Arc<dyn Host>,
    /// `None`: the real engines ([`crate::worker::EngineWorker`]) with the manager's process slot.
    pub worker: Option<Arc<dyn Worker>>,
    pub tools: Toolbox,
    pub guard: GuardCommand,
    /// `random.uniform(a, b)` for the cool-downs (tests return 0.01).
    pub uniform: Arc<dyn Fn(f64, f64) -> f64 + Send + Sync>,
}

/// The job a run is working on (`_current_job`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CurrentJob {
    pub id: i64,
    pub company: String,
    pub title: String,
    pub portal: String,
    pub url: String,
}

/// `get_status()`: everything the status page and the CLI show. The server adds `stats`,
/// `setup_problem` and `human_count`.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub running: bool,
    pub apply_running: bool,
    pub discover_running: bool,
    pub stop_requested: bool,
    pub mode: String,
    pub engine: String,
    pub current_job: Option<CurrentJob>,
    pub current_run_id: Option<i64>,
    pub processed_in_batch: i64,
    pub max_in_batch: i64,
    pub last_event: String,
    pub profile_task: String,
    pub reading_page: String,
    pub last_discover_result: Option<Map<String, Value>>,
    pub applied_today: i64,
    pub max_per_day: i64,
    pub preflight: Preflight,
    pub paused_runs: Vec<Run>,
    pub autopilot: Map<String, Value>,
}

/// `apply_single_async`'s arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyRequest {
    pub job_id: i64,
    /// "draft_and_pause" (default) or "auto_submit"; anything else is "draft_and_pause".
    pub mode: String,
    pub cv_override: String,
    /// The browser engine, "playwright_mcp" or "chrome".
    pub engine: String,
    pub human_answer: Option<String>,
    /// Resume this run instead of creating one.
    pub existing_run_id: Option<i64>,
}

/// `start_queue`'s arguments (a "batch").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueRequest {
    pub mode: String,
    pub sources: Option<Vec<String>>,
    pub min_score: i64,
    pub max_count: i64,
    pub only_shortlisted: bool,
    pub cooldown_min: Option<i64>,
    pub cooldown_max: Option<i64>,
    pub engine: String,
    pub cv_override: String,
}

/// `discover_portal_sync` / `discover_portal_async` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoverRequest {
    pub portal: String,
    pub query_url: String,
    pub query_name: String,
    pub max_jobs: i64,
    pub engine: String,
}

/// The manager. Create it with [`AutoApplyManager::new`] and share it as `Arc<AutoApplyManager>`;
/// methods that start a background thread take `self: &Arc<Self>`.
pub struct AutoApplyManager {
    deps: ManagerDeps,
    /// Held while answers are saved to qa_bank.json (`qa_file_lock`); the server's "About you" save
    /// takes it too.
    qa_file_lock: Mutex<()>,
}

impl AutoApplyManager {
    /// `AutoApplyManager(...)`: creates `data/screenshots/`, loads `data/autopilot.json`.
    pub fn new(deps: ManagerDeps) -> Result<Arc<Self>> {
        let _ = deps;
        todo!("WP4: AutoApplyManager.__init__")
    }

    pub fn root(&self) -> &Root {
        &self.deps.root
    }

    /// The lock around writes to qa_bank.json.
    pub fn qa_file_lock(&self) -> &Mutex<()> {
        &self.qa_file_lock
    }

    /// `recover()`: settle runs a crashed process left behind (nothing while another process applies).
    pub fn recover(&self) -> i64 {
        todo!("WP4: AutoApplyManager.recover")
    }

    /// `daily_cap()`: the autopilot's `max_per_day`, else the config's (default 50).
    pub fn daily_cap(&self) -> i64 {
        todo!("WP4: AutoApplyManager.daily_cap")
    }

    /// `configure_autopilot(settings)`: save checked settings and start the next round now.
    pub fn configure_autopilot(&self, settings: &Map<String, Value>) -> Reply {
        let _ = settings;
        todo!("WP4: AutoApplyManager.configure_autopilot")
    }

    /// `start_autopilot()`: turn it on (remembered) and run a round now; only ever one loop thread.
    pub fn start_autopilot(self: &Arc<Self>) -> Reply {
        todo!("WP4: AutoApplyManager.start_autopilot")
    }

    /// `resume_autopilot_if_enabled()`: at start, turn the autopilot back on if it was on.
    pub fn resume_autopilot_if_enabled(self: &Arc<Self>) -> bool {
        todo!("WP4: AutoApplyManager.resume_autopilot_if_enabled")
    }

    /// `shutdown()`: the app is closing; stop work, end the worker. The autopilot stays enabled.
    pub fn shutdown(&self) {
        todo!("WP4: AutoApplyManager.shutdown")
    }

    /// `autopilot_state()`: the settings (without bookkeeping) plus enabled, phase, next_cycle_at,
    /// blocked_portals.
    pub fn autopilot_state(&self) -> Map<String, Value> {
        todo!("WP4: AutoApplyManager.autopilot_state")
    }

    /// `get_status()`.
    pub fn get_status(&self) -> Status {
        todo!("WP4: AutoApplyManager.get_status")
    }

    /// `apply_single_async(...)`: apply to one job in a background thread (queued if the browser is
    /// busy and the autopilot is on). Returns at once.
    pub fn apply_single_async(self: &Arc<Self>, request: &ApplyRequest) -> Reply {
        let _ = request;
        todo!("WP4: AutoApplyManager.apply_single_async")
    }

    /// `start_queue(...)`: apply to the best matching jobs one after another, in a background thread.
    pub fn start_queue(self: &Arc<Self>, request: &QueueRequest) -> Reply {
        let _ = request;
        todo!("WP4: AutoApplyManager.start_queue")
    }

    /// `stop_queue(force)`: stop the autopilot, a batch or a single run; `force` ends the worker now.
    pub fn stop_queue(&self, force: bool) -> Reply {
        let _ = force;
        todo!("WP4: AutoApplyManager.stop_queue")
    }

    /// `resume_run(run_id, human_answer, save_to_qa, action, mode_override)`: "resume", "mark_applied"
    /// or "skip" a run that waits for the user.
    pub fn resume_run(
        self: &Arc<Self>,
        run_id: i64,
        human_answer: &str,
        save_to_qa: bool,
        action: &str,
        mode_override: &str,
    ) -> Reply {
        let _ = (run_id, human_answer, save_to_qa, action, mode_override);
        todo!("WP4: AutoApplyManager.resume_run")
    }

    /// `discover_portal_sync(...)`: search a portal now and wait for the result.
    pub fn discover_portal_sync(&self, request: &DiscoverRequest) -> Reply {
        let _ = request;
        todo!("WP4: AutoApplyManager.discover_portal_sync")
    }

    /// `discover_portal_async(...)`: search a portal in a background thread.
    pub fn discover_portal_async(self: &Arc<Self>, request: &DiscoverRequest) -> Reply {
        let _ = request;
        todo!("WP4: AutoApplyManager.discover_portal_async")
    }

    /// `career_pages()`.
    pub fn career_pages(&self) -> Vec<CareerPage> {
        todo!("WP4: AutoApplyManager.career_pages")
    }

    /// `add_career_page(url, apply_all)`: save it and read it now (or in the next round if busy).
    pub fn add_career_page(self: &Arc<Self>, url: &Value, apply_all: bool) -> Reply {
        let _ = (url, apply_all);
        todo!("WP4: AutoApplyManager.add_career_page")
    }

    /// `remove_career_page(url)`.
    pub fn remove_career_page(&self, url: &str) -> Reply {
        let _ = url;
        todo!("WP4: AutoApplyManager.remove_career_page")
    }

    /// `read_career_page_async(url)`.
    pub fn read_career_page_async(self: &Arc<Self>, url: &str) -> Reply {
        let _ = url;
        todo!("WP4: AutoApplyManager.read_career_page_async")
    }

    /// `site_profiles()`: the last check of each site (linkedin, kariyer).
    pub fn site_profiles(&self) -> IndexMap<String, SiteProfile> {
        todo!("WP4: AutoApplyManager.site_profiles")
    }

    /// `profile_task_async(site, approved)`: check a site's profile, or enter the approved changes.
    pub fn profile_task_async(self: &Arc<Self>, site: &str, approved: Option<&[Value]>) -> Reply {
        let _ = (site, approved);
        todo!("WP4: AutoApplyManager.profile_task_async")
    }

    /// `clear_history(include_paused)`: delete finished runs and their screenshot folders.
    pub fn clear_history(&self, include_paused: bool) -> i64 {
        let _ = include_paused;
        todo!("WP4: AutoApplyManager.clear_history")
    }

    /// `_resolve_cv_path(job, cv_override)`: the first existing of override, the job's CV, the routed
    /// CV, the master CV (resolved); `None` if none exists. The server's cv-advice route uses it.
    pub fn resolve_cv_path(&self, job: &Job, cv_override: &str) -> Option<String> {
        let _ = (job, cv_override);
        todo!("WP4: AutoApplyManager._resolve_cv_path")
    }
}
