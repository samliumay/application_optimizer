//! Start-up, step by step, on a background thread (the launcher shows each step):
//! find the root folder → is a server already running on it? → start the built-in server on a
//! port this app binds itself, with a fresh secret → open the main window.
//!
//! The server runs inside this process (`giga_server::serve`): no Python, no child server process.
//! The app binds `127.0.0.1:0` itself and hands the bound socket over, so no other program can take
//! the port between choosing and binding it, and the secret exists only in this process's memory
//! (it is never put into an environment variable, so the AI engines and the browser never see it).

use std::net::{Ipv4Addr, TcpListener};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use giga_core::childenv::ChildEnv;
use giga_core::paths::Root;
use giga_server::{ServerConfig, ServerHandle};
use tauri::{AppHandle, Manager, Runtime};

use crate::checkout::{self, NotFound};
use crate::running::RunningServer;
use crate::state::{LauncherView, Session, Shared, lock};
use crate::{http, logs, running, secret, settings, web_guard, windows};

/// A route that answers quickly once a server is up (it reads the job counts).
const READY_PATH: &str = "/api/stats";

/// Starts (or restarts) the whole sequence, unless one is already running.
pub fn begin<R: Runtime>(app: AppHandle<R>, chosen: Option<PathBuf>) {
    let shared = app.state::<Shared>();
    if shared.starting.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let shared = app.state::<Shared>();
        let outcome = run(&app, chosen);
        shared.starting.store(false, Ordering::SeqCst);
        match outcome {
            Ok(Some(session)) => open(&app, session),
            Ok(None) => {} // waiting for the person (folder, or "use the running server")
            Err(view) => shared.set_view(view),
        }
    });
}

/// Opens the main window for `session` (on the UI thread).
pub fn open<R: Runtime>(app: &AppHandle<R>, session: Session) {
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Err(e) = windows::open_main(&app2, session) {
            windows::show_launcher(
                &app2,
                error("The window could not be opened", &e.to_string(), ""),
            );
        }
    });
}

fn error(title: &str, detail: &str, log: &str) -> LauncherView {
    LauncherView::Error {
        title: title.into(),
        detail: detail.into(),
        log: log.into(),
        can_choose_folder: false,
    }
}

/// `Ok(Some(_))`: open this. `Ok(None)`: the launcher now asks something. `Err(_)`: show this.
fn run<R: Runtime>(
    app: &AppHandle<R>,
    chosen: Option<PathBuf>,
) -> Result<Option<Session>, LauncherView> {
    let shared = app.state::<Shared>();
    shared.step("Looking for your Unemployment Solver Giga folder…");

    let root = match chosen {
        Some(dir) => dir,
        None => {
            let remembered = settings::load(&shared.settings_path).checkout;
            let env_home = std::env::var_os(checkout::HOME_ENV).map(PathBuf::from);
            match checkout::find(env_home, &checkout::app_locations(), remembered) {
                Ok((dir, source)) => {
                    tracing::info!("using {} ({source:?})", dir.display());
                    dir
                }
                Err(NotFound::BadEnv(dir)) => {
                    return Err(error(
                        &format!("{} is not an app folder", checkout::HOME_ENV),
                        &format!(
                            "It points to {}, which has no config/profile.json, config/profile.example.json or app.py. Fix or unset the variable.",
                            dir.display()
                        ),
                        "",
                    ));
                }
                Err(NotFound::Ask) => {
                    shared.set_view(LauncherView::NeedFolder {
                        reason: "Choose the folder you cloned the repository into (the one with config/ and data/).".into(),
                    });
                    return Ok(None);
                }
            }
        }
    };

    shared.step("Checking whether a server already runs on this folder…");
    if let Some(found) = running::find(&root).into_iter().next() {
        return already_running(&shared, &root, found);
    }

    shared.step("Starting the server…");
    let (server, token) = start_server(&root, &shared.log_path)?;
    let origin = web_guard::server_origin(server.addr.port());
    tracing::info!(
        "server ready at {origin} on {} (log: {})",
        root.display(),
        shared.log_path.display()
    );
    *lock(&shared.server) = Some(server);
    Ok(Some(Session {
        origin,
        token: Some(token),
        owned: true,
    }))
}

/// Binds `127.0.0.1:0`, makes a new secret and starts the built-in server on that socket.
fn start_server(root: &Path, log_path: &Path) -> Result<(ServerHandle, String), LauncherView> {
    let token = secret::new_secret().map_err(|e| error("No random secret", &e.to_string(), ""))?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|e| error("No free port", &e.to_string(), ""))?;
    let config = server_config(Root::new(root), listener, token.clone());
    // A bug while starting must show up in the launcher, not leave it at "Starting…" forever.
    let started = catch_unwind(AssertUnwindSafe(|| giga_server::serve(config)));
    let failed = |detail: String| {
        error(
            "The server could not be started",
            &detail,
            &logs::tail(log_path, 40),
        )
    };
    match started {
        Ok(Ok(handle)) => Ok((handle, token)),
        Ok(Err(e)) => {
            tracing::error!("the server could not be started: {e}");
            Err(failed(explain(&e.to_string())))
        }
        Err(panic) => {
            let what = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "an internal error".into());
            tracing::error!("the server panicked while starting: {what}");
            Err(failed(format!("It stopped with an internal error: {what}")))
        }
    }
}

/// How the desktop app starts the server: on the socket it bound, with its secret, the cleaned
/// environment for the programs the server starts, and Auto-Apply resumed if it was on.
fn server_config(root: Root, listener: TcpListener, token: String) -> ServerConfig {
    ServerConfig {
        root,
        host: "127.0.0.1".into(),
        port: 0,
        listener: Some(listener),
        desktop_token: Some(token),
        env: ChildEnv::from_process(),
        static_dir: None,
        start_autopilot: true,
    }
}

/// A short hint for the usual reasons the server does not start.
fn explain(message: &str) -> String {
    let hint = if message.contains("JSON") || message.contains("json") {
        "A file in config/ or data/ is not valid JSON."
    } else if message.contains("ermission denied") {
        "The app may not read or write a file in the folder."
    } else if message.contains("database") || message.contains("sqlite") {
        "data/applications.db could not be opened (is it from a newer version, or damaged?)."
    } else {
        "See the log below."
    };
    format!("{message}. {hint}")
}

/// A server already runs on this folder: offer to use it rather than start another.
fn already_running(
    shared: &Shared,
    root: &Path,
    found: RunningServer,
) -> Result<Option<Session>, LauncherView> {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], found.port));
    let mut answer = None;
    for _ in 0..10 {
        // Only if that very process holds the port: another program could be listening there.
        if running::pid_listens_on(found.pid, found.port) {
            answer = http::get(addr, READY_PATH, None, Duration::from_secs(2)).ok();
            if answer.is_some() {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(500)); // it may still be starting
    }
    match answer.map(|a| a.status) {
        Some(200) => {
            *lock(&shared.found_running) = Some(found.clone());
            shared.set_view(LauncherView::Running {
                checkout: root.display().to_string(),
                url: web_guard::server_origin(found.port).to_string(),
                pid: found.pid,
            });
            Ok(None)
        }
        Some(403) => Err(error(
            "Another app window runs this folder",
            &format!(
                "Its server (process {}) only answers that window (the Python-based desktop app, for example). Use that window, or quit it and try again.",
                found.pid
            ),
            "",
        )),
        _ => Err(error(
            "A server already runs on this folder but does not answer",
            &format!(
                "Process {} serves {}, but nothing answers on port {}. Stop it (for example with Ctrl+C in its terminal) and press Try again.",
                found.pid,
                root.display(),
                found.port
            ),
            "",
        )),
    }
}

/// "Use it": the main window shows the hand-started server (no secret; quitting leaves it running).
pub fn use_running<R: Runtime>(app: &AppHandle<R>) {
    let shared = app.state::<Shared>();
    let Some(found) = lock(&shared.found_running).take() else {
        return;
    };
    open(
        app,
        Session {
            origin: web_guard::server_origin(found.port),
            token: None,
            owned: false,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_gets_our_socket_and_secret_and_no_secret_in_its_environment() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let token = secret::new_secret().unwrap();
        let config = server_config(Root::new("/srv/giga"), listener, token.clone());
        assert_eq!(config.desktop_token.as_deref(), Some(token.as_str()));
        assert_eq!(
            config
                .listener
                .as_ref()
                .unwrap()
                .local_addr()
                .unwrap()
                .port(),
            port
        );
        assert_eq!(config.host, "127.0.0.1");
        assert!(config.static_dir.is_none());
        assert!(config.start_autopilot);
        // Neither the variable the Python server used nor the value itself is passed on.
        for (k, v) in config.env.vars() {
            assert_ne!(k, giga_core::childenv::TOKEN_ENV);
            assert_ne!(v.to_string_lossy(), token);
        }
    }

    #[test]
    fn start_up_failures_get_a_hint() {
        assert!(explain("expected value at line 1 column 1 (JSON)").contains("not valid JSON"));
        assert!(explain("Permission denied (os error 13)").contains("may not read or write"));
        assert!(explain("something else").ends_with("See the log below."));
    }
}
