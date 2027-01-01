//! The routes with the manager replaced by a mock (tests/test_characterisation.py `TestRoutesToday`,
//! tests/test_autopilot.py `TestServerSecurity`, tests/test_auto_applier.py
//! `TestHttpServerSmokeAndSecurity`, tests/test_fixes.py `TestRequestBodyMustBeAnObject`), on a
//! temporary copy of the test fixture. Nothing real starts: the manager is a mock, the computer is a
//! fake [`Host`], the AI is a [`FakeTextModel`] and the network a fetch that refuses.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use serde_json::{Map, Value, json};

use giga_autopilot::manager::{ApplyRequest, DiscoverRequest, QueueRequest, Reply};
use giga_core::ai::FakeTextModel;
use giga_core::automation_config::AutomationConfig;
use giga_core::childenv::ChildEnv;
use giga_core::config::Profile;
use giga_core::db::JobDb;
use giga_core::models::{Job, JobUpdate};
use giga_core::paths::Root;
use giga_engine::AiEngine;
use giga_engine::host::Host;
use giga_engine::status::{EngineStatus, Preflight};
use giga_jobs::harvester::{Fetch, FetchError};
use giga_server::AppState;
use giga_server::api::AutoApi;
use giga_server::auth::DesktopAuth;
use giga_server::http::{HttpRequest, HttpResponse};
use giga_server::routes::dispatch;
use giga_server::state::{Core, Loaded};
use giga_server::static_files::StaticFiles;

// ------------------------------------------------------------------------------------------------
// Fakes
// ------------------------------------------------------------------------------------------------

/// `mock.patch.object(web_app.STATE, "auto")`: records every call, answers what the test set.
#[derive(Default)]
struct MockAuto {
    calls: Mutex<Vec<(String, Value)>>,
    replies: Mutex<HashMap<&'static str, Reply>>,
    status: Mutex<Map<String, Value>>,
    qa_lock: Mutex<()>,
}

impl MockAuto {
    fn set(&self, name: &'static str, reply: Value) {
        self.replies.lock().unwrap().insert(name, reply.as_object().unwrap().clone());
    }
    fn answer(&self, name: &'static str, args: Value) -> Reply {
        self.calls.lock().unwrap().push((name.to_string(), args));
        self.replies
            .lock()
            .unwrap()
            .get(name)
            .cloned()
            .unwrap_or_else(|| json!({"ok": true}).as_object().unwrap().clone())
    }
    fn last(&self, name: &str) -> Option<Value> {
        self.calls.lock().unwrap().iter().rev().find(|(n, _)| n == name).map(|(_, a)| a.clone())
    }
    fn count(&self, name: &str) -> usize {
        self.calls.lock().unwrap().iter().filter(|(n, _)| n == name).count()
    }
}

impl AutoApi for MockAuto {
    fn recover(&self) -> i64 {
        0
    }
    fn resume_autopilot_if_enabled(&self) -> bool {
        false
    }
    fn shutdown(&self) {}
    fn get_status(&self) -> Map<String, Value> {
        self.status.lock().unwrap().clone()
    }
    fn career_pages(&self) -> Vec<Value> {
        vec![json!({"url": "https://firm.com"})]
    }
    fn site_profiles(&self) -> Map<String, Value> {
        json!({"linkedin": {}}).as_object().unwrap().clone()
    }
    fn add_career_page(&self, url: &Value, apply_all: bool) -> Reply {
        self.answer("add_career_page", json!([url, apply_all]))
    }
    fn remove_career_page(&self, url: &str) -> Reply {
        self.answer("remove_career_page", json!([url]))
    }
    fn read_career_page_async(&self, url: &str) -> Reply {
        self.answer("read_career_page_async", json!([url]))
    }
    fn profile_task_async(&self, site: &str, approved: Option<&[Value]>) -> Reply {
        self.answer("profile_task_async", json!([site, approved]))
    }
    fn configure_autopilot(&self, settings: &Map<String, Value>) -> Reply {
        self.answer("configure_autopilot", Value::Object(settings.clone()))
    }
    fn start_autopilot(&self) -> Reply {
        self.answer("start_autopilot", Value::Null)
    }
    fn stop_queue(&self, force: bool) -> Reply {
        self.answer("stop_queue", json!({"force": force}))
    }
    fn autopilot_state(&self) -> Map<String, Value> {
        self.answer("autopilot_state", Value::Null)
    }
    fn clear_history(&self, include_paused: bool) -> i64 {
        self.answer("clear_history", json!(include_paused));
        3
    }
    fn apply_single_async(&self, r: &ApplyRequest) -> Reply {
        self.answer(
            "apply_single_async",
            json!({"job_id": r.job_id, "mode": r.mode, "cv_override": r.cv_override, "engine": r.engine}),
        )
    }
    fn start_queue(&self, r: &QueueRequest) -> Reply {
        self.answer(
            "start_queue",
            json!({"mode": r.mode, "sources": r.sources, "min_score": r.min_score, "max_count": r.max_count,
                   "only_shortlisted": r.only_shortlisted, "cooldown_min": r.cooldown_min,
                   "cooldown_max": r.cooldown_max, "engine": r.engine, "cv_override": r.cv_override}),
        )
    }
    fn resume_run(
        &self,
        run_id: i64,
        human_answer: &str,
        save_to_qa: bool,
        action: &str,
        mode_override: &str,
    ) -> Reply {
        self.answer(
            "resume_run",
            json!({"run_id": run_id, "human_answer": human_answer, "save_to_qa": save_to_qa, "action": action, "mode_override": mode_override}),
        )
    }
    fn discover_portal_sync(&self, r: &DiscoverRequest) -> Reply {
        self.answer("discover_portal_sync", discover_args(r))
    }
    fn answer_skipped(&self, job_id: i64, answer: &str) -> Reply {
        self.answer("answer_skipped", json!({"job_id": job_id, "answer": answer}))
    }
    fn discover_portal_async(&self, r: &DiscoverRequest) -> Reply {
        self.answer("discover_portal_async", discover_args(r))
    }
    fn resolve_cv_path(&self, _job: &Job, cv_override: &str) -> Option<String> {
        self.answer("resolve_cv_path", json!(cv_override));
        None
    }
    fn preview_queue(&self, limit: usize) -> giga_core::Result<Vec<Job>> {
        self.answer("preview_queue", json!(limit));
        let job = json!({"id": 7, "external_id": "x", "company": "Ankara Sec", "ats": "lever", "title": "Security Engineer",
            "location": "Ankara", "region": "TR", "url": "https://x.test/1", "description": "long text", "score": 80,
            "track": "cyber", "tier": "general", "cv_path": "", "status": "new", "notes": "", "claude_analysis": "",
            "claude_draft": "", "created_at": "", "updated_at": "", "applied_at": "", "human_reason": "",
            "human_detail": "", "prepared": "", "interview_at": "", "cv_advice": "", "reasons": ["+18 Ankara"]});
        Ok(vec![serde_json::from_value(job).unwrap()])
    }
    fn qa_file_lock(&self) -> &Mutex<()> {
        &self.qa_lock
    }
}

fn discover_args(r: &DiscoverRequest) -> Value {
    json!({"portal": r.portal, "query_url": r.query_url, "query_name": r.query_name, "max_jobs": r.max_jobs, "engine": r.engine})
}

/// The computer, faked: Claude Code "installed", nothing probed.
struct FakeHost;

fn engine_status() -> EngineStatus {
    serde_json::from_value(json!({
        "name": "claude", "label": "Claude Code", "chosen": "claude", "ok": true, "path": "/fake/claude",
        "signed_in": null, "model": "sonnet", "agy_model": "gemini-4-neon-medium", "agy_model_set": "",
        "installed": {"claude": true, "antigravity": false}, "quota": [], "chrome_engine": true, "warnings": []
    }))
    .unwrap()
}

impl Host for FakeHost {
    fn which(&self, _program: &str) -> Option<PathBuf> {
        None
    }
    fn choose_engine(&self, _cfg: &AutomationConfig) -> AiEngine {
        AiEngine::Claude
    }
    fn engine_status(&self, _cfg: &AutomationConfig, _check_login: bool) -> EngineStatus {
        engine_status()
    }
    fn cdp_endpoint(&self) -> Option<String> {
        None
    }
    fn profile_lock(&self, _dir: &Path) -> (bool, String) {
        (false, String::new())
    }
    fn find_browser(&self, _preferred: &str) -> Option<String> {
        None
    }
    fn preflight(&self, _root: &Root, _profile: &Profile, _browser: &str, _cfg: &AutomationConfig) -> Preflight {
        panic!("no preflight in route tests")
    }
    fn notify(&self, _title: &str, _message: &str) {}
    fn limit_reset(&self, _text: &str, _engine: AiEngine, _model: &str) -> Option<f64> {
        None
    }
}

struct NoNetwork;

impl Fetch for NoNetwork {
    fn text(&self, url: &str, _timeout: u64, _accept: &str) -> Result<String, FetchError> {
        Err(FetchError { status: None, message: format!("no network in tests: {url}") })
    }
}

fn ready(_: &ChildEnv, _: &Profile) -> String {
    String::new()
}

fn not_ready(_: &ChildEnv, _: &Profile) -> String {
    "Fill in About you first.".into()
}

// ------------------------------------------------------------------------------------------------
// The server under test
// ------------------------------------------------------------------------------------------------

const PDF: &[u8] = b"%PDF-1.4\n% fake\n%%EOF\n";

struct Server {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    auto: Arc<MockAuto>,
    state: AppState,
}

fn copy_fixture(from: &Path, to: &Path, root: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if src.is_dir() {
            copy_fixture(&src, &dst, root);
        } else {
            let text = std::fs::read_to_string(&src).unwrap();
            std::fs::write(&dst, text.replace("{ROOT}", &root.display().to_string())).unwrap();
        }
    }
}

fn server() -> Server {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/fixture");
    copy_fixture(&fixture.join("config"), &root.join("config"), &root);
    copy_fixture(&fixture.join("data"), &root.join("data"), &root);
    std::fs::create_dir_all(root.join("data/cvs")).unwrap();
    std::fs::write(root.join("data/cvs/Fixture_CV.pdf"), PDF).unwrap();
    let db = JobDb::open(&root.join("data/applications.db")).unwrap();
    let seed =
        std::fs::read_to_string(fixture.join("seed.sql")).unwrap().replace("{ROOT}", &root.display().to_string());
    db.connect().unwrap().execute_batch(&seed).unwrap();

    let env = ChildEnv::from_vars([("HOME".into(), root.join("home").into()), ("PATH".into(), "/nonexistent".into())]);
    let groot = Root::new(&root);
    let loaded = Arc::new(RwLock::new(Loaded::read(&groot, &env).unwrap()));
    let text = Arc::new(FakeTextModel::new(|_: &str| Ok("fake answer".to_string())));
    let core = Core { root: groot, db, env, text, fetch: Arc::new(NoNetwork), loaded };
    let auto = Arc::new(MockAuto::default());
    auto.status
        .lock()
        .unwrap()
        .extend(json!({"reading_page": "https://firm.com", "profile_task": "LinkedIn"}).as_object().unwrap().clone());
    let mut state = AppState::new(core, Arc::new(FakeHost), auto.clone(), StaticFiles::default(), "127.0.0.1");
    state.setup_check = ready;
    Server { _tmp: tmp, root, auto, state }
}

fn request(method: &str, target: &str, body: Option<&str>) -> HttpRequest {
    HttpRequest {
        method: method.into(),
        target: target.into(),
        headers: vec![("Host".into(), "127.0.0.1:8787".into())],
        peer: "127.0.0.1".parse::<IpAddr>().unwrap(),
        body: body.map(|b| b.as_bytes().to_vec()).unwrap_or_default(),
        content_length: body.map(|b| b.len().to_string()),
    }
}

impl Server {
    fn raw(&self, req: &HttpRequest) -> HttpResponse {
        dispatch(&self.state, None, req)
    }
    fn get(&self, target: &str) -> (u16, Value) {
        decode(self.raw(&request("GET", target, None)))
    }
    fn post(&self, target: &str, body: Value) -> (u16, Value) {
        decode(self.raw(&request("POST", target, Some(&body.to_string()))))
    }
}

fn decode(answer: HttpResponse) -> (u16, Value) {
    (answer.status, serde_json::from_slice(&answer.body).unwrap_or(Value::Null))
}

fn keys(v: &Value) -> Vec<&str> {
    v.as_object().unwrap().keys().map(String::as_str).collect()
}

// ------------------------------------------------------------------------------------------------
// TestRoutesToday
// ------------------------------------------------------------------------------------------------

/// TestRoutesToday.test_get_shapes
#[test]
fn get_shapes() {
    let s = server();
    assert_eq!(
        s.get("/api/career-pages"),
        (200, json!({"pages": [{"url": "https://firm.com"}], "reading": "https://firm.com"}))
    );
    assert_eq!(s.get("/api/profile/sites"), (200, json!({"sites": {"linkedin": {}}, "running": "LinkedIn"})));
    for (path, want) in [
        ("/api/applications", Some(vec!["jobs"])),
        ("/api/human", Some(vec!["jobs"])),
        ("/api/auto/runs", Some(vec!["runs", "paused_runs"])),
        ("/api/jobs", Some(vec!["jobs", "stats"])),
        ("/api/stats", None),
        ("/api/summary", None),
    ] {
        let (code, body) = s.get(path);
        assert_eq!(code, 200, "{path}");
        if let Some(want) = want {
            assert_eq!(keys(&body), want, "{path}");
        }
    }
    assert_eq!(s.get("/api/auto/runs?status=nonsense").0, 400);
    assert_eq!(s.get("/api/nope"), (404, json!({"error": "Not found"})));
}

/// TestRoutesToday.test_post_routes_call_the_manager
#[test]
fn post_routes_call_the_manager() {
    let s = server();
    s.auto.set("stop_queue", json!({"ok": true, "stop_requested": true}));
    assert_eq!(
        s.post("/api/auto/stop-queue", json!({"force": true})),
        (200, json!({"ok": true, "stop_requested": true}))
    );
    assert_eq!(s.auto.last("stop_queue"), Some(json!({"force": true})));

    assert_eq!(s.post("/api/career-pages/remove", json!({"url": "https://firm.com"})), (200, json!({"ok": true})));
    s.auto.set("add_career_page", json!({"ok": false, "error": "bad"}));
    assert_eq!(s.post("/api/career-pages", json!({"url": "x", "apply_all": true})).0, 400);
    assert_eq!(s.auto.last("add_career_page"), Some(json!(["x", true])));

    s.auto.set("autopilot_state", json!({"enabled": true}));
    assert_eq!(
        s.post("/api/auto/autopilot", json!({"settings": {"min_score": 70}, "enabled": true})),
        (200, json!({"ok": true, "autopilot": {"enabled": true}}))
    );
    assert_eq!(s.auto.last("configure_autopilot"), Some(json!({"min_score": 70})));
    assert_eq!(s.auto.count("start_autopilot"), 1);
    assert_eq!(s.post("/api/auto/autopilot", json!({"settings": 1})).0, 400);

    assert_eq!(s.post("/api/auto/apply-one", json!({"job_id": "x"})).0, 400);
    assert_eq!(s.post("/api/auto/resume", json!({})).0, 400);
    s.auto.set("resume_run", json!({"ok": false, "error": "Run 1 is already running or queued."}));
    let (code, body) = s.post("/api/auto/resume", json!({"run_id": 1, "action": "skip"}));
    assert_eq!((code, keys(&body)), (409, vec!["ok", "error", "stats"]));
    assert_eq!(
        s.auto.last("resume_run"),
        Some(json!({"run_id": 1, "human_answer": "", "save_to_qa": true, "action": "skip", "mode_override": ""}))
    );
}

/// TestRoutesToday.test_discover_presets (presets from the fixture's companies.json)
#[test]
fn discover_presets() {
    let s = server();
    assert_eq!(s.post("/api/auto/discover", json!({"query_index": 1})), (200, json!({"ok": true})));
    assert_eq!(
        s.auto.last("discover_portal_async"),
        Some(json!({"portal": "kariyer", "query_url": "https://www.kariyer.net/is-ilanlari?kw=fixture+b",
                    "query_name": "Kariyer.net · Fixture B", "max_jobs": 15, "engine": "playwright_mcp"}))
    );
    s.post("/api/auto/discover", json!({"query_name": "Kariyer.net · Fixture A"}));
    assert_eq!(
        s.auto.last("discover_portal_async").unwrap()["query_url"],
        "https://www.kariyer.net/is-ilanlari?kw=fixture+a"
    );
    // Out of range or not a number: by name, else the first.
    s.post("/api/auto/discover", json!({"query_index": "x"}));
    assert_eq!(s.auto.last("discover_portal_async").unwrap()["query_name"], "Kariyer.net · Fixture A");
    s.auto.set(
        "discover_portal_async",
        json!({"ok": false, "error": "Another browser automation task is already running."}),
    );
    assert_eq!(s.post("/api/auto/discover", json!({"portal": "linkedin"})).0, 409);
    assert_eq!(s.auto.last("discover_portal_async").unwrap()["query_url"], "");
    // sync: the answer with the counts, 400 when it failed.
    s.auto.set("discover_portal_sync", json!({"ok": false, "error": "x"}));
    let (code, body) = s.post("/api/auto/discover", json!({"sync": true, "portal": "linkedin"}));
    assert_eq!((code, keys(&body)), (400, vec!["ok", "error", "stats"]));
}

/// TestRoutesToday.test_job_actions
#[test]
fn job_actions() {
    let s = server();
    assert_eq!(s.post("/api/jobs/999999999/update", json!({})), (404, json!({"error": "Job not found"})));
    assert_eq!(s.post("/api/jobs/abc/update", json!({})).0, 400);
    assert_eq!(s.post("/api/jobs/999999999/x/y", json!({})), (404, json!({"error": "Not found"})));
    assert_eq!(s.post("/api/jobs/1/nope", json!({})), (404, json!({"error": "Not found"})));
    assert_eq!(s.post("/api/jobs/1/prepare", json!({})), (400, json!({"error": "Only NATO jobs can be prepared"})));
    assert_eq!(
        s.post("/api/jobs/1/cv-advice", json!({"cv": "/not/listed.pdf"})),
        (400, json!({"error": "Choose a CV from the list."}))
    );
    assert_eq!(
        s.post("/api/jobs/1/cv-advice", json!({})),
        (400, json!({"error": "Add your CV under About you first."}))
    );
    let (code, body) = s.post(
        "/api/jobs/2/update",
        json!({"status": "interview", "notes": "Monday", "interview_at": "2099-01-05T10:00"}),
    );
    assert_eq!(code, 200);
    assert_eq!(
        (body["job"]["status"].as_str(), body["job"]["interview_at"].as_str()),
        (Some("interview"), Some("2099-01-05T10:00"))
    );
    assert_eq!(
        s.post("/api/jobs/2/update", json!({"status": "bogus"})),
        (400, json!({"error": "Invalid status: bogus"}))
    );
    assert_eq!(s.post("/api/jobs/2/update", json!({"interview_at": "x"})).0, 400);
    // The draft goes to the text model and is stored.
    let (code, body) = s.post("/api/jobs/2/draft", json!({"question": "  "}));
    assert_eq!(
        (code, body["draft"].as_str(), body["job"]["claude_draft"].as_str()),
        (200, Some("fake answer"), Some("fake answer"))
    );
    // Python only looks at the last segment of GET /api/jobs/...
    assert_eq!(s.get("/api/jobs/abc/1").0, 200);
    assert_eq!(s.get("/api/jobs/abc"), (404, json!({"error": "Not found"})));
}

/// TestRoutesToday.test_setup_problem_blocks_only_actions_that_apply
#[test]
fn setup_problem_blocks_only_actions_that_apply() {
    let mut s = server();
    s.state.setup_check = not_ready;
    assert_eq!(
        s.post("/api/auto/apply-one", json!({"job_id": 1})),
        (400, json!({"ok": false, "error": "Fill in About you first."}))
    );
    assert_eq!(s.post("/api/auto/autopilot", json!({"enabled": true})).0, 400);
    assert_eq!(s.post("/api/auto/start-queue", json!({})).0, 400);
    assert_eq!(s.post("/api/auto/resume", json!({"run_id": 1, "action": "skip"})).0, 200);
    assert_eq!(s.post("/api/auto/autopilot", json!({"enabled": false})).0, 200);
    assert_eq!(s.post("/api/profile/sites/check", json!({"site": "linkedin"})).0, 400);
    assert_eq!(s.auto.count("apply_single_async") + s.auto.count("start_autopilot") + s.auto.count("start_queue"), 0);
}

/// The arguments and defaults the applying routes pass on.
#[test]
fn applying_routes_pass_python_defaults() {
    let s = server();
    s.auto.set("apply_single_async", json!({"ok": true, "run_id": 9}));
    assert_eq!(s.post("/api/auto/apply-one", json!({"job_id": "2"})).0, 200);
    assert_eq!(
        s.auto.last("apply_single_async"),
        Some(json!({"job_id": 2, "mode": "draft_and_pause", "cv_override": "", "engine": "playwright_mcp"}))
    );
    assert_eq!(
        s.post("/api/auto/apply-one", json!({"job_id": 999})),
        (400, json!({"ok": false, "error": "Job 999 not found"}))
    );
    s.post("/api/auto/start-queue", json!({"sources": "linkedin, ats,", "only_shortlisted": 1}));
    assert_eq!(
        s.auto.last("start_queue"),
        Some(json!({"mode": "draft_and_pause", "sources": ["linkedin", "ats"], "min_score": 65, "max_count": 10,
                    "only_shortlisted": true, "cooldown_min": 5, "cooldown_max": 65, "engine": "playwright_mcp",
                    "cv_override": ""}))
    );
    s.post("/api/auto/start-queue", json!({"sources": ["ALL"], "max_count": "3"}));
    let last = s.auto.last("start_queue").unwrap();
    assert_eq!((last["sources"].clone(), last["max_count"].clone()), (Value::Null, json!(3)));
    assert_eq!(s.post("/api/auto/start-queue", json!({"min_score": "x"})).0, 400);
    assert_eq!(s.post("/api/auto/start-queue", json!({"min_score": null})).0, 500);
    assert_eq!(s.post("/api/auto/clear-history", json!({"include_paused": true})).1["removed"], 3);
    assert_eq!(s.auto.last("clear_history"), Some(json!(true)));
    // Site profiles: fill needs a list of changes.
    assert_eq!(
        s.post("/api/profile/sites/fill", json!({"site": "linkedin", "changes": "x"})),
        (400, json!({"ok": false, "error": "Select at least one change."}))
    );
    s.post("/api/profile/sites/fill", json!({"site": "linkedin", "changes": [{"id": 1}]}));
    assert_eq!(s.auto.last("profile_task_async"), Some(json!(["linkedin", [{"id": 1}]])));
    s.post("/api/profile/sites/check", json!({"site": "kariyer", "changes": [{"id": 1}]}));
    assert_eq!(s.auto.last("profile_task_async"), Some(json!(["kariyer", null])));
}

// ------------------------------------------------------------------------------------------------
// TestHttpServerSmokeAndSecurity, TestServerSecurity, TestRequestBodyMustBeAnObject
// ------------------------------------------------------------------------------------------------

/// TestHttpServerSmokeAndSecurity.test_index_html_served, TestServerSecurity.test_static_files
#[test]
fn page_and_static_files() {
    let s = server();
    for path in ["/", "/index.html", "/static/app.css", "/static/app.js", "/static/giga.jpg"] {
        let answer = s.raw(&request("GET", path, None));
        assert_eq!(answer.status, 200, "{path}");
        assert!(answer.headers.iter().any(|(k, v)| k == "X-Content-Type-Options" && v == "nosniff"));
    }
    assert_eq!(s.get("/static/other.jpg"), (404, json!({"error": "Not found"})));
    assert_eq!(s.get("/static/../app.py"), (404, json!({"error": "Not found"})));
}

/// TestHttpServerSmokeAndSecurity.test_api_auto_runs, test_api_auto_status
#[test]
fn runs_and_status() {
    let s = server();
    let (code, body) = s.get("/api/auto/runs?status=paused&limit=1");
    assert_eq!((code, body["runs"].as_array().unwrap().len()), (200, 1));
    assert_eq!(s.get("/api/auto/runs?limit=x").0, 400);
    let (code, body) = s.get("/api/auto/status");
    assert_eq!(code, 200);
    assert_eq!(keys(&body), vec!["reading_page", "profile_task", "stats", "setup_problem", "human_count"]);
    assert_eq!(body["human_count"], 2);
}

/// The queue preview asks the manager (which sends nothing) and leaves out the long texts.
#[test]
fn queue_preview() {
    let s = server();
    let (code, body) = s.get("/api/auto/preview?limit=500");
    assert_eq!(code, 200);
    assert_eq!(s.auto.last("preview_queue"), Some(json!(100)));
    let job = &body["jobs"][0];
    assert_eq!((job["company"].clone(), job["reasons"].clone()), (json!("Ankara Sec"), json!(["+18 Ankara"])));
    assert!(job.get("description").is_none());
    s.get("/api/auto/preview");
    assert_eq!(s.auto.last("preview_queue"), Some(json!(20)));
    assert_eq!(s.get("/api/auto/preview?limit=x").0, 400);
}

/// TestHttpServerSmokeAndSecurity.test_api_cv_view_master_cv / test_api_cv_view_confinement,
/// TestServerSecurity.test_cv_with_turkish_letters_opens
#[test]
fn cv_view_is_confined() {
    let s = server();
    let ok = s.raw(&request("GET", &format!("/api/cv/view?path={}/data/cvs/Fixture_CV.pdf", s.root.display()), None));
    assert_eq!((ok.status, ok.body.as_slice()), (200, PDF));
    assert_eq!(s.get("/api/cv/view"), (400, json!({"error": "Missing path parameter"})));
    let outside = json!({"error": "CV file not found or outside allowed CV paths"});
    assert_eq!(s.get("/api/cv/view?path=/etc/passwd"), (404, outside.clone()));
    assert_eq!(
        s.get(&format!("/api/cv/view?path={}/data/cvs/../../config/profile.json", s.root.display())),
        (404, outside)
    );
    std::fs::write(s.root.join("data/cvs/Özgeçmiş ığ.pdf"), PDF).unwrap();
    let target = format!(
        "/api/cv/view?path={}",
        giga_core::pyurl::quote(&format!("{}/data/cvs/Özgeçmiş ığ.pdf", s.root.display()))
    );
    let answer = s.raw(&request("GET", &target, None));
    assert_eq!(answer.status, 200);
    let disposition = answer.headers.iter().find(|(k, _)| k == "Content-Disposition").unwrap().1.clone();
    assert_eq!(disposition, "inline; filename*=UTF-8''%C3%96zge%C3%A7mi%C5%9F%20%C4%B1%C4%9F.pdf");
}

/// TestHttpServerSmokeAndSecurity.test_api_auto_screenshot_traversal_blocked
#[test]
fn screenshots_only_from_their_folder() {
    let s = server();
    let shots = s.root.join("data/screenshots/run_1");
    std::fs::create_dir_all(&shots).unwrap();
    std::fs::write(shots.join("a.png"), b"png").unwrap();
    std::fs::write(shots.join("a.txt"), b"txt").unwrap();
    let ok = s.raw(&request("GET", "/api/auto/screenshot?path=run_1/a.png", None));
    assert_eq!((ok.status, ok.body.as_slice()), (200, b"png".as_slice()));
    assert!(ok.headers.iter().any(|(k, v)| k == "Cache-Control" && v == "no-cache"));
    assert_eq!(
        s.get("/api/auto/screenshot?path=run_1/a.txt"),
        (400, json!({"error": "Unsupported screenshot file type"}))
    );
    let outside = json!({"error": "Screenshot not found or outside screenshots directory"});
    assert_eq!(s.get("/api/auto/screenshot?path=../../config/profile.json"), (404, outside.clone()));
    assert_eq!(s.get("/api/auto/screenshot?path=/etc/passwd"), (404, outside));
}

/// A symbolic link inside an allowed folder that points outside it is followed before the check,
/// also when a missing folder and `..` come before it (`missing/../link/x`), as Python's `resolve()`
/// does; percent-encoded `..` is no different.
#[test]
fn links_out_of_the_allowed_folders_are_refused() {
    let s = server();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.pdf"), PDF).unwrap();
    std::fs::write(outside.path().join("secret.png"), b"png").unwrap();
    std::os::unix::fs::symlink(outside.path(), s.root.join("data/cvs/link")).unwrap();
    std::fs::create_dir_all(s.root.join("data/screenshots/run_1")).unwrap();
    std::os::unix::fs::symlink(outside.path(), s.root.join("data/screenshots/run_1/link")).unwrap();
    let cv_refused = json!({"error": "CV file not found or outside allowed CV paths"});
    let cvs = s.root.join("data/cvs");
    for path in [
        format!("{}/link/secret.pdf", cvs.display()),
        format!("{}/missing/../link/secret.pdf", cvs.display()),
        format!("{}/missing/%2e%2e/link/secret.pdf", cvs.display()),
    ] {
        assert_eq!(s.get(&format!("/api/cv/view?path={path}")), (404, cv_refused.clone()), "{path}");
    }
    let shot_refused = json!({"error": "Screenshot not found or outside screenshots directory"});
    for path in ["run_1/link/secret.png", "run_1/missing/../link/secret.png", "run_1/missing/%2E%2E/link/secret.png"] {
        assert_eq!(s.get(&format!("/api/auto/screenshot?path={path}")), (404, shot_refused.clone()), "{path}");
    }
}

/// Host and Origin tricks: a rebinding name, a user-info prefix, a second host in the port, an
/// Origin that only starts like this server's, and a client that is not this computer.
#[test]
fn host_and_origin_tricks_are_refused() {
    let s = server();
    let ask = |host: Option<&str>, origin: Option<&str>, peer: &str| -> u16 {
        let mut req = request("GET", "/api/stats", None);
        req.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("host") && !k.eq_ignore_ascii_case("origin"));
        if let Some(h) = host {
            req.headers.push(("Host".into(), h.into()));
        }
        if let Some(o) = origin {
            req.headers.push(("Origin".into(), o.into()));
        }
        req.peer = peer.parse().unwrap();
        s.raw(&req).status
    };
    assert_eq!(ask(Some("127.0.0.1:8787"), None, "127.0.0.1"), 200);
    for host in [
        "evil.test",
        "evil.test:8787",
        "127.0.0.1.evil.test",
        "localhost.evil.test",
        "127.0.0.1@evil.test",
        "evil.test#@127.0.0.1",
        "[::2]:8787",
        "0.0.0.0:8787",
        "",
    ] {
        assert_eq!(ask(Some(host), None, "127.0.0.1"), 403, "Host {host:?}");
    }
    assert_eq!(ask(None, None, "127.0.0.1"), 403);
    for origin in [
        "http://127.0.0.1:8787.evil.test",
        "http://127.0.0.1:8787@evil.test",
        "https://127.0.0.1:8787",
        "http://127.0.0.1",
        "null",
        "",
    ] {
        assert_eq!(ask(Some("127.0.0.1:8787"), Some(origin), "127.0.0.1"), 403, "Origin {origin:?}");
    }
    assert_eq!(ask(Some("127.0.0.1:8787"), Some("http://127.0.0.1:8787"), "127.0.0.1"), 200);
    for peer in ["192.168.1.5", "::ffff:192.168.1.5", "10.0.0.1"] {
        assert_eq!(ask(Some("127.0.0.1:8787"), None, peer), 403, "peer {peer}");
    }
}

/// TestServerSecurity.test_bad_input_is_a_400, TestRequestBodyMustBeAnObject.test_400
#[test]
fn bad_input_is_a_400() {
    let s = server();
    assert_eq!(
        decode(s.raw(&request("POST", "/api/jobs/manual", Some("[1, 2]")))),
        (400, json!({"error": "The request body must be a JSON object."}))
    );
    assert_eq!(s.raw(&request("POST", "/api/jobs/manual", Some("{broken"))).status, 400);
    assert_eq!(
        s.get("/api/jobs?min_score=abc"),
        (400, json!({"error": "invalid literal for int() with base 10: 'abc'"}))
    );
    assert_eq!(s.post("/api/jobs/manual", json!({})), (400, json!({"error": "Company and title are required"})));
    assert_eq!(
        s.post("/api/jobs/manual", json!({"company": "a", "title": "b", "url": "javascript:alert(1)"})),
        (400, json!({"error": "The job link must start with http:// or https://"}))
    );
    assert_eq!(s.post("/api/jobs/manual", json!({"company": 5, "title": "b"})).0, 500);
    assert_eq!(s.post("/api/harvest", json!({"min_score": null})).0, 500);
    let mut big = request("POST", "/api/jobs/manual", None);
    big.content_length = Some("17000000".into());
    let answer = s.raw(&big);
    assert_eq!((answer.status, answer.close), (400, true));
    assert_eq!(
        s.post("/api/auto/login-browser", json!({"urls": "x"})),
        (400, json!({"ok": false, "error": "urls must be a list of URL strings"}))
    );
}

/// The manual job comes back in Python's key order and is stored.
#[test]
fn manual_job() {
    let s = server();
    let (code, body) = s.post(
        "/api/jobs/manual",
        json!({"company": " Fixture Labs ", "title": "Rust Security Engineer", "description": "Rust, SIEM"}),
    );
    assert_eq!(code, 200);
    assert_eq!(
        keys(&body["job"]),
        vec![
            "external_id",
            "company",
            "ats",
            "title",
            "location",
            "region",
            "url",
            "description",
            "score",
            "track",
            "tier",
            "cv_path",
            "reasons"
        ]
    );
    assert_eq!(
        (body["job"]["company"].as_str(), body["job"]["tier"].as_str()),
        (Some("Fixture Labs"), Some("general"))
    );
    assert_eq!(body["stats"]["total"], 8);
}

/// The desktop secret, around the routes (tests/test_desktop_auth.py TestGuardedServer).
#[test]
fn desktop_secret_guards_every_route() {
    let s = server();
    let token = "f".repeat(64);
    let desktop = DesktopAuth::new(&token).unwrap();
    assert_eq!(dispatch(&s.state, Some(&desktop), &request("GET", "/api/stats", None)).status, 403);
    let mut with = request("GET", "/api/stats", None);
    with.headers.push(("X-Desktop-Token".into(), token.clone()));
    assert_eq!(dispatch(&s.state, Some(&desktop), &with).status, 200);
    let session = dispatch(&s.state, Some(&desktop), &request("GET", &format!("/desktop/session?token={token}"), None));
    assert_eq!(session.status, 303);
    assert_eq!(dispatch(&s.state, Some(&desktop), &request("PUT", "/api/stats", None)).status, 501);
    let mut evil = with.clone();
    evil.headers[0].1 = "evil.test".into();
    assert_eq!(dispatch(&s.state, Some(&desktop), &evil).status, 403);
}

/// The About-you page saves backups and the new files, and is read again.
#[test]
fn about_you_save_keeps_backups() {
    let s = server();
    let before = std::fs::read_to_string(s.root.join("config/profile.json")).unwrap();
    assert_eq!(
        s.post("/api/profile", json!({"identity": {"full_name": ""}})),
        (400, json!({"error": "Enter your full name."}))
    );
    let (code, body) = s.post("/api/profile", json!({"identity": {"full_name": "Deniz Ç. Fixture"}}));
    assert_eq!((code, body["ok"].clone()), (200, json!(true)));
    assert_eq!(body["identity"]["full_name"], "Deniz Ç. Fixture");
    let backup: Value =
        serde_json::from_str(&std::fs::read_to_string(s.root.join("config/profile.backup.json")).unwrap()).unwrap();
    assert_eq!(backup, serde_json::from_str::<Value>(&before).unwrap());
    assert_eq!(s.state.profile().identity_text("full_name"), "Deniz Ç. Fixture");
}

/// Apply yourself: an answer goes to the manager; whole groups go back in the queue (only login and
/// CAPTCHA skips).
#[test]
fn apply_yourself_answer_and_requeue() {
    let s = server();
    assert_eq!(s.post("/api/human/answer", json!({"answer": "Yes"})).0, 400);
    let (code, body) = s.post("/api/human/answer", json!({"job_id": 7, "answer": "Yes"}));
    assert_eq!((code, keys(&body)), (200, vec!["ok", "stats"]));
    assert_eq!(s.auto.last("answer_skipped"), Some(json!({"job_id": 7, "answer": "Yes"})));
    s.auto.set("answer_skipped", json!({"ok": false, "error": "This job is not waiting for your answer."}));
    assert_eq!(s.post("/api/human/answer", json!({"job_id": 7, "answer": "Yes"})).0, 400);

    let db = &s.state.db;
    let id = db.list_jobs("all", "", "", 0, "", 10).unwrap()[0].id;
    let skip =
        JobUpdate { status: Some("skipped".into()), human_reason: Some("paused_login".into()), ..Default::default() };
    db.update_job(id, &skip).unwrap();
    let (code, body) = s.post("/api/human/requeue", json!({"reason": "paused_login"}));
    assert_eq!((code, body["ok"].clone(), body["count"].clone()), (200, json!(true), json!(1)));
    assert_eq!(db.get_job(id).unwrap().unwrap().status, "new");
    for bad in [json!({}), json!({"reason": "paused_question"}), json!({"reason": 1})] {
        let (code, body) = s.post("/api/human/requeue", bad.clone());
        assert_eq!((code, body["ok"].clone()), (400, json!(false)), "{bad}");
    }
}
