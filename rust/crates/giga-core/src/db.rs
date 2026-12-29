//! The SQLite database `data/applications.db` (`core/db.py`): jobs, and the automation runs that
//! applied to them.
//!
//! The schema is exactly the Python app's (docs/rust-port/inventory.md, "Database"), created on first
//! use and upgraded with `ALTER TABLE ... ADD COLUMN`, so the Rust and the Python app can use the same
//! file. All timestamps are UTC ISO strings that sort as text ([`crate::time`]).
//!
//! Like Python, every call opens its own connection (any thread may call), with a 5 second busy
//! timeout (Python's `sqlite3.connect` default) and one transaction per call (`with conn:`).

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::error::Result;
use crate::models::{
    Application, HumanJob, Job, JobUpdate, NewJob, QueueFilter, Run, RunUpdate, Stats, Summary, UpsertCounts,
};

/// The SQL behind the Turkey filter and count (`db.TURKEY_SQL`); the list and the counts must agree.
pub const TURKEY_SQL: &str = "(lower(location) LIKE '%turkey%' OR lower(location) LIKE '%türkiye%' OR lower(location) LIKE '%ankara%' OR lower(location) LIKE '%istanbul%' OR lower(location) LIKE '%izmir%')";
/// The SQL behind the NATO filter and count (`db.NATO_SQL`).
pub const NATO_SQL: &str = "(region = 'NATO' OR tier = 'nato' OR ats = 'nato_unjobnet')";

/// `db.OLD_SKIP_REASONS`: messages of runs that ended before jobs had `human_reason`; used once, when
/// the column is added, to fill it in.
pub const OLD_SKIP_REASONS: [(&str, &str); 4] = [
    ("paused_captcha", "Skipped: the site showed a CAPTCHA."),
    ("paused_login", "Skipped: the site asked for a login."),
    ("paused_unverified", "Skipped: the worker stopped before confirming, so it may already be sent."),
    ("paused_question", "Skipped: the form needs answers only you can give."),
];

/// `from_chosen_page(job)`: a job from a career page where the user asked to apply to everything.
pub fn from_chosen_page(job: &Job) -> bool {
    job.ats == "career_page" && job.status == "shortlisted"
}

/// `closing_date(job)`: a NATO vacancy's deadline (`Closing: 5 Jan 2027`) as `YYYY-MM-DD`, or "".
pub fn closing_date(description: &str) -> String {
    let _ = description;
    todo!("WP1: db.closing_date")
}

/// `is_easy_apply(job)`: a LinkedIn job that can be applied to inside LinkedIn.
pub fn is_easy_apply(job: &Job) -> bool {
    job.ats == "linkedin" && job.description.starts_with(crate::models::EASY_APPLY_TAG)
}

/// `is_turkey_job(job)`: every Kariyer.net and Baykar job, and jobs whose location is in Turkey.
pub fn is_turkey_job(job: &Job) -> bool {
    let _ = job;
    todo!("WP1: db.is_turkey_job (TURKEY_RE on the folded location)")
}

/// The database. Cheap to clone; each call opens its own connection.
#[derive(Debug, Clone)]
pub struct JobDb {
    path: PathBuf,
}

impl JobDb {
    /// Opens (and if needed creates or upgrades) the database at `path`. The folder is created.
    pub fn open(path: &Path) -> Result<Self> {
        let _ = path;
        todo!("WP1: JobDB.__init__ + _init_schema (exact SQL, column upgrades, OLD_SKIP_REASONS backfill)")
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A new connection with Python's settings (5 s busy timeout).
    pub fn connect(&self) -> Result<Connection> {
        todo!("WP1: sqlite3.connect(path) equivalent")
    }

    /// Insert new jobs and refresh known ones (matched by `external_id`); the user's status, notes and
    /// texts are kept, and a stored `[Easy Apply]` tag survives a public search that cannot see it.
    pub fn upsert_jobs(&self, jobs: &[NewJob]) -> Result<UpsertCounts> {
        let _ = jobs;
        todo!("WP1: JobDB.upsert_jobs")
    }

    /// Jobs for the job list, best first. `status` "" hides skipped jobs; "all" shows them.
    /// `region`: "all", "TR", "NATO", "EMEA" or a region value.
    pub fn list_jobs(
        &self,
        status: &str,
        track: &str,
        region: &str,
        min_score: i64,
        search: &str,
        limit: i64,
    ) -> Result<Vec<Job>> {
        let _ = (status, track, region, min_score, search, limit);
        todo!("WP1: JobDB.list_jobs")
    }

    pub fn get_job(&self, job_id: i64) -> Result<Option<Job>> {
        let _ = job_id;
        todo!("WP1: JobDB.get_job")
    }

    /// Change some fields of a job and return it. `Error::Value("Invalid status: x")` for a bad
    /// status; an `interview_at` that is not ISO 8601 is Python's `fromisoformat` `ValueError`.
    pub fn update_job(&self, job_id: i64, update: &JobUpdate) -> Result<Option<Job>> {
        let _ = (job_id, update);
        todo!("WP1: JobDB.update_job")
    }

    /// Jobs the user has to finish: skipped at a gate, plus open NATO vacancies (closed ones left out).
    pub fn list_human_jobs(&self) -> Result<Vec<HumanJob>> {
        todo!("WP1: JobDB.list_human_jobs")
    }

    /// Point jobs not applied to yet at the CVs the user has just chosen.
    pub fn reroute_cvs(&self, cvs: &serde_json::Map<String, serde_json::Value>, master_cv: &str) -> Result<()> {
        let _ = (cvs, master_cv);
        todo!("WP1: JobDB.reroute_cvs")
    }

    /// Everything applied to, newest first, with whether it has been quiet for 14 days.
    pub fn list_applications(&self) -> Result<Vec<Application>> {
        todo!("WP1: JobDB.list_applications")
    }

    /// The last 24 hours and the next 7 days.
    pub fn summary(&self) -> Result<Summary> {
        todo!("WP1: JobDB.summary")
    }

    /// Counts for the dashboard.
    pub fn stats(&self) -> Result<Stats> {
        todo!("WP1: JobDB.stats")
    }

    /// A new run for a job, in status `queued`.
    pub fn create_run(&self, job_id: i64, portal: &str, mode: &str, engine: &str, cv_used: &str) -> Result<Run> {
        let _ = (job_id, portal, mode, engine, cv_used);
        todo!("WP1: JobDB.create_run")
    }

    /// Change some fields of a run and return it. `Error::Value("Invalid run status: x")`.
    pub fn update_run(&self, run_id: i64, update: &RunUpdate) -> Result<Option<Run>> {
        let _ = (run_id, update);
        todo!("WP1: JobDB.update_run")
    }

    /// One run with its raw output and its job's company, title, address, location and ats.
    pub fn get_run(&self, run_id: i64) -> Result<Option<Run>> {
        let _ = run_id;
        todo!("WP1: JobDB.get_run")
    }

    /// Recent runs that are not archived, newest first, without raw output.
    /// `Error::Value("Invalid run status: x")` for an unknown status.
    pub fn list_runs(&self, status: &str, limit: i64) -> Result<Vec<Run>> {
        let _ = (status, limit);
        todo!("WP1: JobDB.list_runs")
    }

    /// Runs waiting for the user (the "Needs you" list).
    pub fn list_paused_runs(&self) -> Result<Vec<Run>> {
        todo!("WP1: JobDB.list_paused_runs")
    }

    /// Applications sent today (local day), which the daily limit counts.
    pub fn count_automated_applied_today(&self) -> Result<i64> {
        todo!("WP1: JobDB.count_automated_applied_today")
    }

    /// The best jobs to apply to next (see `get_queue_candidates` in db.py for every rule).
    pub fn get_queue_candidates(&self, filter: &QueueFilter<'_>) -> Result<Vec<Job>> {
        let _ = filter;
        todo!("WP1: JobDB.get_queue_candidates")
    }

    /// The oldest queued run.
    pub fn next_queued_run(&self) -> Result<Option<Run>> {
        todo!("WP1: JobDB.next_queued_run")
    }

    /// True if another run of the same job ended as sent, skipped or maybe sent after `run` was created.
    pub fn handled_by_another_run(&self, run: &Run) -> Result<bool> {
        let _ = run;
        todo!("WP1: JobDB.handled_by_another_run")
    }

    /// Settle runs left `queued`/`running` by a process that is gone. Call only while holding the
    /// automation lock. Returns how many runs changed.
    pub fn recover_interrupted_runs(&self) -> Result<i64> {
        todo!("WP1: JobDB.recover_interrupted_runs")
    }

    /// Delete finished run records and return their ids. Today's submissions are blanked and archived,
    /// not deleted, because the daily limit counts them.
    pub fn clear_runs(&self, include_paused: bool) -> Result<Vec<i64>> {
        let _ = include_paused;
        todo!("WP1: JobDB.clear_runs")
    }

    /// The job tracker as CSV (skipped jobs left out), like Python's `csv.writer` (`\r\n` line ends,
    /// minimal quoting).
    pub fn export_csv(&self) -> Result<String> {
        todo!("WP1: JobDB.export_csv")
    }
}
