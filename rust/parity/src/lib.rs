//! The parity harness: start the Python app (`python3 app.py`) and the Rust server on two identical
//! copies of a fake fixture, send both the same requests in the same order, and compare the answers.
//!
//! * Fixture: `rust/parity/fixture/` (fake data only), copied twice into a temporary folder; the
//!   database is created by the Python app's own `JobDB` (so the schema is the reference) and seeded
//!   once from `seed.sql`, then copied, so both servers start from the same bytes.
//! * Python side: this checkout's `app.py`, `desktop_auth.py`, `core/`, `static/`, `assets/` copied next
//!   to the fixture (app.py keeps its files next to itself). Skipped when Python 3.12+ is missing.
//! * Rust side: `giga_server::serve` in this process, on port 0.
//! * Comparison: status code, content type, and the JSON body after [`normalize`] (timestamps, the
//!   fixture folder, ids made from the clock). Cases marked [`Compare::Status`] compare only the status
//!   (their message comes from Python's runtime, e.g. a JSON decode error).
//! * Machine probes: `/api/auto/status` and others that look at the computer (the CDP port 9333, the
//!   browser profile lock) run only when `GIGA_PARITY_SANDBOXED` is set, which `run.sh` does inside a
//!   private network namespace.
//!
//! Requests never reach a job site or an AI engine: the fixture has no sources, `ai_engine` is
//! `claude` (so no `agy usage`), and no case starts the browser worker or a text call.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

/// The fixture folder in the repository.
pub fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixture")
}

/// The repository root (the page in `static/` and `assets/`).
pub fn repo_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The variable naming a folder with the Python app (`app.py`, `cli.py`, `desktop_auth.py`, `core/`).
pub const PYTHON_REPO_ENV: &str = "GIGA_PYTHON_REPO";

/// Where the Python app's code is: `GIGA_PYTHON_REPO` (run.sh puts the last Python commit there), or
/// this tree if it still has `app.py`. `None`: the Python side is skipped.
pub fn python_repo() -> Option<PathBuf> {
    let given = std::env::var_os(PYTHON_REPO_ENV).filter(|v| !v.is_empty()).map(PathBuf::from);
    given.or_else(|| Some(repo_dir())).filter(|dir| dir.join("app.py").is_file() && dir.join("core").is_dir())
}

/// A fake PDF: the app only checks that a CV starts with `%PDF-`.
pub const FAKE_PDF: &[u8] = b"%PDF-1.4\n% fake CV for the parity fixture, not a real document\n%%EOF\n";

/// A fake screenshot (the server only looks at the extension).
pub const FAKE_PNG: &[u8] = b"\x89PNG\r\n\x1a\n fake screenshot for the parity fixture";

/// How to run the harness.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Only the Python side (checks the fixture and the cases while the Rust server is unfinished).
    pub python_only: bool,
    /// Write every normalised Python answer to this folder (`<case>.json`).
    pub record: Option<PathBuf>,
    /// Inside a private network namespace: the cases that probe the machine run too.
    pub sandboxed: bool,
}

/// What to compare for a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compare {
    /// Status, content type and the normalised body.
    Exact,
    /// Status and content type only (the message comes from Python's runtime).
    Status,
    /// Status, content type and the body's length (the page's files, the CSV).
    Bytes,
    /// Status and the set of top-level JSON keys (answers that describe the machine).
    Keys,
}

/// One request. `{ROOT}` in the target, the headers and the body is replaced by the server's folder.
#[derive(Debug, Clone)]
pub struct Case {
    pub name: &'static str,
    pub method: &'static str,
    pub target: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<String>,
    pub compare: Compare,
}

fn get(name: &'static str, target: &str, compare: Compare) -> Case {
    Case { name, method: "GET", target: target.into(), headers: Vec::new(), body: None, compare }
}

fn post(name: &'static str, target: &str, body: Value, compare: Compare) -> Case {
    Case { name, method: "POST", target: target.into(), headers: Vec::new(), body: Some(body.to_string()), compare }
}

fn raw_post(name: &'static str, target: &str, body: &str, compare: Compare) -> Case {
    Case { name, method: "POST", target: target.into(), headers: Vec::new(), body: Some(body.into()), compare }
}

/// Every case, in order (later cases see the changes of earlier ones on both servers).
pub fn cases(sandboxed: bool) -> Vec<Case> {
    use Compare::*;
    let mut c = vec![
        // The page and its files.
        get("index", "/", Bytes),
        get("index_html", "/index.html", Bytes),
        get("app_css", "/static/app.css", Bytes),
        get("app_js", "/static/app.js", Bytes),
        get("giga_jpg", "/static/giga.jpg", Bytes),
        get("other_jpg_404", "/static/other.jpg", Exact),
        get("traversal_404", "/static/../app.py", Exact),
        get("unknown_404", "/api/nope", Exact),
        // Reading.
        get("meta", "/api/meta", Exact),
        get("profile", "/api/profile", Exact),
        get("career_pages", "/api/career-pages", Exact),
        get("site_profiles", "/api/profile/sites", Exact),
        get("summary", "/api/summary", Exact),
        get("applications", "/api/applications", Exact),
        get("stats", "/api/stats", Exact),
        get("jobs", "/api/jobs", Exact),
        get("jobs_all", "/api/jobs?status=all", Exact),
        get("jobs_blank_status", "/api/jobs?status=&limit=", Exact),
        get("jobs_tr", "/api/jobs?region=TR", Exact),
        get("jobs_nato", "/api/jobs?region=NATO", Exact),
        get("jobs_emea", "/api/jobs?region=EMEA", Exact),
        get("jobs_search", "/api/jobs?search=RUST&min_score=60", Exact),
        get("jobs_track_limit", "/api/jobs?track=cyber&limit=1", Exact),
        get("jobs_bad_min_score", "/api/jobs?min_score=abc", Exact),
        get("job_1", "/api/jobs/1", Exact),
        get("job_missing", "/api/jobs/999999999", Exact),
        get("job_not_digits", "/api/jobs/abc", Exact),
        get("export_csv", "/api/export.csv", Bytes),
        get("cv_missing_path", "/api/cv/view", Exact),
        get("cv_outside", "/api/cv/view?path=/etc/passwd", Exact),
        get("cv_ok", "/api/cv/view?path={ROOT}/data/cvs/Fixture_CV.pdf", Bytes),
        get("cv_traversal", "/api/cv/view?path={ROOT}/data/cvs/../../config/profile.json", Exact),
        get("human", "/api/human", Exact),
        get("runs", "/api/auto/runs", Exact),
        get("runs_paused", "/api/auto/runs?status=paused&limit=1", Exact),
        get("runs_failed", "/api/auto/runs?status=failed", Exact),
        get("runs_bad_status", "/api/auto/runs?status=nonsense", Exact),
        get("runs_bad_limit", "/api/auto/runs?limit=x", Exact),
        get("screenshot_missing", "/api/auto/screenshot", Exact),
        get("screenshot_outside", "/api/auto/screenshot?path=../../config/profile.json", Exact),
        // Who may ask.
        Case { headers: vec![("Host", "evil.test".into())], ..get("host_evil", "/api/meta", Exact) },
        Case {
            headers: vec![("Origin", "https://evil.test".into())],
            ..post("origin_evil", "/api/auto/autopilot", json!({"enabled": true}), Exact)
        },
        Case {
            headers: vec![("Origin", "null".into())],
            ..post("origin_null", "/api/auto/stop-queue", json!({}), Exact)
        },
        Case { method: "PUT", ..get("put_501", "/api/stats", Status) },
        Case { method: "DELETE", ..get("delete_501", "/api/stats", Status) },
        // Bad input.
        raw_post("broken_json", "/api/jobs/manual", "{broken", Status),
        raw_post("not_an_object", "/api/jobs/manual", "[1, 2]", Exact),
        post("manual_missing", "/api/jobs/manual", json!({}), Exact),
        post(
            "manual_js_url",
            "/api/jobs/manual",
            json!({"company": "a", "title": "b", "url": "javascript:alert(1)"}),
            Exact,
        ),
        post(
            "manual_ok",
            "/api/jobs/manual",
            json!({"company": "Fixture Labs", "title": "Rust Security Engineer", "location": "Ankara, Turkey", "url": "https://fixture.invalid/jobs/1", "description": "Rust, SIEM, 3 years of experience"}),
            Exact,
        ),
        post(
            "update_status",
            "/api/jobs/2/update",
            json!({"status": "interview", "notes": "call on Monday", "interview_at": "2099-01-05T10:00"}),
            Exact,
        ),
        post("update_bad_status", "/api/jobs/2/update", json!({"status": "bogus"}), Exact),
        post("update_bad_date", "/api/jobs/2/update", json!({"interview_at": "not a date"}), Exact),
        post("update_not_digits", "/api/jobs/abc/update", json!({}), Exact),
        post("update_missing", "/api/jobs/999999999/update", json!({}), Exact),
        post("job_action_too_deep", "/api/jobs/1/x/y", json!({}), Exact),
        post("job_action_unknown", "/api/jobs/1/nope", json!({}), Exact),
        post("prepare_not_nato", "/api/jobs/1/prepare", json!({}), Exact),
        post("cv_advice_bad_cv", "/api/jobs/1/cv-advice", json!({"cv": "/not/in/the/list.pdf"}), Exact),
        // Settings and the autopilot (nothing starts: the autopilot stays off).
        post("autopilot_bad_settings", "/api/auto/autopilot", json!({"settings": 1}), Exact),
        post("autopilot_out_of_range", "/api/auto/autopilot", json!({"settings": {"min_score": 500}}), Exact),
        post(
            "autopilot_settings",
            "/api/auto/autopilot",
            json!({"settings": {"min_score": 70, "region": "turkey_first", "sources": ["LinkedIn"]}}),
            Exact,
        ),
        post("autopilot_off", "/api/auto/autopilot", json!({"enabled": false}), Exact),
        post("stop_queue", "/api/auto/stop-queue", json!({"force": false}), Exact),
        post("engine_bad", "/api/settings/engine", json!({"ai_engine": "bogus"}), Exact),
        post(
            "engine_bad_model",
            "/api/settings/engine",
            json!({"ai_engine": "claude", "agy_model": "BAD MODEL"}),
            Exact,
        ),
        post(
            "engine_claude",
            "/api/settings/engine",
            json!({"ai_engine": "claude", "agy_model": "gemini-4-carbon-medium"}),
            Keys,
        ),
        post("apply_one_bad_id", "/api/auto/apply-one", json!({"job_id": "x"}), Exact),
        post("apply_one_missing", "/api/auto/apply-one", json!({"job_id": 999999}), Exact),
        post("resume_bad_id", "/api/auto/resume", json!({}), Exact),
        post("resume_missing_run", "/api/auto/resume", json!({"run_id": 999, "action": "skip"}), Exact),
        post("resume_bad_action", "/api/auto/resume", json!({"run_id": 1, "action": "dance"}), Exact),
        post("resume_skip", "/api/auto/resume", json!({"run_id": 1, "action": "skip"}), Exact),
        post("resume_again", "/api/auto/resume", json!({"run_id": 2, "action": "resume"}), Exact),
        post("clear_history", "/api/auto/clear-history", json!({}), Exact),
        get("runs_after_clear", "/api/auto/runs?status=all", Exact),
        // Career pages and site profiles that never reach the browser.
        post("career_page_local", "/api/career-pages", json!({"url": "http://localhost:8000/jobs"}), Exact),
        post("career_page_bad", "/api/career-pages", json!({"url": "x"}), Exact),
        post("career_page_read_unsaved", "/api/career-pages/read", json!({"url": "https://nope.example/jobs"}), Exact),
        post("career_page_remove", "/api/career-pages/remove", json!({"url": "https://nope.example/jobs"}), Exact),
        post("site_check_unknown", "/api/profile/sites/check", json!({"site": "myspace"}), Exact),
        post("site_fill_no_changes", "/api/profile/sites/fill", json!({"site": "linkedin"}), Exact),
        post(
            "site_fill_nothing_selected",
            "/api/profile/sites/fill",
            json!({"site": "linkedin", "changes": [{"id": 1, "new": "x"}]}),
            Exact,
        ),
        // "About you".
        post("read_cv_not_listed", "/api/profile/read-cv", json!({"path": "/nope.pdf"}), Exact),
        post("cv_upload_bad_base64", "/api/profile/cv", json!({"name": "x.pdf", "data": "!!"}), Exact),
        post("cv_upload_not_pdf", "/api/profile/cv", json!({"name": "x.pdf", "data": "aGVsbG8="}), Exact),
        post(
            "cv_upload_ok",
            "/api/profile/cv",
            json!({"name": "../Özgeçmiş ığ.pdf", "data": "JVBERi0xLjQKJSBmYWtlCg=="}),
            Exact,
        ),
        post("profile_no_name", "/api/profile", json!({"identity": {"full_name": ""}}), Exact),
        post("profile_bad_location", "/api/profile", json!({"identity": {"location": "Ankara"}}), Exact),
        post(
            "profile_save",
            "/api/profile",
            json!({"identity": {"full_name": "Deniz Ç. Fixture", "phone": "+90 (555) 000 00 02"}, "guidance": {"text": "Security only", "search_titles": []}, "answers": {"learned_loaded": []}, "master_cv": "{ROOT}/data/cvs/Fixture_CV.pdf"}),
            Exact,
        ),
        get("profile_after_save", "/api/profile", Exact),
        post("harvest_no_sources", "/api/harvest", json!({"mode": "all", "min_score": 38}), Exact),
        // Added with the Rust server (WP5): the rest of what the routes do without the browser or AI.
        get(
            "cv_uploaded_turkish_name",
            "/api/cv/view?path={ROOT}/data/cvs/%C3%96zge%C3%A7mi%C5%9F_%C4%B1%C4%9F.pdf",
            Bytes,
        ),
        get("cv_master_by_tilde_less_path", "/api/cv/view?path={ROOT}/data/cvs/./Fixture_CV.pdf", Bytes),
        get("cv_not_a_pdf", "/api/cv/view?path={ROOT}/data/cvs/notes.txt", Exact),
        get("screenshot_ok", "/api/auto/screenshot?path=run_1/shot.png", Bytes),
        get("screenshot_absolute", "/api/auto/screenshot?path={ROOT}/data/screenshots/run_1/shot.png", Bytes),
        get("screenshot_wrong_type", "/api/auto/screenshot?path=run_1/notes.txt", Exact),
        get("screenshot_missing_file", "/api/auto/screenshot?path=run_1/nope.png", Exact),
        get("job_last_segment_only", "/api/jobs/abc/1", Exact),
        get("job_query_ignored", "/api/jobs/2?x=1", Exact),
        get("jobs_skipped", "/api/jobs?status=skipped", Exact),
        get("jobs_search_plus", "/api/jobs?search=security+engineer&status=all", Exact),
        get("jobs_limit_bad", "/api/jobs?limit=1.5", Exact),
        get("runs_limit_zero", "/api/auto/runs?limit=0&status=+FAILED+", Exact),
        get("runs_limit_huge", "/api/auto/runs?limit=9999", Exact),
        Case { method: "HEAD", ..get("head_501", "/api/stats", Status) },
        Case { headers: vec![("Host", "localhost".into())], ..get("host_localhost", "/api/stats", Exact) },
        Case {
            headers: vec![("Host", "LOCALHOST:1".into()), ("Origin", "http://localhost:1".into())],
            ..get("origin_same", "/api/stats", Exact)
        },
        Case {
            headers: vec![("Content-Length", "17000000".into())],
            body: None,
            ..post("body_too_large", "/api/jobs/manual", json!({}), Exact)
        },
        raw_post("empty_body_is_an_object", "/api/auto/stop-queue", "   ", Exact),
        post("manual_company_not_text", "/api/jobs/manual", json!({"company": 5, "title": "b"}), Exact),
        post(
            "manual_global",
            "/api/jobs/manual",
            json!({"company": "Acme", "title": "Platform Engineer", "region": "EU", "location": "Remote"}),
            Exact,
        ),
        post("update_applied", "/api/jobs/3/update", json!({"status": "applied"}), Exact),
        post("update_applied_again", "/api/jobs/3/update", json!({"status": "applied", "interview_at": ""}), Exact),
        post("update_notes_only", "/api/jobs/4/update", json!({"notes": "ğüşiöç"}), Exact),
        post("draft_unknown_job", "/api/jobs/999/draft", json!({}), Exact),
        post("harvest_region_key", "/api/harvest", json!({"region": "NATO", "min_score": "40"}), Exact),
        post("harvest_bad_min_score", "/api/harvest", json!({"min_score": "x"}), Exact),
        post("harvest_null_min_score", "/api/harvest", json!({"min_score": null}), Exact),
        post("login_browser_bad_urls", "/api/auto/login-browser", json!({"urls": "https://a.example"}), Exact),
        post("autopilot_no_change", "/api/auto/autopilot", json!({}), Exact),
        post("autopilot_null_settings", "/api/auto/autopilot", json!({"settings": null, "enabled": "yes"}), Exact),
        post("apply_one_float_id", "/api/auto/apply-one", json!({"job_id": 999.7}), Exact),
        post("apply_one_null_id", "/api/auto/apply-one", json!({"job_id": null}), Exact),
        post("resume_string_id", "/api/auto/resume", json!({"run_id": " 999 ", "action": "skip"}), Exact),
        post("read_cv_empty", "/api/profile/read-cv", json!({}), Exact),
        post("cv_upload_empty", "/api/profile/cv", json!({}), Exact),
        post("career_page_remove_missing_url", "/api/career-pages/remove", json!({}), Exact),
        post("career_page_read_empty", "/api/career-pages/read", json!({}), Exact),
        post("site_check_empty", "/api/profile/sites/check", json!({}), Exact),
        post("engine_broken_model_type", "/api/settings/engine", json!({"ai_engine": "claude", "agy_model": 5}), Exact),
        post("unknown_post", "/api/nope", json!({}), Exact),
        get("summary_at_the_end", "/api/summary", Exact),
        get("applications_at_the_end", "/api/applications", Exact),
        get("human_at_the_end", "/api/human", Exact),
        get("export_at_the_end", "/api/export.csv", Bytes),
        get("stats_at_the_end", "/api/stats", Exact),
    ];
    if sandboxed {
        c.extend([
            get("auto_status", "/api/auto/status", Keys),
            post(
                "start_queue_nothing_eligible",
                "/api/auto/start-queue",
                json!({"min_score": 101, "mode": "draft_and_pause"}),
                Exact,
            ),
            post("site_check_linkedin_no_npx", "/api/profile/sites/check", json!({"site": "linkedin"}), Status),
        ]);
    }
    c
}

/// Copies the fixture to `root` (`{ROOT}` replaced), writes the fake CV, and with `with_python` also
/// this checkout's Python app next to it.
pub fn prepare_root(root: &Path, with_python: bool) -> Result<()> {
    let fixture = fixture_dir();
    copy_tree(&fixture.join("config"), &root.join("config"), Some(root))?;
    copy_tree(&fixture.join("data"), &root.join("data"), Some(root))?;
    std::fs::create_dir_all(root.join("data/cvs"))?;
    std::fs::write(root.join("data/cvs/Fixture_CV.pdf"), FAKE_PDF)?;
    std::fs::write(root.join("data/cvs/notes.txt"), "not a CV\n")?;
    let shots = root.join("data/screenshots/run_1");
    std::fs::create_dir_all(&shots)?;
    std::fs::write(shots.join("shot.png"), FAKE_PNG)?;
    std::fs::write(shots.join("notes.txt"), "not a picture\n")?;
    if with_python {
        let python = python_repo().context("no Python code: set GIGA_PYTHON_REPO (rust/parity/run.sh does)")?;
        for file in ["app.py", "cli.py", "desktop_auth.py"] {
            std::fs::copy(python.join(file), root.join(file)).with_context(|| format!("copy {file}"))?;
        }
        copy_tree(&python.join("core"), &root.join("core"), None)?;
        // The page is this tree's (the Rust server has the same files built in).
        let repo = repo_dir();
        for dir in ["static", "assets"] {
            copy_tree(&repo.join(dir), &root.join(dir), None)?;
        }
        let engine = root.join("core/engine.py");
        let text = std::fs::read_to_string(&engine).context("read core/engine.py")?;
        if !(text.contains("CLAUDE_FALLBACKS") && text.contains("AGY_FALLBACKS")) {
            bail!("core/engine.py has no CLAUDE_FALLBACKS / AGY_FALLBACKS to turn off");
        }
        std::fs::write(&engine, text + PYTHON_NO_FALLBACKS)?;
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path, replace_root: Option<&Path>) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from).with_context(|| format!("read {}", from.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "__pycache__" {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(&name));
        if entry.file_type()?.is_dir() {
            copy_tree(&src, &dst, replace_root)?;
        } else if let (Some(root), Some("json")) = (replace_root, src.extension().and_then(|e| e.to_str())) {
            let text = std::fs::read_to_string(&src)?;
            std::fs::write(&dst, text.replace("{ROOT}", &root.display().to_string()))?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// `python3` if it is 3.12 or newer.
pub fn find_python() -> Option<PathBuf> {
    let out = Command::new("python3").args(["-c", "import sys; print(sys.version_info >= (3, 12))"]).output().ok()?;
    (String::from_utf8_lossy(&out.stdout).trim() == "True").then(|| PathBuf::from("python3"))
}

/// The environment both servers get: a fake HOME, a PATH of harmless tools only (no `claude`, `agy`,
/// `npx` or browser, even where this machine has them in /usr/bin), the engines' fallback paths
/// turned off (the Rust side by `GIGA_NO_TOOL_FALLBACKS`, the Python copy in
/// [`prepare_root`]), the time zone.
fn server_env(tmp: &Path) -> Result<Vec<(String, String)>> {
    let mut env = vec![
        ("HOME".to_string(), tmp.join("home").display().to_string()),
        ("PATH".to_string(), tool_dir(tmp)?.display().to_string()),
        ("LANG".to_string(), "C.UTF-8".to_string()),
        ("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string()),
        (NO_FALLBACKS_ENV.to_string(), "1".to_string()),
    ];
    if let Ok(tz) = std::env::var("TZ") {
        env.push(("TZ".into(), tz));
    }
    Ok(env)
}

/// The only programs the servers may find on PATH: a shell and Python (the Python app and its
/// helpers). Everything else the app looks for (the engines, `npx`, the browser, `pdftotext`) is
/// missing on both sides alike.
const PATH_TOOLS: [&str; 4] = ["sh", "bash", "env", "python3"];

/// `<tmp>/bin` with symlinks to [`PATH_TOOLS`] from /usr/bin or /bin.
fn tool_dir(tmp: &Path) -> Result<PathBuf> {
    let dir = tmp.join("bin");
    std::fs::create_dir_all(&dir)?;
    for tool in PATH_TOOLS {
        let link = dir.join(tool);
        if link.exists() {
            continue;
        }
        if let Some(real) = ["/usr/bin", "/bin"].iter().map(|d| Path::new(d).join(tool)).find(|p| p.is_file()) {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&real, &link)?;
        }
    }
    Ok(dir)
}

/// The test-only switch that turns off the Rust side's engine fallbacks (`/usr/bin/claude`, ...).
const NO_FALLBACKS_ENV: &str = "GIGA_NO_TOOL_FALLBACKS";

/// Appended to the Python copy's `core/engine.py`: the same fallbacks turned off on that side
/// (`find_binary` reads them at call time).
const PYTHON_NO_FALLBACKS: &str = "\n\n# Added by the parity harness: no fallback paths (both sides look on PATH only).\nCLAUDE_FALLBACKS = ()\nAGY_FALLBACKS = ()\n";

/// Creates the database with the Python app's schema (or the Rust one without Python) and seeds it.
fn create_db(root: &Path, python: Option<&Path>, env: &[(String, String)]) -> Result<()> {
    let db = root.join("data/applications.db");
    match python {
        Some(py) => {
            let status = Command::new(py)
                .current_dir(root)
                .env_clear()
                .envs(env.iter().cloned())
                .args(["-I", "-c", "import sys; sys.path.insert(0, '.'); from pathlib import Path; from core.db import JobDB; JobDB(Path(sys.argv[1]))"])
                .arg(&db)
                .status()?;
            if !status.success() {
                bail!("python could not create the database");
            }
        }
        None => {
            giga_core::db::JobDb::open(&db)?;
        }
    }
    let seed = std::fs::read_to_string(fixture_dir().join("seed.sql"))?.replace("{ROOT}", &root.display().to_string());
    rusqlite::Connection::open(&db)?.execute_batch(&seed)?;
    Ok(())
}

/// The Python server, stopped on drop.
struct PythonServer {
    child: Child,
    addr: SocketAddr,
}

impl Drop for PythonServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

fn start_python(py: &Path, root: &Path, env: &[(String, String)]) -> Result<PythonServer> {
    let port = free_port()?;
    let log = std::fs::File::create(root.join("python-server.log"))?;
    let child = Command::new(py)
        .current_dir(root)
        .env_clear()
        .envs(env.iter().cloned())
        // -E -s, not -I: app.py imports core/ from its own folder, which -I leaves out of sys.path.
        .args(["-E", "-s", "app.py", "--host", "127.0.0.1", "--port", &port.to_string()])
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    let server = PythonServer { child, addr: SocketAddr::from(([127, 0, 0, 1], port)) };
    if let Err(e) = wait_ready(server.addr) {
        let log = std::fs::read_to_string(root.join("python-server.log")).unwrap_or_default();
        let tail: Vec<&str> = log.lines().rev().take(25).collect::<Vec<_>>().into_iter().rev().collect();
        bail!("{e}; the Python server's log ends with:\n{}", tail.join("\n"));
    }
    Ok(server)
}

fn wait_ready(addr: SocketAddr) -> Result<()> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(30) {
        if let Ok(answer) = send(addr, "GET", "/api/stats", &[], None)
            && answer.status == 200
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    bail!("the server on {addr} did not answer within 30 s")
}

/// One raw answer.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// A minimal HTTP/1.1 client (the harness must send any Host and Origin it likes).
pub fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, String)],
    body: Option<&str>,
) -> Result<Answer> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    let mut head = format!("{method} {target} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        head.push_str(&format!("Host: {addr}\r\n"));
    }
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body
        && !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-length"))
    {
        head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if let Some(b) = body {
        stream.write_all(b.as_bytes())?;
    }
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    parse_answer(&raw)
}

fn parse_answer(raw: &[u8]) -> Result<Answer> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").context("no end of headers")?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut body = raw[split + 4..].to_vec();
    let mut lines = head.lines();
    let status: u16 =
        lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse().ok()).context("status line")?;
    let mut content_type = String::new();
    let mut chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-type" => content_type = v.trim().to_string(),
                "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
                _ => {}
            }
        }
    }
    if chunked {
        body = dechunk(&body)?;
    }
    Ok(Answer { status, content_type, body })
}

fn dechunk(mut data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = data.windows(2).position(|w| w == b"\r\n").context("chunk size")?;
        let size = usize::from_str_radix(String::from_utf8_lossy(&data[..line_end]).trim(), 16)?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

/// Masks what differs between two runs that behave the same: timestamps, the fixture folder, ids made
/// from the clock, the time in the "last event" line.
pub fn normalize(value: &Value, root: &str) -> Value {
    const TIME_KEYS: [&str; 9] = [
        "created_at",
        "updated_at",
        "applied_at",
        "started_at",
        "finished_at",
        "added_at",
        "checked_at",
        "next_cycle_at",
        "read_at",
    ];
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = if TIME_KEYS.contains(&k.as_str()) && giga_core::pyjson::truthy(v) {
                        json!("<time>")
                    } else if k == "external_id" && v.as_str().is_some_and(|s| s.starts_with("manual:")) {
                        json!("manual:<ns>")
                    } else if k == "pid" {
                        json!("<pid>")
                    } else {
                        normalize(v, root)
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|v| normalize(v, root)).collect()),
        Value::String(s) => {
            let s = s.replace(root, "{ROOT}");
            // "[12:34:56] message" → "[<clock>] message"
            let s = if s.len() > 11 && s.starts_with('[') && s.as_bytes().get(9) == Some(&b']') {
                format!("[<clock>]{}", &s[10..])
            } else {
                s
            };
            Value::String(s)
        }
        other => other.clone(),
    }
}

/// The comparable form of an answer.
fn view(answer: &Answer, compare: Compare, root: &str) -> Value {
    let parsed: Option<Value> = serde_json::from_slice(&answer.body).ok();
    let body = match compare {
        Compare::Status => Value::Null,
        Compare::Bytes => json!(answer.body.len()),
        Compare::Keys => match &parsed {
            Some(Value::Object(m)) => json!(m.keys().collect::<Vec<_>>()),
            _ => Value::Null,
        },
        Compare::Exact => {
            parsed.map(|v| normalize(&v, root)).unwrap_or_else(|| json!(String::from_utf8_lossy(&answer.body)))
        }
    };
    json!({"status": answer.status, "content_type": answer.content_type, "body": body})
}

/// The outcome of one case.
#[derive(Debug, Clone)]
pub struct CaseResult {
    pub name: &'static str,
    pub python: Option<Value>,
    pub rust: Option<Value>,
}

impl CaseResult {
    pub fn differs(&self) -> bool {
        matches!((&self.python, &self.rust), (Some(p), Some(r)) if p != r)
    }
}

/// All results.
#[derive(Debug, Default)]
pub struct Report {
    pub results: Vec<CaseResult>,
    pub notes: Vec<String>,
}

impl Report {
    pub fn failed(&self) -> bool {
        self.results.iter().any(CaseResult::differs)
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        for note in &self.notes {
            out.push_str(&format!("note: {note}\n"));
        }
        let mut same = 0;
        for r in &self.results {
            if r.differs() {
                out.push_str(&format!(
                    "DIFF {}\n  python: {}\n  rust:   {}\n",
                    r.name,
                    r.python.as_ref().map(Value::to_string).unwrap_or_default(),
                    r.rust.as_ref().map(Value::to_string).unwrap_or_default()
                ));
            } else {
                same += 1;
            }
        }
        out.push_str(&format!("{same} of {} cases answered the same\n", self.results.len()));
        out
    }
}

/// Runs every case on both servers (or only on Python with `python_only`).
pub fn run(options: &Options) -> Result<Report> {
    let mut report = Report::default();
    let mut tmp = tempfile::Builder::new().prefix("giga-parity-").tempdir()?;
    if std::env::var_os("GIGA_PARITY_KEEP").is_some() {
        tmp.disable_cleanup(true);
        report.notes.push(format!("kept {}", tmp.path().display()));
    }
    std::fs::create_dir_all(tmp.path().join("home"))?;
    let env = server_env(tmp.path())?;
    let python = if python_repo().is_none() {
        report.notes.push(format!("no Python code ({PYTHON_REPO_ENV}): the Python side is skipped"));
        None
    } else {
        find_python()
    };
    if python.is_none() {
        report.notes.push("python3 >= 3.12 not found: the Python side is skipped".into());
        if options.python_only {
            return Ok(report);
        }
    }
    if !options.sandboxed {
        // Even the plain routes ask the manager for its status, which probes the browser's CDP port
        // (127.0.0.1:9333): outside a private network namespace that could reach a browser the user
        // has open. So the harness only runs inside one.
        bail!("not in a private network namespace: run rust/parity/run.sh (it uses `unshare -rn`)");
    }

    let py_root = tmp.path().join("py");
    let rs_root = tmp.path().join("rs");
    prepare_root(&py_root, python.is_some())?;
    create_db(&py_root, python.as_deref(), &env)?;
    if !options.python_only {
        prepare_root(&rs_root, false)?;
        // Same database bytes, with the Rust copy's folder in the stored paths.
        let text_root = (py_root.display().to_string(), rs_root.display().to_string());
        let conn = rusqlite::Connection::open(py_root.join("data/applications.db"))?;
        conn.execute("VACUUM INTO ?1", [rs_root.join("data/applications.db").display().to_string()])?;
        let rs = rusqlite::Connection::open(rs_root.join("data/applications.db"))?;
        rs.execute("UPDATE jobs SET cv_path = replace(cv_path, ?1, ?2)", [&text_root.0, &text_root.1])?;
        rs.execute("UPDATE automation_runs SET cv_used = replace(cv_used, ?1, ?2)", [&text_root.0, &text_root.1])?;
    }

    // The command line: `python3 cli.py ...` and `giga ...` on the same two folders, before the routes
    // (the seeded runs are still there) and after them.
    let giga = find_giga();
    let cli = |report: &mut Report, cases: &[&[&str]]| -> Result<()> {
        let (Some(py), false) = (python.as_deref(), options.python_only) else { return Ok(()) };
        let Some(giga) = &giga else {
            report.notes.push("the giga binary was not found next to the harness: CLI cases skipped".into());
            return Ok(());
        };
        for args in cases {
            let python =
                run_cli(Command::new(py).current_dir(&py_root).args(["-E", "-s", "cli.py"]), args, &env, &py_root)?;
            let rust = run_cli(Command::new(giga).arg("--root").arg(&rs_root), args, &env, &rs_root)?;
            report.results.push(CaseResult { name: args.join(" ").leak(), python: Some(python), rust: Some(rust) });
        }
        Ok(())
    };
    cli(&mut report, CLI_CASES)?;

    let py_server = match &python {
        Some(py) => Some(start_python(py, &py_root, &env)?),
        None => None,
    };
    let rs_server = if options.python_only {
        None
    } else {
        let child_env = giga_core::childenv::ChildEnv::from_vars(env.iter().map(|(k, v)| (k.into(), v.into())));
        let mut config = giga_server::ServerConfig::new(giga_core::Root::new(&rs_root));
        config.port = 0;
        config.env = child_env;
        Some(giga_server::serve(config)?)
    };

    if let Some(dir) = &options.record {
        std::fs::create_dir_all(dir)?;
    }
    for case in cases(options.sandboxed) {
        let ask = |addr: SocketAddr, root: &Path| -> Result<Value> {
            let root_text = root.display().to_string();
            let target = case.target.replace("{ROOT}", &root_text);
            let headers: Vec<(&str, String)> =
                case.headers.iter().map(|(k, v)| (*k, v.replace("{ROOT}", &root_text))).collect();
            let body = case.body.as_ref().map(|b| b.replace("{ROOT}", &root_text));
            let answer = send(addr, case.method, &target, &headers, body.as_deref())?;
            Ok(view(&answer, case.compare, &root_text))
        };
        let python_view = match &py_server {
            Some(s) => Some(ask(s.addr, &py_root).with_context(|| format!("python: {}", case.name))?),
            None => None,
        };
        let rust_view = match &rs_server {
            Some(s) => Some(ask(s.addr, &rs_root).with_context(|| format!("rust: {}", case.name))?),
            None => None,
        };
        if let (Some(dir), Some(v)) = (&options.record, &python_view) {
            std::fs::write(dir.join(format!("{}.json", case.name)), serde_json::to_string_pretty(v)? + "\n")?;
        }
        report.results.push(CaseResult { name: case.name, python: python_view, rust: rust_view });
    }
    drop(py_server);
    if let Some(s) = rs_server {
        s.stop();
    }
    cli(&mut report, CLI_CASES_AFTER)?;

    Ok(report)
}

/// The CLI cases, in order: none starts the browser, an AI engine or a network request (the fixture
/// has no job sources).
pub const CLI_CASES: &[&[&str]] = &[
    &["cli", "runs"],
    &["cli", "runs", "--status", "paused", "--limit", "5"],
    &["cli", "runs", "--status", "Bogus"],
    &["cli", "runs", "--status", "applied"],
    &["cli", "runs", "--limit", "1"],
    &["cli", "top"],
    &["cli", "top", "--region", "TR", "--limit", "3"],
    &["cli", "top", "--track", "cyber"],
    &["cli", "export"],
    &["cli", "harvest", "--mode", "TR"],
    &["cli", "runs", "--status", "failed"],
    &["cli", "runs", "--limit", "-1"],
    &["cli", "runs", "--status", "paused", "--limit", "-1"],
    &["cli", "top", "--limit", "0"],
    // `claude` is chosen in the fixture, so neither shows `agy usage`; nothing is started.
    &["cli", "engine"],
    &["cli", "engine", "--model", "gemini-4-carbon-medium"],
    &["cli", "engine", "claude", "--model", "BAD MODEL"],
    &["cli", "engine", "--model", ""],
    // Probes the CDP port (inside run.sh's network namespace: refused) and the profile lock.
    &["cli", "preflight"],
];

/// CLI cases run after the routes.
pub const CLI_CASES_AFTER: &[&[&str]] = &[
    &["cli-after", "runs"],
    &["cli-after", "clear-history"],
    &["cli-after", "runs", "--status", "all"],
    &["cli-after", "top", "--limit", "3"],
];

/// Hints the Python CLI prints that `giga` words as its own commands (an accepted difference since
/// the Python code was removed): the Python side's output is compared after this replacement.
pub const PYTHON_HINTS: [(&str, &str); 2] = [
    ("Run `python3 cli.py browser-login`", "Run `giga browser-login`"),
    ("Run `python3 app.py` and open the page.", "Run `giga serve` and open the page."),
];

/// The `giga` binary built next to this program (`target/debug/giga`).
fn find_giga() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().skip(1).take(2).map(|d| d.join("giga")).find(|p| p.is_file())
}

/// Runs one CLI case (`args[0]` is only the label) and returns its exit code and output, with the
/// folder masked.
fn run_cli(cmd: &mut Command, args: &[&str], env: &[(String, String)], root: &Path) -> Result<Value> {
    let out = cmd.env_clear().envs(env.iter().cloned()).args(&args[1..]).stdin(Stdio::null()).output()?;
    let root_text = root.display().to_string();
    let text = |b: &[u8]| {
        let mut t = String::from_utf8_lossy(b).replace(&root_text, "{ROOT}");
        for (python, giga) in PYTHON_HINTS {
            t = t.replace(python, giga);
        }
        t
    };
    Ok(json!({"code": out.status.code(), "stdout": text(&out.stdout), "stderr": text(&out.stderr)}))
}
