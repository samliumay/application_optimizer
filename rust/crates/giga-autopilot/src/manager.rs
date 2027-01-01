//! `AutoApplyManager`: runs and coordinates every browser task (`core/auto_applier.py`).
//!
//! Public methods mirror the Python ones the server and the CLI call; their answers are JSON objects
//! ([`Reply`]) with exactly the Python keys, because the routes send them as they are and pick the
//! HTTP status from `ok` and the error text (`app._conflict_or_bad`).
//!
//! Threads and locks (docs/rust-port/processes.md, "Threads and locks"):
//! * `state` is Python's `_state_lock` around everything the status page reads;
//! * `browser_lock` is held around every worker run;
//! * `claim`/`release` reserve the browser for one task, also against other processes through
//!   flock(2) on `data/automation.lock` ([`crate::lockfile`]);
//! * `stop` is Stop; long waits (cool-downs) wait on it so Stop ends them at once; `wake` cuts the
//!   autopilot's wait between rounds short.
//!
//! Safety rules the code keeps:
//! * an unattended run never waits for the user: a login wall, robot test or question means "skip";
//! * a run that may have pressed Submit is never retried (that could apply twice), and a queued run
//!   whose job another run settled meanwhile is cancelled;
//! * nothing starts after Stop: the check right before the worker starts, and (for the real engines)
//!   `ProcessSlot::started`, which ends a process that was starting while Stop was pressed;
//! * a used-up usage limit pauses everything until the reset, and the same job is tried again then.

use std::collections::HashSet;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Map, Value, json};

use giga_core::automation_config::AutomationConfig;
use giga_core::autopilot_settings::{AutopilotSettings, clean_autopilot_settings, load_autopilot_settings};
use giga_core::config::{Profile, QaBank};
use giga_core::db::JobDb;
use giga_core::jsonfile::{atomic_write_json, read_json_object};
use giga_core::models::{Job, JobTest, JobUpdate, NATO_ATS, NewJob, QueueFilter, Run, RunUpdate, Score};
use giga_core::paths::Root;
use giga_core::pyjson::{py_int, py_str, str_or_empty, truthy};
use giga_core::state::{CareerPage, ProfileChange, SiteProfile};
use giga_core::sync::{Event, lock_or_recover};
use giga_core::text::{casefold, py_strip, tail_chars, take_chars};
use giga_core::time::{local_clock, local_from_unix, now_iso, unix_now};
use giga_core::{Error, Result};
use giga_engine::agy::GuardCommand;
use giga_engine::browser::{PlaywrightTarget, WorkerResult, make_runners};
use giga_engine::host::Host;
use giga_engine::process::ProcessSlot;
use giga_engine::status::Preflight;
use giga_engine::{AiEngine, Toolbox};
use giga_jobs::career_pages::{CAREER_PAGE, CAREER_PAGE_EVERY};
use giga_jobs::discovery::default_discover_url;
use giga_jobs::playbooks::{
    APPLY_RESULT_END, APPLY_RESULT_START, ApplyPrompt, DISCOVER_RESULT_END, DISCOVER_RESULT_START, VALID_APPLY_MODES,
    VALID_APPLY_STATUSES, WAITING_CAPTCHA_SHOT,
};
use giga_jobs::profile_sync::{MAX_TEXT, PROFILE_RESULT_END, PROFILE_RESULT_START, SITES, Site};
use giga_jobs::setup::WANTED_MIN_SCORE;

use crate::captcha_watch::CaptchaWatch;
use crate::gates::{GateTracker, SKIP_REASONS, single_session_home, site_key_for, skip_reason};
use crate::jobs::{JobsLib, PageStore, RealJobs, real_page_store};
use crate::lockfile::AutomationLock;
use crate::outcome::ApplyOutcome;
/// Job searches (the public harvest and the signed-in browser searches) run at most this often, in
/// seconds: rounds may be as short as 10 minutes, but searching that often would only cost browser sessions
/// and LinkedIn's patience. The rounds in between apply to what is already found.
pub const JOB_SEARCH_EVERY: f64 = 3600.0;
pub use crate::searches::{INDEED_SEARCHES_PER_ROUND, KARIYER_SEARCHES_PER_ROUND, OTHER_SITE_SEARCHES_PER_ROUND};
use crate::worker::{EngineWorker, Worker, WorkerCall};
use crate::worker_output::{clean_worker_files, collect_screenshots, matching, parse_tagged_json};

/// A manager's answer to "do this": `{"ok": bool, ...}` with Python's keys.
pub type Reply = Map<String, Value>;

pub const NATO_PREPARED_PER_ROUND: usize = 3;
/// NATO vacancies are never filled in by the AI: the user applies on the NATO site.
pub const NATO_REFUSAL: &str =
    "NATO applications are not filled in by the AI. Apply on the NATO site yourself (see Apply yourself).";

/// Seconds added to an application's time limit when it may wait for an emailed code (3 checks of 20 s).
pub const EMAIL_CODE_EXTRA_SECS: u64 = 60;

/// Why an "applied" answer without a confirmation text was not believed.
pub const UNCONFIRMED_SEND: &str = "The AI said it sent the application but gave no confirmation text. Check the site or your email, then mark it applied or apply again.";

/// `BUSY_ERROR` (the server answers 409 when an error contains "already running", "lock" or "held by").
pub const BUSY_ERROR: &str = "Another browser automation task is already running.";
pub const CLOSE_BROWSER_HINT: &str = "Close that Brave window (or reopen via 'Login Browser' for live CDP attach)";
/// `WorkerStopped`'s message: Stop was pressed before the browser worker started.
pub const STOPPED_BEFORE_START: &str = "Stopped before the browser worker started.";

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

/// The fields behind Python's `_state_lock`.
struct ManagerState {
    running: bool,
    discover_running: bool,
    mode: String,
    engine: String,
    current_job: Option<CurrentJob>,
    current_run_id: Option<i64>,
    processed_in_batch: i64,
    max_in_batch: i64,
    last_event: String,
    last_discover_result: Option<Map<String, Value>>,
    autopilot: AutopilotSettings,
    autopilot_on: bool,
    autopilot_thread: Option<JoinHandle<()>>,
    autopilot_phase: String,
    next_cycle_at: f64,
    blocked_portals: IndexMap<String, String>,
    limit_until: f64,
    profile_task: String,
    reading_page: String,
    /// The held `data/automation.lock` while a task has claimed the browser.
    lock: Option<AutomationLock>,
}

/// What `_claim(**attrs)` sets besides the running flag.
#[derive(Clone, Copy, Default)]
struct Claim<'a> {
    discover: bool,
    mode: Option<&'a str>,
    engine: Option<&'a str>,
    processed_in_batch: Option<i64>,
    max_in_batch: Option<i64>,
    profile_task: Option<&'a str>,
}

/// Why `_run_claude_browser` did not give an answer.
enum RunError {
    /// `WorkerStopped`: Stop was pressed before the worker started, so it was not started at all.
    Stopped(String),
    /// The worker could not start (`RuntimeError`, any other exception).
    Failed(String),
}

impl RunError {
    fn message(&self) -> &str {
        match self {
            Self::Stopped(m) | Self::Failed(m) => m,
        }
    }
}

/// Frees the browser when a claimed task ends, also when it panics (Python's `finally: _release()`).
struct Release<'a>(&'a AutoApplyManager);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// The manager. Create it with [`AutoApplyManager::new`] and share it as `Arc<AutoApplyManager>`;
/// methods that start a background thread take `self: &Arc<Self>`.
pub struct AutoApplyManager {
    deps: ManagerDeps,
    /// Held while answers are saved to qa_bank.json (`qa_file_lock`); the server's "About you" save
    /// takes it too.
    qa_file_lock: Mutex<()>,
    state: Mutex<ManagerState>,
    browser_lock: Mutex<()>,
    stop: Arc<Event>,
    wake: Event,
    /// The real engines' running process (`None` with a worker from [`ManagerDeps::worker`], which
    /// has no process of the manager's to end).
    process: Option<Arc<ProcessSlot>>,
    worker: Arc<dyn Worker>,
    jobs: Arc<dyn JobsLib>,
    pages: Box<dyn PageStore>,
    /// `Path(root_dir).resolve()`.
    root: Root,
    screenshots_root: PathBuf,
    autopilot_path: PathBuf,
    profiles_path: PathBuf,
    lock_path: PathBuf,
}

/// `_append_note(existing, line)`.
/// The queue filter of an Auto-Apply round, from the autopilot settings: `skip` drops a job, `wanted`
/// lowers the score it needs. The preview uses it too, so it shows what a round would pick.
fn round_filter<'a>(
    settings: &AutopilotSettings,
    skip: JobTest<'a>,
    wanted: JobTest<'a>,
    limit: usize,
) -> QueueFilter<'a> {
    // The user added career pages one by one, so the list of sources does not hide them.
    let sources = (!settings.sources.is_empty()).then(|| {
        let mut s = settings.sources.clone();
        s.push(CAREER_PAGE.to_string());
        s
    });
    QueueFilter {
        sources,
        min_score: settings.min_score,
        kariyer_min_score: Some(settings.kariyer_min_score),
        only_shortlisted: settings.only_shortlisted,
        limit,
        max_per_company: settings.max_per_company,
        region: settings.region.clone(),
        easy_apply_first: settings.easy_apply_first,
        skip: Some(skip),
        wanted: Some(wanted),
        wanted_min_score: WANTED_MIN_SCORE,
        ..QueueFilter::default()
    }
}

fn append_note(existing: &str, line: &str) -> String {
    let clean = py_strip(existing);
    if clean.is_empty() {
        line.to_string()
    } else if clean.contains(line) {
        clean.to_string()
    } else {
        format!("{clean}\n{line}")
    }
}

/// `_discover_failure(status, error)`.
fn discover_failure(status: &str, error: &str) -> Reply {
    reply(json!({"ok": false, "status": status, "inserted": 0, "updated": 0, "jobs": [], "error": error}))
}

/// A JSON object literal as a [`Reply`].
fn reply(value: Value) -> Reply {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// `{"ok": False, "error": message}`.
fn refuse(message: impl Into<String>) -> Reply {
    reply(json!({"ok": false, "error": message.into()}))
}

/// `_seconds_to_tomorrow()`: until 00:01 tomorrow, local time, at least a minute.
fn seconds_to_tomorrow() -> f64 {
    let now = jiff::ZonedDateTime::now();
    let tomorrow =
        now.date().tomorrow().ok().and_then(|d| d.at(0, 1, 0, 0).to_zoned_datetime(now.time_zone().clone()).ok());
    match tomorrow {
        Some(t) => ((t.timestamp().as_microsecond() - now.timestamp().as_microsecond()) as f64 / 1e6).max(60.0),
        None => 60.0,
    }
}

/// `(engine or "playwright_mcp").strip().lower()`.
fn norm_engine(engine: &str) -> String {
    let engine = if engine.is_empty() { "playwright_mcp" } else { engine };
    py_strip(engine).to_lowercase()
}

/// `mode if mode in VALID_APPLY_MODES else "draft_and_pause"`.
fn norm_mode(mode: &str) -> String {
    if VALID_APPLY_MODES.contains(&mode) { mode.to_string() } else { "draft_and_pause".to_string() }
}

/// Python 3.12's `Path.stem` and `Path.suffix` of a file name.
fn stem_and_suffix(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// A file's modification time in nanoseconds (`st_mtime_ns`).
fn mtime_ns(path: &Path) -> Option<i128> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => Some(d.as_nanos() as i128),
        Err(e) => Some(-(e.duration().as_nanos() as i128)),
    }
}

/// `_new_file_check(folder)`: "was this screenshot written after now?". A resumed run still has the
/// screenshots of its first attempt; only new ones say anything about this one.
struct NewFiles {
    earlier: std::collections::HashMap<PathBuf, i128>,
}

impl NewFiles {
    fn new(folder: &Path) -> Self {
        Self { earlier: matching(folder, "*.png").into_iter().filter_map(|p| mtime_ns(&p).map(|m| (p, m))).collect() }
    }

    /// `shot.is_file() and earlier.get(shot) != shot.stat().st_mtime_ns`.
    fn is_new(&self, shot: &Path) -> bool {
        shot.is_file() && self.earlier.get(shot).copied() != mtime_ns(shot)
    }
}

/// Whether a changed id from the page (`a.get("id")`) is the change's id, by Python's `==` on dict keys
/// (`1 == 1.0 == True`).
fn same_id(value: Option<&Value>, id: i64) -> bool {
    match value {
        Some(Value::Number(n)) => n.as_i64() == Some(id) || n.as_f64() == Some(id as f64),
        Some(Value::Bool(b)) => i64::from(*b) == id,
        _ => false,
    }
}

impl AutoApplyManager {
    /// `AutoApplyManager(...)`: creates `data/screenshots/`, loads `data/autopilot.json`.
    pub fn new(deps: ManagerDeps) -> Result<Arc<Self>> {
        Self::with_jobs(deps, Arc::new(RealJobs), None)
    }

    /// [`AutoApplyManager::new`] with other job helpers and another career-page store (tests use
    /// simple stand-ins). `pages: None` is the real store on `data/career_pages.json`.
    pub fn with_jobs(
        deps: ManagerDeps,
        jobs: Arc<dyn JobsLib>,
        pages: Option<Box<dyn PageStore>>,
    ) -> Result<Arc<Self>> {
        let dir = fs::canonicalize(deps.root.dir()).unwrap_or_else(|_| deps.root.dir().to_path_buf());
        let root = Root::new(dir);
        let screenshots_root = root.screenshots_dir();
        fs::create_dir_all(&screenshots_root)?;
        let autopilot_path = root.autopilot_path();
        let stop = Arc::new(Event::new());

        let (worker, process): (Arc<dyn Worker>, Option<Arc<ProcessSlot>>) = match &deps.worker {
            Some(worker) => (worker.clone(), None),
            None => {
                let slot = Arc::new(ProcessSlot::new(stop.clone()));
                let target = playwright_target(deps.host.clone(), root.browser_profile_dir());
                let runners = make_runners(&root, &deps.tools, slot.clone(), target, deps.guard.clone());
                (Arc::new(EngineWorker { runners, host: deps.host.clone() }), Some(slot))
            }
        };
        let pages = pages.unwrap_or_else(|| real_page_store(&root.career_pages_path()));
        let defaults = giga_core::automation_config::default_automation_cfg();
        let state = ManagerState {
            running: false,
            discover_running: false,
            mode: str_or_empty(defaults.get("default_mode")),
            engine: str_or_empty(defaults.get("default_engine")),
            current_job: None,
            current_run_id: None,
            processed_in_batch: 0,
            max_in_batch: 0,
            last_event: "Idle".into(),
            last_discover_result: None,
            autopilot: load_autopilot_settings(&autopilot_path),
            autopilot_on: false,
            autopilot_thread: None,
            autopilot_phase: "off".into(),
            next_cycle_at: 0.0,
            blocked_portals: IndexMap::new(),
            limit_until: 0.0,
            profile_task: String::new(),
            reading_page: String::new(),
            lock: None,
        };
        Ok(Arc::new(Self {
            qa_file_lock: Mutex::new(()),
            state: Mutex::new(state),
            browser_lock: Mutex::new(()),
            stop,
            wake: Event::new(),
            process,
            worker,
            jobs,
            pages,
            profiles_path: root.site_profiles_path(),
            lock_path: root.automation_lock_path(),
            screenshots_root,
            autopilot_path,
            root,
            deps,
        }))
    }

    pub fn root(&self) -> &Root {
        &self.deps.root
    }

    /// The lock around writes to qa_bank.json.
    pub fn qa_file_lock(&self) -> &Mutex<()> {
        &self.qa_file_lock
    }

    /// `data/screenshots/` (resolved): one `run_<id>/` folder per run, plus `discover/` and `profile/`.
    pub fn screenshots_root(&self) -> &Path {
        &self.screenshots_root
    }

    /// True while the autopilot thread exists (`_autopilot_thread is not None`).
    #[cfg(test)]
    pub fn autopilot_thread_alive(&self) -> bool {
        self.st().autopilot_thread.is_some()
    }

    fn st(&self) -> MutexGuard<'_, ManagerState> {
        lock_or_recover(&self.state)
    }

    // ------------------------------------------------------------------
    // Exclusive use of the browser, across threads and processes
    // ------------------------------------------------------------------

    /// `_claim(discover, **attrs)`: reserve the browser. Returns an error message if something else
    /// is using it.
    fn claim(&self, claim: Claim<'_>) -> Option<String> {
        let mut st = self.st();
        if st.running || st.discover_running {
            return Some(BUSY_ERROR.to_string());
        }
        match AutomationLock::try_acquire(&self.lock_path) {
            Ok(Some(lock)) => st.lock = Some(lock),
            Ok(None) => return Some(format!("{} in another window or terminal.", &BUSY_ERROR[..BUSY_ERROR.len() - 1])),
            // Python lets this OSError escape; here it refuses the task with the reason.
            Err(e) => return Some(format!("Could not open {}: {e}", self.lock_path.display())),
        }
        st.running = !claim.discover;
        st.discover_running = claim.discover;
        if !st.autopilot_on {
            self.stop.clear();
        }
        if let Some(mode) = claim.mode {
            st.mode = mode.to_string();
        }
        if let Some(engine) = claim.engine {
            st.engine = engine.to_string();
        }
        if let Some(n) = claim.processed_in_batch {
            st.processed_in_batch = n;
        }
        if let Some(n) = claim.max_in_batch {
            st.max_in_batch = n;
        }
        if let Some(task) = claim.profile_task {
            st.profile_task = task.to_string();
        }
        None
    }

    /// `_release()`: free the browser after `claim`.
    fn release(&self) {
        let mut st = self.st();
        st.running = false;
        st.discover_running = false;
        st.current_job = None;
        st.current_run_id = None;
        st.lock = None;
    }

    /// Run `work` on a named thread that holds the claim and releases it at the end (also on a panic).
    /// If the thread cannot start, the claim is released here and the error returned.
    fn spawn_claimed(
        self: &Arc<Self>,
        name: String,
        work: impl FnOnce(&AutoApplyManager) + Send + 'static,
    ) -> Result<()> {
        let me = self.clone();
        let started = std::thread::Builder::new().name(name).spawn(move || {
            let _release = Release(&me);
            work(&me);
        });
        match started {
            Ok(_) => Ok(()),
            Err(e) => {
                self.release();
                Err(e.into())
            }
        }
    }

    /// `recover()`: settle runs a crashed process left behind (nothing while another process applies).
    pub fn recover(&self) -> i64 {
        if self.claim(Claim::default()).is_some() {
            return 0;
        }
        let _release = Release(self);
        self.deps.db.recover_interrupted_runs().unwrap_or_else(|e| {
            tracing::warn!("recover_interrupted_runs: {e}");
            0
        })
    }

    // ------------------------------------------------------------------
    // Autopilot settings
    // ------------------------------------------------------------------

    /// The saved autopilot settings now (`self._autopilot`).
    fn settings(&self) -> AutopilotSettings {
        self.st().autopilot.clone()
    }

    /// `_save_autopilot(**changes)`: change some settings (or bookkeeping keys) and save them.
    fn save_autopilot(&self, changes: &Map<String, Value>) {
        let mut st = self.st();
        st.autopilot.apply(changes);
        if let Err(e) = atomic_write_json(&self.autopilot_path, &st.autopilot.to_map()) {
            tracing::warn!("could not save {}: {e}", self.autopilot_path.display());
        }
    }

    fn save_autopilot_one(&self, key: &str, value: Value) {
        let mut changes = Map::new();
        changes.insert(key.to_string(), value);
        self.save_autopilot(&changes);
    }

    /// `daily_cap()`: the autopilot's `max_per_day`, else the config's (default 50).
    pub fn daily_cap(&self) -> i64 {
        let own = self.settings().max_per_day;
        if own != 0 { own } else { self.automation_cfg().int_or("max_per_day", 50) }
    }

    fn applied_today(&self) -> Result<i64> {
        self.deps.db.count_automated_applied_today()
    }

    /// The next `limit` jobs an Auto-Apply round would pick under the saved settings, every job scored
    /// again with today's scorer first. Reads only: no score is saved and nothing is sent. A site that
    /// asks for a login or a CAPTCHA during a round is not known here, so a round may skip some.
    /// Score every waiting job again with today's scorer and profile, and save what changed. Jobs keep
    /// the score they got when found, so without this a change to the scorer or the profile (a new
    /// city rule, a seniority cap) would reach only jobs found after it.
    fn rescore_queue(&self) -> Result<()> {
        let profile = (self.deps.profile)();
        let fresh: Vec<(i64, Score)> =
            self.deps.db.queued_jobs()?.iter().map(|j| (j.id, self.jobs.score(j, &profile))).collect();
        self.deps.db.save_scores(&fresh)?;
        Ok(())
    }

    pub fn preview_queue(&self, limit: usize) -> Result<Vec<Job>> {
        let settings = self.settings();
        let profile = (self.deps.profile)();
        let skip = |j: &Job| self.resolve_cv_path(j, "").is_none() || self.jobs.unwanted(j, &profile);
        let wanted = |j: &Job| self.jobs.wanted(j, &profile);
        let rescore = |j: &Job| self.jobs.score(j, &profile);
        let filter = QueueFilter { rescore: Some(&rescore), ..round_filter(&settings, &skip, &wanted, limit) };
        self.deps.db.get_queue_candidates(&filter)
    }

    // ------------------------------------------------------------------
    // Autopilot loop
    // ------------------------------------------------------------------

    /// `configure_autopilot(settings)`: save checked settings and start the next round now.
    pub fn configure_autopilot(&self, settings: &Map<String, Value>) -> Reply {
        let mut clean = match clean_autopilot_settings(settings) {
            Ok(clean) => clean,
            Err(e) => return refuse(e.to_string()),
        };
        let current = self.settings().to_map();
        if ["region", "easy_apply_first"].iter().any(|k| clean.get(*k).is_some_and(|v| Some(v) != current.get(*k))) {
            clean.insert("last_harvest_at".into(), json!(0.0)); // the new focus needs a fresh search right away
        }
        self.save_autopilot(&clean);
        self.st().next_cycle_at = 0.0;
        self.wake.set();
        reply(json!({"ok": true, "autopilot": self.autopilot_state()}))
    }

    /// `start_autopilot()`: turn it on (remembered) and run a round now; only ever one loop thread.
    pub fn start_autopilot(self: &Arc<Self>) -> Reply {
        self.save_autopilot_one("enabled", json!(true));
        {
            let mut st = self.st();
            st.autopilot_on = true;
            st.next_cycle_at = 0.0;
            self.stop.clear();
            if st.autopilot_thread.is_none() {
                st.autopilot_phase = "starting".into();
                let me = self.clone();
                match std::thread::Builder::new().name("autopilot".into()).spawn(move || me.autopilot_loop()) {
                    Ok(handle) => st.autopilot_thread = Some(handle),
                    Err(e) => {
                        st.autopilot_on = false;
                        st.autopilot_phase = "off".into();
                        return refuse(format!("Could not start the autopilot: {e}"));
                    }
                }
            }
        }
        self.wake.set();
        reply(json!({"ok": true, "autopilot": self.autopilot_state()}))
    }

    /// `resume_autopilot_if_enabled()`: at start, turn the autopilot back on if it was on.
    pub fn resume_autopilot_if_enabled(self: &Arc<Self>) -> bool {
        if self.settings().enabled {
            self.start_autopilot();
            return true;
        }
        false
    }

    /// `shutdown()`: the app is closing; stop work, end the worker. The autopilot stays enabled.
    pub fn shutdown(&self) {
        self.st().autopilot_on = false;
        self.stop.set();
        self.wake.set();
        self.terminate_active_proc();
    }

    /// `autopilot_state()`: the settings (without bookkeeping) plus enabled, phase, next_cycle_at,
    /// blocked_portals.
    pub fn autopilot_state(&self) -> Map<String, Value> {
        let st = self.st();
        let mut state = st.autopilot.public_view();
        state.insert("enabled".into(), json!(st.autopilot_on));
        state.insert("phase".into(), json!(st.autopilot_phase));
        state.insert("next_cycle_at".into(), json!(st.next_cycle_at));
        state.insert("blocked_portals".into(), json!(st.blocked_portals));
        state
    }

    fn set_phase(&self, phase: &str) {
        self.st().autopilot_phase = phase.to_string();
    }

    fn autopilot_on(&self) -> bool {
        self.st().autopilot_on
    }

    /// `_autopilot_loop()`: a round, then a wait (cut short by `wake`), until it is turned off.
    fn autopilot_loop(self: Arc<Self>) {
        loop {
            {
                let mut st = self.st();
                if !st.autopilot_on {
                    st.autopilot_thread = None;
                    st.autopilot_phase = "off".into();
                    st.next_cycle_at = 0.0;
                    break;
                }
            }
            self.wake.clear();
            // Keep the unattended loop alive; the reason is shown on the dashboard.
            let round = catch_unwind(AssertUnwindSafe(|| self.autopilot_cycle()));
            let error = match round {
                Ok(Ok(wait)) => Err(wait),
                Ok(Err(e)) => Ok(e.to_string()),
                Err(_) => Ok("internal error".to_string()),
            };
            let wait = match error {
                Err(wait) => wait,
                Ok(message) => {
                    self.set_event(&format!("Autopilot hit an error and will retry in 5 minutes: {message}"));
                    self.st().next_cycle_at = unix_now() + 300.0;
                    300.0
                }
            };
            if self.autopilot_on() {
                self.set_phase("waiting");
                self.wake.wait_secs(wait.max(1.0));
            }
        }
        self.recover(); // hand anything still queued back to the user
    }

    /// `_browser_problem()`: why the worker cannot start right now, or "".
    fn browser_problem(&self) -> String {
        let status = self.deps.host.engine_status(&self.automation_cfg(), true);
        if status.path.is_empty() {
            let command = if status.name == AiEngine::Antigravity.as_str() { "agy" } else { "claude" };
            return format!("The {command} command was not found.");
        }
        if status.signed_in == Some(false) {
            return "Antigravity is not signed in. Run `agy` in a terminal once and sign in.".into();
        }
        if self.deps.host.which("npx").is_none() {
            return "The npx command was not found (it runs the browser driver).".into();
        }
        if !self.profile_lock().is_empty() {
            return "The automation browser is open in another window. Close it to continue.".into();
        }
        String::new()
    }

    /// `_profile_lock()`: why the app's own browser profile is in use by another window, or "". The
    /// login browser opened with "Login Browser" does not count: the worker attaches to it over CDP.
    fn profile_lock(&self) -> String {
        if self.deps.host.cdp_endpoint().is_some() {
            return String::new();
        }
        let (locked, reason) = self.deps.host.profile_lock(&self.root.browser_profile_dir());
        if locked { reason } else { String::new() }
    }

    /// `_autopilot_cycle()`: one round. Returns how many seconds to wait before the next one.
    fn autopilot_cycle(&self) -> Result<f64> {
        let claim = Claim {
            mode: Some("auto_submit"),
            engine: Some("playwright_mcp"),
            processed_in_batch: Some(0),
            max_in_batch: Some(0),
            ..Claim::default()
        };
        if self.claim(claim).is_some() {
            return Ok(5.0);
        }
        let _release = Release(self);
        // Stop may have landed after the loop checked that the autopilot is on: the claim then
        // cleared it (the autopilot was off), so check again before anything starts.
        if !self.autopilot_on() {
            return Ok(0.0);
        }

        let mut problem = self.deps.setup_check.as_ref().map(|check| check()).unwrap_or_default();
        if problem.is_empty() {
            problem = self.browser_problem();
        }
        if !problem.is_empty() {
            self.set_event(&format!("{problem} Checking again in a minute."));
            return Ok(60.0);
        }

        let mut tracker = GateTracker::new();
        self.drain_queued(&mut tracker)?;
        if !tracker.limit.is_empty() && self.autopilot_on() {
            let mut st = self.st();
            let wait = (st.limit_until - unix_now()).max(60.0);
            st.next_cycle_at = unix_now() + wait;
            return Ok(wait);
        }
        let remaining = self.st().next_cycle_at - unix_now();
        if remaining > 0.0 || !self.autopilot_on() {
            return Ok(remaining);
        }

        let interval = self.settings().interval_minutes as f64 * 60.0;
        self.st().blocked_portals = IndexMap::new();
        self.read_due_pages(&mut tracker)?;
        self.refresh_jobs(JOB_SEARCH_EVERY, &mut tracker)?;
        self.rescore_queue()?;
        self.prepare_nato(&mut tracker)?;
        let (applied, already, skipped) = self.apply_until_done(&mut tracker)?;

        let mut wait = interval;
        let message;
        if self.applied_today()? >= self.daily_cap() {
            wait = seconds_to_tomorrow().max(60.0);
            message = "Daily limit reached. Continues tomorrow.".to_string();
        } else if !tracker.limit.is_empty() {
            wait = (self.st().limit_until - unix_now()).max(60.0);
            message = tracker.limit.clone();
        } else if tracker.broken() {
            wait = interval.min(1800.0);
            message = format!("Paused after {} failures in a row: {}", tracker.failures, tracker.last_error);
        } else {
            message = format!("Round finished: {applied} sent, {already} already applied, {skipped} skipped.");
            if self.settings().last_harvest_at == 0.0 {
                wait = 1.0; // the focus changed during this round, so search again now
            } else if tracker.blocked.values().any(|v| v == "no_progress") {
                wait = interval.min(1800.0); // that portal still has jobs left to try
            }
        }
        if self.autopilot_on() {
            self.st().next_cycle_at = unix_now() + wait;
            self.set_event(&message);
            if applied > 0 || already > 0 || skipped > 0 || tracker.broken() {
                self.deps.host.notify("Autopilot", &message);
            }
        }
        Ok(wait)
    }

    /// `_read_due_pages(tracker)`: read the saved career pages not read in the last day.
    fn read_due_pages(&self, tracker: &mut GateTracker) -> Result<()> {
        for page in self.career_pages() {
            if self.stop.is_set() || !tracker.limit.is_empty() {
                return Ok(());
            }
            if unix_now() - page.read_at_secs() >= CAREER_PAGE_EVERY {
                self.set_phase("harvesting");
                let res = self.read_career_page(&page.url);
                if res.get("limit").is_some_and(truthy) {
                    tracker.record(CAREER_PAGE, &ApplyOutcome::from_map(&res));
                }
            }
        }
        Ok(())
    }

    /// `_refresh_jobs(interval, tracker)`: once per interval, the public job search, then the searches
    /// that need the signed-in browser.
    fn refresh_jobs(&self, interval: f64, tracker: &mut GateTracker) -> Result<()> {
        if !tracker.limit.is_empty() || unix_now() - self.settings().last_harvest_at < interval {
            return Ok(());
        }
        self.set_phase("harvesting");
        if let Some(harvester) = &self.deps.harvester {
            self.set_event("Looking for new jobs.");
            match harvester() {
                Ok(found) => {
                    let inserted = found.get("inserted").map(py_str).unwrap_or_else(|| "0".into());
                    self.set_event(&format!("Found {inserted} new jobs."));
                }
                Err(e) => self.set_event(&format!("Job search failed, continuing with saved jobs: {e}")),
            }
        }
        self.save_autopilot_one("last_harvest_at", json!(unix_now()));

        let sources = self.settings().sources;
        let queries = self.deps.discover_queries.as_ref().map(|q| q()).unwrap_or_default();
        if !self.settings().discover {
            return Ok(());
        }
        let portal_of = |q: &Map<String, Value>| str_or_empty(q.get("portal"));
        let start = self.settings().discover_index;
        let plan = crate::searches::plan_searches(&queries, &sources, start);
        self.save_autopilot_one("discover_index", json!(start + plan.advance));
        let planned = plan.searches;
        for query in planned {
            if self.stop.is_set() || !tracker.limit.is_empty() {
                return Ok(());
            }
            let portal = portal_of(query);
            if tracker.blocked.contains_key(&portal) {
                continue;
            }
            let request = DiscoverRequest {
                portal: portal.clone(),
                query_url: str_or_empty(query.get("url")),
                query_name: str_or_empty(query.get("name")),
                max_jobs: 15,
                engine: "playwright_mcp".into(),
            };
            let res = self.discover(&request, false)?;
            let status = str_or_empty(res.get("status"));
            if res.get("limit").is_some_and(truthy) || status == "paused_login" || status == "paused_captcha" {
                tracker.record(&portal, &ApplyOutcome::from_map(&res));
            }
        }
        Ok(())
    }

    /// `_prepare_nato(tracker)`: write the texts for NATO vacancies. NATO applications are always sent
    /// by the user.
    fn prepare_nato(&self, tracker: &mut GateTracker) -> Result<()> {
        let Some(preparer) = &self.deps.nato_preparer else {
            return Ok(());
        };
        if !self.settings().prepare_nato {
            return Ok(());
        }
        let todo: Vec<_> = self
            .deps
            .db
            .list_human_jobs()?
            .into_iter()
            .filter(|j| j.job.human_reason == "nato" && j.job.prepared.is_empty())
            .collect();
        for human in todo.iter().take(NATO_PREPARED_PER_ROUND) {
            if self.stop.is_set() || !tracker.limit.is_empty() {
                return Ok(());
            }
            let job = &human.job;
            self.set_phase("preparing");
            self.set_event(&format!("Preparing NATO application: {}", job.title));
            let done = preparer(job).and_then(|text| {
                self.deps.db.update_job(job.id, &JobUpdate { prepared: Some(text), ..JobUpdate::default() })
            });
            if let Err(e) = done {
                let limit = self.note_limit(&e.to_string());
                if !limit.is_empty() {
                    tracker.record("", &ApplyOutcome::limit_only(&limit));
                    return Ok(());
                }
                self.set_event(&format!("Could not prepare the NATO application, trying again next round: {e}"));
                return Ok(());
            }
        }
        Ok(())
    }

    /// `_apply_until_done(tracker)`: apply to the best job left, one at a time, with a random pause
    /// between jobs. Returns how many were (sent, already applied, skipped).
    fn apply_until_done(&self, tracker: &mut GateTracker) -> Result<(i64, i64, i64)> {
        self.set_phase("applying");
        let cfg = self.automation_cfg();
        let cd_min = cfg.float_or("cooldown_min", 35.0).max(5.0);
        let cd_max = cfg.float_or("cooldown_max", 65.0).max(cd_min);
        let (mut applied, mut already, mut skipped) = (0, 0, 0);
        let mut attempted: HashSet<i64> = HashSet::new();
        while !self.stop.is_set() {
            self.drain_queued(tracker)?;
            let cap = self.daily_cap();
            let sent_today = self.applied_today()?;
            {
                let mut st = self.st();
                st.processed_in_batch = sent_today;
                st.max_in_batch = cap;
                st.blocked_portals = tracker.blocked.clone();
            }
            if sent_today >= cap || tracker.broken() || self.stop.is_set() {
                break;
            }
            let settings = self.settings();
            let profile = (self.deps.profile)();
            let picked = {
                let blocked = &tracker.blocked;
                let skip = |j: &Job| {
                    attempted.contains(&j.id)
                        || blocked.contains_key(&self.site_key(j))
                        || self.resolve_cv_path(j, "").is_none()
                        || self.jobs.unwanted(j, &profile)
                };
                let wanted = |j: &Job| self.jobs.wanted(j, &profile);
                self.deps.db.get_queue_candidates(&round_filter(&settings, &skip, &wanted, 1))?
            };
            let Some(job) = picked.into_iter().next() else {
                break;
            };
            attempted.insert(job.id);
            let res = self.apply_new(&job, "auto_submit", "playwright_mcp", "")?;
            tracker.record(&self.site_key(&job), &res);
            match res.status.as_str() {
                "applied" => applied += 1,
                "already_applied" => already += 1,
                "skipped" => skipped += 1,
                _ => {}
            }
            if tracker.broken() || self.stop.is_set() {
                continue;
            }
            self.stop.wait_secs((self.deps.uniform)(cd_min, cd_max));
        }
        Ok((applied, already, skipped))
    }

    /// `_note_limit(text)`: if the text says the engine's usage limit is used up, remember when it
    /// resets and return a message for the user (else "").
    fn note_limit(&self, text: &str) -> String {
        let cfg = self.automation_cfg();
        let engine = self.deps.host.choose_engine(&cfg);
        // Only Antigravity's limit parser reads the model (Claude's ignores it).
        let model = match engine {
            AiEngine::Antigravity => giga_engine::choice::agy_model(&cfg, &cfg.model(), false),
            AiEngine::Claude => String::new(),
        };
        let Some(reset) = self.deps.host.limit_reset(text, engine, &model) else {
            return String::new();
        };
        let on = {
            let mut st = self.st();
            st.limit_until = reset;
            st.autopilot_on
        };
        let when = local_from_unix(reset);
        let today = jiff::ZonedDateTime::now().date();
        let day = if when.date() == today { String::new() } else { format!("{} ", when.strftime("%d %b")) };
        let at = format!("{day}{}", when.strftime("%H:%M"));
        let then = if on {
            format!("Continues at {at} with the same job.")
        } else {
            format!("It resets at {at}. Start again after that.")
        };
        let message = format!("The {} limit is used up. {then}", engine.short_label());
        self.set_event(&message);
        message
    }

    /// `_drain_queued(tracker)`: run what the user started or answered while the browser was busy.
    fn drain_queued(&self, tracker: &mut GateTracker) -> Result<()> {
        while !self.stop.is_set() && tracker.limit.is_empty() {
            let Some(run) = self.deps.db.next_queued_run()? else {
                return Ok(());
            };
            if run.mode == "auto_submit" && self.applied_today()? >= self.daily_cap() {
                return Ok(());
            }
            if self.deps.db.handled_by_another_run(&run)? {
                // The user asked for this job while another run of it was going; that run settled it.
                self.safe_update_run(
                    run.id,
                    RunUpdate {
                        status: Some("cancelled".into()),
                        mark_finished: true,
                        error_message: Some(
                            "Not started: another run of this job finished while this one was waiting.".into(),
                        ),
                        ..RunUpdate::default()
                    },
                    "failed",
                )?;
                continue;
            }
            let job = self.deps.db.get_job(run.job_id)?;
            let cv_path = job.as_ref().and_then(|j| self.resolve_cv_path(j, &run.cv_used));
            let (Some(job), Some(cv_path)) = (job, cv_path) else {
                self.safe_update_run(
                    run.id,
                    RunUpdate {
                        status: Some("failed".into()),
                        error_message: Some("The job or its CV no longer exists.".into()),
                        mark_finished: true,
                        ..RunUpdate::default()
                    },
                    "failed",
                )?;
                continue;
            };
            let human_answer = (!run.human_answer.is_empty()).then_some(run.human_answer.as_str());
            let res = self.execute_apply_run(run.id, &job, &run.mode, &run.engine, &cv_path, human_answer, "queued")?;
            tracker.record(&self.site_key(&job), &res);
        }
        Ok(())
    }

    /// `_apply_new(job, mode, engine, cv_override)`: create a run for `job` and apply now. The caller
    /// holds the claim.
    fn apply_new(&self, job: &Job, mode: &str, engine: &str, cv_override: &str) -> Result<ApplyOutcome> {
        let cv_path = self.resolve_cv_path(job, cv_override).unwrap_or_default();
        let run = self.deps.db.create_run(job.id, &self.jobs.detect_portal(job), mode, engine, &cv_path)?;
        self.execute_apply_run(run.id, job, mode, engine, &cv_path, None, "cancelled")
    }

    /// `site_key(job)` with the manager's portal detection.
    fn site_key(&self, job: &Job) -> String {
        site_key_for(&self.jobs.detect_portal(job), &job.url)
    }

    // ------------------------------------------------------------------
    // History and config
    // ------------------------------------------------------------------

    /// `clear_history(include_paused)`: delete finished runs and their screenshot folders.
    pub fn clear_history(&self, include_paused: bool) -> i64 {
        let removed = match self.deps.db.clear_runs(include_paused) {
            Ok(removed) => removed,
            Err(e) => {
                tracing::warn!("clear_runs: {e}");
                return 0;
            }
        };
        for run_id in &removed {
            let _ = fs::remove_dir_all(self.screenshots_root.join(format!("run_{run_id}")));
        }
        removed.len() as i64
    }

    /// `_get_qa_bank()`: the file wins over the loader, so answers learned a moment ago are included.
    fn qa_bank(&self) -> QaBank {
        if self.deps.qa_bank_path.is_file()
            && let Ok(text) = fs::read_to_string(&self.deps.qa_bank_path)
            && let Ok(value) = serde_json::from_str::<Value>(&text)
        {
            return QaBank::from_value(value);
        }
        (self.deps.qa_bank)()
    }

    /// `_get_automation_cfg()`: the settings on top of the defaults.
    fn automation_cfg(&self) -> AutomationConfig {
        (self.deps.automation_cfg)().with_defaults()
    }

    /// `_notify_run(title, message)`: the autopilot sends one summary per round instead of a popup per job.
    fn notify_run(&self, title: &str, message: &str) {
        if !self.autopilot_on() {
            self.deps.host.notify(title, message);
        }
    }

    /// `_set_event(message)`: the "last event" line on the page and in the CLI.
    fn set_event(&self, message: &str) {
        self.st().last_event = format!("[{}] {message}", local_clock());
    }

    /// `_resolve_cv_path(job, cv_override)`: the first existing of override, the job's CV, the routed
    /// CV, the master CV (resolved); `None` if none exists. The server's cv-advice route uses it.
    pub fn resolve_cv_path(&self, job: &Job, cv_override: &str) -> Option<String> {
        let mut candidates: Vec<String> = Vec::new();
        if !py_strip(cv_override).is_empty() {
            candidates.push(py_strip(cv_override).to_string());
        }
        if !job.cv_path.is_empty() {
            candidates.push(py_strip(&job.cv_path).to_string());
        }
        let profile = (self.deps.profile)();
        let tier = py_strip(if job.tier.is_empty() { "general" } else { &job.tier });
        let track = py_strip(if job.track.is_empty() { "software" } else { &job.track });
        if let Some(routed) = profile.routed_cv(tier, track) {
            candidates.push(py_strip(&routed).to_string());
        }
        let master = profile.master_cv();
        if !master.is_empty() {
            candidates.push(py_strip(&master).to_string());
        }
        for candidate in candidates {
            let path = self.deps.tools.env.expand_user(&candidate);
            if !candidate.is_empty() && path.is_file() {
                let resolved = fs::canonicalize(&path).unwrap_or(path);
                return Some(resolved.to_string_lossy().into_owned());
            }
        }
        None
    }

    /// `_safe_update_run(...)`: `update_run` that falls back to `fallback` if the status is not a
    /// valid run status.
    fn safe_update_run(&self, run_id: i64, update: RunUpdate, fallback: &str) -> Result<()> {
        match self.deps.db.update_run(run_id, &update) {
            Ok(_) => Ok(()),
            Err(Error::Value(_)) if update.status.is_some() && !fallback.is_empty() => {
                let update = RunUpdate { status: Some(fallback.to_string()), ..update };
                self.deps.db.update_run(run_id, &update).map(|_| ())
            }
            Err(e) => Err(e),
        }
    }

    /// `_terminate_active_proc()`: end the running browser worker, if there is one.
    fn terminate_active_proc(&self) -> bool {
        self.process.as_ref().is_some_and(|slot| slot.terminate())
    }

    /// `_run_claude_browser(prompt, screenshot_dir, engine, timeout)`: run the browser worker on the AI
    /// engine from the settings. Callers hold `browser_lock`.
    fn run_worker(
        &self,
        prompt: &str,
        dir: &Path,
        engine: &str,
        timeout: Option<u64>,
    ) -> Result<WorkerResult, RunError> {
        if self.stop.is_set() {
            return Err(RunError::Stopped(STOPPED_BEFORE_START.into()));
        }
        let cfg = self.automation_cfg();
        let call = WorkerCall { prompt, screenshot_dir: dir, browser_engine: engine, timeout_secs: timeout, cfg: &cfg };
        self.worker.run(&call).map_err(|e| RunError::Failed(e.to_string()))
    }

    /// The user's answer to the questions that made the autopilot skip a job: saved to the Q&A bank
    /// (as a learned answer to the job's questions, so later forms asking the same reuse it) and the
    /// job goes back in the queue.
    pub fn answer_skipped(&self, job_id: i64, answer: &str) -> Reply {
        let answer = py_strip(answer);
        if answer.is_empty() {
            return refuse("Write your answer first.");
        }
        let job = match self.deps.db.get_job(job_id) {
            Ok(Some(job)) => job,
            Ok(None) => return refuse(format!("Job {job_id} not found.")),
            Err(e) => return refuse(e.to_string()),
        };
        if job.status != "skipped" || job.human_reason != "paused_question" {
            return refuse("This job is not waiting for your answer.");
        }
        let question = py_strip(&job.human_detail);
        if question.is_empty() {
            return refuse("The form's questions were not saved for this job.");
        }
        let portal = self.jobs.detect_portal(&job);
        let saved = self.append_learned_answer(question, answer, &portal).and_then(|()| {
            self.deps.db.update_job(job.id, &JobUpdate { status: Some("new".into()), ..JobUpdate::default() })
        });
        match saved {
            Ok(_) => reply(json!({"ok": true, "job_id": job.id})),
            Err(e) => refuse(e.to_string()),
        }
    }

    /// `_append_learned_answer(question, answer, portal)`: save the user's answer to a form question,
    /// so the worker uses it next time (it replaces an older answer to the same question).
    fn append_learned_answer(&self, question: &str, answer: &str, portal: &str) -> Result<()> {
        if py_strip(answer).is_empty() {
            return Ok(());
        }
        let _guard = lock_or_recover(&self.qa_file_lock);
        let mut qa = self.qa_bank().0;
        let mut learned = match qa.get("learned_answers") {
            Some(Value::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        let key = casefold(py_strip(question));
        learned.retain(|item| {
            let Some(item) = item.as_object().filter(|_| !key.is_empty()) else {
                return true;
            };
            casefold(&item.get("question").map(py_str).unwrap_or_default()) != key
        });
        learned.push(json!({
            "question": py_strip(question),
            "answer": py_strip(answer),
            "portal": if portal.is_empty() { "generic" } else { portal },
            "added_at": now_iso(),
        }));
        qa.insert("learned_answers".into(), Value::Array(learned));
        atomic_write_json(&self.deps.qa_bank_path, &qa)
    }

    /// `_skip_run(run_id, job, gate, detail, keep_job)`: close a run that cannot be finished and,
    /// unless `keep_job`, take its job out of the queue.
    fn skip_run(&self, run_id: i64, job: &Job, gate: &str, detail: &str, keep_job: bool) -> Result<ApplyOutcome> {
        let reason = format!("Skipped: {}.", skip_reason(gate).unwrap_or(gate));
        let message = py_strip(&format!("{reason} {detail}")).to_string();
        self.safe_update_run(
            run_id,
            RunUpdate {
                status: Some("skipped".into()),
                question_needed: Some(String::new()),
                error_message: Some(message.clone()),
                mark_finished: true,
                ..RunUpdate::default()
            },
            "failed",
        )?;
        if !keep_job {
            let human_reason = if gate == "closed" || gate == "not_wanted" { "" } else { gate };
            self.deps.db.update_job(
                job.id,
                &JobUpdate {
                    status: Some("skipped".into()),
                    notes: Some(append_note(&job.notes, &message)),
                    human_reason: Some(human_reason.into()),
                    human_detail: detail.to_string(),
                    ..JobUpdate::default()
                },
            )?;
        }
        self.set_event(&format!("{}: {reason}", job.company));
        Ok(ApplyOutcome {
            run_id: Some(run_id),
            job_id: Some(job.id),
            status: "skipped".into(),
            gate: Some(gate.to_string()),
            error_message: Some(message),
            ..ApplyOutcome::default()
        })
    }

    // ------------------------------------------------------------------
    // One application, from start to finish
    // ------------------------------------------------------------------

    /// `_execute_apply_run(...)`: run one application and record how it ended, in the run and in the job.
    ///
    /// `on_limit` is the status the run gets if it did not start or a used-up limit stopped it before
    /// anything was sent: "cancelled", "queued" (try again later) or the paused status it had (it stays
    /// under "Needs you").
    #[allow(clippy::too_many_arguments)]
    fn execute_apply_run(
        &self,
        run_id: i64,
        job: &Job,
        mode: &str,
        engine: &str,
        cv_path: &str,
        human_answer: Option<&str>,
        on_limit: &str,
    ) -> Result<ApplyOutcome> {
        let portal = self.jobs.detect_portal(job);
        let shot_dir = self.screenshots_root.join(format!("run_{run_id}"));
        fs::create_dir_all(&shot_dir)?;
        self.mark_running(run_id, job, &portal, mode, human_answer)?;
        clean_worker_files(&shot_dir);
        let (worker_cv, transcript) = match self.copy_documents(&shot_dir, cv_path) {
            Ok(copies) => copies,
            Err(e) => return self.fail_run(run_id, &format!("Could not read the CV: {e}"), None),
        };
        let new_files = NewFiles::new(&shot_dir);
        let profile = (self.deps.profile)();
        let qa_bank = self.qa_bank();
        let worker_cv = worker_cv.to_string_lossy().into_owned();
        let cfg = self.automation_cfg();
        // Waiting for the user only makes sense when they can see the browser.
        let captcha_wait = if cfg.flag("headless") { 0 } else { cfg.captcha_wait_secs() };
        let email_codes = cfg.email_codes();
        // Taken by code from the ad as it was stored, so a page seen during the run cannot add one.
        let application_emails = if cfg.email_applications() {
            giga_jobs::playbooks::application_emails(&job.description)
        } else {
            Vec::new()
        };
        let prompt = self.jobs.build_apply_prompt(&ApplyPrompt {
            job,
            profile: &profile,
            qa_bank: &qa_bank,
            cv_path: &worker_cv,
            mode,
            run_screenshot_dir: &shot_dir,
            human_answer,
            engine,
            transcript_path: &transcript,
            captcha_wait_secs: captcha_wait,
            email_codes,
            application_emails: &application_emails,
        });
        // The time spent waiting for the user or for an email is added to the run's time limit.
        let uses_gmail = email_codes || !application_emails.is_empty();
        let extra = captcha_wait + if uses_gmail { EMAIL_CODE_EXTRA_SECS } else { 0 };
        let timeout = (extra > 0).then(|| giga_engine::browser::effective_timeout(None, &cfg) + extra);

        let ran = {
            let _browser = lock_or_recover(&self.browser_lock);
            let _watch = (captcha_wait > 0).then(|| {
                CaptchaWatch::start(
                    shot_dir.join(WAITING_CAPTCHA_SHOT),
                    self.deps.host.clone(),
                    format!("{} · {}", job.company, job.title),
                    captcha_wait,
                )
            });
            self.run_worker(&prompt, &shot_dir, engine, timeout)
        };
        let WorkerResult { code, stdout, stderr } = match ran {
            Ok(result) => result,
            Err(RunError::Stopped(message)) => {
                // Nothing was sent, so the run goes back to where it was (like a used-up limit).
                clean_worker_files(&shot_dir);
                self.safe_update_run(
                    run_id,
                    RunUpdate {
                        status: Some(on_limit.into()),
                        error_message: Some(message.clone()),
                        mark_finished: on_limit == "cancelled",
                        ..RunUpdate::default()
                    },
                    "failed",
                )?;
                self.set_event(&format!("Run #{run_id} was not started: {message}"));
                return Ok(ApplyOutcome {
                    status: "cancelled".into(),
                    error_message: Some(message),
                    run_id: Some(run_id),
                    ..ApplyOutcome::default()
                });
            }
            Err(failed) => {
                clean_worker_files(&shot_dir);
                let message = failed.message().to_string();
                return self.fail_run(run_id, &message, Some(&message));
            }
        };

        // A page dump or a new screenshot means the worker got as far as opening the application.
        let opened_page = engine == "chrome"
            || !matching(&shot_dir, "page-*").is_empty()
            || matching(&shot_dir, "*.png").iter().any(|p| new_files.is_new(p));
        clean_worker_files(&shot_dir);
        let raw = if stderr.is_empty() { stdout.clone() } else { format!("{stdout}\n\n[STDERR]\n{stderr}") };
        let raw_output = tail_chars(&raw, 20_000).to_string();
        let Some(parsed) = parse_tagged_json(&stdout, APPLY_RESULT_START, APPLY_RESULT_END) else {
            // The worker may have pressed Submit before it died; the pre-submit screenshot tells.
            let may_be_sent =
                mode == "auto_submit" && (engine == "chrome" || new_files.is_new(&shot_dir.join("pre_submit.png")));
            let tail = tail_chars(if stderr.is_empty() { &stdout } else { &stderr }, 400);
            let error = py_strip(&format!(
                "The browser worker exited (code {code}) without a valid {APPLY_RESULT_START} payload. {}",
                py_strip(tail)
            ))
            .to_string();
            return self.settle_lost_run(
                run_id,
                job,
                mode,
                on_limit,
                &format!("{stdout}\n{stderr}"),
                &raw_output,
                &shot_dir,
                opened_page,
                may_be_sent,
                &error,
            );
        };
        self.settle_reported_run(run_id, job, &portal, mode, engine, &parsed, &raw_output, &shot_dir)
    }

    /// `_mark_running(...)`.
    fn mark_running(&self, run_id: i64, job: &Job, portal: &str, mode: &str, human_answer: Option<&str>) -> Result<()> {
        {
            let mut st = self.st();
            st.current_run_id = Some(run_id);
            st.current_job = Some(CurrentJob {
                id: job.id,
                company: job.company.clone(),
                title: job.title.clone(),
                portal: portal.to_string(),
                url: job.url.clone(),
            });
        }
        self.set_event(&format!("Running #{run_id}: {} — {} ({mode})", job.company, job.title));
        self.safe_update_run(
            run_id,
            RunUpdate {
                status: Some("running".into()),
                mode: Some(mode.to_string()),
                human_answer: human_answer.filter(|a| !a.is_empty()).map(str::to_string),
                ai_engine: Some(self.deps.host.choose_engine(&self.automation_cfg()).as_str().to_string()),
                ..RunUpdate::default()
            },
            "failed",
        )
    }

    /// `_copy_documents(shot_dir, cv_path)`: copy the CV (and the transcript, if there is one) into the
    /// run folder, the only place the worker can read. Returns (the CV copy, the transcript copy or "").
    ///
    /// The copy's name carries the CV's last change, so a site's saved older copy cannot pass for it.
    fn copy_documents(&self, shot_dir: &Path, cv_path: &str) -> std::io::Result<(PathBuf, String)> {
        let cv_file = Path::new(cv_path);
        let changed = match fs::metadata(cv_file) {
            Ok(meta) if meta.is_file() => {
                let secs = mtime_ns(cv_file).map(|ns| ns as f64 / 1e9).unwrap_or(0.0);
                format!("_{}", local_from_unix(secs).strftime("%Y%m%d-%H%M"))
            }
            _ => String::new(),
        };
        let name = cv_file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (stem, suffix) = stem_and_suffix(&name);
        let worker_cv = shot_dir.join(format!("{stem}{changed}{suffix}"));
        fs::copy(cv_file, &worker_cv)?;
        let transcript = (self.deps.profile)().transcript();
        let transcript = self.deps.tools.env.expand_user(&transcript);
        if transcript.as_os_str().is_empty() || !transcript.is_file() {
            return Ok((worker_cv, String::new()));
        }
        let tname = transcript.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let target = shot_dir.join(format!("transcript{}", stem_and_suffix(&tname).1));
        match fs::copy(&transcript, &target) {
            Ok(_) => Ok((worker_cv, target.to_string_lossy().into_owned())),
            Err(_) => Ok((worker_cv, String::new())), // most forms do not ask for it
        }
    }

    /// `_fail_run(run_id, error, **extra)`: close a run that could not be done at all.
    fn fail_run(&self, run_id: i64, error: &str, raw_output: Option<&str>) -> Result<ApplyOutcome> {
        self.safe_update_run(
            run_id,
            RunUpdate {
                status: Some("failed".into()),
                error_message: Some(error.to_string()),
                mark_finished: true,
                raw_output: raw_output.map(str::to_string),
                ..RunUpdate::default()
            },
            "failed",
        )?;
        self.set_event(&format!("Run #{run_id} failed: {error}"));
        Ok(ApplyOutcome {
            status: "failed".into(),
            error_message: Some(error.to_string()),
            run_id: Some(run_id),
            ..ApplyOutcome::default()
        })
    }

    /// `_settle_lost_run(...)`: record a run whose worker ended without a valid answer.
    #[allow(clippy::too_many_arguments)]
    fn settle_lost_run(
        &self,
        run_id: i64,
        job: &Job,
        mode: &str,
        on_limit: &str,
        output: &str,
        raw_output: &str,
        shot_dir: &Path,
        opened_page: bool,
        may_be_sent: bool,
        error: &str,
    ) -> Result<ApplyOutcome> {
        let shots = collect_screenshots(shot_dir, Some(&json!([])));
        let limit = self.note_limit(output);
        if !limit.is_empty() && !may_be_sent {
            // Stopped by the usage limit before anything was sent: the job is tried again after the reset.
            self.safe_update_run(
                run_id,
                RunUpdate {
                    status: Some(on_limit.into()),
                    error_message: Some(limit.clone()),
                    raw_output: Some(raw_output.into()),
                    screenshots: Some(shots),
                    mark_finished: on_limit == "cancelled",
                    ..RunUpdate::default()
                },
                "failed",
            )?;
            return Ok(ApplyOutcome {
                status: "cancelled".into(),
                limit: Some(limit.clone()),
                error_message: Some(limit),
                run_id: Some(run_id),
                ..ApplyOutcome::default()
            });
        }
        // The worker may have pressed Submit before it died, and retrying could apply twice. So an
        // unattended run that reached the form is never retried; the user checks it under "Apply yourself".
        let lost_status = if mode == "auto_submit" && opened_page { "paused_unverified" } else { "failed" };
        self.safe_update_run(
            run_id,
            RunUpdate {
                status: Some(lost_status.into()),
                screenshots: Some(shots),
                error_message: Some(error.into()),
                raw_output: Some(raw_output.into()),
                mark_finished: true,
                ..RunUpdate::default()
            },
            "failed",
        )?;
        self.set_event(&format!("Run #{run_id} ended without a result: {}", job.company));
        if lost_status == "paused_unverified" {
            let mut res = self.skip_run(run_id, job, lost_status, error, false)?;
            res.limit = Some(limit);
            return Ok(res);
        }
        Ok(ApplyOutcome {
            status: lost_status.into(),
            error_message: Some(error.into()),
            run_id: Some(run_id),
            ..ApplyOutcome::default()
        })
    }

    /// `_settle_reported_run(...)`: record a run from the worker's own answer.
    #[allow(clippy::too_many_arguments)]
    fn settle_reported_run(
        &self,
        run_id: i64,
        job: &Job,
        portal: &str,
        mode: &str,
        engine: &str,
        parsed: &Map<String, Value>,
        raw_output: &str,
        shot_dir: &Path,
    ) -> Result<ApplyOutcome> {
        let text = |key: &str| py_strip(&str_or_empty(parsed.get(key))).to_string();
        let reported = parsed.get("status").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "failed".into());
        let mut status = py_strip(&reported).to_lowercase();
        if !VALID_APPLY_STATUSES.contains(&status.as_str()) {
            status = "failed".into();
        }
        let steps = parsed.get("steps").and_then(Value::as_array).cloned().unwrap_or_default();
        let filled_fields = parsed.get("filled_fields").and_then(Value::as_object).cloned().unwrap_or_default();
        let shots = collect_screenshots(shot_dir, parsed.get("screenshots"));
        let question_needed = text("question_needed");
        let confirmation_text = text("confirmation_text");
        let mut error_message = text("error_message");
        // "applied" with no confirmation text is only the AI's word: the user checks it, and the job
        // is not counted as sent. (An unattended run then skips the job, which lists it under "Apply yourself".)
        if status == "applied" && confirmation_text.is_empty() {
            status = "paused_unverified".into();
            if error_message.is_empty() {
                error_message = UNCONFIRMED_SEND.into();
            }
        }

        // Unattended runs never wait for the user, so a gate there means "skip the job".
        // `draft_and_pause` runs were started by the user, so those do wait. A closed job is over in either mode.
        let is_skip_reason = SKIP_REASONS.iter().any(|(g, _)| *g == status);
        let skip_gate = if status == "closed" || status == "not_wanted" || (mode == "auto_submit" && is_skip_reason) {
            status.clone()
        } else {
            String::new()
        };
        if !skip_gate.is_empty() {
            status = "skipped".into();
        }

        self.safe_update_run(
            run_id,
            RunUpdate {
                status: Some(status.clone()),
                steps: Some(steps.clone()),
                filled_fields: Some(filled_fields.clone()),
                screenshots: Some(shots.clone()),
                question_needed: Some(question_needed.clone()),
                confirmation_text: Some(confirmation_text.clone()),
                error_message: Some(error_message.clone()),
                raw_output: Some(raw_output.into()),
                mark_finished: matches!(status.as_str(), "applied" | "already_applied" | "failed"),
                ..RunUpdate::default()
            },
            "failed",
        )?;

        if !skip_gate.is_empty() {
            let site = str_or_empty(parsed.get("gate_site")).to_lowercase();
            // Logged out of LinkedIn or Kariyer.net: the job itself is fine, so try it again next round.
            let keep_job = skip_gate == "paused_login" && single_session_home(portal).is_some_and(|h| site.contains(h));
            let detail = if question_needed.is_empty() { &error_message } else { &question_needed };
            let mut res = self.skip_run(run_id, job, &skip_gate, detail, keep_job)?;
            res.gate_site = Some(site);
            return Ok(res);
        }

        if status == "applied" || status == "already_applied" {
            self.record_sent(run_id, job, &status, engine, &confirmation_text)?;
        } else {
            self.announce_stop(run_id, job, portal, &status, &question_needed, &error_message);
        }
        Ok(ApplyOutcome {
            run_id: Some(run_id),
            job_id: Some(job.id),
            status,
            steps: Some(steps),
            filled_fields: Some(filled_fields),
            screenshots: Some(shots),
            question_needed: Some(question_needed),
            confirmation_text: Some(confirmation_text),
            error_message: Some(error_message),
            ..ApplyOutcome::default()
        })
    }

    /// `_record_sent(...)`: mark the job applied, with a note saying which run did it.
    fn record_sent(&self, run_id: i64, job: &Job, status: &str, engine: &str, confirmation: &str) -> Result<()> {
        let mut note = format!("[Auto-Apply #{run_id} · {}] ", now_iso());
        if status == "already_applied" {
            note.push_str("Already applied on portal.");
        } else {
            note.push_str(&format!("Applied via {engine}."));
        }
        if !confirmation.is_empty() {
            note.push_str(&format!(" {}", take_chars(confirmation, 180)));
        }
        self.deps.db.update_job(
            job.id,
            &JobUpdate {
                status: Some("applied".into()),
                notes: Some(append_note(&job.notes, &note)),
                ..JobUpdate::default()
            },
        )?;
        self.set_event(&format!("Run #{run_id} {status}: {} — {}", job.company, job.title));
        Ok(())
    }

    /// `_announce_stop(...)`: say why a run stopped short, on the dashboard and in a desktop popup if
    /// it waits for the user.
    fn announce_stop(&self, run_id: i64, job: &Job, portal: &str, status: &str, question: &str, error: &str) {
        let (company, title) = (&job.company, &job.title);
        match status {
            "paused_review" => {
                self.set_event(&format!("Run #{run_id} paused for review (pre-submit saved): {company}"));
                self.notify_run(
                    "Auto-Apply Ready for Review",
                    &format!("{company} — {title} is filled and paused before Submit (Run #{run_id})."),
                );
            }
            "paused_question" => {
                self.set_event(&format!("Run #{run_id} needs human answer: {}", take_chars(question, 120)));
                let asked = take_chars(question, 180);
                let asked = if asked.is_empty() { "Unanswered required question." } else { asked };
                self.notify_run("Auto-Apply Needs Your Answer", &format!("{company}: {asked}"));
            }
            "paused_captcha" => {
                self.set_event(&format!("Run #{run_id} paused on CAPTCHA/anti-bot gate ({portal})."));
                self.notify_run(
                    "Auto-Apply Paused — CAPTCHA Detected",
                    &format!("{company} ({portal}) presented a CAPTCHA/challenge. Please handle manually."),
                );
            }
            "paused_login" => {
                self.set_event(&format!("Run #{run_id} paused on login wall ({portal})."));
                self.notify_run(
                    "Auto-Apply Paused — Login Required",
                    &format!("Sign in to {portal} via the Login Browser, then resume Run #{run_id}."),
                );
            }
            "paused_unverified" => {
                self.set_event(&format!("Run #{run_id} needs a check (no confirmation seen): {company}"));
            }
            _ => self.set_event(&format!("Run #{run_id} failed: {}", take_chars(error, 140))),
        }
    }

    // ------------------------------------------------------------------
    // Public API
    // ------------------------------------------------------------------

    /// `get_status()`.
    pub fn get_status(&self) -> Status {
        let cfg = self.automation_cfg();
        let profile = (self.deps.profile)();
        let preferred_browser = cfg.preferred_browser();
        let max_per_day = self.daily_cap();
        // The readiness check may run `agy usage` (seconds): never while holding the state lock.
        let preflight = self.deps.host.preflight(&self.root, &profile, &preferred_browser, &cfg);
        let st = self.st();
        let mut status = Status {
            running: st.running || st.discover_running,
            apply_running: st.running,
            discover_running: st.discover_running,
            stop_requested: self.stop.is_set(),
            mode: st.mode.clone(),
            engine: st.engine.clone(),
            current_job: st.current_job.clone(),
            current_run_id: st.current_run_id,
            processed_in_batch: st.processed_in_batch,
            max_in_batch: st.max_in_batch,
            last_event: st.last_event.clone(),
            profile_task: st.profile_task.clone(),
            reading_page: st.reading_page.clone(),
            last_discover_result: st.last_discover_result.clone(),
            applied_today: 0,
            max_per_day,
            preflight,
            paused_runs: Vec::new(),
            autopilot: Map::new(),
        };
        drop(st);
        status.applied_today = self.applied_today().unwrap_or_else(|e| {
            tracing::warn!("count_automated_applied_today: {e}");
            0
        });
        status.paused_runs = self.deps.db.list_paused_runs().unwrap_or_else(|e| {
            tracing::warn!("list_paused_runs: {e}");
            Vec::new()
        });
        status.autopilot = self.autopilot_state();
        status
    }

    /// `apply_single_async(...)`: apply to one job in a background thread (queued if the browser is
    /// busy and the autopilot is on). Returns at once.
    pub fn apply_single_async(self: &Arc<Self>, request: &ApplyRequest) -> Reply {
        match self.try_apply_single(request) {
            Ok(answer) => answer,
            Err(e) => refuse(e.to_string()),
        }
    }

    fn try_apply_single(self: &Arc<Self>, request: &ApplyRequest) -> Result<Reply> {
        let mode = norm_mode(&request.mode);
        let engine = norm_engine(&request.engine);

        let Some(job) = self.deps.db.get_job(request.job_id)? else {
            return Ok(refuse(format!("Job {} not found.", request.job_id)));
        };
        if py_strip(&job.url).is_empty() {
            return Ok(refuse("Job has no application URL."));
        }
        if job.ats == NATO_ATS {
            return Ok(refuse(NATO_REFUSAL));
        }
        let Some(cv_path) = self.resolve_cv_path(&job, &request.cv_override) else {
            return Ok(refuse("No valid CV PDF file found for this job."));
        };
        let max_per_day = self.daily_cap();
        if mode == "auto_submit" && self.applied_today()? >= max_per_day {
            return Ok(refuse(format!(
                "Daily auto-submit cap reached ({max_per_day}/{max_per_day}). Switch to draft_and_pause or try tomorrow."
            )));
        }
        // The profile is locked while our own worker uses it; in that case the autopilot queues the run below.
        let busy_now = {
            let st = self.st();
            st.running || st.discover_running
        };
        let lock = if engine != "chrome" && !busy_now { self.profile_lock() } else { String::new() };
        if !lock.is_empty() {
            return Ok(refuse(format!("{lock} {CLOSE_BROWSER_HINT} before starting auto-apply.")));
        }
        let portal = self.jobs.detect_portal(&job);

        let busy = self.claim(Claim {
            mode: Some(&mode),
            engine: Some(&engine),
            processed_in_batch: Some(0),
            max_in_batch: Some(1),
            ..Claim::default()
        });
        if let Some(busy) = &busy
            && !self.autopilot_on()
        {
            return Ok(refuse(busy.clone()));
        }

        let created = (|| -> Result<i64> {
            let run_id = match request.existing_run_id {
                Some(id) => id,
                None => self.deps.db.create_run(job.id, &portal, &mode, &engine, &cv_path)?.id,
            };
            if busy.is_some() {
                let update = RunUpdate {
                    status: Some("queued".into()),
                    mode: Some(mode.clone()),
                    human_answer: request.human_answer.clone(),
                    ..RunUpdate::default()
                };
                self.deps.db.update_run(run_id, &update)?;
            }
            Ok(run_id)
        })();
        let run_id = match created {
            Ok(id) => id,
            Err(e) => {
                if busy.is_none() {
                    self.release();
                }
                return Ok(refuse(format!("Failed to initialize run in database: {e}")));
            }
        };

        if busy.is_some() {
            self.wake.set();
            return Ok(reply(json!({"ok": true, "queued": true, "run_id": run_id, "job_id": job.id, "mode": mode})));
        }

        // An item under "Needs you" stays there if the usage limit stops it.
        let mut on_limit = "cancelled".to_string();
        if request.existing_run_id.is_some()
            && let Ok(Some(before)) = self.deps.db.get_run(run_id)
            && before.status.starts_with("paused_")
        {
            on_limit = before.status;
        }

        let answer = reply(json!({
            "ok": true, "run_id": run_id, "job_id": job.id, "portal": portal, "mode": mode,
            "engine": engine, "cv_used": cv_path,
        }));
        let human_answer = request.human_answer.clone();
        self.spawn_claimed(format!("auto-apply-run-{run_id}"), move |me| {
            match me.execute_apply_run(run_id, &job, &mode, &engine, &cv_path, human_answer.as_deref(), &on_limit) {
                Ok(_) => me.st().processed_in_batch = 1,
                Err(e) => tracing::warn!("run {run_id}: {e}"),
            }
        })?;
        Ok(answer)
    }

    /// `start_queue(...)`: apply to the best matching jobs one after another, in a background thread.
    pub fn start_queue(self: &Arc<Self>, request: &QueueRequest) -> Reply {
        match self.try_start_queue(request) {
            Ok(answer) => answer,
            Err(e) => refuse(e.to_string()),
        }
    }

    fn try_start_queue(self: &Arc<Self>, request: &QueueRequest) -> Result<Reply> {
        let mode = norm_mode(&request.mode);
        let engine = norm_engine(&request.engine);
        let cfg = self.automation_cfg();

        let max_per_day = self.daily_cap();
        let max_per_run = cfg.int_or("max_per_run", max_per_day);
        let wanted_count = if request.max_count != 0 { request.max_count } else { max_per_run };
        let requested_max = wanted_count.min(max_per_run).max(1);

        let applied_today = self.applied_today()?;
        let effective_max = if mode == "auto_submit" {
            let remaining = max_per_day - applied_today;
            if remaining <= 0 {
                return Ok(refuse(format!("Daily auto-submit cap reached ({applied_today}/{max_per_day}).")));
            }
            requested_max.min(remaining)
        } else {
            requested_max
        };

        let lock = if engine != "chrome" { self.profile_lock() } else { String::new() };
        if !lock.is_empty() {
            return Ok(refuse(format!("{lock} {CLOSE_BROWSER_HINT} before starting the queue.")));
        }

        let profile = (self.deps.profile)();
        let settings = self.settings();
        let candidates = {
            let skip = |j: &Job| self.jobs.unwanted(j, &profile);
            let wanted = |j: &Job| self.jobs.wanted(j, &profile);
            let filter = QueueFilter {
                sources: request.sources.clone(),
                min_score: request.min_score,
                only_shortlisted: request.only_shortlisted,
                limit: effective_max.max(0) as usize,
                skip: Some(&skip),
                wanted: Some(&wanted),
                wanted_min_score: WANTED_MIN_SCORE,
                max_per_company: settings.max_per_company,
                region: settings.region.clone(),
                easy_apply_first: settings.easy_apply_first,
                ..QueueFilter::default()
            };
            self.deps.db.get_queue_candidates(&filter)?
        };
        if candidates.is_empty() {
            return Ok(reply(
                json!({"ok": false, "error": "No eligible jobs matched the queue filters.", "queued": 0}),
            ));
        }

        // `int(cooldown if cooldown is not None else cfg.get(key, default))`.
        let cooldown = |given: Option<i64>, key: &str, default: i64| {
            given.unwrap_or_else(|| cfg.get(key).map(|v| py_int(v).unwrap_or(default)).unwrap_or(default))
        };
        let cd_min = cooldown(request.cooldown_min, "cooldown_min", 35).max(5) as f64;
        let cd_max = (cooldown(request.cooldown_max, "cooldown_max", 65) as f64).max(cd_min);

        let count = candidates.len();
        if let Some(busy) = self.claim(Claim {
            mode: Some(&mode),
            engine: Some(&engine),
            processed_in_batch: Some(0),
            max_in_batch: Some(count as i64),
            ..Claim::default()
        }) {
            return Ok(refuse(busy));
        }

        let answer = reply(json!({"ok": true, "queued": count, "mode": mode, "engine": engine, "max_in_batch": count}));
        let cv_override = request.cv_override.clone();
        self.spawn_claimed("auto-apply-queue".into(), move |me| {
            if let Err(e) = me.queue_worker(&candidates, &mode, &engine, &cv_override, max_per_day, cd_min, cd_max) {
                tracing::warn!("queue: {e}");
            }
        })?;
        Ok(answer)
    }

    /// The batch thread of `start_queue` (`_queue_worker`).
    #[allow(clippy::too_many_arguments)]
    fn queue_worker(
        &self,
        candidates: &[Job],
        mode: &str,
        engine: &str,
        cv_override: &str,
        max_per_day: i64,
        cd_min: f64,
        cd_max: f64,
    ) -> Result<()> {
        let count = candidates.len();
        self.set_event(&format!("Queue started: {count} job(s), mode={mode}, engine={engine}"));
        let mut tracker = GateTracker::new();
        for (idx, candidate) in candidates.iter().enumerate() {
            if self.stop.is_set() {
                self.set_event("Queue stopped by user.");
                return Ok(());
            }
            if mode == "auto_submit" && self.applied_today()? >= max_per_day {
                self.set_event(&format!("Queue halted: daily cap ({max_per_day}) reached."));
                return Ok(());
            }
            let job = self.deps.db.get_job(candidate.id)?.unwrap_or_else(|| candidate.clone());
            if py_strip(&job.url).is_empty() {
                continue;
            }
            if self.resolve_cv_path(&job, cv_override).is_none() {
                self.set_event(&format!("Skipping job #{} ({}): no valid CV PDF.", job.id, job.company));
                continue;
            }
            let portal = self.site_key(&job);
            if tracker.blocked.contains_key(&portal) {
                continue;
            }
            let res = self.apply_new(&job, mode, engine, cv_override)?;
            tracker.record(&portal, &res);
            self.st().processed_in_batch = idx as i64 + 1;

            if tracker.broken() {
                let message = if tracker.limit.is_empty() {
                    format!("Queue stopped after {} failures in a row: {}", tracker.failures, tracker.last_error)
                } else {
                    tracker.limit.clone()
                };
                self.set_event(&message);
                self.deps.host.notify("Auto-Apply Queue Stopped", &tracker.last_error);
                return Ok(());
            }
            // Polite randomized cool-down between jobs (interruptible by Stop).
            if idx + 1 < count && !self.stop.is_set() {
                let delay = (self.deps.uniform)(cd_min, cd_max);
                self.set_event(&format!("Cooling down {delay:.0}s before next application..."));
                if self.stop.wait_secs(delay) {
                    self.set_event("Queue stopped during cooldown.");
                    return Ok(());
                }
            }
        }
        self.set_event(&format!("Queue finished ({count} job(s) processed)."));
        self.deps
            .host
            .notify("Auto-Apply Queue Complete", &format!("Processed {count} application(s) in {mode} mode."));
        Ok(())
    }

    /// `stop_queue(force)`: stop the autopilot, a batch or a single run; `force` ends the worker now.
    pub fn stop_queue(&self, force: bool) -> Reply {
        if self.autopilot_on() {
            // A CLI batch must not touch the dashboard's saved autopilot.
            self.save_autopilot_one("enabled", json!(false));
        }
        {
            let mut st = self.st();
            st.autopilot_on = false;
            self.stop.set();
        }
        self.wake.set();
        let mut terminated = false;
        if force {
            terminated = self.terminate_active_proc();
            self.set_event("Force stop requested; active browser worker terminated.");
        } else {
            self.set_event("Graceful stop requested; finishing current step then stopping.");
        }
        reply(json!({"ok": true, "stop_requested": true, "force": force, "terminated_process": terminated}))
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
        match self.try_resume_run(run_id, human_answer, save_to_qa, action, mode_override) {
            Ok(answer) => answer,
            Err(e) => refuse(e.to_string()),
        }
    }

    fn try_resume_run(
        self: &Arc<Self>,
        run_id: i64,
        human_answer: &str,
        save_to_qa: bool,
        action: &str,
        mode_override: &str,
    ) -> Result<Reply> {
        let Some(run) = self.deps.db.get_run(run_id)? else {
            return Ok(refuse(format!("Run {run_id} not found.")));
        };
        let job = self.deps.db.get_job(run.job_id)?;
        let act = py_strip(if action.is_empty() { "resume" } else { action }).to_lowercase();
        if run.status == "running" || run.status == "queued" {
            return Ok(refuse(format!("Run {run_id} is already running or queued.")));
        }
        let sent = run.status == "applied" || run.status == "already_applied";
        if act == "resume" && (sent || job.as_ref().is_some_and(|j| j.status == "applied")) {
            return Ok(refuse("This application was already sent."));
        }
        let answer_clean = py_strip(human_answer).to_string();

        if act == "mark_applied" {
            self.safe_update_run(
                run.id,
                RunUpdate {
                    status: Some("applied".into()),
                    human_answer: (!answer_clean.is_empty()).then(|| answer_clean.clone()),
                    confirmation_text: Some("Marked as applied by user.".into()),
                    mark_finished: true,
                    ..RunUpdate::default()
                },
                "failed",
            )?;
            if let Some(job) = &job {
                let note = format!("[Auto-Apply #{} · {}] Marked applied by user.", run.id, now_iso());
                self.deps.db.update_job(
                    job.id,
                    &JobUpdate {
                        status: Some("applied".into()),
                        notes: Some(append_note(&job.notes, &note)),
                        ..JobUpdate::default()
                    },
                )?;
            }
            self.set_event(&format!("Run #{} marked applied.", run.id));
            return Ok(reply(json!({"ok": true, "action": "mark_applied", "run_id": run.id, "job_id": run.job_id})));
        }

        if act == "skip" {
            self.safe_update_run(
                run.id,
                RunUpdate {
                    status: Some("skipped".into()),
                    error_message: Some("Skipped by user.".into()),
                    mark_finished: true,
                    ..RunUpdate::default()
                },
                "failed",
            )?;
            if let Some(job) = &job {
                self.deps
                    .db
                    .update_job(job.id, &JobUpdate { status: Some("skipped".into()), ..JobUpdate::default() })?;
            }
            self.set_event(&format!("Run #{} skipped.", run.id));
            return Ok(reply(json!({"ok": true, "action": "skip", "run_id": run.id, "job_id": run.job_id})));
        }

        if act != "resume" {
            return Ok(refuse(format!("Unsupported resume action: {action}")));
        }
        let Some(job) = job else {
            return Ok(refuse(format!("Associated job {} no longer exists.", run.job_id)));
        };

        if !answer_clean.is_empty() {
            self.safe_update_run(
                run.id,
                RunUpdate { human_answer: Some(answer_clean.clone()), ..RunUpdate::default() },
                "failed",
            )?;
            if save_to_qa {
                let portal = if run.portal.is_empty() { self.jobs.detect_portal(&job) } else { run.portal.clone() };
                self.append_learned_answer(&run.question_needed, &answer_clean, &portal)?;
            }
        }

        let mode = if VALID_APPLY_MODES.contains(&mode_override) {
            mode_override.to_string()
        } else if VALID_APPLY_MODES.contains(&run.mode.as_str()) {
            run.mode.clone()
        } else {
            "draft_and_pause".to_string()
        };
        let engine = if run.engine.is_empty() { "playwright_mcp".to_string() } else { run.engine.clone() };
        let human = if !answer_clean.is_empty() {
            Some(answer_clean)
        } else {
            (!run.human_answer.is_empty()).then(|| run.human_answer.clone())
        };
        Ok(self.apply_single_async(&ApplyRequest {
            job_id: job.id,
            mode,
            cv_override: run.cv_used.clone(),
            engine,
            human_answer: human,
            existing_run_id: Some(run.id),
        }))
    }

    // ------------------------------------------------------------------
    // Portal discovery (Kariyer.net & LinkedIn Easy Apply)
    // ------------------------------------------------------------------

    /// `discover_portal_sync(...)`: search a portal now and wait for the result.
    pub fn discover_portal_sync(&self, request: &DiscoverRequest) -> Reply {
        let engine = norm_engine(&request.engine);
        if let Some(busy) = self.claim(Claim { discover: true, engine: Some(&engine), ..Claim::default() }) {
            return reply(
                json!({"ok": false, "status": "busy", "inserted": 0, "updated": 0, "jobs": [], "error": busy}),
            );
        }
        let _release = Release(self);
        self.discover(request, true)
            .unwrap_or_else(|e| self.discover_failed("failed", &e.to_string(), &format!("Discovery failed: {e}")))
    }

    /// `_discover(...)`: read a portal's search results through the browser. The caller holds the claim.
    fn discover(&self, request: &DiscoverRequest, notify: bool) -> Result<Reply> {
        let portal_given = if request.portal.is_empty() { "kariyer" } else { &request.portal };
        let portal = py_strip(portal_given).to_lowercase();
        let (default_url, default_name) = default_discover_url(&portal);
        let target_url = match py_strip(&request.query_url) {
            "" => default_url.to_string(),
            url => url.to_string(),
        };
        let target_name = match py_strip(&request.query_name) {
            "" => default_name.to_string(),
            name => name.to_string(),
        };
        let max_jobs = if request.max_jobs == 0 { 15 } else { request.max_jobs };
        let cap = max_jobs.clamp(1, 40);
        let engine = norm_engine(&request.engine);

        let lock = if engine != "chrome" { self.profile_lock() } else { String::new() };
        if !lock.is_empty() {
            return Ok(discover_failure("failed", &format!("{lock} Close the login browser window first.")));
        }

        let cfg = self.automation_cfg();
        let mut timeout = cfg.int_or("discover_timeout_seconds", 240);
        if portal == CAREER_PAGE {
            timeout = timeout.max(600); // up to 40 jobs, on a site the worker has not seen before
        }
        let shot_dir = self.screenshots_root.join("discover");
        fs::create_dir_all(&shot_dir)?;
        let prompt = self.jobs.build_discover_prompt(&portal, &target_url, &target_name, cap, &engine);
        self.set_event(&format!("Discovering {portal} jobs: {target_name}"));

        let ran = {
            let _browser = lock_or_recover(&self.browser_lock);
            self.run_worker(&prompt, &shot_dir, &engine, Some(timeout.max(0) as u64))
        };
        clean_worker_files(&shot_dir);
        let WorkerResult { code, stdout, stderr } = match ran {
            Ok(result) => result,
            Err(e) => {
                let message = e.message().to_string();
                return Ok(self.discover_failed("failed", &message, &format!("Discovery failed: {message}")));
            }
        };

        let Some(parsed) = parse_tagged_json(&stdout, DISCOVER_RESULT_START, DISCOVER_RESULT_END) else {
            let tail = tail_chars(if stderr.is_empty() { &stdout } else { &stderr }, 350);
            let error = py_strip(&format!(
                "Discovery worker exited (code {code}) without valid {DISCOVER_RESULT_START} JSON. {}",
                py_strip(tail)
            ))
            .to_string();
            let mut res = self.discover_failed("failed", &error, "Discovery failed to parse results.");
            let limit = json!(self.note_limit(&format!("{stdout}\n{stderr}")));
            res.insert("limit".into(), limit.clone());
            if let Some(last) = self.st().last_discover_result.as_mut() {
                last.insert("limit".into(), limit); // Python's dict is the same object
            }
            return Ok(res);
        };

        let reported = parsed.get("status").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "ok".into());
        let status = py_strip(&reported).to_lowercase();
        if status == "paused_login" || status == "paused_captcha" {
            let error = parsed
                .get("error_message")
                .filter(|v| truthy(v))
                .map(py_str)
                .unwrap_or_else(|| format!("Discovery paused due to {status} on {portal}."));
            if notify {
                self.deps.host.notify(&format!("Job Discovery Paused ({portal})"), &error);
            }
            return Ok(self.discover_failed(&status, &error, &format!("Discovery paused ({status}) on {portal}.")));
        }
        if status != "ok" {
            let error = parsed
                .get("error_message")
                .filter(|v| truthy(v))
                .map(py_str)
                .unwrap_or_else(|| format!("Discovery returned status={status}"));
            return Ok(self.discover_failed(&status, &error, &format!("Discovery failed: {error}")));
        }

        let raw_jobs: &[Value] = parsed.get("jobs").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
        let profile = (self.deps.profile)();
        let scored: Vec<NewJob> =
            self.jobs.jobs_from_discovery(raw_jobs, &portal, &target_url, &target_name, cap as usize, &profile);
        let counts = if scored.is_empty() { Default::default() } else { self.deps.db.upsert_jobs(&scored)? };
        let res = reply(json!({
            "ok": true, "status": "ok", "portal": portal, "query_name": target_name,
            "inserted": counts.inserted, "updated": counts.updated, "jobs": scored, "error": "",
        }));
        self.st().last_discover_result = Some(reply(json!({
            "ok": true, "status": "ok", "portal": portal, "query_name": target_name,
            "inserted": counts.inserted, "updated": counts.updated, "count": scored.len(),
            "finished_at": now_iso(),
        })));
        self.set_event(&format!(
            "Discovery done ({portal}): {} roles ({} new, {} updated).",
            scored.len(),
            counts.inserted,
            counts.updated
        ));
        Ok(res)
    }

    /// `_discover_failed(status, error, event)`: a failed discovery, remembered for the status page and
    /// shown as the last event.
    fn discover_failed(&self, status: &str, error: &str, event: &str) -> Reply {
        let res = discover_failure(status, error);
        self.st().last_discover_result = Some(res.clone());
        self.set_event(event);
        res
    }

    /// `discover_portal_async(...)`: search a portal in a background thread.
    pub fn discover_portal_async(self: &Arc<Self>, request: &DiscoverRequest) -> Reply {
        let engine = norm_engine(&request.engine);
        if let Some(busy) = self.claim(Claim { discover: true, engine: Some(&engine), ..Claim::default() }) {
            return refuse(busy);
        }
        let portal_given = if request.portal.is_empty() { "kariyer" } else { &request.portal };
        let answer = reply(json!({
            "ok": true,
            "started": true,
            "portal": py_strip(portal_given).to_lowercase(),
            "query_name": if request.query_name.is_empty() { &request.portal } else { &request.query_name },
        }));
        let job = request.clone();
        match self.spawn_claimed(format!("discover-{}", request.portal), move |me| {
            if let Err(e) = me.discover(&job, true) {
                me.discover_failed("failed", &e.to_string(), &format!("Discovery failed: {e}"));
            }
        }) {
            Ok(()) => answer,
            Err(e) => refuse(e.to_string()),
        }
    }

    // ------------------------------------------------------------------
    // Career pages the user added
    // ------------------------------------------------------------------

    /// `career_pages()`.
    pub fn career_pages(&self) -> Vec<CareerPage> {
        self.pages.all()
    }

    /// `add_career_page(url, apply_all)`: save it and read it now (or in the next round if busy).
    pub fn add_career_page(self: &Arc<Self>, url: &Value, apply_all: bool) -> Reply {
        let clean = match self.jobs.clean_page_url(url) {
            Ok(clean) => clean,
            Err(e) => return refuse(e.to_string()),
        };
        match self.pages.save(&clean, apply_all) {
            Ok(error) if !error.is_empty() => return refuse(error),
            Ok(_) => {}
            Err(e) => return refuse(e.to_string()),
        }
        let res = self.read_career_page_async(&clean);
        let started = res.get("ok").is_some_and(truthy);
        let note = if started { String::new() } else { str_or_empty(res.get("error")) };
        reply(json!({"ok": true, "started": started, "note": note}))
    }

    /// `remove_career_page(url)`. Its jobs stay in the job list.
    pub fn remove_career_page(&self, url: &str) -> Reply {
        match self.pages.remove(url) {
            Ok(()) => reply(json!({"ok": true})),
            Err(e) => refuse(e.to_string()),
        }
    }

    /// `read_career_page_async(url)`.
    pub fn read_career_page_async(self: &Arc<Self>, url: &str) -> Reply {
        if self.pages.find(url).is_none() {
            return refuse("This career page is not saved.");
        }
        let problem = self.browser_problem();
        if !problem.is_empty() {
            return refuse(problem);
        }
        if let Some(busy) = self.claim(Claim { discover: true, engine: Some("playwright_mcp"), ..Claim::default() }) {
            return refuse(busy);
        }
        let url = url.to_string();
        match self.spawn_claimed("career-page".into(), move |me| {
            me.read_career_page(&url);
        }) {
            Ok(()) => reply(json!({"ok": true, "started": true})),
            Err(e) => refuse(e.to_string()),
        }
    }

    /// `_read_career_page(url)`: read a page's jobs into the job list and record how it went. The
    /// caller holds the claim.
    fn read_career_page(&self, url: &str) -> Reply {
        self.st().reading_page = url.to_string();
        let res = self.try_read_career_page(url).unwrap_or_else(|e| {
            let message = take_chars(&format!("Could not read the page. {e}"), 300).to_string();
            self.change_page(url, vec![("read_at", json!(unix_now())), ("message", json!(message))]);
            reply(json!({"ok": false, "status": "failed", "error": e.to_string()}))
        });
        self.st().reading_page = String::new();
        res
    }

    fn try_read_career_page(&self, url: &str) -> Result<Reply> {
        let host =
            giga_core::pyurl::urlsplit(url)?.hostname().filter(|h| !h.is_empty()).unwrap_or_else(|| url.to_string());
        let request = DiscoverRequest {
            portal: CAREER_PAGE.into(),
            query_url: url.into(),
            query_name: host,
            max_jobs: 40,
            engine: "playwright_mcp".into(),
        };
        let res = self.discover(&request, false)?;
        if !res.get("ok").is_some_and(truthy) {
            let status = str_or_empty(res.get("status"));
            let limit = str_or_empty(res.get("limit"));
            let message = match status.as_str() {
                "paused_login" => "The page asks you to sign in.".to_string(),
                "paused_captcha" => "The page showed a robot test.".to_string(),
                _ if !limit.is_empty() => limit.clone(),
                _ => {
                    take_chars(&format!("Could not read the page. {}", str_or_empty(res.get("error"))), 300).to_string()
                }
            };
            // A usage limit or the user's Stop is not the page's fault, so it is read again in the next round.
            let again = !limit.is_empty() || self.stop.is_set();
            let mut changes = vec![("message", json!(message))];
            if !again {
                changes.push(("read_at", json!(unix_now())));
            }
            self.change_page(url, changes);
            return Ok(res);
        }
        let jobs = res.get("jobs").and_then(Value::as_array).cloned().unwrap_or_default();
        if self.pages.find(url).is_some_and(|p| p.apply_all) {
            let found: HashSet<String> = jobs.iter().map(|j| str_or_empty(j.get("external_id"))).collect();
            for job in self.deps.db.list_jobs("new", "", "", 0, "", 100_000)? {
                if found.contains(&job.external_id) {
                    self.deps.db.update_job(
                        job.id,
                        &JobUpdate { status: Some("shortlisted".into()), ..JobUpdate::default() },
                    )?;
                }
            }
        }
        let inserted = res.get("inserted").cloned().unwrap_or(json!(0));
        self.change_page(
            url,
            vec![
                ("read_at", json!(unix_now())),
                ("found", json!(jobs.len())),
                ("new", inserted),
                ("message", json!("")),
            ],
        );
        Ok(res)
    }

    /// `self._pages.change(url, **changes)`; a failed write is logged (the page is read again later).
    fn change_page(&self, url: &str, changes: Vec<(&str, Value)>) {
        let changes: Map<String, Value> = changes.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        if let Err(e) = self.pages.change(url, &changes) {
            tracing::warn!("career page {url}: {e}");
        }
    }

    // ------------------------------------------------------------------
    // The user's own LinkedIn and Kariyer.net profiles
    // ------------------------------------------------------------------

    /// `site_profiles()`: the last check of each site (linkedin, kariyer).
    pub fn site_profiles(&self) -> IndexMap<String, SiteProfile> {
        let saved = read_json_object(&self.profiles_path);
        SITES
            .iter()
            .map(|site| {
                let profile = match saved.get(site.key) {
                    Some(Value::Object(map)) if !map.is_empty() => {
                        let mut merged = reply(serde_json::to_value(SiteProfile::default()).unwrap_or_default());
                        for (k, v) in map {
                            merged.insert(k.clone(), v.clone());
                        }
                        serde_json::from_value(Value::Object(merged)).unwrap_or_default()
                    }
                    _ => SiteProfile::default(),
                };
                (site.key.to_string(), profile)
            })
            .collect()
    }

    /// `_save_site(site, **changes)`: update the saved result of one site's profile check.
    fn save_site(&self, site: &str, change: impl FnOnce(&mut SiteProfile)) {
        let mut profiles = self.site_profiles();
        if let Some(profile) = profiles.get_mut(site) {
            change(profile);
        }
        if let Err(e) = atomic_write_json(&self.profiles_path, &profiles) {
            tracing::warn!("could not save {}: {e}", self.profiles_path.display());
        }
    }

    /// `profile_task_async(site, approved)`: check a site's profile, or enter the approved changes.
    pub fn profile_task_async(self: &Arc<Self>, site: &str, approved: Option<&[Value]>) -> Reply {
        let Some(info) = giga_jobs::profile_sync::site(site) else {
            return refuse("Choose LinkedIn or Kariyer.net.");
        };
        let mut todo: Vec<ProfileChange> = Vec::new();
        if let Some(approved) = approved {
            let text_for = |id: i64| -> Option<String> {
                // `{a.get("id"): ... for a in approved}`: the last entry with this id wins.
                approved
                    .iter()
                    .rev()
                    .filter_map(Value::as_object)
                    .find(|a| same_id(a.get("id"), id))
                    .map(|a| take_chars(py_strip(&str_or_empty(a.get("new"))), MAX_TEXT).to_string())
            };
            let saved = self.site_profiles().get(site).cloned().unwrap_or_default();
            for change in saved.changes {
                if let Some(text) = text_for(change.id).filter(|t| !t.is_empty())
                    && change.state != "saved"
                {
                    todo.push(ProfileChange { new: text, ..change });
                }
            }
            if todo.is_empty() {
                return refuse("Select at least one change.");
            }
        }
        let problem = self.browser_problem();
        if !problem.is_empty() {
            return refuse(problem);
        }
        if let Some(busy) = self.claim(Claim {
            discover: true,
            engine: Some("playwright_mcp"),
            profile_task: Some(info.name),
            ..Claim::default()
        }) {
            return refuse(busy);
        }
        match self.spawn_claimed(format!("profile-{site}"), move |me| {
            let done = if todo.is_empty() { me.check_site(info) } else { me.fill_site(info, &todo) };
            if let Err(message) = done {
                me.save_site(info.key, |p| {
                    p.status = "failed".into();
                    p.message = message.clone();
                });
                me.set_event(&format!("{} profile: {message}", info.name));
            }
            me.st().profile_task = String::new();
        }) {
            Ok(()) => reply(json!({"ok": true, "started": true})),
            Err(e) => {
                self.st().profile_task = String::new();
                refuse(e.to_string())
            }
        }
    }

    /// `_run_profile_worker(prompt, timeout)`: run one browser task. Returns its status, a message
    /// for the user, and the worker's answer; `Err` with the message when the worker could not run.
    fn run_profile_worker(&self, prompt: &str, timeout: u64) -> Result<(String, String, Map<String, Value>), String> {
        let shot_dir = self.screenshots_root.join("profile");
        fs::create_dir_all(&shot_dir).map_err(|e| e.to_string())?;
        let ran = {
            let _browser = lock_or_recover(&self.browser_lock);
            self.run_worker(prompt, &shot_dir, "playwright_mcp", Some(timeout))
        };
        let _ = fs::remove_dir_all(&shot_dir); // pictures of the user's own profile are not needed
        let WorkerResult { code, stdout, stderr } = ran.map_err(|e| e.message().to_string())?;
        let Some(parsed) = parse_tagged_json(&stdout, PROFILE_RESULT_START, PROFILE_RESULT_END) else {
            let limit = self.note_limit(&format!("{stdout}\n{stderr}"));
            let message = if !limit.is_empty() {
                limit
            } else if code == 124 {
                "It took too long.".into()
            } else {
                "The worker stopped without a result.".into()
            };
            return Ok(("failed".into(), message, Map::new()));
        };
        let reported = parsed.get("status").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "failed".into());
        let status = py_strip(&reported).to_lowercase();
        let message = match status.as_str() {
            "ok" => String::new(),
            "paused_login" => {
                "You are not signed in. Press Login Browser, sign in, close that window and try again.".into()
            }
            "paused_captcha" => {
                "The site showed a robot test. Open it through Login Browser, pass the test yourself and try again."
                    .into()
            }
            _ => {
                let text = parsed
                    .get("message")
                    .filter(|v| truthy(v))
                    .map(py_str)
                    .unwrap_or_else(|| "It did not work.".into());
                take_chars(&text, 500).to_string()
            }
        };
        Ok((status, message, parsed))
    }

    /// `_check_site(site)`: read the user's profile on `site` and save the suggested changes. Writes
    /// nothing on the site.
    fn check_site(&self, site: &'static Site) -> Result<(), String> {
        self.set_event(&format!("Reading your {} profile", site.name));
        let qa = self.qa_bank();
        let answers = qa.auto_answers().cloned().unwrap_or_default();
        let prompt = self.jobs.build_check_prompt(site, &(self.deps.profile)(), &answers);
        let (status, message, answer) = self.run_profile_worker(&prompt, 600)?;
        if status == "ok" {
            let changes = self.jobs.clean_changes(answer.get("changes"));
            self.save_site(site.key, |p| {
                p.status = status.clone();
                p.message = String::new();
                p.checked_at = now_iso();
                p.changes = changes;
            });
        } else {
            self.save_site(site.key, |p| {
                p.status = status.clone();
                p.message = message.clone(); // the previous list stays
            });
        }
        let event = if message.is_empty() { format!("Checked your {} profile", site.name) } else { message };
        self.set_event(&event);
        Ok(())
    }

    /// `_fill_site(site, todo)`: enter the changes the user approved on `site` and record which were saved.
    fn fill_site(&self, site: &'static Site, todo: &[ProfileChange]) -> Result<(), String> {
        self.set_event(&format!("Filling in your {} profile", site.name));
        let timeout = (240 + 120 * todo.len() as u64).min(1800);
        let (status, message, answer) = self.run_profile_worker(&self.jobs.build_fill_prompt(site, todo), timeout)?;
        let results: Vec<&Map<String, Value>> = answer
            .get("results")
            .and_then(Value::as_array)
            .map(|r| r.iter().filter_map(Value::as_object).collect())
            .unwrap_or_default();
        let mut changes = self.site_profiles().get(site.key).cloned().unwrap_or_default().changes;
        for change in &mut changes {
            let Some(approved) = todo.iter().find(|c| c.id == change.id) else {
                continue;
            };
            // `{r.get("id"): r for r in results}`: the last result with this id wins.
            let result = results.iter().rev().find(|r| same_id(r.get("id"), change.id));
            let done = result.is_some_and(|r| !r.is_empty() && r.get("done") == Some(&Value::Bool(true)));
            change.new = approved.new.clone();
            change.state = if done { "saved" } else { "failed" }.into();
            change.detail = if done {
                String::new()
            } else {
                // Without a report it may have been saved before the worker stopped.
                let detail = result
                    .and_then(|r| r.get("detail"))
                    .filter(|v| truthy(v))
                    .map(py_str)
                    .unwrap_or_else(|| "Not confirmed. Look at your profile before you try again.".into());
                take_chars(&detail, 500).to_string()
            };
        }
        let saved = changes.iter().filter(|c| todo.iter().any(|t| t.id == c.id) && c.state == "saved").count();
        self.save_site(site.key, |p| {
            p.status = status.clone();
            p.message = message.clone();
            p.changes = changes;
        });
        let event = if message.is_empty() {
            format!("{} profile: {saved} of {} changes saved", site.name, todo.len())
        } else {
            message
        };
        self.set_event(&event);
        Ok(())
    }
}

/// `_playwright_target(cfg)`: the browser to launch (or the live login browser to attach to) for
/// Playwright MCP.
fn playwright_target(host: Arc<dyn Host>, profile_dir: PathBuf) -> PlaywrightTarget {
    Arc::new(move |cfg: &AutomationConfig| {
        let cdp = host.cdp_endpoint();
        if cdp.is_none() {
            let (locked, reason) = host.profile_lock(&profile_dir);
            if locked {
                return Err(Error::runtime(format!("{reason} {CLOSE_BROWSER_HINT} before running automation.")));
            }
        }
        let exe = host.find_browser(&cfg.preferred_browser());
        if exe.is_none() && cdp.is_none() {
            return Err(Error::runtime("No Brave/Chromium browser executable found for Playwright MCP."));
        }
        Ok((exe, cdp))
    })
}

/// How long [`AutoApplyManager::wait_until_idle`] polls between looks.
const IDLE_POLL: Duration = Duration::from_millis(10);

impl AutoApplyManager {
    /// Waits until no task holds the browser, at most `timeout`. True if it is idle (the CLI waits
    /// for a batch this way; tests use it too).
    pub fn wait_until_idle(&self, timeout: Duration) -> bool {
        let end = std::time::Instant::now() + timeout;
        loop {
            {
                let st = self.st();
                if !st.running && !st.discover_running {
                    return true;
                }
            }
            if std::time::Instant::now() >= end {
                return false;
            }
            std::thread::sleep(IDLE_POLL);
        }
    }
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
