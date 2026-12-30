//! Starting and stopping the server (`app.main`), in-process.
//!
//! The HTTP layer is axum on a small tokio runtime of its own (a background thread), so the desktop
//! app and `giga serve` can both start it without being async themselves. Every request is turned into
//! an [`HttpRequest`] and handled by [`crate::routes::dispatch`] on tokio's blocking pool: the routes,
//! the database and the manager are synchronous code, as in Python.

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;

use axum::extract::{ConnectInfo, Request, State};
use axum::response::Response;

use std::sync::RwLock;

use giga_autopilot::manager::{AutoApplyManager, ManagerDeps};
use giga_core::Result;
use giga_core::automation_config::{AutomationConfig, read_automation_config};
use giga_core::childenv::ChildEnv;
use giga_core::db::JobDb;
use giga_core::models::Job;
use giga_core::paths::Root;
use giga_core::sync::lock_or_recover_read;
use giga_engine::Toolbox;
use giga_engine::agy::GuardCommand;
use giga_engine::choice::LoginCache;
use giga_engine::host::{Host, SystemHost};
use giga_engine::text::EngineTextModel;
use giga_jobs::harvester::HttpFetch;

use crate::api::AutoApi;
use crate::auth::DesktopAuth;
use crate::http::{HttpRequest, HttpResponse, MAX_BODY_BYTES};
use crate::state::{AppState, Core, Loaded};
use crate::static_files::StaticFiles;

/// How to start the server.
pub struct ServerConfig {
    /// The folder with `config/` and `data/`.
    pub root: Root,
    /// `--host` (default 127.0.0.1). Used for binding and for the Host check.
    pub host: String,
    /// `--port` (default 8787); 0 picks a free port.
    pub port: u16,
    /// A listener already bound by the caller (the desktop app binds 127.0.0.1:0 itself, so no other
    /// program can take the port between choosing and binding it). Overrides `host`/`port` for binding.
    pub listener: Option<TcpListener>,
    /// The desktop app's per-launch secret (at least 32 characters). `None`: no secret, as with
    /// `python3 app.py`. Never put into the environment, so the engines never see it.
    pub desktop_token: Option<String>,
    /// The environment for every program the app starts (`ChildEnv::from_process()` normally).
    pub env: ChildEnv,
    /// Serve the page from this folder instead of the built-in copy (UI work).
    pub static_dir: Option<PathBuf>,
    /// At start: settle crashed runs (`recover`) and turn the autopilot back on if it was on.
    pub start_autopilot: bool,
}

impl ServerConfig {
    /// `python3 app.py` defaults for a root.
    pub fn new(root: Root) -> Self {
        Self {
            root,
            host: "127.0.0.1".into(),
            port: 8787,
            listener: None,
            desktop_token: None,
            env: ChildEnv::from_process(),
            static_dir: None,
            start_autopilot: true,
        }
    }
}

/// A running server. [`ServerHandle::stop`] (or dropping it) stops it and the manager's work.
pub struct ServerHandle {
    pub addr: SocketAddr,
    pub state: Arc<AppState>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl ServerHandle {
    /// Stop accepting requests, stop the manager (`STATE.auto.shutdown()`), and wait for the thread.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    /// Block until the server stops (it only stops through [`ServerHandle::stop`] or a fatal error).
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    fn stop_inner(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        self.state.auto.shutdown();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

struct Shared {
    state: Arc<AppState>,
    desktop: Option<DesktopAuth>,
}

/// Builds the services for a config: the database, the config files, the engines and the manager
/// (`AppState()` + `ai.set_config_source(STATE.get_automation_cfg)`).
pub fn build_state(config: &ServerConfig, bind_host: &str) -> Result<AppState> {
    let root = config.root.clone();
    let env = config.env.clone();
    let tools = Toolbox::new(env.clone());
    let guard = GuardCommand::current_exe()?;
    let db = JobDb::open(&root.db_path())?;
    let loaded = Arc::new(RwLock::new(Loaded::read(&root, &env)?));
    // The text helpers read the engine and models from the settings on every call.
    let config_source: Arc<dyn Fn() -> AutomationConfig + Send + Sync> = {
        let (loaded, dir) = (loaded.clone(), root.config_dir());
        Arc::new(move || read_automation_config(&lock_or_recover_read(&loaded).profile, &dir))
    };
    let text = Arc::new(EngineTextModel { tools: tools.clone(), guard: guard.clone(), config: config_source.clone() });
    let core = Core { root: root.clone(), db: db.clone(), env, text, fetch: Arc::new(HttpFetch), loaded };
    let host: Arc<dyn Host> =
        Arc::new(SystemHost { tools: tools.clone(), logins: LoginCache::default(), guard: guard.clone() });
    let deps = ManagerDeps {
        root: root.clone(),
        db,
        profile: {
            let c = core.clone();
            Arc::new(move || c.profile())
        },
        qa_bank: {
            let c = core.clone();
            Arc::new(move || c.qa_bank())
        },
        automation_cfg: config_source,
        qa_bank_path: root.config_file("qa_bank.json"),
        harvester: Some({
            let c = core.clone();
            Arc::new(move || c.harvest("all", 38))
        }),
        discover_queries: Some({
            let c = core.clone();
            Arc::new(move || c.discover_queries())
        }),
        nato_preparer: Some({
            let c = core.clone();
            Arc::new(move |job: &Job| c.prepare_nato(job))
        }),
        setup_check: Some({
            let c = core.clone();
            Arc::new(move || giga_jobs::setup::setup_problem(&c.env, &c.profile()))
        }),
        host: host.clone(),
        worker: None,
        tools,
        guard,
        uniform: Arc::new(uniform),
    };
    let auto: Arc<dyn AutoApi> = Arc::new(AutoApplyManager::new(deps)?);
    let static_files = StaticFiles { dir: config.static_dir.clone() };
    Ok(AppState::new(core, host, auto, static_files, bind_host))
}

/// `random.uniform(a, b)` from the system's random source (the cool-downs between applications).
fn uniform(a: f64, b: f64) -> f64 {
    let mut bytes = [0u8; 8];
    // Without randomness the middle of the range is as good a pause as any.
    let fraction = match getrandom::fill(&mut bytes) {
        Ok(()) => (u64::from_le_bytes(bytes) >> 11) as f64 / (1u64 << 53) as f64,
        Err(_) => 0.5,
    };
    a + (b - a) * fraction
}

/// Starts the server in the background and returns once it listens. Like `app.main` it then settles
/// crashed runs and resumes the autopilot if it was on (when `start_autopilot`).
pub fn serve(config: ServerConfig) -> Result<ServerHandle> {
    start(config, false)
}

/// `serve`, and with `announce` the start lines of `app.main` on stdout (`giga serve`).
fn start(mut config: ServerConfig, announce: bool) -> Result<ServerHandle> {
    let desktop = config.desktop_token.as_deref().map(DesktopAuth::new).transpose()?;
    let listener = match config.listener.take() {
        Some(l) => l,
        None => TcpListener::bind((config.host.as_str(), config.port))?,
    };
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    // `server.server_address[0]`: the address the socket is bound to.
    let state = Arc::new(build_state(&config, &addr.ip().to_string())?);
    if announce {
        println!("Application Optimizer running at http://{}:{}", config.host, addr.port());
        let status = state.host.engine_status(&state.automation_cfg(), false);
        let path = if status.path.is_empty() { "not found" } else { status.path.as_str() };
        println!("AI engine: {} ({path}), model {}", status.label, status.model);
    }
    if config.start_autopilot {
        state.auto.recover();
        if state.auto.resume_autopilot_if_enabled() {
            if announce {
                println!("Autopilot is on and continuing.");
            } else {
                tracing::info!("Autopilot is on and continuing.");
            }
        }
    }
    let shared = Arc::new(Shared { state: state.clone(), desktop });
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("giga-http").enable_all().build()?;
    let thread = std::thread::Builder::new().name("giga-server".into()).spawn(move || {
        runtime.block_on(async move {
            let listener = match tokio::net::TcpListener::from_std(listener) {
                Ok(l) => l,
                Err(e) => {
                    tracing::error!("cannot listen: {e}");
                    return;
                }
            };
            let app = axum::Router::new().fallback(handle).with_state(shared);
            let service = app.into_make_service_with_connect_info::<SocketAddr>();
            let result = axum::serve(listener, service)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
            if let Err(e) = result {
                tracing::error!("server stopped: {e}");
            }
        });
    })?;
    Ok(ServerHandle { addr, state, shutdown: Some(tx), thread: Some(thread) })
}

/// `python3 app.py` / `giga serve`: start, print where it runs, and stop on SIGTERM or Ctrl+C.
pub fn run_until_signal(config: ServerConfig) -> Result<()> {
    let handle = start(config, true)?;
    let waiter = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    waiter.block_on(async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            if let Ok(mut term) = signal(SignalKind::terminate()) {
                tokio::select! {
                    _ = term.recv() => {}
                    _ = tokio::signal::ctrl_c() => {}
                }
                return;
            }
        }
        let _ = tokio::signal::ctrl_c().await;
    });
    println!("\nShutting down.");
    handle.stop();
    Ok(())
}

/// The one axum handler: every method and path.
async fn handle(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    let header = |name: &str| parts.headers.get(name).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
    let content_length = header("content-length");
    let declared: Option<u64> = content_length.as_deref().and_then(|v| v.trim().parse().ok());
    // Read the body only when it is announced and small enough; the route answers the rest.
    let body = match declared {
        Some(n) if n > 0 && n <= MAX_BODY_BYTES as u64 => match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
            Ok(bytes) => bytes.to_vec(),
            Err(_) => Vec::new(),
        },
        _ => Vec::new(),
    };
    let target = parts.uri.path_and_query().map(|pq| pq.as_str().to_string()).unwrap_or_else(|| "/".into());
    let request = HttpRequest {
        method: parts.method.as_str().to_string(),
        target,
        headers: parts
            .headers
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
            .collect(),
        peer: peer.ip(),
        body,
        content_length,
    };
    let answer =
        tokio::task::spawn_blocking(move || crate::routes::dispatch(&shared.state, shared.desktop.as_ref(), &request))
            .await
            .unwrap_or_else(|e| HttpResponse::error(&format!("internal error: {e}"), 500));
    into_response(answer)
}

fn into_response(answer: HttpResponse) -> Response {
    let mut builder = Response::builder().status(answer.status);
    for (k, v) in &answer.headers {
        builder = builder.header(k.as_str(), v.as_str());
    }
    if answer.close {
        builder = builder.header("Connection", "close");
    }
    builder
        .body(axum::body::Body::from(answer.body))
        .unwrap_or_else(|_| Response::builder().status(500).body(axum::body::Body::empty()).unwrap_or_default())
}
