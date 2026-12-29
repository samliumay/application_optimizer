//! What the app knows while it runs, shared by the windows, the tray and the start-up thread.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use tauri::Url;

use crate::running::RunningServer;
use crate::server::ServerProcess;
use crate::tray::AutoApply;

/// What the launcher window shows. Sent to its page as JSON (`launcher_state`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum LauncherView {
    /// Working on it; `step` says what.
    Starting { step: String },
    /// No checkout found yet: the person picks the folder.
    NeedFolder { reason: String },
    /// `python3 app.py` already runs on this checkout: use it, or quit.
    Running {
        checkout: String,
        url: String,
        pid: u32,
    },
    /// Something is missing or broke. `log` is the end of the server's output, if any.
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
    pub server: Mutex<Option<ServerProcess>>,
    pub session: Mutex<Option<Session>>,
    /// A server found running, waiting for "Use it".
    pub found_running: Mutex<Option<RunningServer>>,
    /// Latest Auto-Apply status read from the server (for the tray and closing the window).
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

    /// Stops the server this app started (if any). Blocks up to `server::STOP_GRACE`.
    pub fn stop_server(&self) {
        let server = lock(&self.server).take();
        if let Some(mut server) = server {
            eprintln!(
                "application-optimizer: stopping the server (pid {})",
                server.pid()
            );
            server.stop(crate::server::STOP_GRACE);
        }
    }
}

/// Locks a mutex, recovering the data if another thread panicked while holding it.
pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}
