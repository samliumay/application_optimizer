//! Rows of the database and the values the routes send, with the JSON shape of the Python app.
//!
//! Field order is the column order of `SELECT *` on a database made by the Python app (columns added
//! by `ALTER TABLE` come last), with the parsed JSON columns appended at the end, as `_row_to_dict` and
//! `_run_row_to_dict` do. JavaScript does not care about key order; it is kept so that responses can
//! be diffed against the Python app's line by line.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Job statuses (`db.VALID_STATUSES`).
pub const VALID_STATUSES: [&str; 7] = ["new", "shortlisted", "applied", "interview", "offer", "rejected", "skipped"];

/// Run statuses (`db.VALID_RUN_STATUSES`), in this order (the CLI prints them).
pub const VALID_RUN_STATUSES: [&str; 12] = [
    "queued",
    "running",
    "paused_review",
    "paused_captcha",
    "paused_login",
    "paused_question",
    "paused_unverified",
    "applied",
    "already_applied",
    "skipped",
    "failed",
    "cancelled",
];

/// Runs waiting for the user (`db.PAUSED_RUN_STATUSES`).
pub const PAUSED_RUN_STATUSES: [&str; 5] =
    ["paused_review", "paused_captcha", "paused_login", "paused_question", "paused_unverified"];

/// Runs that are not over (`db.ACTIVE_RUN_STATUSES`).
pub const ACTIVE_RUN_STATUSES: [&str; 7] =
    ["queued", "running", "paused_review", "paused_captcha", "paused_login", "paused_question", "paused_unverified"];

/// `db.SOURCE_ATS_MAP`: a source name in a filter and the `ats` values it stands for.
pub const SOURCE_ATS_MAP: [(&str, &[&str]); 4] = [
    ("ats", &["greenhouse", "lever", "ashby", "workable", "smartrecruiters", "recruitee", "personio", "teamtailor"]),
    ("linkedin", &["linkedin"]),
    ("kariyer", &["kariyer"]),
    ("baykar", &["baykar"]),
];

pub const NATO_ATS: &str = "nato_unjobnet";
pub const NATO_LIST_MIN_SCORE: i64 = 35;
pub const QUIET_AFTER_DAYS: i64 = 14;
pub const EASY_APPLY_TAG: &str = "[Easy Apply]";

/// A row of `jobs` (`JobDB._row_to_dict`): every column, with `reasons_json` parsed into `reasons`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: i64,
    pub external_id: String,
    pub company: String,
    pub ats: String,
    pub title: String,
    pub location: String,
    pub region: String,
    pub url: String,
    pub description: String,
    pub score: i64,
    pub track: String,
    pub tier: String,
    pub cv_path: String,
    pub status: String,
    pub notes: String,
    pub claude_analysis: String,
    pub claude_draft: String,
    pub created_at: String,
    pub updated_at: String,
    pub applied_at: String,
    pub human_reason: String,
    pub human_detail: String,
    pub prepared: String,
    pub interview_at: String,
    pub cv_advice: String,
    /// `json.loads(reasons_json)`, or `[]` if it does not parse. Normally a list of strings.
    pub reasons: Value,
}

/// A job for `JobDB::upsert_jobs`: what the harvester, discovery and the manual form produce.
///
/// The defaults are those of `upsert_jobs`' `j.get(key, default)`. Extra keys (`company_tier`,
/// `easy_apply`, `nato_grade`, `is_temp`, ...) are not stored but are part of route answers
/// (`/api/jobs/manual` returns the record, discovery returns its jobs), so they are kept in `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewJob {
    pub external_id: String,
    pub company: String,
    #[serde(default = "default_ats")]
    pub ats: String,
    pub title: String,
    #[serde(default)]
    pub location: String,
    #[serde(default = "default_region")]
    pub region: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_score")]
    pub score: i64,
    #[serde(default = "default_track")]
    pub track: String,
    #[serde(default = "default_tier")]
    pub tier: String,
    #[serde(default)]
    pub cv_path: String,
    #[serde(default)]
    pub reasons: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn default_ats() -> String {
    "manual".into()
}
fn default_region() -> String {
    "Global".into()
}
fn default_score() -> i64 {
    50
}
fn default_track() -> String {
    "software".into()
}
fn default_tier() -> String {
    "global".into()
}

/// What `score_and_route` adds to a job: score, best track, tier, the CV to send and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Score {
    pub score: i64,
    pub track: String,
    pub tier: String,
    pub cv_path: String,
    pub reasons: Vec<String>,
}

/// `upsert_jobs`' answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertCounts {
    pub inserted: i64,
    pub updated: i64,
}

/// What [`crate::db::JobDb::import_history`] did with the sent jobs of an older database.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportCounts {
    /// Sent jobs (applied, interview, offer, rejected) found in the older database.
    pub found: i64,
    /// Added as new rows.
    pub inserted: i64,
    /// Already here but not sent yet: now marked with the older status.
    pub marked: i64,
    /// Already here and sent: only an earlier `applied_at` or the note was added.
    pub dated: i64,
    /// Nothing to change (imported before).
    pub unchanged: i64,
}

/// A row of `automation_runs` joined with its job (`JobDB._run_row_to_dict`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: i64,
    pub job_id: i64,
    pub portal: String,
    pub mode: String,
    /// The browser tools: "playwright_mcp" or "chrome".
    pub engine: String,
    /// The AI engine that ran it: "claude" or "antigravity"; empty for runs from before it was kept.
    #[serde(default)]
    pub ai_engine: String,
    pub status: String,
    pub cv_used: String,
    pub started_at: String,
    pub finished_at: String,
    pub question_needed: String,
    pub human_answer: String,
    pub confirmation_text: String,
    pub error_message: String,
    /// Left out of lists (`with_raw=False`); present in `get_run`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<String>,
    pub archived: i64,
    /// From the joined job; `null` when the job is gone (LEFT JOIN).
    pub company: Option<String>,
    pub title: Option<String>,
    pub url: Option<String>,
    pub location: Option<String>,
    pub ats: Option<String>,
    pub steps: Vec<Value>,
    pub filled_fields: Map<String, Value>,
    pub screenshots: Vec<Value>,
}

/// `JobDB.stats()`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub total: i64,
    pub high_match: i64,
    pub tr_count: i64,
    pub nato_count: i64,
    pub by_status: IndexMap<String, i64>,
    pub by_track: IndexMap<String, i64>,
    pub applied_today: i64,
    pub paused_runs: i64,
}

/// One entry of `/api/applications` (`JobDB.list_applications`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Application {
    pub id: i64,
    pub company: String,
    pub title: String,
    pub location: String,
    pub url: String,
    pub status: String,
    pub applied_at: String,
    pub interview_at: String,
    pub notes: String,
    pub cv_path: String,
    pub quiet: bool,
}

/// A job on the "Apply yourself" list (`list_human_jobs`): the job plus its NATO closing date.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HumanJob {
    #[serde(flatten)]
    pub job: Job,
    /// `YYYY-MM-DD` or "".
    pub closes: String,
}

/// `JobDB.summary()`: the last 24 hours and the next 7 days.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub runs: IndexMap<String, i64>,
    pub sent: Vec<SentItem>,
    pub human: i64,
    pub closing: Vec<ClosingItem>,
    pub interviews: Vec<InterviewItem>,
    pub quiet: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentItem {
    pub company: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosingItem {
    pub title: String,
    pub closes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterviewItem {
    pub company: String,
    pub title: String,
    pub at: String,
}

/// The fields `JobDB.update_job` may change. `None` leaves a field alone.
///
/// Setting any `status` or `human_reason` also sets `human_reason`/`human_detail` (to the given
/// values or ""), which takes the job off the "Apply yourself" list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobUpdate {
    pub status: Option<String>,
    pub notes: Option<String>,
    pub claude_analysis: Option<String>,
    pub claude_draft: Option<String>,
    pub human_reason: Option<String>,
    pub human_detail: String,
    pub prepared: Option<String>,
    pub interview_at: Option<String>,
    pub cv_advice: Option<String>,
}

/// The fields `JobDB.update_run` may change. `None` leaves a field alone.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunUpdate {
    pub status: Option<String>,
    pub steps: Option<Vec<Value>>,
    pub filled_fields: Option<Map<String, Value>>,
    pub screenshots: Option<Vec<String>>,
    pub question_needed: Option<String>,
    pub human_answer: Option<String>,
    pub confirmation_text: Option<String>,
    pub error_message: Option<String>,
    pub raw_output: Option<String>,
    pub mode: Option<String>,
    /// "claude" or "antigravity".
    pub ai_engine: Option<String>,
    /// Sets `finished_at` to now.
    pub mark_finished: bool,
}

/// A test on a job, used by the queue: `skip` drops a job, `wanted` lowers the score it needs.
pub type JobTest<'a> = &'a (dyn Fn(&Job) -> bool + Send + Sync);

/// A new score for a job, used by the queue preview to rank jobs by today's scorer without saving it.
pub type Rescore<'a> = &'a (dyn Fn(&Job) -> Score + Send + Sync);

/// The arguments of `JobDB.get_queue_candidates`, with Python's defaults.
#[derive(Clone)]
pub struct QueueFilter<'a> {
    /// `None` or empty: every source. Names from [`SOURCE_ATS_MAP`] expand to their `ats` values.
    pub sources: Option<Vec<String>>,
    pub min_score: i64,
    pub only_shortlisted: bool,
    pub limit: usize,
    /// 0: no limit.
    pub max_per_company: i64,
    pub max_failures: i64,
    /// "all", "turkey_first" or "turkey".
    pub region: String,
    pub easy_apply_first: bool,
    /// `None`: same as `min_score`.
    pub kariyer_min_score: Option<i64>,
    pub skip: Option<JobTest<'a>>,
    pub wanted: Option<JobTest<'a>>,
    pub wanted_min_score: i64,
    /// `Some`: score every job again with this before the score rules (nothing is saved).
    pub rescore: Option<Rescore<'a>>,
}

impl Default for QueueFilter<'_> {
    fn default() -> Self {
        Self {
            sources: None,
            min_score: 65,
            only_shortlisted: false,
            limit: 10,
            max_per_company: 0,
            max_failures: 2,
            region: "all".into(),
            easy_apply_first: false,
            kariyer_min_score: None,
            skip: None,
            wanted: None,
            wanted_min_score: 0,
            rescore: None,
        }
    }
}

impl std::fmt::Debug for QueueFilter<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueueFilter")
            .field("sources", &self.sources)
            .field("min_score", &self.min_score)
            .field("limit", &self.limit)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}
