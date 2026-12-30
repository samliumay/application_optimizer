//! Unemployment Solver Giga Desktop: a window around the app's server, which runs inside this
//! process (`giga_server::serve`, the Rust port in `rust/`). No Python is needed.
//!
//! The Tauri layer is thin on purpose; each module does one thing:
//! * `checkout`, `settings`: which root folder (`config/`, `data/`) to run (and remembering a chosen one);
//! * `startup`, `secret`: bind `127.0.0.1:0`, make a per-launch secret, start the built-in server on
//!   that socket, open the window;
//! * `running`: notice a server someone already started on the same folder (`python3 app.py`,
//!   `giga serve`), and check that it really holds its port before talking to it;
//! * `http`: a tiny loopback client (opening a CV PDF, a hand-started server's status);
//! * `logs`: `server.log` (the shell's and the server's `tracing` output);
//! * `web_guard`: keep the main window on the server's origin, send other links to the browser;
//! * `windows`, `tray`, `launcher`: the windows, the tray and the launcher page's buttons.
//!
//! `main.rs` answers `agy-guard` (Antigravity's tool hook) before any of this runs.
//! The server's page gets no Tauri IPC at all; see `desktop/README.md` ("Security").

mod checkout;
mod http;
mod launcher;
mod logs;
#[cfg(debug_assertions)]
mod probe;
mod running;
mod secret;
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
            logs::init(&log_path);
            tracing::info!(
                "Unemployment Solver Giga {} starting",
                env!("CARGO_PKG_VERSION")
            );
            let opened = web_guard::opened_files_dir(paths.app_cache_dir().ok());
            let downloads = paths.download_dir().ok();
            app.manage(Shared::new(settings_path, log_path, opened, downloads));

            match tray::build(app) {
                Ok(()) => app.state::<Shared>().tray_ok.store(true, Ordering::SeqCst),
                Err(e) => {
                    tracing::warn!("no tray icon ({e}); closing the window quits")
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
        .expect("error while building Unemployment Solver Giga");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            // However the app ends (Quit, last window, a signal), the server and its work stop.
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
                    tracing::info!("signal {sig}, quitting");
                    app.exit(0);
                }
            });
        }
        Err(e) => tracing::warn!("cannot watch signals: {e}"),
    }
}

#[cfg(not(unix))]
fn quit_on_signals<R: tauri::Runtime>(_app: tauri::AppHandle<R>) {}
