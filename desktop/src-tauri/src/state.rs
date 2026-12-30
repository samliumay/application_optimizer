//! What the app knows while it runs, shared by the windows, the tray and the start-up thread.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use giga_server::{AppState, ServerHandle};
use serde::Serialize;
use tauri::Url;

use crate::running::RunningServer;
use crate::tray::AutoApply;

/// What the launcher window shows. Sent to its page as JSON (`launcher_state`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum LauncherView {
    /// Working on it; `step` says what.
    Starting { step: String },
    /// No checkout found yet: the person picks the folder.
    NeedFolder { reason: String },
    /// A server someone started (`python3 app.py`, `giga serve`) already runs on this folder: use
    /// it, or quit.
    Running {
        checkout: String,
        url: String,
        pid: u32,
    },
    /// Something is missing or broke. `log` is the end of the app's log, if any.
    Error {
        title: String,
        detail: String,
        log: String,
        can_choose_folder: bool,
    },
}

/// The server the main window shows.
#[derive(Debug, Clone)]
pub struct Session {
    pub origin: Url,
    /// The per-launch secret; `None` for a server someone started by hand.
    pub token: Option<String>,
    /// True if this app started the server (and so stops it on quit).
    pub owned: bool,
}

pub struct Shared {
    pub view: Mutex<LauncherView>,
    /// The server this app runs in-process (`giga_server::serve`), while it runs.
    pub server: Mutex<Option<ServerHandle>>,
    pub session: Mutex<Option<Session>>,
    /// A server found running, waiting for "Use it".
    pub found_running: Mutex<Option<RunningServer>>,
    /// Latest Auto-Apply status (for the tray and closing the window).
    pub auto_apply: Mutex<Option<AutoApply>>,
    pub settings_path: PathBuf,
    pub log_path: PathBuf,
    /// Where files opened from the page (a CV PDF) are put before the viewer opens them.
    pub opened_files_dir: PathBuf,
    pub downloads_dir: Option<PathBuf>,
    /// False if the tray icon could not be made (then closing the window always quits).
    pub tray_ok: AtomicBool,
    /// A start is in progress (the launcher's buttons are ignored meanwhile).
    pub starting: AtomicBool,
    /// Quit was chosen: the background threads stop.
    pub quitting: AtomicBool,
}

impl Shared {
    pub fn new(
        settings_path: PathBuf,
        log_path: PathBuf,
        opened_files_dir: PathBuf,
        downloads_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            view: Mutex::new(LauncherView::Starting {
                step: "Starting…".into(),
            }),
            server: Mutex::new(None),
            session: Mutex::new(None),
            found_running: Mutex::new(None),
            auto_apply: Mutex::new(None),
            settings_path,
            log_path,
            opened_files_dir,
            downloads_dir,
            tray_ok: AtomicBool::new(false),
            starting: AtomicBool::new(false),
            quitting: AtomicBool::new(false),
        }
    }

    pub fn set_view(&self, view: LauncherView) {
        *lock(&self.view) = view;
    }

    pub fn step(&self, text: &str) {
        self.set_view(LauncherView::Starting { step: text.into() });
    }

    pub fn session(&self) -> Option<Session> {
        lock(&self.session).clone()
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    /// The services of the server this app runs, if it runs (the tray reads Auto-Apply from them).
    /// A clone, so the lock is not held while they are used.
    pub fn server_state(&self) -> Option<Arc<AppState>> {
        lock(&self.server).as_ref().map(|h| h.state.clone())
    }

    /// Stops the server this app runs (if any): it stops taking requests, and the Auto-Apply manager
    /// ends a running browser worker (SIGTERM to its process group, SIGKILL after a grace time).
    /// Blocks until that is done.
    pub fn stop_server(&self) {
        let server = lock(&self.server).take();
        if let Some(server) = server {
            tracing::info!("stopping the server on {}", server.addr);
            server.stop();
            tracing::info!("the server stopped");
        }
    }
}

/// Locks a mutex, recovering the data if another thread panicked while holding it.
pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}
