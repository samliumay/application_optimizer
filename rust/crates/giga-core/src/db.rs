//! The SQLite database `data/applications.db` (`core/db.py`): jobs, and the automation runs that
//! applied to them.
//!
//! The schema is exactly the Python app's (docs/rust-port/data.md), created on first use and upgraded
//! with `ALTER TABLE ... ADD COLUMN`, so the Rust and the Python app can use the same file. All
//! timestamps are UTC ISO strings that sort as text ([`crate::time`]).
//!
//! Like Python, every call opens its own connection (any thread may call), with a 5 second busy
//! timeout (Python's `sqlite3.connect` default) and one transaction per call (`with conn:`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use indexmap::IndexMap;
use regex::Regex;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags, Row, Transaction, params_from_iter};
use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::models::{
    ACTIVE_RUN_STATUSES, Application, ClosingItem, EASY_APPLY_TAG, HumanJob, ImportCounts, InterviewItem, Job,
    JobUpdate, NATO_ATS, NATO_LIST_MIN_SCORE, NewJob, PAUSED_RUN_STATUSES, QUIET_AFTER_DAYS, QueueFilter, Run,
    RunUpdate, SOURCE_ATS_MAP, Score, SentItem, Stats, Summary, UpsertCounts, VALID_RUN_STATUSES, VALID_STATUSES,
};
use crate::text::{casefold, fold, py_strip, take_chars};
use crate::time;

/// The SQL behind the Turkey filter and count (`db.TURKEY_SQL`); the list and the counts must agree.
pub const TURKEY_SQL: &str = "(lower(location) LIKE '%turkey%' OR lower(location) LIKE '%türkiye%' OR lower(location) LIKE '%ankara%' OR lower(location) LIKE '%istanbul%' OR lower(location) LIKE '%izmir%')";
/// The SQL behind the NATO filter and count (`db.NATO_SQL`).
pub const NATO_SQL: &str = "(region = 'NATO' OR tier = 'nato' OR ats = 'nato_unjobnet')";
/// The `EMEA` region filter of `list_jobs`, verbatim.
const EMEA_SQL: &str = "(region IN ('EU', 'TR', 'NATO') OR lower(location) LIKE '%europe%' OR lower(location) LIKE '%emea%' OR lower(location) LIKE '%remote%')";

/// `db.OLD_SKIP_REASONS`: messages of runs that ended before jobs had `human_reason`; used once, when
/// the column is added, to fill it in.
pub const OLD_SKIP_REASONS: [(&str, &str); 4] = [
    ("paused_captcha", "Skipped: the site showed a CAPTCHA."),
    ("paused_login", "Skipped: the site asked for a login."),
    ("paused_unverified", "Skipped: the worker stopped before confirming, so it may already be sent."),
    ("paused_question", "Skipped: the form needs answers only you can give."),
];

/// Columns added to `jobs` after the first release, in the order `_init_schema` adds them.
pub const ADDED_JOB_COLUMNS: [&str; 5] = ["human_reason", "human_detail", "prepared", "interview_at", "cv_advice"];

/// `CREATE TABLE jobs`, verbatim from `_init_schema` (whitespace included: SQLite stores the text).
pub const JOBS_SCHEMA: &str = "\n                CREATE TABLE IF NOT EXISTS jobs (\n                    id INTEGER PRIMARY KEY AUTOINCREMENT,\n                    external_id TEXT UNIQUE NOT NULL,\n                    company TEXT NOT NULL,\n                    ats TEXT NOT NULL,\n                    title TEXT NOT NULL,\n                    location TEXT NOT NULL,\n                    region TEXT NOT NULL,\n                    url TEXT NOT NULL,\n                    description TEXT NOT NULL,\n                    score INTEGER NOT NULL,\n                    track TEXT NOT NULL,\n                    tier TEXT NOT NULL,\n                    cv_path TEXT NOT NULL,\n                    reasons_json TEXT NOT NULL,\n                    status TEXT NOT NULL DEFAULT 'new',\n                    notes TEXT NOT NULL DEFAULT '',\n                    claude_analysis TEXT NOT NULL DEFAULT '',\n                    claude_draft TEXT NOT NULL DEFAULT '',\n                    created_at TEXT NOT NULL,\n                    updated_at TEXT NOT NULL,\n                    applied_at TEXT NOT NULL DEFAULT ''\n                )\n                ";
/// `CREATE TABLE automation_runs`, verbatim.
pub const RUNS_SCHEMA: &str = "\n                CREATE TABLE IF NOT EXISTS automation_runs (\n                    id INTEGER PRIMARY KEY AUTOINCREMENT,\n                    job_id INTEGER NOT NULL,\n                    portal TEXT NOT NULL,\n                    mode TEXT NOT NULL,\n                    engine TEXT NOT NULL DEFAULT 'playwright_mcp',\n                    status TEXT NOT NULL DEFAULT 'queued',\n                    cv_used TEXT NOT NULL DEFAULT '',\n                    started_at TEXT NOT NULL,\n                    finished_at TEXT NOT NULL DEFAULT '',\n                    steps_json TEXT NOT NULL DEFAULT '[]',\n                    filled_fields_json TEXT NOT NULL DEFAULT '{}',\n                    screenshots_json TEXT NOT NULL DEFAULT '[]',\n                    question_needed TEXT NOT NULL DEFAULT '',\n                    human_answer TEXT NOT NULL DEFAULT '',\n                    confirmation_text TEXT NOT NULL DEFAULT '',\n                    error_message TEXT NOT NULL DEFAULT '',\n                    raw_output TEXT NOT NULL DEFAULT '',\n                    FOREIGN KEY (job_id) REFERENCES jobs(id)\n                )\n                ";
/// The back-fill of `human_reason` from old skip notes, verbatim.
const BACKFILL_SQL: &str = "\n                        UPDATE jobs SET human_reason = ?, human_detail = trim(substr(notes, instr(notes, ?) + ?))\n                        WHERE status = 'skipped' AND instr(notes, ?) > 0\n                        ";
/// `db.TURKEY_RE`, matched against the folded location.
static TURKEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"t[uü]rk(ey|iye)|\b(istanbul|ankara|izmir|kocaeli|gebze|bursa|eski[sş]ehir|antalya|manisa|konya|tur)\b")
        .expect("a fixed pattern")
});
/// `db.HIDDEN_EMPLOYER_RE`: Turkish job sites hide some employers; these names are not one company.
static HIDDEN_EMPLOYER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(gizli|confidential|linkedin employer|kariyer employer)\b").expect("a fixed pattern")
});
static CLOSING_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Closing: (\d{1,2} [A-Z][a-z]{2} \d{4})").expect("a fixed pattern"));

/// `from_chosen_page(job)`: a job from a career page where the user asked to apply to everything.
pub fn from_chosen_page(job: &Job) -> bool {
    job.ats == "career_page" && job.status == "shortlisted"
}

/// `HIDDEN_EMPLOYER_RE.match(_fold(company))`: a hidden employer ("Gizli Şirket", "Confidential").
pub fn is_hidden_employer(company: &str) -> bool {
    HIDDEN_EMPLOYER_RE.is_match(&fold(company))
}

/// `closing_date(job)`: a NATO vacancy's deadline (`Closing: 5 Jan 2027`) as `YYYY-MM-DD`, or "".
///
/// Python reads the date with `strptime("%d %b %Y")`: the day is 1..31 with an optional leading zero,
/// the month an English abbreviation, and an impossible date (31 Feb) gives "".
pub fn closing_date(description: &str) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let Some(caps) = CLOSING_RE.captures(description) else {
        return String::new();
    };
    let mut parts = caps[1].split(' ');
    let (Some(d), Some(m), Some(y)) = (parts.next(), parts.next(), parts.next()) else {
        return String::new();
    };
    let ascii = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !ascii(d) || !ascii(y) {
        return String::new();
    }
    let (Ok(day), Ok(year)) = (d.parse::<u32>(), y.parse::<i32>()) else {
        return String::new();
    };
    let Some(month) = MONTHS.iter().position(|name| *name == m) else {
        return String::new();
    };
    // `%d` matches `3[01]|[12]\d|0[1-9]|[1-9]`: "00" and "0" are refused.
    if day == 0 || year < 1 {
        return String::new();
    }
    match jiff::civil::Date::new(year as i16, month as i8 + 1, day as i8) {
        Ok(date) => date.to_string(),
        Err(_) => String::new(),
    }
}

/// `is_easy_apply(job)`: a LinkedIn job that can be applied to inside LinkedIn.
pub fn is_easy_apply(job: &Job) -> bool {
    job.ats == "linkedin" && job.description.starts_with(EASY_APPLY_TAG)
}

/// `is_turkey_job(job)`: every Kariyer.net and Baykar job, and jobs whose location is in Turkey.
pub fn is_turkey_job(job: &Job) -> bool {
    job.ats == "kariyer" || job.ats == "baykar" || TURKEY_RE.is_match(&fold(&job.location))
}

/// A text column; NULL (from a LEFT JOIN) is `None`. Numbers stored in a text column read as text.
fn opt_text(row: &Row<'_>, name: &str) -> rusqlite::Result<Option<String>> {
    Ok(match row.get::<_, SqlValue>(name)? {
        SqlValue::Null => None,
        SqlValue::Integer(i) => Some(i.to_string()),
        SqlValue::Real(f) => Some(crate::pyjson::py_float_repr(f)),
        SqlValue::Text(s) => Some(s),
        SqlValue::Blob(b) => Some(String::from_utf8_lossy(&b).into_owned()),
    })
}

fn text_col(row: &Row<'_>, name: &str) -> rusqlite::Result<String> {
    Ok(opt_text(row, name)?.unwrap_or_default())
}

/// An integer column; a float stored there is truncated, as `int()` would.
fn int_col(row: &Row<'_>, name: &str) -> rusqlite::Result<i64> {
    Ok(match row.get::<_, SqlValue>(name)? {
        SqlValue::Integer(i) => i,
        SqlValue::Real(f) => f as i64,
        SqlValue::Text(s) => py_strip(&s).parse().unwrap_or(0),
        _ => 0,
    })
}

/// `JobDB._row_to_dict`: every column, `reasons_json` parsed into `reasons` (or `[]`).
fn job_from_row(row: &Row<'_>) -> rusqlite::Result<Job> {
    let reasons_json = text_col(row, "reasons_json")?;
    let reasons = serde_json::from_str::<Value>(&reasons_json).unwrap_or_else(|_| Value::Array(Vec::new()));
    Ok(Job {
        id: int_col(row, "id")?,
        external_id: text_col(row, "external_id")?,
        company: text_col(row, "company")?,
        ats: text_col(row, "ats")?,
        title: text_col(row, "title")?,
        location: text_col(row, "location")?,
        region: text_col(row, "region")?,
        url: text_col(row, "url")?,
        description: text_col(row, "description")?,
        score: int_col(row, "score")?,
        track: text_col(row, "track")?,
        tier: text_col(row, "tier")?,
        cv_path: text_col(row, "cv_path")?,
        status: text_col(row, "status")?,
        notes: text_col(row, "notes")?,
        claude_analysis: text_col(row, "claude_analysis")?,
        claude_draft: text_col(row, "claude_draft")?,
        created_at: text_col(row, "created_at")?,
        updated_at: text_col(row, "updated_at")?,
        applied_at: text_col(row, "applied_at")?,
        human_reason: text_col(row, "human_reason")?,
        human_detail: text_col(row, "human_detail")?,
        prepared: text_col(row, "prepared")?,
        interview_at: text_col(row, "interview_at")?,
        cv_advice: text_col(row, "cv_advice")?,
        reasons,
    })
}

/// `JobDB._run_row_to_dict`: the three JSON columns parsed (a wrong type or broken JSON gives the
/// empty default); `raw_output` only `with_raw`.
fn run_from_row(row: &Row<'_>, with_raw: bool) -> rusqlite::Result<Run> {
    let parse = |name: &str| -> rusqlite::Result<Option<Value>> {
        let raw = text_col(row, name)?;
        Ok(if raw.is_empty() { None } else { serde_json::from_str::<Value>(&raw).ok() })
    };
    let steps = match parse("steps_json")? {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    let filled_fields = match parse("filled_fields_json")? {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let screenshots = match parse("screenshots_json")? {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    Ok(Run {
        id: int_col(row, "id")?,
        job_id: int_col(row, "job_id")?,
        portal: text_col(row, "portal")?,
        mode: text_col(row, "mode")?,
        engine: text_col(row, "engine")?,
        ai_engine: text_col(row, "ai_engine")?,
        status: text_col(row, "status")?,
        cv_used: text_col(row, "cv_used")?,
        started_at: text_col(row, "started_at")?,
        finished_at: text_col(row, "finished_at")?,
        question_needed: text_col(row, "question_needed")?,
        human_answer: text_col(row, "human_answer")?,
        confirmation_text: text_col(row, "confirmation_text")?,
        error_message: text_col(row, "error_message")?,
        raw_output: if with_raw { Some(text_col(row, "raw_output")?) } else { None },
        archived: int_col(row, "archived")?,
        company: opt_text(row, "company")?,
        title: opt_text(row, "title")?,
        url: opt_text(row, "url")?,
        location: opt_text(row, "location")?,
        ats: opt_text(row, "ats")?,
        steps,
        filled_fields,
        screenshots,
    })
}

/// `",".join("?" for _ in items)`.
fn marks(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// The `SELECT` of a run joined with its job, as in `get_run` / `list_runs`.
const RUN_SELECT: &str = "SELECT r.*, j.company, j.title, j.url, j.location, j.ats
            FROM automation_runs r
            LEFT JOIN jobs j ON j.id = r.job_id";

/// The "Other feeds" names a source list had before the remote boards, and the boards' `ats` values.
const OLDER_OTHER_FEEDS: [&str; 2] = ["arbeitnow", "remotive"];
const REMOTE_BOARD_ATS: [&str; 3] = ["remoteok", "himalayas", "weworkremotely"];

/// Job statuses of an application that was sent; [`JobDb::import_history`] brings these over.
const SENT_STATUSES: [&str; 4] = ["applied", "interview", "offer", "rejected"];
const SENT_SQL: &str = "'applied', 'interview', 'offer', 'rejected'";

/// The skip reasons [`JobDb::requeue_skipped`] accepts.
pub const REQUEUE_REASONS: [&str; 2] = ["paused_login", "paused_captcha"];

/// The database. Cheap to clone; each call opens its own connection.
#[derive(Debug, Clone)]
pub struct JobDb {
    path: PathBuf,
}

impl JobDb {
    /// Opens (and if needed creates or upgrades) the database at `path`. The folder is created.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let db = Self { path: path.to_path_buf() };
        db.init_schema()?;
        Ok(db)
    }

    /// The database file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A new connection with Python's settings: 5 s busy timeout, no URI names, and foreign keys
    /// off (Python's default; the bundled SQLite turns them on, which would refuse runs whose job is
    /// gone, rows the Python app accepts).
    pub fn connect(&self) -> Result<Connection> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&self.path, flags)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "foreign_keys", false)?;
        Ok(conn)
    }

    /// Runs `f` in one transaction, committed when it returns `Ok` (Python's `with conn:`).
    fn with_tx<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// `_init_schema`: the tables and indexes, the added columns, and the one-time back-fill.
    fn init_schema(&self) -> Result<()> {
        self.with_tx(|conn| {
            conn.execute(JOBS_SCHEMA, [])?;
            conn.execute("CREATE INDEX IF NOT EXISTS idx_jobs_score ON jobs(score DESC)", [])?;
            conn.execute("CREATE INDEX IF NOT EXISTS idx_jobs_status ON jobs(status)", [])?;
            conn.execute(RUNS_SCHEMA, [])?;
            conn.execute(
                "CREATE INDEX IF NOT EXISTS idx_runs_status_started ON automation_runs(status, started_at DESC)",
                [],
            )?;
            conn.execute("CREATE INDEX IF NOT EXISTS idx_runs_job_id ON automation_runs(job_id)", [])?;
            let job_cols = columns(conn, "jobs")?;
            for col in ADDED_JOB_COLUMNS {
                if !job_cols.contains(col) {
                    conn.execute(&format!("ALTER TABLE jobs ADD COLUMN {col} TEXT NOT NULL DEFAULT ''"), [])?;
                }
            }
            if !job_cols.contains("human_reason") {
                for (reason, prefix) in OLD_SKIP_REASONS {
                    let len = prefix.chars().count() as i64;
                    conn.execute(BACKFILL_SQL, rusqlite::params![reason, prefix, len, prefix])?;
                }
            }
            let run_cols = columns(conn, "automation_runs")?;
            if !run_cols.contains("archived") {
                conn.execute("ALTER TABLE automation_runs ADD COLUMN archived INTEGER NOT NULL DEFAULT 0", [])?;
            }
            // Which AI engine ran it, to compare their time and success (added after the Python version).
            if !run_cols.contains("ai_engine") {
                conn.execute("ALTER TABLE automation_runs ADD COLUMN ai_engine TEXT NOT NULL DEFAULT ''", [])?;
            }
            Ok(())
        })
    }

    /// Insert new jobs and refresh known ones (matched by `external_id`); the user's status, notes and
    /// texts are kept, and a stored `[Easy Apply]` tag survives a public search that cannot see it.
    pub fn upsert_jobs(&self, jobs: &[NewJob]) -> Result<UpsertCounts> {
        let now = time::now_iso();
        self.with_tx(|conn| {
            let mut counts = UpsertCounts::default();
            for j in jobs {
                let reasons_json = crate::pyjson::to_string(&j.reasons)?;
                let stored: Option<String> = conn
                    .query_row("SELECT id, description FROM jobs WHERE external_id = ?", [&j.external_id], |r| {
                        text_col(r, "description")
                    })
                    .map(Some)
                    .or_else(|e| if matches!(e, rusqlite::Error::QueryReturnedNoRows) { Ok(None) } else { Err(e) })?;
                match stored {
                    None => {
                        conn.execute(
                            "
                        INSERT INTO jobs (
                            external_id, company, ats, title, location, region, url,
                            description, score, track, tier, cv_path, reasons_json,
                            status, created_at, updated_at
                        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'new', ?, ?)
                        ",
                            rusqlite::params![
                                j.external_id,
                                j.company,
                                j.ats,
                                j.title,
                                j.location,
                                j.region,
                                j.url,
                                j.description,
                                j.score,
                                j.track,
                                j.tier,
                                j.cv_path,
                                reasons_json,
                                now,
                                now
                            ],
                        )?;
                        counts.inserted += 1;
                    }
                    Some(old_description) => {
                        let mut description = j.description.clone();
                        if old_description.starts_with(EASY_APPLY_TAG) && !description.starts_with(EASY_APPLY_TAG) {
                            description = format!("{EASY_APPLY_TAG} {description}"); // public search cannot see the badge
                        }
                        conn.execute(
                            "
                        UPDATE jobs
                        SET title = ?, location = ?, url = ?, description = ?,
                            score = ?, track = ?, tier = ?, cv_path = ?,
                            reasons_json = ?, updated_at = ?
                        WHERE external_id = ?
                        ",
                            rusqlite::params![
                                j.title,
                                j.location,
                                j.url,
                                description,
                                j.score,
                                j.track,
                                j.tier,
                                j.cv_path,
                                reasons_json,
                                now,
                                j.external_id
                            ],
                        )?;
                        counts.updated += 1;
                    }
                }
            }
            Ok(counts)
        })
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
        let mut clauses: Vec<String> = vec!["score >= ?".into()];
        let mut params: Vec<SqlValue> = vec![SqlValue::Integer(min_score)];
        if !status.is_empty() && status != "all" {
            clauses.push("status = ?".into());
            params.push(SqlValue::Text(status.into()));
        } else if status.is_empty() {
            clauses.push("status != 'skipped'".into());
        }
        if !track.is_empty() && track != "all" {
            clauses.push("track = ?".into());
            params.push(SqlValue::Text(track.into()));
        }
        if !region.is_empty() && region != "all" {
            match region {
                "TR" => clauses.push(TURKEY_SQL.into()),
                "NATO" => clauses.push(NATO_SQL.into()),
                "EMEA" => clauses.push(EMEA_SQL.into()),
                _ => {
                    clauses.push("region = ?".into());
                    params.push(SqlValue::Text(region.into()));
                }
            }
        }
        if !search.is_empty() {
            let like = format!("%{}%", search.to_lowercase());
            clauses.push(
                "(lower(title) LIKE ? OR lower(company) LIKE ? OR lower(location) LIKE ? OR lower(description) LIKE ?)"
                    .into(),
            );
            params.extend(std::iter::repeat_n(SqlValue::Text(like), 4));
        }
        let sql = format!(
            "
            SELECT * FROM jobs
            WHERE {}
            ORDER BY
                CASE status
                    WHEN 'interview' THEN 1
                    WHEN 'shortlisted' THEN 2
                    WHEN 'new' THEN 3
                    WHEN 'applied' THEN 4
                    ELSE 5
                END,
                score DESC,
                updated_at DESC
            LIMIT ?
        ",
            clauses.join(" AND ")
        );
        params.push(SqlValue::Integer(limit));
        self.with_tx(|conn| {
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(params.iter()), job_from_row)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// One job, or `None`.
    pub fn get_job(&self, job_id: i64) -> Result<Option<Job>> {
        self.with_tx(|conn| {
            query_one(conn, "SELECT * FROM jobs WHERE id = ?", &[SqlValue::Integer(job_id)], job_from_row)
        })
    }

    /// Change some fields of a job and return it. `Error::Value("Invalid status: x")` for a bad
    /// status; an `interview_at` that is not ISO 8601 is Python's `fromisoformat` `ValueError`.
    /// Jobs a round may still send ("new" or "shortlisted", not NATO, which the user always sends): the
    /// ones a round scores again.
    pub fn queued_jobs(&self) -> Result<Vec<Job>> {
        self.with_tx(|conn| {
            query_all(
                conn,
                &format!(
                    "SELECT * FROM jobs WHERE status IN ('new', 'shortlisted') AND ats != '{NATO_ATS}' ORDER BY id"
                ),
                &[],
                job_from_row,
            )
        })
    }

    /// Save fresh scores (job id, score). Only rows whose score, track, tier, CV or reasons changed are
    /// written; returns how many. `updated_at` is left alone, so the job list's order by date holds.
    pub fn save_scores(&self, scores: &[(i64, Score)]) -> Result<usize> {
        self.with_tx(|conn| {
            let mut changed = 0;
            for (id, s) in scores {
                let reasons = crate::pyjson::to_string(&s.reasons)?;
                changed += conn.execute(
                    "UPDATE jobs SET score = ?1, track = ?2, tier = ?3, cv_path = ?4, reasons_json = ?5
                     WHERE id = ?6 AND (score != ?1 OR track != ?2 OR tier != ?3 OR cv_path != ?4 OR reasons_json != ?5)",
                    rusqlite::params![s.score, s.track, s.tier, s.cv_path, reasons, id],
                )?;
            }
            Ok(changed)
        })
    }

    pub fn update_job(&self, job_id: i64, update: &JobUpdate) -> Result<Option<Job>> {
        let now = time::now_iso();
        let mut sets: Vec<&str> = vec!["updated_at = ?"];
        let mut params: Vec<SqlValue> = vec![SqlValue::Text(now.clone())];
        let text = |s: &str| SqlValue::Text(s.to_string());
        if let Some(status) = &update.status {
            if !VALID_STATUSES.contains(&status.as_str()) {
                return Err(Error::Value(format!("Invalid status: {status}")));
            }
            sets.push("status = ?");
            params.push(text(status));
            if status == "applied" {
                sets.push("applied_at = CASE WHEN applied_at = '' THEN ? ELSE applied_at END");
                params.push(text(&now));
            }
        }
        // Any status the user sets settles the job, so it leaves the "Apply yourself" list.
        if update.status.is_some() || update.human_reason.is_some() {
            sets.push("human_reason = ?, human_detail = ?");
            params.push(text(update.human_reason.as_deref().unwrap_or("")));
            params.push(text(&update.human_detail));
        }
        if let Some(at) = &update.interview_at {
            if !at.is_empty() {
                time::py_fromisoformat_check(at)?; // the error tells the page the date is wrong
            }
            sets.push("interview_at = ?");
            params.push(text(at));
        }
        for (column, value) in [
            ("cv_advice = ?", &update.cv_advice),
            ("prepared = ?", &update.prepared),
            ("notes = ?", &update.notes),
            ("claude_analysis = ?", &update.claude_analysis),
            ("claude_draft = ?", &update.claude_draft),
        ] {
            if let Some(v) = value {
                sets.push(column);
                params.push(text(v));
            }
        }
        params.push(SqlValue::Integer(job_id));
        self.with_tx(|conn| {
            conn.execute(
                &format!("UPDATE jobs SET {} WHERE id = ?", sets.join(", ")),
                params_from_iter(params.iter()),
            )?;
            Ok(())
        })?;
        self.get_job(job_id)
    }

    /// Put every job skipped for `reason` (a login wall or a CAPTCHA) back in the queue, for after the
    /// user signed in or can watch the browser. Only those two reasons: a question needs an answer
    /// first, and the others are not the site's fault. Returns how many jobs went back.
    pub fn requeue_skipped(&self, reason: &str) -> Result<usize> {
        if !REQUEUE_REASONS.contains(&reason) {
            return Err(Error::Value(format!(
                "Only jobs skipped for a login or a CAPTCHA can go back, not {reason:?}."
            )));
        }
        self.with_tx(|conn| {
            Ok(conn.execute(
                "UPDATE jobs SET status = 'new', updated_at = ? WHERE status = 'skipped' AND human_reason = ?",
                rusqlite::params![time::now_iso(), reason],
            )?)
        })
    }

    /// Jobs the user has to finish: skipped at a gate, plus open NATO vacancies (closed ones left out).
    pub fn list_human_jobs(&self) -> Result<Vec<HumanJob>> {
        let today = time::local_date_in_days(0);
        let rows = self.with_tx(|conn| {
            let mut stmt = conn.prepare(
                "
                SELECT * FROM jobs
                WHERE (status = 'skipped' AND human_reason != '')
                   OR (ats = ? AND status IN ('new', 'shortlisted') AND score >= ?)
                ORDER BY score DESC, id
                ",
            )?;
            let rows = stmt.query_map(rusqlite::params![NATO_ATS, NATO_LIST_MIN_SCORE], job_from_row)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        let mut jobs = Vec::new();
        for mut job in rows {
            let closes = closing_date(&job.description);
            if job.ats == NATO_ATS {
                job.human_reason = "nato".into();
                if !closes.is_empty() && closes < today {
                    continue;
                }
            }
            jobs.push(HumanJob { job, closes });
        }
        Ok(jobs)
    }

    /// Point jobs not applied to yet at the CVs the user has just chosen: per (tier, track),
    /// `cvs[tier][track] or master_cv`.
    pub fn reroute_cvs(&self, cvs: &Map<String, Value>, master_cv: &str) -> Result<()> {
        const OPEN_JOBS: &str = "(status IN ('new', 'shortlisted') OR human_reason != '')";
        self.with_tx(|conn| {
            let pairs = {
                let mut stmt = conn.prepare(&format!("SELECT DISTINCT tier, track FROM jobs WHERE {OPEN_JOBS}"))?;
                let rows = stmt.query_map([], |r| Ok((text_col(r, "tier")?, text_col(r, "track")?)))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for (tier, track) in pairs {
                // `(cvs.get(tier) or {}).get(track) or master_cv`
                let chosen = cvs
                    .get(&tier)
                    .filter(|v| crate::pyjson::truthy(v))
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&track))
                    .filter(|v| crate::pyjson::truthy(v));
                let path = match chosen {
                    Some(v) => crate::pyjson::py_str(v),
                    None => master_cv.to_string(),
                };
                conn.execute(
                    &format!("UPDATE jobs SET cv_path = ? WHERE tier = ? AND track = ? AND {OPEN_JOBS}"),
                    rusqlite::params![path, tier, track],
                )?;
            }
            Ok(())
        })
    }

    /// Everything applied to, newest first, with whether it has been quiet for 14 days.
    pub fn list_applications(&self) -> Result<Vec<Application>> {
        let rows = self.with_tx(|conn| {
            let mut stmt = conn.prepare(
                "
                SELECT id, company, title, location, url, status, applied_at, interview_at, notes, cv_path FROM jobs
                WHERE status IN ('applied', 'interview', 'offer') OR (status = 'rejected' AND applied_at != '')
                ORDER BY applied_at DESC, id DESC
                ",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(Application {
                    id: int_col(r, "id")?,
                    company: text_col(r, "company")?,
                    title: text_col(r, "title")?,
                    location: text_col(r, "location")?,
                    url: text_col(r, "url")?,
                    status: text_col(r, "status")?,
                    applied_at: text_col(r, "applied_at")?,
                    interview_at: text_col(r, "interview_at")?,
                    notes: text_col(r, "notes")?,
                    cv_path: text_col(r, "cv_path")?,
                    quiet: false,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        let quiet_since = time::utc_iso_ago(QUIET_AFTER_DAYS * 86_400);
        Ok(rows
            .into_iter()
            .map(|mut a| {
                a.quiet = a.status == "applied" && !a.applied_at.is_empty() && a.applied_at < quiet_since;
                a
            })
            .collect())
    }

    /// The last 24 hours and the next 7 days.
    pub fn summary(&self) -> Result<Summary> {
        let (today, week) = (time::local_date_in_days(0), time::local_date_in_days(7));
        let since = time::utc_iso_ago(24 * 3600);
        let (runs, sent) = self.with_tx(|conn| {
            let mut runs = IndexMap::new();
            let mut stmt = conn
                .prepare("SELECT status, COUNT(*) AS n FROM automation_runs WHERE finished_at >= ? GROUP BY status")?;
            for row in stmt.query_map([&since], |r| Ok((text_col(r, "status")?, int_col(r, "n")?)))? {
                let (status, n) = row?;
                runs.insert(status, n);
            }
            let mut stmt = conn.prepare(
                "
                    SELECT j.company, j.title FROM automation_runs r JOIN jobs j ON j.id = r.job_id
                    WHERE r.status = 'applied' AND r.finished_at >= ? ORDER BY r.id DESC
                    ",
            )?;
            let sent = stmt
                .query_map([&since], |r| {
                    Ok(SentItem { company: text_col(r, "company")?, title: text_col(r, "title")? })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok((runs, sent))
        })?;
        let human = self.list_human_jobs()?;
        let applications = self.list_applications()?;
        let mut closing: Vec<ClosingItem> = human
            .iter()
            .filter(|j| today <= j.closes && j.closes <= week)
            .map(|j| ClosingItem { title: j.job.title.clone(), closes: j.closes.clone() })
            .collect();
        closing.sort_by(|a, b| a.closes.cmp(&b.closes));
        let mut interviews: Vec<InterviewItem> = applications
            .iter()
            .filter(|a| {
                let day = take_chars(&a.interview_at, 10);
                a.status == "interview" && today.as_str() <= day && day <= week.as_str()
            })
            .map(|a| InterviewItem { company: a.company.clone(), title: a.title.clone(), at: a.interview_at.clone() })
            .collect();
        interviews.sort_by(|a, b| a.at.cmp(&b.at));
        Ok(Summary {
            runs,
            sent,
            human: human.len() as i64,
            closing,
            interviews,
            quiet: applications.iter().filter(|a| a.quiet).count() as i64,
        })
    }

    /// Counts for the dashboard.
    pub fn stats(&self) -> Result<Stats> {
        let midnight = time::local_midnight_utc_iso();
        self.with_tx(|conn| {
            let count = |sql: &str, params: &[SqlValue]| -> Result<i64> {
                Ok(conn.query_row(sql, params_from_iter(params.iter()), |r| r.get::<_, i64>(0))?)
            };
            let grouped = |sql: &str, key: &str| -> Result<IndexMap<String, i64>> {
                let mut stmt = conn.prepare(sql)?;
                let mut out = IndexMap::new();
                for row in stmt.query_map([], |r| Ok((text_col(r, key)?, int_col(r, "cnt")?)))? {
                    let (k, n) = row?;
                    out.insert(k, n);
                }
                Ok(out)
            };
            let paused: Vec<SqlValue> = PAUSED_RUN_STATUSES.iter().map(|s| SqlValue::Text((*s).into())).collect();
            Ok(Stats {
                total: count("SELECT COUNT(*) FROM jobs", &[])?,
                high_match: count(
                    "SELECT COUNT(*) FROM jobs WHERE score >= 65 AND status NOT IN ('skipped','rejected')",
                    &[],
                )?,
                tr_count: count(&format!("SELECT COUNT(*) FROM jobs WHERE {TURKEY_SQL} AND status != 'skipped'"), &[])?,
                nato_count: count(&format!("SELECT COUNT(*) FROM jobs WHERE {NATO_SQL} AND status != 'skipped'"), &[])?,
                by_status: grouped("SELECT status, COUNT(*) as cnt FROM jobs GROUP BY status", "status")?,
                by_track: grouped(
                    "SELECT track, COUNT(*) as cnt FROM jobs WHERE status != 'skipped' GROUP BY track",
                    "track",
                )?,
                applied_today: count(
                    "SELECT COUNT(*) FROM automation_runs WHERE status = 'applied' AND finished_at >= ?",
                    &[SqlValue::Text(midnight.clone())],
                )?,
                paused_runs: count(
                    &format!("SELECT COUNT(*) FROM automation_runs WHERE status IN ({})", marks(paused.len())),
                    &paused,
                )?,
            })
        })
    }

    /// A new run for a job, in status `queued`.
    pub fn create_run(&self, job_id: i64, portal: &str, mode: &str, engine: &str, cv_used: &str) -> Result<Run> {
        let now = time::now_iso();
        let run_id = self.with_tx(|conn| {
            conn.execute(
                "
                INSERT INTO automation_runs (
                    job_id, portal, mode, engine, status, cv_used, started_at
                ) VALUES (?, ?, ?, ?, 'queued', ?, ?)
                ",
                rusqlite::params![job_id, portal, mode, engine, cv_used, now],
            )?;
            Ok(conn.last_insert_rowid())
        })?;
        self.get_run(run_id)?
            .ok_or_else(|| Error::Internal(format!("run {run_id} vanished right after it was created")))
    }

    /// Change some fields of a run and return it. `Error::Value("Invalid run status: x")`.
    pub fn update_run(&self, run_id: i64, update: &RunUpdate) -> Result<Option<Run>> {
        let mut sets: Vec<&str> = Vec::new();
        let mut params: Vec<SqlValue> = Vec::new();
        let text = |s: &str| SqlValue::Text(s.to_string());
        if let Some(status) = &update.status {
            if !VALID_RUN_STATUSES.contains(&status.as_str()) {
                return Err(Error::Value(format!("Invalid run status: {status}")));
            }
            sets.push("status = ?");
            params.push(text(status));
        }
        if let Some(steps) = &update.steps {
            sets.push("steps_json = ?");
            params.push(SqlValue::Text(crate::pyjson::to_string(steps)?));
        }
        if let Some(fields) = &update.filled_fields {
            sets.push("filled_fields_json = ?");
            params.push(SqlValue::Text(crate::pyjson::to_string(fields)?));
        }
        if let Some(shots) = &update.screenshots {
            sets.push("screenshots_json = ?");
            params.push(SqlValue::Text(crate::pyjson::to_string(shots)?));
        }
        for (column, value) in [
            ("question_needed = ?", &update.question_needed),
            ("human_answer = ?", &update.human_answer),
            ("confirmation_text = ?", &update.confirmation_text),
            ("error_message = ?", &update.error_message),
            ("raw_output = ?", &update.raw_output),
            ("mode = ?", &update.mode),
            ("ai_engine = ?", &update.ai_engine),
        ] {
            if let Some(v) = value {
                sets.push(column);
                params.push(text(v));
            }
        }
        if update.mark_finished {
            sets.push("finished_at = ?");
            params.push(text(&time::now_iso()));
        }
        if sets.is_empty() {
            return self.get_run(run_id);
        }
        params.push(SqlValue::Integer(run_id));
        self.with_tx(|conn| {
            conn.execute(
                &format!("UPDATE automation_runs SET {} WHERE id = ?", sets.join(", ")),
                params_from_iter(params.iter()),
            )?;
            Ok(())
        })?;
        self.get_run(run_id)
    }

    /// One run with its raw output and its job's company, title, address, location and ats.
    pub fn get_run(&self, run_id: i64) -> Result<Option<Run>> {
        self.with_tx(|conn| {
            query_one(
                conn,
                &format!("{RUN_SELECT}\n                WHERE r.id = ?"),
                &[SqlValue::Integer(run_id)],
                |r| run_from_row(r, true),
            )
        })
    }

    /// Recent runs that are not archived, newest first, without raw output.
    /// `Error::Value("Invalid run status: x")` for an unknown status.
    pub fn list_runs(&self, status: &str, limit: i64) -> Result<Vec<Run>> {
        let mut clauses = vec!["r.archived = 0"];
        let mut params: Vec<SqlValue> = Vec::new();
        if !status.is_empty() && status != "all" {
            if !VALID_RUN_STATUSES.contains(&status) {
                return Err(Error::Value(format!("Invalid run status: {status}")));
            }
            clauses.push("r.status = ?");
            params.push(SqlValue::Text(status.into()));
        }
        let sql = format!(
            "{RUN_SELECT}\n            WHERE {}\n            ORDER BY r.started_at DESC, r.id DESC\n            LIMIT ?",
            clauses.join(" AND ")
        );
        params.push(SqlValue::Integer(limit));
        self.with_tx(|conn| query_all(conn, &sql, &params, |r| run_from_row(r, false)))
    }

    /// Runs waiting for the user (the "Needs you" list).
    pub fn list_paused_runs(&self) -> Result<Vec<Run>> {
        let params: Vec<SqlValue> = PAUSED_RUN_STATUSES.iter().map(|s| SqlValue::Text((*s).into())).collect();
        let sql = format!(
            "{RUN_SELECT}\n            WHERE r.status IN ({})\n            ORDER BY r.started_at DESC, r.id DESC",
            marks(params.len())
        );
        self.with_tx(|conn| query_all(conn, &sql, &params, |r| run_from_row(r, false)))
    }

    /// Applications sent today (local day), which the daily limit counts.
    pub fn count_automated_applied_today(&self) -> Result<i64> {
        let midnight = time::local_midnight_utc_iso();
        self.with_tx(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM automation_runs WHERE status = 'applied' AND finished_at >= ?",
                [&midnight],
                |r| r.get::<_, i64>(0),
            )?)
        })
    }

    /// The best jobs to apply to next (`get_queue_candidates` in db.py, line by line).
    ///
    /// Leaves out jobs already handled or waiting on the user, jobs that failed `max_failures` times,
    /// repeats of the same role under another listing, and (if set) companies that got
    /// `max_per_company` applications in 30 days. Jobs the user shortlisted always qualify;
    /// shortlisted jobs from a chosen career page need no score and have no company limit; jobs for
    /// which `wanted` is true come first and only need `wanted_min_score`.
    pub fn get_queue_candidates(&self, filter: &QueueFilter<'_>) -> Result<Vec<Job>> {
        let chosen_page = "(j.ats = 'career_page' AND j.status = 'shortlisted')";
        let mut clauses: Vec<String> = vec![
            format!("({chosen_page} OR j.score >= CASE WHEN j.ats = 'kariyer' THEN ? ELSE ? END)"),
            "trim(j.url) != ''".into(),
            format!("j.ats != '{NATO_ATS}'"),
        ];
        let min_score = filter.min_score;
        let kariyer_min = filter.kariyer_min_score.unwrap_or(min_score);
        let wanted = filter.wanted;
        let low = if wanted.is_some() { filter.wanted_min_score } else { 100 };
        // A preview scores again after reading, so the stored scores must not filter anything out.
        let (kariyer_floor, floor) = (kariyer_min.min(low), min_score.min(low));
        let mut params: Vec<SqlValue> = if filter.rescore.is_some() {
            vec![SqlValue::Integer(i64::MIN), SqlValue::Integer(i64::MIN)]
        } else {
            vec![SqlValue::Integer(kariyer_floor), SqlValue::Integer(floor)]
        };
        if filter.only_shortlisted {
            clauses.push("j.status = 'shortlisted'".into());
        } else {
            clauses.push("j.status NOT IN ('applied', 'interview', 'offer', 'rejected', 'skipped')".into());
        }
        let active: Vec<SqlValue> = ACTIVE_RUN_STATUSES.iter().map(|s| SqlValue::Text((*s).into())).collect();
        let active_marks = marks(active.len());
        clauses.push(format!(
            "NOT EXISTS (SELECT 1 FROM automation_runs r WHERE r.job_id = j.id AND r.status IN ({active_marks}))"
        ));
        params.extend(active.iter().cloned());
        // A run without steps never reached the form (worker/browser trouble), so it is not the job's fault.
        clauses.push(
            "(SELECT COUNT(*) FROM automation_runs r WHERE r.job_id = j.id AND r.status = 'failed' AND r.steps_json != '[]') < ?"
                .into(),
        );
        params.push(SqlValue::Integer(filter.max_failures.max(1)));
        if let Some(sources) = filter.sources.as_ref().filter(|s| !s.is_empty()) {
            let mut unique_ats: Vec<String> = Vec::new();
            for src in sources {
                let key = py_strip(src).to_lowercase();
                if key.is_empty() {
                    continue;
                }
                let expanded: Vec<String> = match SOURCE_ATS_MAP.iter().find(|(name, _)| *name == key) {
                    Some((_, ats)) => ats.iter().map(|a| (*a).to_string()).collect(),
                    None => vec![key],
                };
                for ats in expanded {
                    if !unique_ats.contains(&ats) {
                        unique_ats.push(ats);
                    }
                }
            }
            // The page saves its "Other feeds" box as the feeds' names. A list saved before the remote
            // boards were added has the older names only, and still means them too.
            if unique_ats.iter().any(|a| OLDER_OTHER_FEEDS.contains(&a.as_str())) {
                for ats in REMOTE_BOARD_ATS {
                    if !unique_ats.iter().any(|a| a == ats) {
                        unique_ats.push(ats.to_string());
                    }
                }
            }
            if !unique_ats.is_empty() {
                clauses.push(format!("j.ats IN ({})", marks(unique_ats.len())));
                params.extend(unique_ats.into_iter().map(SqlValue::Text));
            }
        }
        let sql = format!(
            "
            SELECT j.*
            FROM jobs j
            WHERE {}
            ORDER BY
                CASE WHEN j.status = 'shortlisted' THEN 0 ELSE 1 END,
                j.score DESC,
                j.updated_at DESC
        ",
            clauses.join(" AND ")
        );
        let month_ago = time::utc_iso_ago(30 * 86_400);
        let role_key = |company: &str, title: &str| (casefold(py_strip(company)), casefold(py_strip(title)));
        let (mut taken, mut per_company, mut rows) = self.with_tx(|conn| {
            let taken_rows = query_all(
                conn,
                &format!(
                    "
                    SELECT company, title FROM jobs j
                    WHERE status IN ('applied', 'interview', 'offer', 'rejected') OR EXISTS (
                        SELECT 1 FROM automation_runs r
                        WHERE r.job_id = j.id AND r.status IN ({active_marks})
                    )
                    "
                ),
                &active,
                |r| Ok((text_col(r, "company")?, text_col(r, "title")?)),
            )?;
            let taken: HashSet<(String, String)> = taken_rows.iter().map(|(c, t)| role_key(c, t)).collect();
            let mut per_company: HashMap<String, i64> = HashMap::new();
            let companies = query_all(
                conn,
                "SELECT company FROM jobs WHERE applied_at >= ?",
                &[SqlValue::Text(month_ago.clone())],
                |r| text_col(r, "company"),
            )?;
            for company in companies {
                *per_company.entry(casefold(py_strip(&company))).or_insert(0) += 1;
            }
            let rows = query_all(conn, &sql, &params, job_from_row)?;
            Ok((taken, per_company, rows))
        })?;
        if let Some(rescore) = filter.rescore {
            for row in &mut rows {
                let fresh = rescore(row);
                row.score = fresh.score;
                row.track = fresh.track;
                row.tier = fresh.tier;
                row.cv_path = fresh.cv_path;
                row.reasons = Value::from(fresh.reasons);
            }
            rows.retain(|r| from_chosen_page(r) || r.score >= if r.ats == "kariyer" { kariyer_floor } else { floor });
            rows.sort_by(|a, b| {
                (a.status != "shortlisted", std::cmp::Reverse(a.score), std::cmp::Reverse(&a.updated_at)).cmp(&(
                    b.status != "shortlisted",
                    std::cmp::Reverse(b.score),
                    std::cmp::Reverse(&b.updated_at),
                ))
            });
        }
        if let Some(wanted) = wanted {
            rows.retain(|r| {
                r.score >= (if r.ats == "kariyer" { kariyer_min } else { min_score })
                    || from_chosen_page(r)
                    || wanted(r)
            });
        }
        // Python's sorts are stable and sort on tuples of booleans (False first); so is `sort_by_key`.
        let turkey_first = filter.region == "turkey_first";
        if filter.region == "turkey" {
            rows.retain(|r| r.status == "shortlisted" || is_turkey_job(r));
        } else if turkey_first {
            rows.sort_by_key(|r| (r.status != "shortlisted", !is_turkey_job(r)));
        }
        if filter.easy_apply_first {
            rows.sort_by_key(|r| (r.status != "shortlisted", turkey_first && !is_turkey_job(r), !is_easy_apply(r)));
        }
        if let Some(wanted) = wanted {
            rows.sort_by_key(|r| (r.status != "shortlisted", !wanted(r)));
        }
        let mut picked = Vec::new();
        for job in rows {
            if picked.len() >= filter.limit {
                break;
            }
            let company = casefold(py_strip(&job.company));
            let role = (company.clone(), casefold(py_strip(&job.title)));
            let hidden = is_hidden_employer(&job.company);
            if !hidden
                && (taken.contains(&role)
                    || (filter.max_per_company != 0
                        && per_company.get(&company).copied().unwrap_or(0) >= filter.max_per_company
                        && !from_chosen_page(&job)))
            {
                continue;
            }
            if filter.skip.is_some_and(|skip| skip(&job)) {
                continue;
            }
            taken.insert(role);
            *per_company.entry(company).or_insert(0) += 1;
            picked.push(job);
        }
        Ok(picked)
    }

    /// The oldest queued run.
    pub fn next_queued_run(&self) -> Result<Option<Run>> {
        let id = self.with_tx(|conn| {
            query_one(conn, "SELECT id FROM automation_runs WHERE status = 'queued' ORDER BY id LIMIT 1", &[], |r| {
                int_col(r, "id")
            })
        })?;
        match id {
            Some(id) => self.get_run(id),
            None => Ok(None),
        }
    }

    /// True if another run of the same job ended as sent, skipped or maybe sent after `run` was created.
    ///
    /// A run queued while the browser was busy must not apply to a job that was dealt with meanwhile.
    pub fn handled_by_another_run(&self, run: &Run) -> Result<bool> {
        self.with_tx(|conn| {
            let found = query_one(
                conn,
                "
                SELECT 1 FROM automation_runs
                WHERE job_id = ? AND id != ? AND finished_at != '' AND finished_at >= ?
                  AND status IN ('applied', 'already_applied', 'skipped', 'paused_unverified')
                LIMIT 1
                ",
                &[SqlValue::Integer(run.job_id), SqlValue::Integer(run.id), SqlValue::Text(run.started_at.clone())],
                |_| Ok(()),
            )?;
            Ok(found.is_some())
        })
    }

    /// Settle runs left `queued`/`running` by a process that is gone. Call only while holding the
    /// automation lock. An interrupted auto-submit may already have been sent, so its job is skipped
    /// instead of being retried. Returns how many runs changed.
    pub fn recover_interrupted_runs(&self) -> Result<i64> {
        let now = time::now_iso();
        self.with_tx(|conn| {
            conn.execute(
                "
                UPDATE jobs SET status = 'skipped' WHERE status IN ('new', 'shortlisted') AND id IN (
                    SELECT job_id FROM automation_runs WHERE status = 'running' AND mode = 'auto_submit'
                )
                ",
                [],
            )?;
            let mut changed = conn.execute(
                "
                UPDATE automation_runs SET
                    status = CASE WHEN mode = 'auto_submit' THEN 'skipped' ELSE 'failed' END,
                    error_message = CASE WHEN mode = 'auto_submit'
                        THEN 'Skipped: the app closed during this application, so it may already be sent.'
                        ELSE 'The app closed while this application was in progress.' END,
                    finished_at = ?
                WHERE status = 'running'
                ",
                [&now],
            )?;
            changed += conn.execute(
                "
                UPDATE automation_runs SET
                    status = CASE
                        WHEN question_needed != '' THEN 'paused_question'
                        WHEN steps_json != '[]' THEN 'paused_review'
                        ELSE 'cancelled'
                    END
                WHERE status = 'queued'
                ",
                [],
            )?;
            Ok(changed as i64)
        })
    }

    /// Delete finished run records and return their ids. Today's submissions are blanked and archived,
    /// not deleted, because the daily limit counts them.
    pub fn clear_runs(&self, include_paused: bool) -> Result<Vec<i64>> {
        let mut statuses: Vec<&str> = vec!["applied", "already_applied", "failed", "skipped", "cancelled"];
        if include_paused {
            statuses.extend(PAUSED_RUN_STATUSES);
        }
        let status_params: Vec<SqlValue> = statuses.iter().map(|s| SqlValue::Text((*s).into())).collect();
        let midnight = time::local_midnight_utc_iso();
        self.with_tx(|conn| {
            let ids = query_all(
                conn,
                &format!("SELECT id FROM automation_runs WHERE archived = 0 AND status IN ({})", marks(statuses.len())),
                &status_params,
                |r| int_col(r, "id"),
            )?;
            let id_marks = marks(ids.len());
            let keep = "status = 'applied' AND finished_at >= ?";
            let mut params: Vec<SqlValue> = ids.iter().map(|id| SqlValue::Integer(*id)).collect();
            params.push(SqlValue::Text(midnight.clone()));
            conn.execute(
                &format!(
                    "
                UPDATE automation_runs SET archived = 1, steps_json = '[]', filled_fields_json = '{{}}',
                    screenshots_json = '[]', question_needed = '', human_answer = '', raw_output = ''
                WHERE id IN ({id_marks}) AND {keep}
                "
                ),
                params_from_iter(params.iter()),
            )?;
            conn.execute(
                &format!("DELETE FROM automation_runs WHERE id IN ({id_marks}) AND NOT ({keep})"),
                params_from_iter(params.iter()),
            )?;
            conn.execute("DELETE FROM automation_runs WHERE archived = 1 AND finished_at < ?", [&midnight])?;
            Ok(ids)
        })
    }

    /// Bring the sent jobs (applied, interview, offer, rejected) of an older database into this one,
    /// so that "never the same role twice" and the company limit see them after the database was
    /// replaced. A job is matched by `external_id`, else by its link. A match that is not sent yet is
    /// marked with the older status; a sent one keeps its status and gets the earlier `applied_at`.
    /// Jobs not here are added. Each gets the note "Imported from <file>" once, so a second import
    /// changes nothing. No automation runs are created. The older file is only read.
    pub fn import_history(&self, older: &Path) -> Result<ImportCounts> {
        let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        if same(older, &self.path) {
            return Err(Error::Value("That is this database; choose the older copy.".into()));
        }
        if !older.is_file() {
            return Err(Error::Value(format!("No database at {}", older.display())));
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let old = Connection::open_with_flags(older, flags)?;
        let mut stmt = old.prepare(&format!("SELECT * FROM jobs WHERE status IN ({SENT_SQL}) ORDER BY id"))?;
        let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
        let sent: Vec<Map<String, Value>> = stmt
            .query_map([], |r| {
                let mut row = Map::new();
                for name in &names {
                    let value = match r.get::<_, SqlValue>(name.as_str())? {
                        SqlValue::Integer(i) => Value::from(i),
                        SqlValue::Text(t) => Value::String(t),
                        SqlValue::Real(f) => Value::from(f as i64),
                        _ => Value::String(String::new()),
                    };
                    row.insert(name.clone(), value);
                }
                Ok(row)
            })?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        drop(old);

        // The file and its folder ("backup-before-reset/applications.db"), not the whole path.
        let mut label: Vec<String> =
            older.components().rev().take(2).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        label.reverse();
        let note = format!("[Imported from {}]", label.join("/"));
        let now = time::now_iso();
        self.with_tx(|conn| {
            let mut counts = ImportCounts::default();
            for row in &sent {
                counts.found += 1;
                let text = |k: &str| match row.get(k) {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => String::new(),
                };
                let (ext, url, old_status) = (text("external_id"), py_strip(&text("url")).to_string(), text("status"));
                // Before `applied_at` was kept for every sent status, the row's last change is the best date.
                let applied_at = ["applied_at", "updated_at", "created_at"]
                    .iter()
                    .map(|k| text(k))
                    .find(|a| !a.is_empty())
                    .unwrap_or_else(|| now.clone());
                let here = query_one(
                    conn,
                    "SELECT * FROM jobs WHERE external_id = ? OR (? != '' AND trim(url) = ?) ORDER BY external_id = ? DESC, id LIMIT 1",
                    &[
                        SqlValue::Text(ext.clone()),
                        SqlValue::Text(url.clone()),
                        SqlValue::Text(url.clone()),
                        SqlValue::Text(ext.clone()),
                    ],
                    job_from_row,
                )?;
                match here {
                    None => {
                        let old_notes = py_strip(&text("notes")).to_string();
                        let notes = if old_notes.is_empty() { note.clone() } else { format!("{old_notes}\n{note}") };
                        let created = Some(text("created_at")).filter(|c| !c.is_empty()).unwrap_or_else(|| now.clone());
                        conn.execute(
                            "
                        INSERT INTO jobs (
                            external_id, company, ats, title, location, region, url,
                            description, score, track, tier, cv_path, reasons_json,
                            status, notes, created_at, updated_at, applied_at
                        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                        ",
                            rusqlite::params![
                                ext,
                                text("company"),
                                text("ats"),
                                text("title"),
                                text("location"),
                                text("region"),
                                text("url"),
                                text("description"),
                                row.get("score").and_then(Value::as_i64).unwrap_or(0),
                                text("track"),
                                text("tier"),
                                text("cv_path"),
                                Some(text("reasons_json")).filter(|r| !r.is_empty()).unwrap_or_else(|| "[]".into()),
                                old_status,
                                notes,
                                created,
                                now,
                                applied_at
                            ],
                        )?;
                        counts.inserted += 1;
                    }
                    Some(job) => {
                        let is_sent = SENT_STATUSES.contains(&job.status.as_str());
                        let earlier = job.applied_at.is_empty() || applied_at < job.applied_at;
                        let noted = job.notes.contains(&note);
                        if is_sent && !earlier && noted {
                            counts.unchanged += 1;
                            continue;
                        }
                        let status = if is_sent { job.status.clone() } else { old_status };
                        let at = if earlier { applied_at } else { job.applied_at.clone() };
                        let notes = if noted {
                            job.notes.clone()
                        } else if py_strip(&job.notes).is_empty() {
                            note.clone()
                        } else {
                            format!("{}\n{note}", py_strip(&job.notes))
                        };
                        conn.execute(
                            "UPDATE jobs SET status = ?, applied_at = ?, notes = ?, human_reason = CASE WHEN ? THEN human_reason ELSE '' END,
                                human_detail = CASE WHEN ? THEN human_detail ELSE '' END, updated_at = ? WHERE id = ?",
                            rusqlite::params![status, at, notes, is_sent, is_sent, now, job.id],
                        )?;
                        if is_sent { counts.dated += 1 } else { counts.marked += 1 }
                    }
                }
            }
            Ok(counts)
        })
    }

    /// The job tracker as CSV (skipped jobs left out), like Python's `csv.writer` (`\r\n` line ends,
    /// minimal quoting).
    pub fn export_csv(&self) -> Result<String> {
        let mut out = String::new();
        csv_row(
            &mut out,
            &[
                "ID",
                "Status",
                "Score",
                "Track",
                "Tier",
                "Company",
                "Title",
                "Location",
                "CV",
                "URL",
                "AppliedAt",
                "Notes",
            ],
        );
        let rows = self.with_tx(|conn| {
            query_all(conn, "SELECT * FROM jobs WHERE status != 'skipped' ORDER BY score DESC", &[], job_from_row)
        })?;
        for r in rows {
            let (id, score) = (r.id.to_string(), r.score.to_string());
            csv_row(
                &mut out,
                &[
                    &id,
                    &r.status,
                    &score,
                    &r.track,
                    &r.tier,
                    &r.company,
                    &r.title,
                    &r.location,
                    &r.cv_path,
                    &r.url,
                    &r.applied_at,
                    &r.notes,
                ],
            );
        }
        Ok(out)
    }
}

/// One row of Python's default `csv.writer`: a field with `,`, `"`, `\r` or `\n` is quoted (quotes
/// doubled); the row ends with `\r\n`.
fn csv_row(out: &mut String, fields: &[&str]) {
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        if field.contains([',', '"', '\r', '\n']) {
            out.push('"');
            out.push_str(&field.replace('"', "\"\""));
            out.push('"');
        } else {
            out.push_str(field);
        }
    }
    out.push_str("\r\n");
}

/// The column names of a table (`PRAGMA table_info`).
fn columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt.query_map([], |r| r.get::<_, String>("name"))?;
    Ok(names.collect::<rusqlite::Result<HashSet<_>>>()?)
}

/// All rows of a query, mapped.
fn query_all<T>(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params_from_iter(params.iter()), map)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The first row of a query, mapped, or `None`.
fn query_one<T>(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Option<T>> {
    Ok(query_all(conn, sql, params, map)?.into_iter().next())
}
