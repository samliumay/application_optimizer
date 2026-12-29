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

use giga_core::Result;
use giga_core::childenv::ChildEnv;
use giga_core::paths::Root;

use crate::auth::DesktopAuth;
use crate::http::{HttpRequest, HttpResponse, MAX_BODY_BYTES};
use crate::state::AppState;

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

/// Builds the services for a config: the database, the config files, the engines and the manager.
pub fn build_state(config: &ServerConfig, bind_host: &str) -> Result<AppState> {
    let _ = (config, bind_host);
    todo!("WP5: AppState() + AutoApplyManager(...) wiring + ai.set_config_source equivalent")
}

/// Starts the server in the background and returns once it listens. Like `app.main` it then settles
/// crashed runs and resumes the autopilot if it was on (when `start_autopilot`).
pub fn serve(mut config: ServerConfig) -> Result<ServerHandle> {
    let desktop = config.desktop_token.as_deref().map(DesktopAuth::new).transpose()?;
    let listener = match config.listener.take() {
        Some(l) => l,
        None => TcpListener::bind((config.host.as_str(), config.port))?,
    };
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let state = Arc::new(build_state(&config, &config.host)?);
    if config.start_autopilot {
        state.auto.recover();
        if state.auto.resume_autopilot_if_enabled() {
            tracing::info!("Autopilot is on and continuing.");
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
    let handle = serve(config)?;
    println!("Application Optimizer running at http://{}", handle.addr);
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
