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

use giga_core::Result;
use giga_core::pyurl;

use crate::auth::{self, DesktopAuth};
use crate::http::{HttpRequest, HttpResponse, MAX_BODY_BYTES};
use crate::state::AppState;

/// A route handler for GET: the parsed query (`parse_qs`).
pub type GetHandler = fn(&AppState, &indexmap::IndexMap<String, Vec<String>>) -> Result<HttpResponse>;
/// A route handler for POST: the JSON body (an object; `{}` when there is none).
pub type PostHandler = fn(&AppState, &serde_json::Map<String, serde_json::Value>) -> Result<HttpResponse>;

/// `GET_ROUTES`, the same paths as app.py (tests/test_characterisation.py pins the set).
pub const GET_ROUTES: [(&str, GetHandler); 16] = [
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
    ("/api/auto/screenshot", get_screenshot),
];

/// `POST_ROUTES`, the same paths as app.py.
pub const POST_ROUTES: [(&str, PostHandler); 19] = [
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
    if let Some(id) = path.strip_prefix("/api/jobs/")
        && !id.is_empty()
        && !id.contains('/')
        && id.chars().all(|c| c.is_ascii_digit())
    {
        return get_job(state, giga_core::pyjson::py_int_str(id)?);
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
    let _ = (state, &body, path);
    todo!("WP5: do_POST: APPLYING_ROUTES setup check, POST_ROUTES, /api/jobs/<id>/<action>, else 404")
}

macro_rules! route_stubs {
    ($kind:ident: $($name:ident),* $(,)?) => {
        $(
            #[doc = concat!("`", stringify!($name), "` of app.py (docs/rust-port/inventory.md, \"Routes\").")]
            pub fn $name(state: &AppState, input: route_stubs!(@arg $kind)) -> Result<HttpResponse> {
                let _ = (state, input);
                todo!(concat!("WP5: app.py ", stringify!($name)))
            }
        )*
    };
    (@arg get) => { &indexmap::IndexMap<String, Vec<String>> };
    (@arg post) => { &serde_json::Map<String, serde_json::Value> };
}

route_stubs!(get: get_index, get_meta, get_profile, get_career_pages, get_site_profiles, get_summary,
    get_applications, get_stats, get_jobs, get_export, get_cv, get_auto_status, get_human, get_runs,
    get_screenshot);

route_stubs!(post: post_profile, post_cv, post_read_cv, post_site_check, post_site_fill, post_career_page,
    post_career_page_read, post_career_page_remove, post_harvest, post_manual_job, post_engine,
    post_login_browser, post_autopilot, post_clear_history, post_apply_one, post_start_queue,
    post_stop_queue, post_resume, post_discover);

/// `get_job(job_id)`: `{"job": ...}` or 404 `{"error": "Job not found"}`.
pub fn get_job(state: &AppState, job_id: i64) -> Result<HttpResponse> {
    let _ = (state, job_id);
    todo!("WP5: app.py get_job")
}

/// `post_job_action(job_id, action, body)`: update, analyze, cv-advice, prepare, draft. `None` for an
/// unknown action (then the route is 404 "Not found").
pub fn post_job_action(
    state: &AppState,
    job_id: i64,
    action: &str,
    body: &serde_json::Map<String, serde_json::Value>,
) -> Result<Option<HttpResponse>> {
    let _ = (state, job_id, action, body);
    todo!("WP5: app.py post_job_action (+ _job_cv_advice)")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// tests/test_characterisation.py TestRoutesToday.test_every_route_is_still_there
    #[test]
    fn every_route_is_still_there() {
        let get: Vec<&str> = GET_ROUTES.iter().map(|(p, _)| *p).collect();
        let post: Vec<&str> = POST_ROUTES.iter().map(|(p, _)| *p).collect();
        assert_eq!(get.len(), 16);
        assert_eq!(post.len(), 19);
        for p in ["/api/meta", "/api/auto/status", "/api/auto/screenshot", "/api/export.csv", "/api/cv/view"] {
            assert!(get.contains(&p), "{p}");
        }
        for p in ["/api/profile", "/api/auto/discover", "/api/settings/engine", "/api/jobs/manual"] {
            assert!(post.contains(&p), "{p}");
        }
        assert!(!get.contains(&auth::SESSION_PATH) && !post.contains(&auth::SESSION_PATH));
    }
}
