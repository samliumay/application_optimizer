//! Application Optimizer Desktop: a window around the app's local Python server.
//!
//! The Tauri layer is thin on purpose; each module does one thing:
//! * `checkout`, `settings`: which repository folder to run (and remembering a chosen one);
//! * `python`, `child_env`: which Python, and a clean environment for it (outside the AppImage);
//! * `server`, `secret`, `http`: start the server on a free port with a per-launch secret, wait
//!   until it answers, stop its whole process group;
//! * `running`: notice a `python3 app.py` someone already started on the same folder;
//! * `listener`: check that the process listening on a port is the expected one, before the secret
//!   is sent there;
//! * `web_guard`: keep the main window on the server's origin, send other links to the browser;
//! * `windows`, `tray`, `launcher`, `startup`: the windows, the tray, the launcher page's buttons
//!   and the start-up sequence.
//!
//! The server's page gets no Tauri IPC at all; see `desktop/README.md` ("Security").

mod checkout;
mod child_env;
mod http;
mod launcher;
mod listener;
#[cfg(debug_assertions)]
mod probe;
mod python;
mod running;
mod secret;
mod server;
mod settings;
mod startup;
mod state;
mod tray;
mod web_guard;
mod windows;

use std::sync::atomic::Ordering;

use tauri::{Manager, RunEvent};

use state::Shared;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        // Must be the FIRST plugin: a second launch exits early and brings this window forward,
        // so two copies never start two servers on the same data.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            windows::show_any(app);
        }))
        // Message boxes and the folder picker, from Rust only (no page has a dialog permission).
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let paths = app.path();
            let settings_path = settings::path_in(&paths.app_config_dir()?);
            let log_path = paths.app_log_dir()?.join("server.log");
            let opened = web_guard::opened_files_dir(paths.app_cache_dir().ok());
            let downloads = paths.download_dir().ok();
            app.manage(Shared::new(settings_path, log_path, opened, downloads));

            match tray::build(app) {
                Ok(()) => app.state::<Shared>().tray_ok.store(true, Ordering::SeqCst),
                Err(e) => {
                    eprintln!("application-optimizer: no tray icon ({e}); closing the window quits")
                }
            }
            quit_on_signals(app.handle().clone());
            tray::watch(app.handle().clone());
            startup::begin(app.handle().clone(), None);
            Ok(())
        })
        .on_window_event(windows::on_window_event)
        .invoke_handler(tauri::generate_handler![
            launcher::launcher_state,
            launcher::launcher_retry,
            launcher::launcher_choose_folder,
            launcher::launcher_use_running,
            launcher::launcher_quit,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Application Optimizer");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            // However the app ends (Quit, last window, a signal), the server it started stops.
            let shared = app.state::<Shared>();
            shared.quitting.store(true, Ordering::SeqCst);
            shared.stop_server();
        }
    });
}

/// SIGTERM, SIGINT and SIGHUP (logout, `kill`, Ctrl+C in a terminal) quit the app the normal way.
#[cfg(unix)]
fn quit_on_signals<R: tauri::Runtime>(app: tauri::AppHandle<R>) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    match signal_hook::iterator::Signals::new([SIGTERM, SIGINT, SIGHUP]) {
        Ok(mut signals) => {
            std::thread::spawn(move || {
                if let Some(sig) = signals.forever().next() {
                    eprintln!("application-optimizer: signal {sig}, quitting");
                    app.exit(0);
                }
            });
        }
        Err(e) => eprintln!("application-optimizer: cannot watch signals: {e}"),
    }
}

#[cfg(not(unix))]
fn quit_on_signals<R: tauri::Runtime>(_app: tauri::AppHandle<R>) {}
