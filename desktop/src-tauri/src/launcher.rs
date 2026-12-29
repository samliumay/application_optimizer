//! The launcher page's commands: the only Tauri commands there are, granted only to the launcher
//! window (`capabilities/launcher.json`). They take no paths or URLs from the page: the folder comes
//! from the system's folder picker, and "Use it" uses the server the app itself found.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::state::{LauncherView, Shared, lock};
use crate::{checkout, settings, startup};

/// What the launcher shows now (its page asks a few times a second).
#[tauri::command]
pub fn launcher_state(shared: State<'_, Shared>) -> LauncherView {
    lock(&shared.view).clone()
}

/// "Try again".
#[tauri::command]
pub fn launcher_retry(app: AppHandle) {
    startup::begin(app, None);
}

/// "Choose folder…": the system folder picker; a valid checkout is remembered and started.
#[tauri::command]
pub fn launcher_choose_folder(app: AppHandle, shared: State<'_, Shared>) {
    if shared.starting.load(Ordering::SeqCst) {
        return;
    }
    let app2 = app.clone();
    app.dialog()
        .file()
        .set_title("Choose the Application Optimizer folder")
        .pick_folder(move |picked| {
            let Some(dir) = picked.and_then(|p| p.into_path().ok()) else {
                return; // cancelled: the launcher stays as it is
            };
            choose(app2, dir);
        });
}

fn choose(app: AppHandle, dir: PathBuf) {
    use tauri::Manager;
    let shared = app.state::<Shared>();
    if !checkout::is_checkout(&dir) {
        shared.set_view(LauncherView::Error {
            title: "That is not an Application Optimizer folder".into(),
            detail: format!(
                "{} has no app.py, core/ and static/. Choose the folder you cloned the repository into.",
                dir.display()
            ),
            log: String::new(),
            can_choose_folder: true,
        });
        return;
    }
    let dir = dir.canonicalize().unwrap_or(dir);
    let mut s = settings::load(&shared.settings_path);
    s.checkout = Some(dir.clone());
    if let Err(e) = settings::save(&shared.settings_path, &s) {
        eprintln!("application-optimizer: could not remember the folder: {e}");
    }
    startup::begin(app.clone(), Some(dir));
}

/// "Use the running server".
#[tauri::command]
pub fn launcher_use_running(app: AppHandle) {
    startup::use_running(&app);
}

/// "Quit".
#[tauri::command]
pub fn launcher_quit(app: AppHandle) {
    app.exit(0);
}
