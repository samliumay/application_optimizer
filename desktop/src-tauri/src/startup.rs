//! Start-up, step by step, on a background thread (the launcher shows each step):
//! find the checkout → is a server already running on it? → find Python 3.12+ → start the server
//! on a free port with a fresh secret → wait until it answers → open the main window.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use tauri::{AppHandle, Manager, Runtime};

use crate::checkout::{self, NotFound};
use crate::running::RunningServer;
use crate::server::{self, LaunchSpec, NotReady, ServerProcess};
use crate::state::{LauncherView, Session, Shared, lock};
use crate::{child_env, http, listener, python, secret, settings, web_guard, windows};

/// The server loads the job database and config before it listens; give it time on slow disks.
const READY_TIMEOUT: Duration = Duration::from_secs(45);
const READY_POLL: Duration = Duration::from_millis(200);
/// A route that answers quickly once the server is up (it reads the job counts).
const READY_PATH: &str = "/api/stats";
/// Tries with a new port if another program took the chosen one first.
const PORT_ATTEMPTS: usize = 3;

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

/// Opens the main window for `session` (on the UI thread) and starts watching the status.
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
    shared.step("Looking for the Application Optimizer folder…");

    let checkout = match chosen {
        Some(dir) => dir,
        None => {
            let remembered = settings::load(&shared.settings_path).checkout;
            let env_home = std::env::var_os(checkout::HOME_ENV).map(PathBuf::from);
            match checkout::find(env_home, &checkout::app_locations(), remembered) {
                Ok((dir, source)) => {
                    eprintln!(
                        "application-optimizer: using {} ({source:?})",
                        dir.display()
                    );
                    dir
                }
                Err(NotFound::BadEnv(dir)) => {
                    return Err(error(
                        &format!(
                            "{} is not an Application Optimizer folder",
                            checkout::HOME_ENV
                        ),
                        &format!(
                            "It points to {}, which has no app.py, core/ and static/. Fix or unset the variable.",
                            dir.display()
                        ),
                        "",
                    ));
                }
                Err(NotFound::Ask) => {
                    shared.set_view(LauncherView::NeedFolder {
                        reason: "Choose the folder you cloned Application Optimizer into (the one with app.py)."
                            .into(),
                    });
                    return Ok(None);
                }
            }
        }
    };

    shared.step("Checking whether the server already runs…");
    if let Some(found) = crate::running::find(&checkout, None).into_iter().next() {
        return already_running(&shared, &checkout, found);
    }

    shared.step("Looking for Python…");
    let env = child_env::clean_env(std::env::vars_os());
    let python = python::find(
        &checkout,
        std::env::var_os(python::PYTHON_ENV),
        child_env::lookup(&env, "PATH"),
    )
    .ok_or_else(|| {
        error(
            "Python was not found",
            &format!(
                "Application Optimizer needs Python {}.{} or newer (python3 on PATH). Install it, or set {} to the Python to use.",
                python::MIN_VERSION.0,
                python::MIN_VERSION.1,
                python::PYTHON_ENV
            ),
            "",
        )
    })?;
    let version =
        python::version(&python, &env).map_err(|e| error("Python does not start", &e, ""))?;
    if !python::is_new_enough(version) {
        return Err(error(
            "Python is too old",
            &format!(
                "{} is Python {}.{}; Application Optimizer needs {}.{} or newer.",
                python.display(),
                version.0,
                version.1,
                python::MIN_VERSION.0,
                python::MIN_VERSION.1
            ),
            "",
        ));
    }

    let (server, token) = start_server(&shared, &checkout, &python, env)?;
    let origin = web_guard::server_origin(server.addr.port());
    eprintln!(
        "application-optimizer: server pid {} ready at {origin} (log: {})",
        server.pid(),
        server.log_path.display()
    );
    *lock(&shared.server) = Some(server);
    Ok(Some(Session {
        origin,
        token: Some(token),
        owned: true,
    }))
}

/// Starts `python app.py --host 127.0.0.1 --port <free port>` and waits until it answers.
/// Returns the server and its secret. Each attempt gets a new secret: a port another program took
/// first must not leave it holding the secret of the server started next.
fn start_server(
    shared: &Shared,
    checkout: &Path,
    python: &Path,
    mut env: Vec<(OsString, OsString)>,
) -> Result<(ServerProcess, String), LauncherView> {
    env.push(("PYTHONUNBUFFERED".into(), "1".into()));
    for attempt in 1..=PORT_ATTEMPTS {
        let token =
            secret::new_secret().map_err(|e| error("No random secret", &e.to_string(), ""))?;
        let mut attempt_env = env.clone();
        attempt_env.push((child_env::TOKEN_ENV.into(), token.clone().into()));
        let port =
            server::pick_free_port().map_err(|e| error("No free port", &e.to_string(), ""))?;
        shared.step(&format!("Starting the server on port {port}…"));
        let spec = LaunchSpec {
            program: python.to_path_buf(),
            args: vec![
                "app.py".into(),
                "--host".into(),
                "127.0.0.1".into(),
                "--port".into(),
                port.to_string().into(),
            ],
            cwd: checkout.to_path_buf(),
            env: attempt_env,
            log_path: shared.log_path.clone(),
        };
        let mut server = ServerProcess::spawn(&spec, port)
            .map_err(|e| error("The server could not be started", &e.to_string(), ""))?;
        match server.wait_ready(READY_PATH, Some(&token), READY_TIMEOUT, READY_POLL) {
            Ok(()) => return Ok((server, token)),
            Err(NotReady::Exited(_))
                if attempt < PORT_ATTEMPTS && server::is_port_clash(&server.log_tail(20)) =>
            {
                continue;
            }
            Err(NotReady::Exited(status)) => {
                let log = server.log_tail(40);
                return Err(error(
                    "The server stopped while starting",
                    &explain(&log, status),
                    &log,
                ));
            }
            Err(NotReady::TimedOut(t)) => {
                let log = server.log_tail(40);
                drop(server); // stops it
                return Err(error(
                    "The server did not answer",
                    &format!(
                        "It ran for {} seconds without answering. Its output is below.",
                        t.as_secs()
                    ),
                    &log,
                ));
            }
        }
    }
    Err(error(
        "No free port",
        "Another program kept taking the chosen port.",
        "",
    ))
}

/// A short hint for the usual reasons the server stops right away.
fn explain(log: &str, status: std::process::ExitStatus) -> String {
    let hint = if log.contains("ModuleNotFoundError") || log.contains("ImportError") {
        "A Python module is missing: is this a complete Application Optimizer folder, and the right Python?"
    } else if log.contains("JSONDecodeError") {
        "A file in config/ is not valid JSON."
    } else if log.contains("Permission denied") {
        "The server may not read or write a file in the folder (see the output)."
    } else {
        "See its output below."
    };
    format!("It ended with {status}. {hint}")
}

/// `python3 app.py` already runs on this checkout: offer to use it rather than start another.
fn already_running(
    shared: &Shared,
    checkout: &Path,
    found: RunningServer,
) -> Result<Option<Session>, LauncherView> {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], found.port));
    let mut answer = None;
    for _ in 0..10 {
        // Only if that very process holds the port: another program could be listening there.
        if listener::pid_listens_on(found.pid, found.port) {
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
                checkout: checkout.display().to_string(),
                url: web_guard::server_origin(found.port).to_string(),
                pid: found.pid,
            });
            Ok(None)
        }
        Some(403) => Err(error(
            "Another Application Optimizer window runs this folder",
            &format!(
                "Its server (process {}) only answers that window. Use that window, or quit it and try again.",
                found.pid
            ),
            "",
        )),
        _ => Err(error(
            "A server already runs on this folder but does not answer",
            &format!(
                "Process {} runs {}/app.py, but nothing answers on port {}. Stop it (for example with Ctrl+C in its terminal) and press Try again.",
                found.pid,
                checkout.display(),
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
