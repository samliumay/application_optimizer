//! `JobDb` against real SQLite files in temporary folders: the schema, upgrades from older files,
//! every query, and the queue rules.

use std::path::{Path, PathBuf};

use giga_core::db::{self, JobDb};
use giga_core::models::{Job, JobUpdate, NewJob, QueueFilter, RunUpdate};
use giga_core::time;
use serde_json::{Value, json};

struct Case {
    _tmp: tempfile::TempDir,
    path: PathBuf,
    db: JobDb,
}

fn case() -> Case {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("data").join("applications.db");
    let db = JobDb::open(&path).unwrap();
    Case { _tmp: tmp, path, db }
}

fn new_job(value: Value) -> NewJob {
    serde_json::from_value(value).unwrap()
}

impl Case {
    /// `AutopilotCase.job`: one job, its id returned.
    fn job_full(&self, company: &str, score: i64, title: &str, ats: &str, url: &str) -> i64 {
        let ext = format!("{company}:{title}:{ats}");
        self.db
            .upsert_jobs(&[new_job(json!({"external_id": ext, "company": company, "title": title, "ats": ats,
                "url": url, "score": score, "cv_path": "/cv.pdf"}))])
            .unwrap();
        self.db.list_jobs("all", "", "", 0, "", 200).unwrap().into_iter().find(|j| j.external_id == ext).unwrap().id
    }

    fn job(&self, company: &str, score: i64) -> i64 {
        self.job_full(company, score, "Engineer", "lever", "https://x.test/1")
    }

    /// Writes a job back with some fields changed, as `upsert_jobs([{**job, ...}])` does in Python.
    fn reupsert(&self, id: i64, changes: Value) {
        let job = self.db.get_job(id).unwrap().unwrap();
        let mut v = serde_json::to_value(&job).unwrap();
        for (k, val) in changes.as_object().unwrap() {
            v[k] = val.clone();
        }
        self.db.upsert_jobs(&[new_job(v)]).unwrap();
    }

    fn sql(&self, sql: &str) {
        self.db.connect().unwrap().execute_batch(sql).unwrap();
    }

    fn companies(&self, filter: &QueueFilter<'_>) -> Vec<String> {
        self.db.get_queue_candidates(filter).unwrap().into_iter().map(|j| j.company).collect()
    }
}

fn status(s: &str) -> JobUpdate {
    JobUpdate { status: Some(s.into()), ..Default::default() }
}

fn run_status(s: &str) -> RunUpdate {
    RunUpdate { status: Some(s.into()), ..Default::default() }
}

fn sqlite_master(path: &Path) -> Vec<(String, String, String)> {
    let conn = rusqlite::Connection::open(path).unwrap();
    let mut stmt =
        conn.prepare("SELECT type, name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name").unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect()
}

/// The schema a new database gets: the jobs table is the original CREATE statement plus the columns
/// added to it later, in the order they were added.
#[test]
fn schema_of_a_new_database() {
    let c = case();
    let ours = sqlite_master(&c.path);
    let jobs_sql = &ours.iter().find(|(_, name, _)| name == "jobs").unwrap().2;
    let expected = format!(
        "{}, human_reason TEXT NOT NULL DEFAULT '', human_detail TEXT NOT NULL DEFAULT '', prepared TEXT NOT NULL \
         DEFAULT '', interview_at TEXT NOT NULL DEFAULT '', cv_advice TEXT NOT NULL DEFAULT '')",
        db::JOBS_SCHEMA.trim().replace("IF NOT EXISTS ", "").trim_end_matches(')')
    );
    assert_eq!(jobs_sql, &expected);
    let runs_sql = &ours.iter().find(|(_, name, _)| name == "automation_runs").unwrap().2;
    assert!(
        runs_sql.contains("archived INTEGER NOT NULL DEFAULT 0, ai_engine TEXT NOT NULL DEFAULT '',"),
        "{runs_sql}"
    );
}

// ---------------------------------------------------------------- schema upgrades

/// `TestApplyYourself.test_old_database_is_upgraded_with_reasons`.
#[test]
fn old_database_is_upgraded_with_reasons() {
    let c = case();
    let job = c.job("Old", 80);
    c.db.update_job(
        job,
        &JobUpdate { notes: Some("Skipped: the site showed a CAPTCHA. hCaptcha box".into()), ..status("skipped") },
    )
    .unwrap();
    for col in ["human_reason", "human_detail", "prepared"] {
        c.sql(&format!("ALTER TABLE jobs DROP COLUMN {col}"));
    }
    let listed = JobDb::open(&c.path).unwrap().list_human_jobs().unwrap();
    let got: Vec<_> = listed.iter().map(|j| (j.job.human_reason.as_str(), j.job.human_detail.as_str())).collect();
    assert_eq!(got, [("paused_captcha", "hCaptcha box")]);
}

/// A file from the first release (no added columns, no `archived`) gets every column, and the
/// back-fill runs only once.
#[test]
fn first_release_database_is_upgraded() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("old.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(db::JOBS_SCHEMA, []).unwrap();
        conn.execute(db::RUNS_SCHEMA, []).unwrap();
        conn.execute(
            "INSERT INTO jobs (external_id, company, ats, title, location, region, url, description, score, track, \
             tier, cv_path, reasons_json, status, notes, created_at, updated_at) VALUES ('a', 'A', 'lever', 'T', '', \
             'Global', 'u', 'd', 80, 'software', 'global', '', 'not json', 'skipped', \
             'x Skipped: the site asked for a login.   Sign in ', 't', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO automation_runs (job_id, portal, mode, started_at, steps_json) VALUES (1, 'lever', 'm', 't', '{}')",
            [],
        )
        .unwrap();
    }
    let db = JobDb::open(&path).unwrap();
    let job = db.get_job(1).unwrap().unwrap();
    assert_eq!((job.human_reason.as_str(), job.human_detail.as_str()), ("paused_login", "Sign in"));
    assert_eq!(job.reasons, json!([])); // broken reasons_json reads as []
    let run = db.get_run(1).unwrap().unwrap();
    assert_eq!((run.archived, run.steps.len()), (0, 0)); // a dict in steps_json reads as []
    assert_eq!(run.ai_engine, ""); // the column was added; older runs did not record their engine
    // Opening again changes nothing (the back-fill ran when the column was added, never again).
    db.update_job(1, &JobUpdate { human_reason: Some(String::new()), ..Default::default() }).unwrap();
    let db = JobDb::open(&path).unwrap();
    assert_eq!(db.get_job(1).unwrap().unwrap().human_reason, "");
}

// ---------------------------------------------------------------- jobs

#[test]
fn upsert_keeps_the_users_fields_and_the_easy_apply_tag() {
    let c = case();
    let base = json!({"external_id": "e1", "company": "Co", "title": "Dev"});
    let counts = c.db.upsert_jobs(&[new_job(base.clone())]).unwrap();
    assert_eq!((counts.inserted, counts.updated), (1, 0));
    let job = c.db.get_job(1).unwrap().unwrap();
    assert_eq!(
        (job.ats.as_str(), job.region.as_str(), job.score, job.track.as_str(), job.tier.as_str(), job.status.as_str()),
        ("manual", "Global", 50, "software", "global", "new")
    );
    assert_eq!(job.created_at.len(), 25);
    c.db.update_job(1, &JobUpdate { notes: Some("mine".into()), ..status("shortlisted") }).unwrap();
    let mut changed = base.clone();
    changed["title"] = json!("Senior Dev");
    changed["reasons"] = json!(["ğ"]);
    let counts = c.db.upsert_jobs(&[new_job(changed)]).unwrap();
    assert_eq!((counts.inserted, counts.updated), (0, 1));
    let job = c.db.get_job(1).unwrap().unwrap();
    assert_eq!((job.title.as_str(), job.status.as_str(), job.notes.as_str()), ("Senior Dev", "shortlisted", "mine"));
    assert_eq!(job.reasons, json!(["ğ"]));
    let raw: String = c.db.connect().unwrap().query_row("SELECT reasons_json FROM jobs", [], |r| r.get(0)).unwrap();
    assert_eq!(raw, "[\"ğ\"]"); // json.dumps(..., ensure_ascii=False)
}

/// `TestAutopilot.test_easy_apply_first_and_tag_survives_public_search`.
#[test]
fn easy_apply_first_and_tag_survives_public_search() {
    let c = case();
    c.job("Top", 99);
    c.job_full("Plain", 90, "Engineer", "linkedin", "https://x.test/1");
    let easy = c.job_full("Easy", 70, "Engineer", "linkedin", "https://x.test/1");
    c.reupsert(easy, json!({"description": "[Easy Apply] x"}));
    c.reupsert(easy, json!({"description": "public text"}));
    assert_eq!(c.db.get_job(easy).unwrap().unwrap().description, "[Easy Apply] public text");
    let filter = QueueFilter { easy_apply_first: true, ..Default::default() };
    assert_eq!(c.companies(&filter), ["Easy", "Top", "Plain"]);
}

#[test]
fn list_jobs_filters() {
    let c = case();
    let a = c.job("İSTANBUL Firm", 90);
    c.reupsert(a, json!({"location": "Istanbul", "region": "TR"}));
    let b = c.job("Berlin Firm", 70);
    c.reupsert(b, json!({"location": "Remote, Europe", "region": "EU", "track": "ai"}));
    // upsert_jobs never changes the region (Python neither), so set it by hand.
    c.sql(&format!("UPDATE jobs SET region = 'TR' WHERE id = {a}; UPDATE jobs SET region = 'EU' WHERE id = {b}"));
    let n = c.job_full("NATO", 60, "Analyst", "nato_unjobnet", "u");
    let s = c.job("Skipped", 99);
    c.db.update_job(s, &status("skipped")).unwrap();
    let names = |status: &str, track: &str, region: &str, min: i64, search: &str| -> Vec<String> {
        c.db.list_jobs(status, track, region, min, search, 200).unwrap().into_iter().map(|j| j.company).collect()
    };
    assert_eq!(names("", "", "", 0, ""), ["İSTANBUL Firm", "Berlin Firm", "NATO"]);
    assert_eq!(names("all", "", "", 0, ""), ["İSTANBUL Firm", "Berlin Firm", "NATO", "Skipped"]);
    assert_eq!(names("skipped", "", "", 0, ""), ["Skipped"]);
    assert_eq!(names("", "ai", "", 0, ""), ["Berlin Firm"]);
    assert_eq!(names("", "", "TR", 0, ""), ["İSTANBUL Firm"]);
    assert_eq!(names("", "", "NATO", 0, ""), ["NATO"]);
    assert_eq!(names("", "", "EMEA", 0, ""), ["İSTANBUL Firm", "Berlin Firm"]);
    assert_eq!(names("", "", "EU", 0, ""), ["Berlin Firm"]);
    assert_eq!(names("", "", "", 65, ""), ["İSTANBUL Firm", "Berlin Firm"]);
    assert_eq!(names("", "", "", 0, "BERLIN"), ["Berlin Firm"]);
    // Python lowercases the pattern fully, SQLite's lower() only ASCII: "İSTANBUL" matches nothing.
    assert!(names("", "", "", 0, "İSTANBUL").is_empty());
    assert_eq!(c.db.list_jobs("all", "", "", 0, "", 1).unwrap().len(), 1);
    c.db.update_job(n, &status("interview")).unwrap();
    assert_eq!(names("", "", "", 0, "")[0], "NATO"); // interviews first
}

#[test]
fn update_job_rules() {
    let c = case();
    let id = c.job("Co", 80);
    let err = c.db.update_job(id, &status("done")).unwrap_err();
    assert_eq!((err.to_string(), err.http_status()), ("Invalid status: done".into(), 400));
    let err = c.db.update_job(id, &JobUpdate { interview_at: Some("soon".into()), ..Default::default() }).unwrap_err();
    assert_eq!(err.to_string(), "Invalid isoformat string: 'soon'");
    let job =
        c.db.update_job(
            id,
            &JobUpdate { human_reason: Some("paused_login".into()), human_detail: "d".into(), ..status("skipped") },
        )
        .unwrap()
        .unwrap();
    assert_eq!((job.human_reason.as_str(), job.human_detail.as_str()), ("paused_login", "d"));
    let job = c.db.update_job(id, &status("applied")).unwrap().unwrap();
    assert_eq!(job.human_reason, ""); // any status settles the job
    let first = job.applied_at.clone();
    assert!(!first.is_empty());
    c.sql("UPDATE jobs SET applied_at = '2020-01-01T00:00:00+00:00'");
    let job = c.db.update_job(id, &status("applied")).unwrap().unwrap();
    assert_eq!(job.applied_at, "2020-01-01T00:00:00+00:00"); // set once
    let job =
        c.db.update_job(
            id,
            &JobUpdate {
                interview_at: Some("2027-01-05T10:00".into()),
                cv_advice: Some("a".into()),
                prepared: Some("p".into()),
                claude_analysis: Some("x".into()),
                claude_draft: Some("y".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        (job.interview_at.as_str(), job.cv_advice.as_str(), job.prepared.as_str(), job.claude_draft.as_str()),
        ("2027-01-05T10:00", "a", "p", "y")
    );
    assert_eq!(job.human_reason, ""); // no status, no human_reason: left alone
    assert!(c.db.update_job(999, &status("new")).unwrap().is_none());
    assert!(c.db.get_job(999).unwrap().is_none());
}

#[test]
fn human_jobs_and_nato_deadlines() {
    let c = case();
    let open = c.job_full("NATO (NATO)", 60, "Open", "nato_unjobnet", "u");
    c.reupsert(open, json!({"description": "Vacancy. Closing: 05 Jan 2099. Staff."}));
    let closed = c.job_full("NATO (NATO)", 70, "Closed", "nato_unjobnet", "u");
    c.reupsert(closed, json!({"description": "Vacancy. Closing: 5 Jan 2001. Staff."}));
    c.job_full("NATO (NATO)", 30, "Low", "nato_unjobnet", "u");
    let gated = c.job("Gated", 50);
    c.db.update_job(gated, &JobUpdate { human_reason: Some("paused_captcha".into()), ..status("skipped") }).unwrap();
    let listed = c.db.list_human_jobs().unwrap();
    let got: Vec<_> =
        listed.iter().map(|j| (j.job.title.as_str(), j.job.human_reason.as_str(), j.closes.as_str())).collect();
    assert_eq!(got, [("Open", "nato", "2099-01-05"), ("Engineer", "paused_captcha", "")]);
    let v = serde_json::to_value(&listed[0]).unwrap();
    assert_eq!(v.as_object().unwrap().keys().next_back().unwrap(), "closes");
}

/// `TestReplies.test_choosing_another_cv_updates_open_jobs_only`.
#[test]
fn choosing_another_cv_updates_open_jobs_only() {
    let c = case();
    let open = c.job("Open", 80);
    let sent = c.job("Sent", 80);
    c.db.update_job(sent, &status("applied")).unwrap();
    c.db.reroute_cvs(&serde_json::Map::new(), "/new.pdf").unwrap();
    assert_eq!(c.db.get_job(open).unwrap().unwrap().cv_path, "/new.pdf");
    assert_eq!(c.db.get_job(sent).unwrap().unwrap().cv_path, "/cv.pdf");
    let cvs = json!({"global": {"software": "/soft.pdf"}});
    c.db.reroute_cvs(cvs.as_object().unwrap(), "/new.pdf").unwrap();
    assert_eq!(c.db.get_job(open).unwrap().unwrap().cv_path, "/soft.pdf");
}

/// The database half of `TestReplies.test_applications_and_summary`.
#[test]
fn applications_and_summary() {
    let c = case();
    let old = c.job("Old", 80);
    let new = c.job("New", 80);
    let waiting = c.job("W", 80);
    c.db.update_job(old, &status("applied")).unwrap();
    c.sql(&format!("UPDATE jobs SET applied_at = '{}' WHERE id = {old}", time::utc_iso_ago(20 * 86_400)));
    for id in [new, waiting] {
        let run = c.db.create_run(id, "lever", "auto_submit", "playwright_mcp", "").unwrap();
        c.db.update_run(run.id, &RunUpdate { mark_finished: true, ..run_status("applied") }).unwrap();
        c.db.update_job(id, &status("applied")).unwrap();
    }
    let quiet: Vec<_> = c.db.list_applications().unwrap().into_iter().map(|a| (a.company, a.quiet)).collect();
    assert_eq!(quiet.len(), 3);
    assert!(quiet.contains(&("Old".into(), true)) && quiet.contains(&("New".into(), false)));
    let at = format!("{}T10:00", time::local_date_in_days(2));
    c.db.update_job(new, &JobUpdate { interview_at: Some(at.clone()), ..status("interview") }).unwrap();
    c.db.update_job(waiting, &JobUpdate { human_reason: Some("paused_captcha".into()), ..status("skipped") }).unwrap();
    assert!(c.db.update_job(new, &JobUpdate { interview_at: Some("soon".into()), ..Default::default() }).is_err());
    let s = c.db.summary().unwrap();
    assert_eq!(s.runs.get("applied"), Some(&2));
    assert_eq!((s.runs.len(), s.human, s.quiet), (1, 1, 1));
    assert_eq!(
        s.interviews.iter().map(|i| (i.company.as_str(), i.at.as_str())).collect::<Vec<_>>(),
        [("New", at.as_str())]
    );
    assert_eq!(s.sent.len(), 2);
    assert_eq!(s.sent[0].company, "W"); // newest run first
}

#[test]
fn stats_counts() {
    let c = case();
    let tr = c.job("Tr", 90);
    c.reupsert(tr, json!({"location": "Ankara"}));
    c.job_full("N", 60, "x", "nato_unjobnet", "u");
    let s = c.job("S", 99);
    c.db.update_job(s, &status("skipped")).unwrap();
    let run = c.db.create_run(tr, "lever", "auto_submit", "playwright_mcp", "").unwrap();
    c.db.update_run(run.id, &RunUpdate { mark_finished: true, ..run_status("applied") }).unwrap();
    let paused = c.db.create_run(tr, "lever", "auto_submit", "playwright_mcp", "").unwrap();
    c.db.update_run(paused.id, &run_status("paused_login")).unwrap();
    let st = c.db.stats().unwrap();
    assert_eq!(
        (st.total, st.high_match, st.tr_count, st.nato_count, st.applied_today, st.paused_runs),
        (3, 1, 1, 1, 1, 1)
    );
    assert_eq!(serde_json::to_value(&st.by_status).unwrap(), json!({"new": 2, "skipped": 1}));
    assert_eq!(serde_json::to_value(&st.by_track).unwrap(), json!({"software": 2}));
    assert_eq!(c.db.count_automated_applied_today().unwrap(), 1);
}

#[test]
fn export_csv_like_pythons_csv_writer() {
    let c = case();
    let id = c.job("A, \"B\"", 80);
    c.db.update_job(id, &JobUpdate { notes: Some("two\nlines".into()), ..Default::default() }).unwrap();
    let skipped = c.job("Skipped", 99);
    c.db.update_job(skipped, &status("skipped")).unwrap();
    assert_eq!(
        c.db.export_csv().unwrap(),
        "ID,Status,Score,Track,Tier,Company,Title,Location,CV,URL,AppliedAt,Notes\r\n\
         1,new,80,software,global,\"A, \"\"B\"\"\",Engineer,,/cv.pdf,https://x.test/1,,\"two\nlines\"\r\n"
    );
}

// ---------------------------------------------------------------- runs

#[test]
fn runs_create_update_list() {
    let c = case();
    let id = c.job("Co", 80);
    let run = c.db.create_run(id, "lever", "draft_and_pause", "playwright_mcp", "/cv.pdf").unwrap();
    assert_eq!(
        (run.status.as_str(), run.company.as_deref(), run.raw_output.as_deref()),
        ("queued", Some("Co"), Some(""))
    );
    let err = c.db.update_run(run.id, &run_status("weird")).unwrap_err();
    assert_eq!(err.to_string(), "Invalid run status: weird");
    assert_eq!(c.db.list_runs("weird", 5).unwrap_err().to_string(), "Invalid run status: weird");
    let same = c.db.update_run(run.id, &RunUpdate::default()).unwrap().unwrap();
    assert_eq!(same, run);
    let up =
        c.db.update_run(
            run.id,
            &RunUpdate {
                raw_output: Some("raw".into()),
                question_needed: Some("Q".into()),
                mode: Some("auto_submit".into()),
                ..run_status("paused_question")
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!((up.mode.as_str(), up.question_needed.as_str(), up.finished_at.as_str()), ("auto_submit", "Q", ""));
    let listed = c.db.list_runs("", 50).unwrap();
    assert_eq!(listed[0].raw_output, None);
    let v = serde_json::to_value(&listed[0]).unwrap();
    assert!(v.get("raw_output").is_none());
    assert_eq!(c.db.list_runs("paused_question", 50).unwrap().len(), 1);
    assert_eq!(c.db.list_runs("all", 50).unwrap().len(), 1);
    assert_eq!(c.db.list_paused_runs().unwrap().len(), 1);
    assert!(c.db.next_queued_run().unwrap().is_none());
    let second = c.db.create_run(id, "lever", "m", "e", "").unwrap();
    let third = c.db.create_run(id, "lever", "m", "e", "").unwrap();
    assert_eq!(c.db.next_queued_run().unwrap().unwrap().id, second.id);
    assert_ne!(second.id, third.id);
    // A run whose job is gone (foreign keys off, as in Python).
    let orphan = c.db.create_run(9999, "lever", "m", "e", "").unwrap();
    assert_eq!(orphan.company, None);
    // Wrong JSON types read as their empty defaults.
    c.sql(&format!(
        "UPDATE automation_runs SET steps_json = '{{}}', filled_fields_json = '[1]', screenshots_json = 'x' WHERE id = {}",
        run.id
    ));
    let r = c.db.get_run(run.id).unwrap().unwrap();
    assert!(r.steps.is_empty() && r.filled_fields.is_empty() && r.screenshots.is_empty());
}

/// The SQL half of `TestNoDoubleApplications.test_crash_recovery`.
#[test]
fn crash_recovery() {
    let c = case();
    let job = c.job("X", 80);
    let ids: Vec<i64> = ["auto_submit", "draft_and_pause", "auto_submit"]
        .iter()
        .map(|m| c.db.create_run(job, "lever", m, "playwright_mcp", "").unwrap().id)
        .collect();
    for id in &ids[..2] {
        c.db.update_run(*id, &run_status("running")).unwrap();
    }
    let q = c.db.create_run(job, "lever", "m", "e", "").unwrap();
    c.db.update_run(q.id, &RunUpdate { question_needed: Some("Q".into()), ..Default::default() }).unwrap();
    let r = c.db.create_run(job, "lever", "m", "e", "").unwrap();
    c.db.update_run(r.id, &RunUpdate { steps: Some(vec![json!("x")]), ..Default::default() }).unwrap();
    assert_eq!(c.db.recover_interrupted_runs().unwrap(), 5);
    let st: Vec<String> = ids.iter().map(|i| c.db.get_run(*i).unwrap().unwrap().status).collect();
    assert_eq!(st, ["skipped", "failed", "cancelled"]);
    assert_eq!(c.db.get_run(q.id).unwrap().unwrap().status, "paused_question");
    assert_eq!(c.db.get_run(r.id).unwrap().unwrap().status, "paused_review");
    let first = c.db.get_run(ids[0]).unwrap().unwrap();
    assert!(first.error_message.contains("may already be sent") && !first.finished_at.is_empty());
    assert_eq!(c.db.get_job(job).unwrap().unwrap().status, "skipped");
    assert_eq!(c.db.recover_interrupted_runs().unwrap(), 0);
}

/// The database half of `TestNoSecondApplicationFromTheQueue.test_a_run_for_a_job_applied_long_before_still_runs`.
#[test]
fn handled_by_another_run() {
    let c = case();
    let job = c.job("Firm", 80);
    let old = c.db.create_run(job, "lever", "auto_submit", "playwright_mcp", "").unwrap();
    c.db.update_run(old.id, &RunUpdate { mark_finished: true, ..run_status("applied") }).unwrap();
    c.sql(&format!("UPDATE automation_runs SET finished_at = '2020-01-01T00:00:00+00:00' WHERE id = {}", old.id));
    let again = c.db.create_run(job, "lever", "draft_and_pause", "playwright_mcp", "").unwrap();
    assert!(!c.db.handled_by_another_run(&again).unwrap());
    c.db.update_run(old.id, &RunUpdate { mark_finished: true, ..run_status("applied") }).unwrap();
    assert!(c.db.handled_by_another_run(&again).unwrap());
    c.db.update_run(old.id, &run_status("failed")).unwrap();
    assert!(!c.db.handled_by_another_run(&again).unwrap());
}

/// The database half of `TestClearHistory.test_clear_keeps_daily_count_and_open_items`.
#[test]
fn clear_keeps_daily_count_and_open_items() {
    let c = case();
    let finish = |company: &str, st: &str| {
        let id = c.job(company, 80);
        let run = c.db.create_run(id, "lever", "auto_submit", "playwright_mcp", "").unwrap();
        c.db.update_run(run.id, &RunUpdate { mark_finished: true, steps: Some(vec![json!("s")]), ..run_status(st) })
            .unwrap();
        run.id
    };
    let sent = finish("Sent", "applied");
    finish("Fail", "failed");
    let ask = c.job("Ask", 70);
    let run = c.db.create_run(ask, "lever", "draft_and_pause", "playwright_mcp", "").unwrap();
    c.db.update_run(run.id, &RunUpdate { question_needed: Some("Q".into()), ..run_status("paused_question") }).unwrap();
    // An archived run from an earlier day is removed for good.
    let earlier = finish("Earlier", "applied");
    c.sql(&format!(
        "UPDATE automation_runs SET archived = 1, finished_at = '2020-01-01T00:00:00+00:00' WHERE id = {earlier}"
    ));
    assert_eq!(c.db.clear_runs(false).unwrap().len(), 2);
    let left: Vec<_> = c.db.list_runs("", 50).unwrap().into_iter().map(|r| (r.company.unwrap(), r.status)).collect();
    assert_eq!(left, [("Ask".to_string(), "paused_question".to_string())]);
    assert_eq!(c.db.count_automated_applied_today().unwrap(), 1);
    let kept = c.db.get_run(sent).unwrap().unwrap();
    assert_eq!((kept.archived, kept.steps.len()), (1, 0));
    assert!(c.db.get_run(earlier).unwrap().is_none());
    assert!(c.db.clear_runs(false).unwrap().is_empty());
    assert_eq!(c.db.clear_runs(true).unwrap(), [run.id]);
}

// ---------------------------------------------------------------- the queue

/// The queue half of `TestAutopilot.test_turkey_focus`.
#[test]
fn turkey_focus() {
    let c = case();
    for (company, score, place) in [
        ("Abroad", 99, "London"),
        ("Picked", 98, "Berlin"),
        ("Ist", 80, "İSTANBUL"),
        ("Ank", 70, "Ankara, TUR"),
        ("Tr", 75, "Türkiye"),
    ] {
        let id = c.job(company, score);
        c.reupsert(id, json!({"location": place}));
        if company == "Picked" {
            c.db.update_job(id, &status("shortlisted")).unwrap();
        }
    }
    let order = |region: &str| c.companies(&QueueFilter { region: region.into(), ..Default::default() });
    assert_eq!(order("turkey"), ["Picked", "Ist", "Tr", "Ank"]);
    assert_eq!(order("turkey_first"), ["Picked", "Ist", "Tr", "Ank", "Abroad"]);
    assert_eq!(order("all"), ["Picked", "Abroad", "Ist", "Tr", "Ank"]);
}

/// `TestAutopilot.test_hidden_employers_are_not_one_company`.
#[test]
fn hidden_employers_are_not_one_company() {
    let c = case();
    for i in 0..4 {
        c.job_full("Gizli Şirket", 90, &format!("Role {i}"), "lever", "https://x.test/1");
    }
    assert_eq!(c.db.get_queue_candidates(&QueueFilter { max_per_company: 2, ..Default::default() }).unwrap().len(), 4);
    for i in 0..2 {
        c.db.upsert_jobs(&[new_job(json!({"external_id": format!("g{i}"), "company": "GİZLİ FİRMA", "title": "Same",
            "url": "https://x.test/1", "score": 90}))])
            .unwrap();
    }
    // Hidden employers skip the duplicate-role rule too.
    assert_eq!(c.db.get_queue_candidates(&QueueFilter::default()).unwrap().len(), 6);
}

/// The queue rules behind `TestAutopilot.test_company_limit_and_duplicate_listing`.
#[test]
fn company_limit_and_duplicate_listing() {
    let c = case();
    for i in 0..4 {
        c.job_full("Big", 90 - i, &format!("Role {i}"), "lever", "https://x.test/1");
    }
    c.job_full("Solo", 70, "Dev", "lever", "https://x.test/1");
    c.job_full("solo ", 69, "dev", "linkedin", "https://x.test/1");
    let filter = QueueFilter { max_per_company: 2, ..Default::default() };
    assert_eq!(c.companies(&filter), ["Big", "Big", "Solo"]);
    // Applications in the last 30 days count towards the limit.
    let big = c.db.list_jobs("all", "", "", 0, "", 200).unwrap().into_iter().find(|j| j.title == "Role 3").unwrap();
    c.db.update_job(big.id, &status("applied")).unwrap();
    assert_eq!(c.companies(&filter), ["Big", "Solo"]);
    c.sql(&format!("UPDATE jobs SET applied_at = '{}' WHERE id = {}", time::utc_iso_ago(31 * 86_400), big.id));
    assert_eq!(c.companies(&filter), ["Big", "Big", "Solo"]);
    // A role already applied to is not offered again under another listing.
    c.db.update_job(c.job_full("Solo", 50, "dev", "ashby", "https://x.test/9"), &status("applied")).unwrap();
    assert_eq!(c.companies(&filter), ["Big", "Big"]);
    assert_eq!(c.companies(&QueueFilter { limit: 1, ..filter.clone() }), ["Big"]);
}

/// The queue half of `TestAutopilot.test_closed_jobs_switch_to_kariyer_with_its_own_score`.
#[test]
fn kariyer_has_its_own_score() {
    let c = case();
    c.job_full("Kariyer", 56, "Engineer", "kariyer", "https://k.test/1");
    c.job_full("Weak", 50, "Engineer", "kariyer", "https://k.test/2");
    c.job("Lever", 56);
    let filter = QueueFilter { min_score: 65, kariyer_min_score: Some(55), ..Default::default() };
    assert_eq!(c.companies(&filter), ["Kariyer"]);
    assert!(c.companies(&QueueFilter { min_score: 65, ..Default::default() }).is_empty());
}

/// `TestNoDoubleApplications.test_job_is_dropped_after_two_real_failures`.
#[test]
fn job_is_dropped_after_two_real_failures() {
    let c = case();
    let job = c.job("Bad", 80);
    // A failure without steps never reached the form: it does not count.
    let run = c.db.create_run(job, "lever", "auto_submit", "playwright_mcp", "").unwrap();
    c.db.update_run(run.id, &RunUpdate { mark_finished: true, ..run_status("failed") }).unwrap();
    for _ in 0..2 {
        assert_eq!(c.db.get_queue_candidates(&QueueFilter::default()).unwrap().len(), 1);
        let run = c.db.create_run(job, "lever", "auto_submit", "playwright_mcp", "").unwrap();
        assert!(c.db.get_queue_candidates(&QueueFilter::default()).unwrap().is_empty()); // an active run
        c.db.update_run(
            run.id,
            &RunUpdate { steps: Some(vec![json!("opened")]), mark_finished: true, ..run_status("failed") },
        )
        .unwrap();
    }
    assert!(c.db.get_queue_candidates(&QueueFilter::default()).unwrap().is_empty());
    assert_eq!(c.db.get_queue_candidates(&QueueFilter { max_failures: 3, ..Default::default() }).unwrap().len(), 1);
}

/// The queue half of `TestWantedCompanies.test_wanted_companies_go_first_with_a_lower_score`.
#[test]
fn wanted_companies_go_first_with_a_lower_score() {
    let c = case();
    c.job("Good", 90);
    c.job("Aselsan", 43);
    c.job("Tusaş Motor", 41);
    c.job("Low", 50);
    c.job_full("Aselsan", 30, "Cook", "lever", "https://x.test/1");
    let wanted = |j: &Job| ["aselsan", "tusaş"].iter().any(|w| j.company.to_lowercase().contains(w));
    let filter = QueueFilter { wanted: Some(&wanted), wanted_min_score: 40, ..Default::default() };
    assert_eq!(c.companies(&filter), ["Aselsan", "Tusaş Motor", "Good"]);
}

#[test]
fn queue_sources_shortlist_skip_and_chosen_pages() {
    let c = case();
    c.job("Lever", 90);
    c.job_full("Linked", 80, "E", "linkedin", "https://l.test/1");
    c.job_full("NoUrl", 99, "E", "lever", "  ");
    c.job_full("Nato", 99, "E", "nato_unjobnet", "https://n.test");
    let page = c.job_full("Page", 1, "E", "career_page", "https://p.test/1");
    let page_low = c.job_full("PageNotChosen", 1, "E", "career_page", "https://p.test/2");
    let _ = page_low;
    let names = |f: QueueFilter<'_>| c.companies(&f);
    assert_eq!(names(QueueFilter::default()), ["Lever", "Linked"]);
    c.db.update_job(page, &status("shortlisted")).unwrap();
    assert_eq!(names(QueueFilter::default()), ["Page", "Lever", "Linked"]);
    let sources = |s: &[&str]| Some(s.iter().map(|x| x.to_string()).collect::<Vec<_>>());
    assert_eq!(names(QueueFilter { sources: sources(&[" LinkedIn "]), ..Default::default() }), ["Linked"]);
    assert_eq!(
        names(QueueFilter { sources: sources(&["ats", "career_page"]), ..Default::default() }),
        ["Page", "Lever"]
    );
    assert_eq!(names(QueueFilter { sources: sources(&["", " "]), ..Default::default() }), ["Page", "Lever", "Linked"]);
    assert_eq!(names(QueueFilter { sources: Some(vec![]), ..Default::default() }), ["Page", "Lever", "Linked"]);
    assert_eq!(names(QueueFilter { only_shortlisted: true, ..Default::default() }), ["Page"]);
    let skip = |j: &Job| j.company == "Lever";
    assert_eq!(names(QueueFilter { skip: Some(&skip), ..Default::default() }), ["Page", "Linked"]);
}

// ---------------------------------------------------------------- pure helpers

/// golden/text.json `fold` and `closing_date`.
#[test]
fn golden_text_fold_and_closing_date() {
    let golden: Value = serde_json::from_str(include_str!("../../../testdata/golden/text.json")).unwrap();
    for case in golden["fold"].as_array().unwrap() {
        assert_eq!(giga_core::text::fold(case["text"].as_str().unwrap()), case["fold"].as_str().unwrap(), "{case}");
    }
    for case in golden["closing_date"].as_array().unwrap() {
        assert_eq!(db::closing_date(case["description"].as_str().unwrap()), case["closes"].as_str().unwrap(), "{case}");
    }
    assert_eq!(db::closing_date("x Closing: 0 Jan 2027"), "");
    assert_eq!(db::closing_date("x Closing: 29 Feb 2028 y"), "2028-02-29");
}

#[test]
fn turkey_and_hidden_employer_rules() {
    let job = |ats: &str, location: &str| -> Job {
        serde_json::from_value(json!({
            "id": 1, "external_id": "e", "company": "c", "ats": ats, "title": "t", "location": location,
            "region": "", "url": "", "description": "", "score": 0, "track": "", "tier": "", "cv_path": "",
            "status": "new", "notes": "", "claude_analysis": "", "claude_draft": "", "created_at": "",
            "updated_at": "", "applied_at": "", "human_reason": "", "human_detail": "", "prepared": "",
            "interview_at": "", "cv_advice": "", "reasons": []
        }))
        .unwrap()
    };
    for (ats, place, turkey) in [
        ("kariyer", "Berlin", true),
        ("baykar", "", true),
        ("lever", "ESKİŞEHİR", true),
        ("lever", "Ankara, TUR", true),
        ("lever", "Turkiye", true),
        ("lever", "Saturn", false),
        ("lever", "Tours, France", false),
        ("lever", "London", false),
    ] {
        assert_eq!(db::is_turkey_job(&job(ats, place)), turkey, "{ats} {place}");
    }
    assert!(db::is_hidden_employer("GİZLİ Firma"));
    assert!(db::is_hidden_employer("Confidential"));
    assert!(db::is_hidden_employer("LinkedIn Employer"));
    assert!(!db::is_hidden_employer("Gizlice"));
    assert!(!db::is_hidden_employer("The Confidential Co"));
}

/// Login and CAPTCHA skips go back in the queue together; other reasons stay where they are.
#[test]
fn requeue_skipped_jobs() {
    let c = case();
    let mut ids = Vec::new();
    for (company, reason) in
        [("A", "paused_login"), ("B", "paused_login"), ("C", "paused_captcha"), ("D", "paused_question")]
    {
        let id = c.job(company, 80);
        let update = JobUpdate {
            status: Some("skipped".into()),
            human_reason: Some(reason.into()),
            human_detail: "x".into(),
            ..Default::default()
        };
        c.db.update_job(id, &update).unwrap();
        ids.push(id);
    }
    assert_eq!(c.db.requeue_skipped("paused_login").unwrap(), 2);
    assert_eq!(c.db.requeue_skipped("paused_login").unwrap(), 0, "nothing left to put back");
    let status = |id: i64| c.db.get_job(id).unwrap().unwrap().status;
    assert_eq!([status(ids[0]), status(ids[1]), status(ids[2]), status(ids[3])], ["new", "new", "skipped", "skipped"]);
    assert_eq!(c.db.requeue_skipped("paused_captcha").unwrap(), 1);
    for bad in ["paused_question", "closed", "", "x' OR 1=1 --"] {
        assert!(c.db.requeue_skipped(bad).is_err(), "{bad}");
    }
    assert_eq!(status(ids[3]), "skipped");
    // Back in the queue means the autopilot can pick them again.
    let queued = c.companies(&QueueFilter::default());
    assert!(["A", "B", "C"].iter().all(|n| queued.contains(&n.to_string())), "{queued:?}");
    assert!(!queued.contains(&"D".to_string()));
}

/// The AI engine of a run is stored and read back; a database from before it gets the column.
#[test]
fn runs_keep_their_ai_engine() {
    let c = case();
    let job = c.job("A", 80);
    let run = c.db.create_run(job, "lever", "auto_submit", "playwright_mcp", "/cv.pdf").unwrap();
    assert_eq!(run.ai_engine, "");
    let update = RunUpdate { ai_engine: Some("antigravity".into()), ..Default::default() };
    assert_eq!(c.db.update_run(run.id, &update).unwrap().unwrap().ai_engine, "antigravity");
    assert_eq!(c.db.list_runs("", 10).unwrap()[0].ai_engine, "antigravity");
    c.sql("ALTER TABLE automation_runs DROP COLUMN ai_engine");
    let db = JobDb::open(&c.path).unwrap();
    assert_eq!(db.get_run(run.id).unwrap().unwrap().ai_engine, "", "added back, empty for old runs");
}

/// A source list saved before the remote boards were added ("Other feeds" as its older names) still
/// takes their jobs; a list without that box does not.
#[test]
fn older_other_feeds_list_takes_the_remote_boards() {
    let c = case();
    c.job_full("Board", 80, "Engineer", "himalayas", "https://himalayas.app/companies/x/jobs/1");
    c.job_full("Feed", 80, "Engineer", "arbeitnow", "https://x.test/2");
    c.job_full("Lev", 80, "Engineer", "lever", "https://x.test/3");
    let pick = |sources: &[&str]| {
        let sources: Vec<String> = sources.iter().map(|s| s.to_string()).collect();
        let mut got = c.companies(&QueueFilter { sources: Some(sources), ..QueueFilter::default() });
        got.sort();
        got
    };
    assert_eq!(pick(&["ats", "arbeitnow", "remotive", "nato_unjobnet", "manual"]), ["Board", "Feed", "Lev"]);
    assert_eq!(pick(&["ats"]), ["Lev"]);
    assert_eq!(pick(&["himalayas"]), ["Board"]);
}

// ---------------------------------------------------------------- history across a new database

/// An older copy of the database, with the jobs of `rows`: (external id, company, title, url, status).
fn older_db(dir: &Path, rows: &[(&str, &str, &str, &str, &str)]) -> PathBuf {
    let path = dir.join("backup").join("applications.db");
    let old = JobDb::open(&path).unwrap();
    for (ext, company, title, url, st) in rows {
        old.upsert_jobs(&[new_job(json!({"external_id": ext, "company": company, "title": title, "url": url,
            "score": 80, "ats": "greenhouse"}))])
            .unwrap();
        let id =
            old.list_jobs("all", "", "", 0, "", 100).unwrap().into_iter().find(|j| j.external_id == *ext).unwrap().id;
        old.update_job(id, &status(st)).unwrap();
    }
    let five_days = time::utc_iso_ago(5 * 86_400);
    old.connect().unwrap().execute("UPDATE jobs SET applied_at = ? WHERE status != 'new'", [&five_days]).unwrap();
    path
}

#[test]
fn import_history_brings_sent_jobs_over_once() {
    let c = case();
    let old = older_db(
        c._tmp.path(),
        &[
            ("a1", "Alpha", "Security Engineer", "https://a.test/1", "applied"),
            ("b1", "Big", "Role X", "https://b.test/x", "applied"),
            ("n1", "Never", "Dev", "https://n.test/1", "new"),
            ("d1", "Delta", "AI Engineer", "https://d.test/1", "interview"),
        ],
    );
    let before = std::fs::read(&old).unwrap();
    // Here: Alpha's job not sent yet, Delta's under another id (same link) sent later, and two Big roles.
    let alpha = c.job_full("Alpha", 80, "Security Engineer", "greenhouse", "https://a.test/1");
    c.sql("UPDATE jobs SET external_id = 'a1' WHERE company = 'Alpha'");
    let delta = c.job_full("Delta", 80, "AI Engineer", "lever", "https://d.test/1");
    c.db.update_job(delta, &status("applied")).unwrap();
    c.job_full("Big", 90, "Role X", "linkedin", "https://linkedin.test/x");
    c.job_full("Big", 85, "Role Y", "linkedin", "https://linkedin.test/y");
    c.job_full("Other", 70, "Dev", "lever", "https://o.test/1");

    let counts = c.db.import_history(&old).unwrap();
    assert_eq!((counts.found, counts.inserted, counts.marked, counts.dated, counts.unchanged), (3, 1, 1, 1, 0));
    let job = c.db.get_job(alpha).unwrap().unwrap();
    assert_eq!(job.status, "applied");
    assert!(job.applied_at < time::utc_iso_ago(4 * 86_400), "the older date: {}", job.applied_at);
    assert!(job.notes.contains("[Imported from backup/applications.db]"), "{}", job.notes);
    let delta_now = c.db.get_job(delta).unwrap().unwrap();
    assert_eq!(delta_now.status, "applied", "a sent job keeps its own status");
    assert!(delta_now.applied_at < time::utc_iso_ago(86_400), "the earlier date wins");
    let big = c.db.list_jobs("applied", "", "", 0, "", 100).unwrap().into_iter().find(|j| j.external_id == "b1");
    assert_eq!(big.map(|j| (j.company, j.title)), Some(("Big".into(), "Role X".into())));
    assert!(c.db.list_jobs("all", "", "", 0, "", 100).unwrap().iter().all(|j| j.external_id != "n1"));
    assert!(c.db.list_runs("", 50).unwrap().is_empty(), "no automation runs are made");
    assert_eq!(std::fs::read(&old).unwrap(), before, "the older file is only read");

    // The queue sees the imported history: Big's Role X is taken, and Big used its limit of 1.
    assert_eq!(c.companies(&QueueFilter { min_score: 0, ..Default::default() }), ["Big", "Other"]);
    assert_eq!(c.companies(&QueueFilter { min_score: 0, max_per_company: 1, ..Default::default() }), ["Other"]);

    let again = c.db.import_history(&old).unwrap();
    assert_eq!((again.found, again.inserted, again.marked, again.dated, again.unchanged), (3, 0, 0, 0, 3));
    let job = c.db.get_job(alpha).unwrap().unwrap();
    assert_eq!(job.notes.matches("[Imported from").count(), 1);
}

#[test]
fn import_history_refuses_the_same_file_and_a_missing_one() {
    let c = case();
    assert!(c.db.import_history(&c.path).unwrap_err().to_string().contains("this database"));
    assert!(c.db.import_history(&c.path.with_file_name("nope.db")).unwrap_err().to_string().contains("No database"));
}

/// "Clear history" deletes run records only: the jobs stay applied, so the duplicate check and the
/// company limit (which read the jobs) still see every application.
#[test]
fn clearing_history_keeps_what_the_queue_needs() {
    let c = case();
    let sent = c.job_full("Big", 90, "Role X", "lever", "https://x.test/1");
    let run = c.db.create_run(sent, "lever", "auto_submit", "playwright_mcp", "").unwrap();
    c.db.update_run(run.id, &RunUpdate { mark_finished: true, ..run_status("applied") }).unwrap();
    c.db.update_job(sent, &status("applied")).unwrap();
    c.job_full("Big", 80, "Role X", "linkedin", "https://x.test/2");
    c.job_full("Big", 70, "Role Y", "linkedin", "https://x.test/3");
    c.sql("UPDATE automation_runs SET finished_at = '2020-01-01T00:00:00+00:00'");
    c.db.clear_runs(true).unwrap();
    assert!(c.db.list_runs("", 50).unwrap().is_empty());
    let filter = QueueFilter { min_score: 0, max_per_company: 1, ..Default::default() };
    assert!(c.companies(&filter).is_empty(), "Role X is taken and Big used its limit");
    assert_eq!(c.companies(&QueueFilter { min_score: 0, ..Default::default() }), ["Big"]);
}
