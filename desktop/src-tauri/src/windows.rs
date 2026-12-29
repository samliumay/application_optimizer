//! The two windows and what closing them does.
//!
//! * `launcher`: the app's own small local page (progress, errors, "Choose folder…"). It is made
//!   from `tauri.conf.json` and is only hidden, never destroyed, so errors can always be shown.
//! * `main`: the server's page. It is made here once the server answers, with the navigation
//!   rules of `web_guard` and no IPC (no capability names it).
//!
//! Closing the main window quits the app (and stops the server it started), unless Auto-Apply is
//! working: then the person chooses between keeping it running in the tray and stopping it.

use std::sync::atomic::Ordering;

use tauri::webview::{DownloadEvent, NewWindowResponse};
use tauri::{AppHandle, Manager, Runtime, WebviewUrl, WebviewWindowBuilder, Window, WindowEvent};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

use crate::state::{LauncherView, Session, Shared, lock};
use crate::tray;
use crate::web_guard::{self, LinkAction};

pub const LAUNCHER: &str = "launcher";
pub const MAIN: &str = "main";
const TITLE: &str = "Application Optimizer";

/// Brings the main window forward, or the launcher if the main window is not there yet.
pub fn show_any<R: Runtime>(app: &AppHandle<R>) {
    let window = app
        .get_webview_window(MAIN)
        .or_else(|| app.get_webview_window(LAUNCHER));
    if let Some(w) = window {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Shows `view` in the launcher and brings it forward (the main window goes away).
pub fn show_launcher<R: Runtime>(app: &AppHandle<R>, view: LauncherView) {
    app.state::<Shared>().set_view(view);
    if let Some(main) = app.get_webview_window(MAIN) {
        let _ = main.destroy();
    }
    if let Some(w) = app.get_webview_window(LAUNCHER) {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Opens the main window on the server's page and hides the launcher.
pub fn open_main<R: Runtime>(app: &AppHandle<R>, session: Session) -> tauri::Result<()> {
    let shared = app.state::<Shared>();
    *lock(&shared.session) = Some(session.clone());

    // With a secret, the first page sets the session cookie and sends the window on to "/".
    let start = match &session.token {
        Some(t) => {
            let mut url = session.origin.clone();
            url.set_path("/desktop/session");
            url.set_query(Some(&format!("token={t}")));
            url
        }
        None => session.origin.clone(),
    };

    let nav_origin = session.origin.clone();
    let new_window_origin = session.origin.clone();
    let new_window_token = session.token.clone();
    let opened_dir = shared.opened_files_dir.clone();
    let download_origin = session.origin.clone();
    let downloads_dir = shared.downloads_dir.clone();
    let dialog_app = app.clone();

    #[allow(unused_mut)]
    let mut builder = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::External(start))
        .title(TITLE)
        .inner_size(1280.0, 860.0)
        .min_inner_size(900.0, 600.0)
        .center()
        // No web inspector in release builds.
        .devtools(cfg!(debug_assertions))
        .on_navigation(move |url| match web_guard::classify(url, &nav_origin) {
            LinkAction::Stay => true,
            LinkAction::OpenInBrowser => {
                web_guard::open_with_system(url.as_str());
                false
            }
            LinkAction::Block => {
                eprintln!(
                    "application-optimizer: blocked a navigation ({})",
                    url.scheme()
                );
                false
            }
        })
        .on_new_window(move |url, _features| {
            web_guard::open_new_window_request(
                &url,
                &new_window_origin,
                new_window_token.clone(),
                opened_dir.clone(),
            );
            NewWindowResponse::Deny // never a second webview
        })
        .on_download(move |_webview, event| match event {
            DownloadEvent::Requested { url, destination } => {
                if web_guard::classify(&url, &download_origin) != LinkAction::Stay {
                    return false;
                }
                let suggested = destination
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned());
                *destination =
                    web_guard::download_target(downloads_dir.clone(), suggested.as_deref(), &url);
                true
            }
            DownloadEvent::Finished { path, success, .. } => {
                if let (true, Some(path)) = (success, path) {
                    saved_dialog(&dialog_app, path);
                }
                true
            }
            _ => false,
        });

    // Debug builds only: AO_DESKTOP_IPC_PROBE=1 checks from inside the page that Tauri refuses it.
    #[cfg(debug_assertions)]
    if std::env::var("AO_DESKTOP_IPC_PROBE").is_ok_and(|v| v == "1") {
        builder = crate::probe::attach(builder);
    }

    builder.build()?;
    if let Some(launcher) = app.get_webview_window(LAUNCHER) {
        let _ = launcher.hide();
    }
    Ok(())
}

/// "Saved to …" with a button that opens the file.
fn saved_dialog<R: Runtime>(app: &AppHandle<R>, path: std::path::PathBuf) {
    let shown = path.display().to_string();
    app.dialog()
        .message(format!("Saved to {shown}"))
        .title(TITLE)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Open".into(),
            "Close".into(),
        ))
        .show(move |open| {
            if open {
                web_guard::open_with_system(&path.to_string_lossy());
            }
        });
}

/// Window events from both windows (registered in `lib.rs`).
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    let app = window.app_handle().clone();
    match window.label() {
        // The launcher is closed while there is no main window: that means quit.
        LAUNCHER => {
            api.prevent_close();
            if app.get_webview_window(MAIN).is_some() {
                let _ = window.hide();
            } else {
                app.exit(0);
            }
        }
        MAIN => {
            api.prevent_close();
            // Asking the server takes a moment: not on the UI thread.
            std::thread::spawn(move || close_main(&app));
        }
        _ => {}
    }
}

/// Quits, or (Auto-Apply working) asks whether to keep it running in the tray.
fn close_main<R: Runtime>(app: &AppHandle<R>) {
    let shared = app.state::<Shared>();
    let owned = shared.session().is_some_and(|s| s.owned);
    let status = tray::fetch_status(&shared).or_else(|| lock(&shared.auto_apply).clone());
    if !owned || !status.as_ref().is_some_and(tray::AutoApply::active) {
        app.exit(0);
        return;
    }

    let keep = "Keep running in the tray";
    let stop = "Stop Auto-Apply and quit";
    let tray_ok = shared.tray_ok.load(Ordering::SeqCst);
    let (text, buttons) = if tray_ok {
        (
            "Auto-Apply is on. It keeps applying to jobs in your name while the window is closed.\n\n\
             Keep it running in the tray (the tray icon shows its status), or stop it and quit?",
            MessageDialogButtons::YesNoCancelCustom(keep.into(), stop.into(), "Cancel".into()),
        )
    } else {
        (
            "Auto-Apply is on. Quitting stops it (there is no tray icon to keep it running in).",
            MessageDialogButtons::OkCancelCustom(stop.into(), "Cancel".into()),
        )
    };
    let app2 = app.clone();
    let mut dialog = app
        .dialog()
        .message(text)
        .title(TITLE)
        .kind(MessageDialogKind::Warning)
        .buttons(buttons);
    if let Some(main) = app.get_webview_window(MAIN) {
        dialog = dialog.parent(&main);
    }
    dialog.show_with_result(move |choice| match choice {
        MessageDialogResult::Custom(c) if c == keep => {
            if let Some(main) = app2.get_webview_window(MAIN) {
                let _ = main.hide();
            }
        }
        MessageDialogResult::Custom(c) if c == stop => app2.exit(0),
        _ => {}
    });
}

/// If the server this app started has stopped on its own, shows the launcher with its log.
/// Returns true if so.
pub fn server_died<R: Runtime>(app: &AppHandle<R>) -> bool {
    let shared = app.state::<Shared>();
    let died = {
        let mut guard = lock(&shared.server);
        let ended = guard
            .as_mut()
            .and_then(|s| s.exit_status().map(|st| (st, s.log_tail(40))));
        ended.and_then(|(status, log)| guard.take().map(|server| (server, status, log)))
    };
    let Some((mut server, status, log)) = died else {
        return false;
    };
    // Whatever it started may still be running in its process group.
    server.stop(std::time::Duration::from_secs(3));
    *lock(&shared.session) = None;
    *lock(&shared.auto_apply) = None;
    tray::show(app, None, false);
    let view = LauncherView::Error {
        title: "The server stopped".into(),
        detail: format!(
            "The Application Optimizer server ended by itself ({status}). Its last output is below."
        ),
        log,
        can_choose_folder: false,
    };
    let app = app.clone();
    let _ = app
        .clone()
        .run_on_main_thread(move || show_launcher(&app, view));
    true
}
