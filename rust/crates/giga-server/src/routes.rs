//! The routes (`OptimizerHandler`): `GET_ROUTES`, `POST_ROUTES`, the page's files, `/api/jobs/<id>`
//! and `POST /api/jobs/<id>/<action>`.
//!
//! [`dispatch`] is the whole request handling, in the order of `do_GET` / `do_POST` (and the desktop
//! guard of `desktop_auth.guard` around it). A route returns `Result<HttpResponse>`: an
//! `Error::Value` becomes 400 `{"error": message}`, any other error 500 `{"error": message}`.
//!
//! Every handler's inputs, defaults, answers and status codes are listed in
//! docs/rust-port/inventory.md ("Routes"); the route tests of tests/test_characterisation.py and
//! tests/test_autopilot.py are ported against a mock [`crate::api::AutoApi`].

use std::path::Path;

use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Map, Value, json};

use giga_autopilot::manager::{ApplyRequest, DiscoverRequest, QueueRequest};
use giga_core::models::{Job, JobUpdate, NATO_ATS, NewJob};
use giga_core::pyjson::{py_int, py_int_str, py_str, py_type_name, str_or_empty, truthy};
use giga_core::text::py_strip;
use giga_core::{Error, Result, pyurl};
use giga_engine::AiEngine;
use giga_engine::{choice, mcp};
use giga_jobs::playbooks::py_resolve;
use giga_jobs::scorer::{self, ScoreInput};
use giga_jobs::{advice, setup};

use crate::auth::{self, DesktopAuth};
use crate::http::{HttpRequest, HttpResponse, MAX_BODY_BYTES};
use crate::state::AppState;

/// A route handler for GET: the parsed query (`parse_qs`).
pub type GetHandler = fn(&AppState, &indexmap::IndexMap<String, Vec<String>>) -> Result<HttpResponse>;
/// A route handler for POST: the JSON body (an object; `{}` when there is none).
pub type PostHandler = fn(&AppState, &serde_json::Map<String, serde_json::Value>) -> Result<HttpResponse>;

/// `GET_ROUTES`, the same paths as app.py (tests/test_characterisation.py pins the set).
pub const GET_ROUTES: [(&str, GetHandler); 17] = [
    ("/", get_index),
    ("/index.html", get_index),
    ("/api/meta", get_meta),
    ("/api/profile", get_profile),
    ("/api/career-pages", get_career_pages),
    ("/api/profile/sites", get_site_profiles),
    ("/api/summary", get_summary),
    ("/api/applications", get_applications),
    ("/api/stats", get_stats),
    ("/api/jobs", get_jobs),
    ("/api/export.csv", get_export),
    ("/api/cv/view", get_cv),
    ("/api/auto/status", get_auto_status),
    ("/api/human", get_human),
    ("/api/auto/runs", get_runs),
    ("/api/auto/preview", get_preview),
    ("/api/auto/screenshot", get_screenshot),
];

/// `POST_ROUTES`, the same paths as app.py.
pub const POST_ROUTES: [(&str, PostHandler); 21] = [
    ("/api/profile", post_profile),
    ("/api/profile/cv", post_cv),
    ("/api/profile/read-cv", post_read_cv),
    ("/api/profile/sites/check", post_site_check),
    ("/api/profile/sites/fill", post_site_fill),
    ("/api/career-pages", post_career_page),
    ("/api/career-pages/read", post_career_page_read),
    ("/api/career-pages/remove", post_career_page_remove),
    ("/api/harvest", post_harvest),
    ("/api/jobs/manual", post_manual_job),
    ("/api/settings/engine", post_engine),
    ("/api/auto/login-browser", post_login_browser),
    ("/api/auto/autopilot", post_autopilot),
    ("/api/auto/clear-history", post_clear_history),
    ("/api/auto/apply-one", post_apply_one),
    ("/api/auto/start-queue", post_start_queue),
    ("/api/auto/stop-queue", post_stop_queue),
    ("/api/auto/resume", post_resume),
    ("/api/auto/discover", post_discover),
    ("/api/human/answer", post_human_answer),
    ("/api/human/requeue", post_human_requeue),
];

/// `APPLYING_ROUTES`: routes that start applying, so they wait until "About you" is filled in.
pub const APPLYING_ROUTES: [&str; 3] = ["/api/auto/apply-one", "/api/auto/start-queue", "/api/auto/resume"];
/// `SCREENSHOT_TYPES`.
pub const SCREENSHOT_TYPES: [(&str, &str); 4] =
    [(".png", "image/png"), (".jpg", "image/jpeg"), (".jpeg", "image/jpeg"), (".webp", "image/webp")];
/// `LONG_JOB_FIELDS`: long text left out of the job list; `/api/jobs/<id>` serves it.
pub const LONG_JOB_FIELDS: [&str; 5] = ["description", "claude_analysis", "claude_draft", "prepared", "cv_advice"];

/// The whole handling of one request, including the desktop secret when there is one.
pub fn dispatch(state: &AppState, desktop: Option<&DesktopAuth>, req: &HttpRequest) -> HttpResponse {
    // Methods the Python handler does not have are answered 501 before any check (BaseHTTPRequestHandler).
    if req.method != "GET" && req.method != "POST" {
        return HttpResponse::not_implemented(&req.method);
    }
    if !auth::is_local_request(req.peer, req.header("Host"), req.header("Origin"), &state.bind_host) {
        return HttpResponse::error("Forbidden", 403);
    }
    if let Some(desktop) = desktop {
        if req.path() == auth::SESSION_PATH && req.method == "GET" {
            let qs = pyurl::parse_qs(req.query());
            let (status, headers) = desktop.open_session(pyurl::first(&qs, "token", ""));
            let extra: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            return HttpResponse::bytes(Vec::new(), "text/plain; charset=utf-8", status, &extra);
        }
        if !desktop.allows(req.header(auth::HEADER), req.header("Cookie")) {
            return HttpResponse::error("Forbidden", 403);
        }
    }
    let answer = if req.method == "GET" { handle_get(state, req) } else { handle_post(state, req) };
    answer.unwrap_or_else(|e| HttpResponse::error(&e.to_string(), e.http_status()))
}

/// `do_GET` after the checks: a route, a page file, `/api/jobs/<digits>`, else 404.
fn handle_get(state: &AppState, req: &HttpRequest) -> Result<HttpResponse> {
    let path = req.path();
    if let Some((_, handler)) = GET_ROUTES.iter().find(|(p, _)| *p == path) {
        return handler(state, &pyurl::parse_qs(req.query()));
    }
    if let Some((data, ctype)) = state.static_files.get(path) {
        return Ok(HttpResponse::bytes(data, ctype, 200, &[]));
    }
    // `path.rsplit("/", 1)[-1].isdigit()`: only the last segment is looked at, as in Python.
    let last = path.rsplit('/').next().unwrap_or("");
    if path.starts_with("/api/jobs/") && !last.is_empty() && last.chars().all(|c| c.is_ascii_digit()) {
        return get_job(state, py_int_str(last)?);
    }
    Ok(HttpResponse::error("Not found", 404))
}

/// `_read_json()`: `{}` without a body; 400 for a body over 16 MiB (connection closed), invalid JSON
/// (a `ValueError` in Python) or anything but an object.
pub fn read_json(req: &HttpRequest) -> std::result::Result<serde_json::Map<String, serde_json::Value>, HttpResponse> {
    let length = match req.content_length.as_deref() {
        None => 0,
        Some(raw) => giga_core::pyjson::py_int_str(raw).map_err(|e| HttpResponse::error(&e.to_string(), 400))?,
    };
    if length <= 0 {
        return Ok(serde_json::Map::new());
    }
    if length as u64 > MAX_BODY_BYTES as u64 {
        let mut answer = HttpResponse::error("The file is too large.", 400);
        answer.close = true;
        return Err(answer);
    }
    let raw = String::from_utf8_lossy(&req.body);
    if giga_core::text::py_strip(&raw).is_empty() {
        return Ok(serde_json::Map::new());
    }
    match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(serde_json::Value::Object(map)) => Ok(map),
        Ok(_) => Err(HttpResponse::error("The request body must be a JSON object.", 400)),
        // Python's message differs ("Expecting value: line 1 column 1 (char 0)"); the status is the same.
        Err(e) => Err(HttpResponse::error(&e.to_string(), 400)),
    }
}

/// `do_POST` after the checks: the body, the setup check for applying routes, a route, a job action.
fn handle_post(state: &AppState, req: &HttpRequest) -> Result<HttpResponse> {
    let body = match read_json(req) {
        Ok(body) => body,
        Err(answer) => return Ok(answer),
    };
    let path = req.path();
    let starts_applying =
        APPLYING_ROUTES.contains(&path) || (path == "/api/auto/autopilot" && is_true(&body, "enabled"));
    if starts_applying && text_or(&[body.get("action")], "resume") == "resume" {
        let problem = state.setup_problem();
        if !problem.is_empty() {
            return Ok(HttpResponse::json(&json!({"ok": false, "error": problem}), 400));
        }
    }
    if let Some((_, handler)) = POST_ROUTES.iter().find(|(p, _)| *p == path) {
        return handler(state, &body);
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() == 4
        && parts[0] == "api"
        && parts[1] == "jobs"
        && let Some(answer) = post_job_action(state, py_int_str(parts[2])?, parts[3], &body)?
    {
        return Ok(answer);
    }
    Ok(HttpResponse::error("Not found", 404))
}

// ----------------------------------------------------------------------------------------------
// Small helpers for Python's `body.get(...)` idioms.
// ----------------------------------------------------------------------------------------------

type Body = Map<String, Value>;
type Query = IndexMap<String, Vec<String>>;

/// `body.get(key) is True`.
fn is_true(body: &Body, key: &str) -> bool {
    matches!(body.get(key), Some(Value::Bool(true)))
}

/// `str(a or b or ... or default)`.
fn text_or(values: &[Option<&Value>], default: &str) -> String {
    values.iter().flatten().find(|v| truthy(v)).map(|v| py_str(v)).unwrap_or_else(|| default.to_string())
}

/// `(body.get(key) or default).strip()`: a value that is not text has no `.strip()` (500, as in Python).
fn stripped(body: &Body, key: &str, default: &str) -> Result<String> {
    match body.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Ok(py_strip(s).to_string()),
        Some(v) if truthy(v) => Err(Error::Internal(format!("'{}' object has no attribute 'strip'", py_type_name(v)))),
        _ => Ok(py_strip(default).to_string()),
    }
}

/// `int(body.get(key, default))`: a key that is there (even `null`) is converted, else the default.
fn int_or(body: &Body, key: &str, default: impl FnOnce() -> Result<i64>) -> Result<i64> {
    match body.get(key) {
        Some(v) => py_int(v),
        None => default(),
    }
}

/// `bool(body.get(key, default))`.
fn flag_or(body: &Body, key: &str, default: bool) -> bool {
    body.get(key).map_or(default, truthy)
}

/// `res["ok"]` of a manager's answer (`KeyError` → 500 when it is missing).
fn ok_of(res: &Map<String, Value>) -> Result<bool> {
    res.get("ok").map(truthy).ok_or_else(|| Error::Internal("'ok'".into()))
}

/// `200 if res["ok"] else 400`.
fn ok_or_bad(res: &Map<String, Value>) -> Result<HttpResponse> {
    Ok(HttpResponse::json(res, if ok_of(res)? { 200 } else { 400 }))
}

/// A value as a JSON object (rows and structs from the other crates).
fn to_map<T: Serialize>(value: &T) -> Map<String, Value> {
    match serde_json::to_value(value) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn stats(state: &AppState) -> Result<Value> {
    Ok(serde_json::to_value(state.db.stats()?)?)
}

fn ok_json<T: Serialize + ?Sized>(payload: &T) -> Result<HttpResponse> {
    Ok(HttpResponse::json(payload, 200))
}

/// `Path(text).suffix.lower()`: "" for a name without a dot, or one that only starts with one.
fn suffix_lower(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => name[i..].to_lowercase(),
        _ => String::new(),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

// ----------------------------------------------------------------------------------------------
// GET routes
// ----------------------------------------------------------------------------------------------

/// `get_index`: the page.
pub fn get_index(state: &AppState, _qs: &Query) -> Result<HttpResponse> {
    match state.static_files.get("/") {
        Some((data, ctype)) => Ok(HttpResponse::bytes(data, ctype, 200, &[])),
        None => Err(Error::Internal("[Errno 2] No such file or directory: 'index.html'".into())),
    }
}

/// `get_meta`: the files as read last, the engine (without a sign-in check) and the counts.
pub fn get_meta(state: &AppState, _qs: &Query) -> Result<HttpResponse> {
    let loaded = state.loaded.read().map(|l| l.clone()).unwrap_or_else(|e| e.into_inner().clone());
    let engine = state.host.engine_status(&state.automation_cfg(), false);
    ok_json(&json!({
        "profile": loaded.profile,
        "qa_bank": loaded.qa_bank,
        "companies": loaded.companies,
        "claude_available": state.tools.find_engine(AiEngine::Claude).is_some(),
        "ai_engine": engine,
        "stats": stats(state)?,
    }))
}

/// `get_profile`: the "About you" page.
pub fn get_profile(state: &AppState, _qs: &Query) -> Result<HttpResponse> {
    ok_json(&setup::about_you(&state.env, &state.profile(), &state.qa_bank(), &state.cv_dir()))
}

/// `get_career_pages`: the saved pages and the one being read.
pub fn get_career_pages(state: &AppState, _qs: &Query) -> Result<HttpResponse> {
    let reading = state.auto.get_status().get("reading_page").cloned().unwrap_or(Value::Null);
    ok_json(&json!({"pages": state.auto.career_pages(), "reading": reading}))
}

/// `get_site_profiles`: the last check of each site and the one running.
pub fn get_site_profiles(state: &AppState, _qs: &Query) -> Result<HttpResponse> {
    let running = state.auto.get_status().get("profile_task").cloned().unwrap_or(Value::Null);
    ok_json(&json!({"sites": state.auto.site_profiles(), "running": running}))
}

pub fn get_summary(state: &AppState, _qs: &Query) -> Result<HttpResponse> {
    ok_json(&state.db.summary()?)
}

pub fn get_applications(state: &AppState, _qs: &Query) -> Result<HttpResponse> {
    ok_json(&json!({"jobs": state.db.list_applications()?}))
}

pub fn get_stats(state: &AppState, _qs: &Query) -> Result<HttpResponse> {
    ok_json(&state.db.stats()?)
}

/// `get_jobs`: the job list without the long texts.
pub fn get_jobs(state: &AppState, qs: &Query) -> Result<HttpResponse> {
    let first = |key: &str, default: &'static str| pyurl::first(qs, key, default).to_string();
    let min_score = py_int_str(&non_empty(first("min_score", "0"), "0"))?;
    let limit = py_int_str(&non_empty(first("limit", "250"), "250"))?;
    let jobs = state.db.list_jobs(
        &first("status", ""),
        &first("track", "all"),
        &first("region", "all"),
        min_score,
        &first("search", ""),
        limit,
    )?;
    let jobs: Vec<Map<String, Value>> = jobs
        .iter()
        .map(|job| {
            let mut map = to_map(job);
            for key in LONG_JOB_FIELDS {
                map.shift_remove(key);
            }
            map
        })
        .collect();
    ok_json(&json!({"jobs": jobs, "stats": stats(state)?}))
}

/// `x or default` for a query value.
fn non_empty(value: String, default: &str) -> String {
    if value.is_empty() { default.to_string() } else { value }
}

/// `get_job(job_id)`: `{"job": ...}` or 404 `{"error": "Job not found"}`.
pub fn get_job(state: &AppState, job_id: i64) -> Result<HttpResponse> {
    match state.db.get_job(job_id)? {
        Some(job) => ok_json(&json!({"job": job})),
        None => Ok(HttpResponse::error("Job not found", 404)),
    }
}

/// `get_export`: the tracker as CSV.
pub fn get_export(state: &AppState, _qs: &Query) -> Result<HttpResponse> {
    Ok(HttpResponse::bytes(
        state.db.export_csv()?.into_bytes(),
        "text/csv; charset=utf-8",
        200,
        &[("Content-Disposition", "attachment; filename=\"applications_export.csv\"")],
    ))
}

/// `get_cv`: a CV as a PDF, but only from the CV folder, the upload folder or the master CV itself.
pub fn get_cv(state: &AppState, qs: &Query) -> Result<HttpResponse> {
    let requested = pyurl::first(qs, "path", "");
    if requested.is_empty() {
        return Ok(HttpResponse::error("Missing path parameter", 400));
    }
    // Resolved first, so ../ cannot climb out.
    let target = py_resolve(&state.env.expand_user(requested));
    let master_raw = py_strip(&state.profile().master_cv()).to_string();
    let master = (!master_raw.is_empty()).then(|| py_resolve(&state.env.expand_user(&master_raw)));
    let allowed = target.starts_with(state.cv_root())
        || target.starts_with(py_resolve(&state.cv_dir()))
        || master.as_ref().is_some_and(|m| *m == target);
    if !allowed || !target.is_file() || suffix_lower(&target) != ".pdf" {
        return Ok(HttpResponse::error("CV file not found or outside allowed CV paths", 404));
    }
    let disposition = format!("inline; filename*=UTF-8''{}", pyurl::quote(&file_name(&target)));
    Ok(HttpResponse::bytes(std::fs::read(&target)?, "application/pdf", 200, &[("Content-Disposition", &disposition)]))
}

/// `get_auto_status`: the manager's status plus the counts, the setup problem and the "Apply
/// yourself" count.
pub fn get_auto_status(state: &AppState, _qs: &Query) -> Result<HttpResponse> {
    let mut status = state.auto.get_status();
    status.insert("stats".into(), stats(state)?);
    status.insert("setup_problem".into(), json!(state.setup_problem()));
    status.insert("human_count".into(), json!(state.db.list_human_jobs()?.len()));
    ok_json(&status)
}

/// `get_human`: the "Apply yourself" list without descriptions.
pub fn get_human(state: &AppState, _qs: &Query) -> Result<HttpResponse> {
    let jobs: Vec<Map<String, Value>> = state
        .db
        .list_human_jobs()?
        .iter()
        .map(|job| {
            let mut map = to_map(job);
            map.shift_remove("description");
            map
        })
        .collect();
    ok_json(&json!({"jobs": jobs}))
}

/// `get_runs`: recent runs (or the paused ones) and the paused list.
pub fn get_runs(state: &AppState, qs: &Query) -> Result<HttpResponse> {
    let status = py_strip(pyurl::first(qs, "status", "")).to_lowercase();
    let limit = py_int_str(&non_empty(pyurl::first(qs, "limit", "50").to_string(), "50"))?.clamp(1, 200);
    let paused = state.db.list_paused_runs()?;
    let runs = if status == "paused" {
        paused.iter().take(limit as usize).cloned().collect()
    } else {
        state.db.list_runs(&status, limit)?
    };
    ok_json(&json!({"runs": runs, "paused_runs": paused}))
}

/// `get_preview`: the jobs the next Auto-Apply round would pick, scored with today's rules, without
/// the long texts. Reads only; `limit` is 1 to 100 (default 20).
pub fn get_preview(state: &AppState, qs: &Query) -> Result<HttpResponse> {
    let limit = py_int_str(&non_empty(pyurl::first(qs, "limit", "20").to_string(), "20"))?.clamp(1, 100);
    let jobs: Vec<Map<String, Value>> = state
        .auto
        .preview_queue(limit as usize)?
        .iter()
        .map(|job| {
            let mut map = to_map(job);
            for key in LONG_JOB_FIELDS {
                map.shift_remove(key);
            }
            map
        })
        .collect();
    ok_json(&json!({"jobs": jobs}))
}

/// `get_screenshot`: a run's screenshot, only from inside data/screenshots.
pub fn get_screenshot(state: &AppState, qs: &Query) -> Result<HttpResponse> {
    let requested = pyurl::first(qs, "path", "");
    if requested.is_empty() {
        return Ok(HttpResponse::error("Missing path parameter", 400));
    }
    let root = &state.screenshots_root;
    let candidate = Path::new(requested);
    let target = py_resolve(&if candidate.is_absolute() { candidate.to_path_buf() } else { root.join(candidate) });
    if !target.starts_with(root) || !target.is_file() {
        return Ok(HttpResponse::error("Screenshot not found or outside screenshots directory", 404));
    }
    let suffix = suffix_lower(&target);
    let Some((_, ctype)) = SCREENSHOT_TYPES.iter().find(|(ext, _)| *ext == suffix) else {
        return Ok(HttpResponse::error("Unsupported screenshot file type", 400));
    };
    Ok(HttpResponse::bytes(std::fs::read(&target)?, ctype, 200, &[("Cache-Control", "no-cache")]))
}

// ----------------------------------------------------------------------------------------------
// POST routes: "About you" and the user's own site profiles
// ----------------------------------------------------------------------------------------------

/// `post_profile`: save "About you" and answer with the page's new data.
pub fn post_profile(state: &AppState, body: &Body) -> Result<HttpResponse> {
    state.save_about_you(body)?;
    let mut answer = Map::new();
    answer.insert("ok".into(), json!(true));
    answer.extend(setup::about_you(&state.env, &state.profile(), &state.qa_bank(), &state.cv_dir()));
    ok_json(&answer)
}

/// `post_cv`: store an uploaded CV.
pub fn post_cv(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let saved = setup::store_cv(&state.cv_dir(), &str_or_empty(body.get("name")), &str_or_empty(body.get("data")))?;
    let cv_files = setup::list_cvs(&state.env, &state.profile(), &state.cv_dir());
    ok_json(&json!({"ok": true, "path": saved.display().to_string(), "cv_files": cv_files}))
}

/// `post_read_cv`: the facts of a CV, for the user to check.
pub fn post_read_cv(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let cv = str_or_empty(body.get("path"));
    if !setup::list_cvs(&state.env, &state.profile(), &state.cv_dir()).contains(&cv) {
        return Ok(HttpResponse::error("Choose a CV from the list.", 400));
    }
    let text = setup::cv_text(&state.env, Path::new(&cv))?;
    let found = advice::read_cv(state.text.as_ref(), &text)?;
    ok_json(&json!({"ok": true, "found": found}))
}

/// `_site_profile_task`: check a site profile, or (`fill`) enter the changes the user approved.
fn site_profile_task(state: &AppState, body: &Body, fill: bool) -> Result<HttpResponse> {
    let problem = state.setup_problem();
    if !problem.is_empty() {
        return Ok(HttpResponse::json(&json!({"ok": false, "error": problem}), 400));
    }
    let approved = body.get("changes").and_then(Value::as_array);
    if fill && approved.is_none() {
        return Ok(HttpResponse::json(&json!({"ok": false, "error": "Select at least one change."}), 400));
    }
    let site = str_or_empty(body.get("site"));
    let res = state.auto.profile_task_async(&site, if fill { approved.map(Vec::as_slice) } else { None });
    ok_or_bad(&res)
}

pub fn post_site_check(state: &AppState, body: &Body) -> Result<HttpResponse> {
    site_profile_task(state, body, false)
}

pub fn post_site_fill(state: &AppState, body: &Body) -> Result<HttpResponse> {
    site_profile_task(state, body, true)
}

// ----------------------------------------------------------------------------------------------
// POST routes: career pages, job searches and settings
// ----------------------------------------------------------------------------------------------

pub fn post_career_page(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let url = Value::String(str_or_empty(body.get("url")));
    ok_or_bad(&state.auto.add_career_page(&url, is_true(body, "apply_all")))
}

pub fn post_career_page_read(state: &AppState, body: &Body) -> Result<HttpResponse> {
    ok_or_bad(&state.auto.read_career_page_async(&str_or_empty(body.get("url"))))
}

pub fn post_career_page_remove(state: &AppState, body: &Body) -> Result<HttpResponse> {
    ok_or_bad(&state.auto.remove_career_page(&str_or_empty(body.get("url"))))
}

/// `post_harvest`: search every source now.
pub fn post_harvest(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let mode = text_or(&[body.get("mode"), body.get("region")], "all");
    let min_score = int_or(body, "min_score", || Ok(38))?;
    let mut answer = state.harvest(&mode, min_score)?;
    answer.insert("stats".into(), stats(state)?);
    ok_json(&answer)
}

/// `post_manual_job`: add a job the user typed in.
pub fn post_manual_job(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let company = stripped(body, "company", "")?;
    let title = stripped(body, "title", "")?;
    let location = stripped(body, "location", "Ankara, Turkey")?;
    let url = stripped(body, "url", "")?;
    let description = stripped(body, "description", "")?;
    let region = stripped(body, "region", "TR")?;
    let tier = stripped(body, "tier", if region == "TR" { "general" } else { "global" })?;
    if company.is_empty() || title.is_empty() {
        return Ok(HttpResponse::error("Company and title are required", 400));
    }
    if !url.is_empty() && !["http", "https"].contains(&pyurl::urlsplit(&url)?.scheme.as_str()) {
        return Ok(HttpResponse::error("The job link must start with http:// or https://", 400));
    }
    let input = ScoreInput {
        title: &title,
        location: &location,
        description: &description,
        company_region: &region,
        company_tier: &tier,
        ats: "",
    };
    let scored = scorer::score_and_route(&input, &state.profile());
    let ns = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let job = NewJob {
        external_id: format!("manual:{ns}"),
        company,
        ats: "manual".into(),
        title,
        location,
        region,
        url,
        description,
        score: scored.score,
        track: scored.track,
        tier: scored.tier,
        cv_path: scored.cv_path,
        reasons: scored.reasons,
        extra: Map::new(),
    };
    state.db.upsert_jobs(std::slice::from_ref(&job))?;
    // NewJob's fields are in the order of the Python record: the form's fields, then `**scored`.
    ok_json(&json!({"ok": true, "job": job, "stats": stats(state)?}))
}

/// `post_engine`: choose the AI engine (and the Antigravity model).
pub fn post_engine(state: &AppState, body: &Body) -> Result<HttpResponse> {
    match choice::save_engine_choice(&state.root.config_dir(), body.get("ai_engine"), body.get("agy_model")) {
        Ok(_) => {}
        Err(Error::Value(message)) => return Ok(HttpResponse::json(&json!({"ok": false, "error": message}), 400)),
        Err(other) => return Err(other),
    }
    ok_json(&json!({"ok": true, "engine": state.host.engine_status(&state.automation_cfg(), true)}))
}

/// `post_login_browser`: open the app's own browser profile for signing in.
pub fn post_login_browser(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let cfg = state.automation_cfg();
    let preferred = text_or(&[body.get("preferred_browser"), cfg.get("preferred_browser")], "/usr/bin/brave");
    let urls = match body.get("urls") {
        None | Some(Value::Null) => None,
        Some(Value::Array(list)) => Some(list.as_slice()),
        Some(_) => {
            return Ok(HttpResponse::json(&json!({"ok": false, "error": "urls must be a list of URL strings"}), 400));
        }
    };
    // No list given: the usual sites, plus the sign-in pages of the opt-in sites the user picked.
    let picked: Option<Vec<Value>> = match urls {
        Some(_) => None,
        None => {
            let sources = giga_core::autopilot_settings::load_autopilot_settings(&state.root.autopilot_path()).sources;
            let extra = giga_jobs::portals::login_urls_for(&sources);
            (!extra.is_empty()).then(|| mcp::DEFAULT_LOGIN_URLS.iter().chain(extra.iter()).map(|u| json!(u)).collect())
        }
    };
    let urls = picked.as_deref().or(urls);
    let res = mcp::launch_login_browser(&state.tools, &state.root, &preferred, urls);
    let flag = |k: &str| res.get(k).is_some_and(truthy);
    Ok(HttpResponse::json(
        &res,
        if flag("ok") {
            200
        } else if flag("locked") {
            409
        } else {
            400
        },
    ))
}

/// `_kariyer_preset(presets, index, name)`: the Kariyer.net search to run: by position, else by name,
/// else the first one.
fn kariyer_preset<'a>(presets: &'a [Value], index: Option<&Value>, name: &str) -> Option<&'a Value> {
    if let Some(index) = index.filter(|v| !v.is_null())
        && let Ok(i) = py_int(index)
        && i >= 0
        && (i as usize) < presets.len()
    {
        return presets.get(i as usize);
    }
    if !name.is_empty()
        && let Some(found) = presets.iter().find(|p| p.get("name").and_then(Value::as_str) == Some(name))
    {
        return Some(found);
    }
    presets.first()
}

/// `post_discover`: search a portal now. For Kariyer.net without an address, a preset from
/// companies.json is used.
pub fn post_discover(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let cfg = state.automation_cfg();
    let portal = py_strip(&text_or(&[body.get("portal")], "kariyer")).to_lowercase();
    let mut query_url = py_strip(&str_or_empty(body.get("query_url"))).to_string();
    let mut query_name = py_strip(&str_or_empty(body.get("query_name"))).to_string();
    if portal == "kariyer" && query_url.is_empty() {
        let companies = state.companies();
        if let Some(chosen) = kariyer_preset(companies.sources("kariyer_queries"), body.get("query_index"), &query_name)
        {
            query_url = str_or_empty(chosen.get("url"));
            if query_name.is_empty() {
                query_name = str_or_empty(chosen.get("name"));
            }
        }
    }
    let request = DiscoverRequest {
        portal,
        query_url,
        query_name,
        max_jobs: int_or(body, "max_jobs", || Ok(15))?,
        engine: text_or(&[body.get("engine"), cfg.get("default_engine")], "playwright_mcp"),
    };
    if body.get("sync").is_some_and(truthy) {
        let mut res = state.auto.discover_portal_sync(&request);
        res.insert("stats".into(), stats(state)?);
        let ok = res.get("ok").is_some_and(truthy);
        return Ok(HttpResponse::json(&res, if ok { 200 } else { 400 }));
    }
    Ok(HttpResponse::result(&state.auto.discover_portal_async(&request)))
}

// ----------------------------------------------------------------------------------------------
// POST routes: applying
// ----------------------------------------------------------------------------------------------

/// `post_autopilot`: change the autopilot settings and/or turn it on or off.
pub fn post_autopilot(state: &AppState, body: &Body) -> Result<HttpResponse> {
    match body.get("settings") {
        None | Some(Value::Null) => {}
        Some(Value::Object(settings)) => {
            let res = state.auto.configure_autopilot(settings);
            if !ok_of(&res)? {
                return Ok(HttpResponse::json(&res, 400));
            }
        }
        Some(_) => return Ok(HttpResponse::json(&json!({"ok": false, "error": "settings must be an object"}), 400)),
    }
    match body.get("enabled") {
        Some(Value::Bool(true)) => {
            state.auto.start_autopilot();
        }
        Some(Value::Bool(false)) => {
            state.auto.stop_queue(is_true(body, "force"));
        }
        _ => {}
    }
    ok_json(&json!({"ok": true, "autopilot": state.auto.autopilot_state()}))
}

pub fn post_clear_history(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let removed = state.auto.clear_history(is_true(body, "include_paused"));
    ok_json(&json!({"ok": true, "removed": removed, "stats": stats(state)?}))
}

/// `post_apply_one`: apply to one job in the background.
pub fn post_apply_one(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let Ok(job_id) = py_int(body.get("job_id").unwrap_or(&Value::Null)) else {
        return Ok(HttpResponse::json(&json!({"ok": false, "error": "Valid integer job_id is required"}), 400));
    };
    if state.db.get_job(job_id)?.is_none() {
        return Ok(HttpResponse::json(&json!({"ok": false, "error": format!("Job {job_id} not found")}), 400));
    }
    let cfg = state.automation_cfg();
    let request = ApplyRequest {
        job_id,
        mode: text_or(&[body.get("mode"), cfg.get("default_mode")], "draft_and_pause"),
        cv_override: str_or_empty(body.get("cv_override")),
        engine: text_or(&[body.get("engine"), cfg.get("default_engine")], "playwright_mcp"),
        human_answer: None,
        existing_run_id: None,
    };
    Ok(HttpResponse::result(&state.auto.apply_single_async(&request)))
}

/// `post_start_queue`: apply to the best matching jobs one after another.
pub fn post_start_queue(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let cfg = state.automation_cfg();
    let sources: Option<Vec<String>> = match body.get("sources") {
        Some(Value::String(s)) => {
            Some(s.split(',').map(|p| py_strip(p).to_string()).filter(|p| !p.is_empty()).collect())
        }
        Some(Value::Array(list)) => Some(list.iter().map(py_str).collect()),
        _ => None,
    };
    // "all", or nothing picked, means every source.
    let sources = sources.filter(|list| !list.is_empty() && !list.iter().any(|s| s.to_lowercase() == "all"));
    let from_cfg = |key: &str, default: i64| -> Result<i64> {
        match cfg.get(key) {
            Some(v) => py_int(v),
            None => Ok(default),
        }
    };
    let mode = text_or(&[body.get("mode"), cfg.get("default_mode")], "draft_and_pause");
    let min_score = int_or(body, "min_score", || Ok(65))?;
    let max_count = int_or(body, "max_count", || from_cfg("max_per_run", 10))?;
    let only_shortlisted = flag_or(body, "only_shortlisted", false);
    let cooldown_min = int_or(body, "cooldown_min", || from_cfg("cooldown_min", 35))?;
    let cooldown_max = int_or(body, "cooldown_max", || from_cfg("cooldown_max", 65))?;
    let request = QueueRequest {
        mode,
        sources,
        min_score,
        max_count,
        only_shortlisted,
        cooldown_min: Some(cooldown_min),
        cooldown_max: Some(cooldown_max),
        engine: text_or(&[body.get("engine"), cfg.get("default_engine")], "playwright_mcp"),
        cv_override: str_or_empty(body.get("cv_override")),
    };
    Ok(HttpResponse::result(&state.auto.start_queue(&request)))
}

pub fn post_stop_queue(state: &AppState, body: &Body) -> Result<HttpResponse> {
    ok_json(&state.auto.stop_queue(flag_or(body, "force", false)))
}

/// `post_resume`: answer a paused run (resume, mark applied, skip).
pub fn post_resume(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let Ok(run_id) = py_int(body.get("run_id").unwrap_or(&Value::Null)) else {
        return Ok(HttpResponse::json(&json!({"ok": false, "error": "Valid integer run_id is required"}), 400));
    };
    let human_answer = str_or_empty(body.get("human_answer"));
    let save_to_qa = flag_or(body, "save_to_qa", true);
    let action = text_or(&[body.get("action")], "resume");
    let mode_override = str_or_empty(body.get("mode_override"));
    let mut res = state.auto.resume_run(run_id, &human_answer, save_to_qa, &action, &mode_override);
    if save_to_qa && !py_strip(&human_answer).is_empty() && py_strip(&action).to_lowercase() == "resume" {
        state.reload_qa_bank()?; // the answer was just saved to qa_bank.json
    }
    res.insert("stats".into(), stats(state)?);
    Ok(HttpResponse::result(&res))
}

/// `POST /api/human/answer` `{job_id, answer}`: the user's answer to a job skipped for its questions.
/// It is saved to the Q&A bank and the job goes back in the queue.
pub fn post_human_answer(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let Ok(job_id) = py_int(body.get("job_id").unwrap_or(&Value::Null)) else {
        return Ok(HttpResponse::json(&json!({"ok": false, "error": "Valid integer job_id is required"}), 400));
    };
    let answer = str_or_empty(body.get("answer"));
    let mut res = state.auto.answer_skipped(job_id, &answer);
    if res.get("ok").is_some_and(truthy) {
        state.reload_qa_bank()?; // the answer was just saved to qa_bank.json
    }
    res.insert("stats".into(), stats(state)?);
    Ok(HttpResponse::result(&res))
}

/// `POST /api/human/requeue` `{reason}`: every job skipped for a login wall (`paused_login`) or a
/// CAPTCHA (`paused_captcha`) back in the queue, for after the user signed in or can watch.
pub fn post_human_requeue(state: &AppState, body: &Body) -> Result<HttpResponse> {
    let reason = str_or_empty(body.get("reason"));
    let res = match state.db.requeue_skipped(&reason) {
        Ok(count) => json!({"ok": true, "count": count, "stats": stats(state)?}),
        Err(e) => return Ok(HttpResponse::json(&json!({"ok": false, "error": e.to_string()}), 400)),
    };
    Ok(HttpResponse::json(&res, 200))
}

// ----------------------------------------------------------------------------------------------
// POST /api/jobs/<id>/<action>
// ----------------------------------------------------------------------------------------------

/// `post_job_action(job_id, action, body)`: update, analyze, cv-advice, prepare, draft. `None` for an
/// unknown action (then the route is 404 "Not found").
pub fn post_job_action(state: &AppState, job_id: i64, action: &str, body: &Body) -> Result<Option<HttpResponse>> {
    let Some(job) = state.db.get_job(job_id)? else {
        return Ok(Some(HttpResponse::error("Job not found", 404)));
    };
    let answer = match action {
        "update" => {
            let update = JobUpdate {
                status: optional_text(body.get("status")),
                notes: optional_text(body.get("notes")),
                interview_at: optional_date(body.get("interview_at"))?,
                ..JobUpdate::default()
            };
            let updated = state.db.update_job(job_id, &update)?;
            json!({"job": updated, "stats": stats(state)?})
        }
        "analyze" => {
            let analysis = advice::analyze_fit(state.text.as_ref(), &job, &state.profile())?;
            let update = JobUpdate { claude_analysis: Some(analysis.clone()), ..JobUpdate::default() };
            json!({"job": state.db.update_job(job_id, &update)?, "analysis": analysis})
        }
        "cv-advice" => return job_cv_advice(state, &job, body).map(Some),
        "prepare" => {
            if job.ats != NATO_ATS {
                return Ok(Some(HttpResponse::error("Only NATO jobs can be prepared", 400)));
            }
            let update = JobUpdate { prepared: Some(state.prepare_nato(&job)?), ..JobUpdate::default() };
            json!({"job": state.db.update_job(job_id, &update)?})
        }
        "draft" => {
            let mut question = stripped(body, "question", "")?;
            let language = stripped(body, "language", "English")?;
            if question.is_empty() {
                question = advice::DEFAULT_DRAFT_QUESTION.to_string();
            }
            let draft = advice::draft_answer(state.text.as_ref(), &job, &question, &state.profile(), &language)?;
            let update = JobUpdate { claude_draft: Some(draft.clone()), ..JobUpdate::default() };
            json!({"job": state.db.update_job(job_id, &update)?, "draft": draft})
        }
        _ => return Ok(None),
    };
    Ok(Some(HttpResponse::json(&answer, 200)))
}

/// `body.get(key)` for a text column: `None` (null or missing) leaves it alone.
fn optional_text(value: Option<&Value>) -> Option<String> {
    value.filter(|v| !v.is_null()).map(py_str)
}

/// `interview_at`: `datetime.fromisoformat` only sees text (anything else is Python's TypeError, 500).
fn optional_date(value: Option<&Value>) -> Result<Option<String>> {
    match value {
        Some(v @ (Value::Array(_) | Value::Object(_) | Value::Number(_) | Value::Bool(true))) if truthy(v) => {
            Err(Error::Internal("fromisoformat: argument must be str".into()))
        }
        other => Ok(optional_text(other)),
    }
}

/// `_job_cv_advice`: what to change in the CV for this job.
fn job_cv_advice(state: &AppState, job: &Job, body: &Body) -> Result<HttpResponse> {
    let profile = state.profile();
    let listed = setup::list_cvs(&state.env, &profile, &state.cv_dir());
    let picked = str_or_empty(body.get("cv"));
    if !picked.is_empty() && !listed.contains(&picked) {
        return Ok(HttpResponse::error("Choose a CV from the list.", 400));
    }
    let Some(cv) = state.auto.resolve_cv_path(job, &picked).filter(|c| !c.is_empty()) else {
        return Ok(HttpResponse::error("Add your CV under About you first.", 400));
    };
    let others: Vec<String> = listed.iter().map(|p| file_name(Path::new(p))).collect();
    let cv_path = Path::new(&cv);
    let text = setup::cv_text(&state.env, cv_path)?;
    let advice = advice::suggest_cv_changes(state.text.as_ref(), job, &file_name(cv_path), &text, &others, &profile)?;
    let update = JobUpdate { cv_advice: Some(advice), ..JobUpdate::default() };
    ok_json(&json!({"job": state.db.update_job(job.id, &update)?}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// tests/test_characterisation.py TestRoutesToday.test_every_route_is_still_there
    #[test]
    fn every_route_is_still_there() {
        let get: Vec<&str> = GET_ROUTES.iter().map(|(p, _)| *p).collect();
        let post: Vec<&str> = POST_ROUTES.iter().map(|(p, _)| *p).collect();
        // The Python app's 16, plus the queue preview added since.
        assert_eq!(get.len(), 17);
        // The Python app's 19, plus the two Apply yourself actions added since.
        assert_eq!(post.len(), 21);
        for p in [
            "/api/meta",
            "/api/auto/status",
            "/api/auto/screenshot",
            "/api/export.csv",
            "/api/cv/view",
            "/api/auto/preview",
        ] {
            assert!(get.contains(&p), "{p}");
        }
        for p in [
            "/api/profile",
            "/api/auto/discover",
            "/api/settings/engine",
            "/api/jobs/manual",
            "/api/human/answer",
            "/api/human/requeue",
        ] {
            assert!(post.contains(&p), "{p}");
        }
        assert!(!get.contains(&auth::SESSION_PATH) && !post.contains(&auth::SESSION_PATH));
    }
}
