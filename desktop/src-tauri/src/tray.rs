//! The tray icon: Open, the Auto-Apply status, Quit.
//!
//! Auto-Apply keeps applying to jobs while the window is closed, so the tray always says whether
//! it is on, and "Quit" says that it stops Auto-Apply. The menu is rebuilt only when that changes.
//!
//! The status of the built-in server is read in-process (`AppState::auto.get_status()`, the same
//! data `/api/auto/status` sends), without HTTP. Only a server someone else started ("Use the running
//! server") is asked over HTTP.

use std::panic::{AssertUnwindSafe, catch_unwind};

use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use serde_json::Value;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime};

use crate::state::{Shared, lock};
use crate::{http, windows};

pub const TRAY_ID: &str = "unemployment-solver-giga-tray";
/// How often the status is read (the page itself reads it every few seconds too).
const POLL: Duration = Duration::from_secs(5);

/// Auto-Apply, as far as the tray cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoApply {
    /// The Auto-Apply switch (autopilot) is on.
    pub autopilot_on: bool,
    /// An application or a job search is running right now.
    pub busy: bool,
}

impl AutoApply {
    /// Whether closing the window would leave something working in the background.
    pub fn active(&self) -> bool {
        self.autopilot_on || self.busy
    }

    pub fn label(&self) -> &'static str {
        match (self.autopilot_on, self.busy) {
            (true, true) => "Auto-Apply: on, applying now",
            (true, false) => "Auto-Apply: on, waiting for the next round",
            (false, true) => "Auto-Apply: off (one task still running)",
            (false, false) => "Auto-Apply: off",
        }
    }
}

/// Reads `get_status()` / `/api/auto/status`: `autopilot.enabled` and `running`.
pub fn parse_status(json: &Value) -> Option<AutoApply> {
    let autopilot_on = json.get("autopilot")?.get("enabled")?.as_bool()?;
    let busy = json
        .get("running")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(AutoApply { autopilot_on, busy })
}

/// Reads the status now. `None` if there is no server or it does not answer.
pub fn fetch_status(shared: &Shared) -> Option<AutoApply> {
    let session = shared.session()?;
    if session.owned {
        let state = shared.server_state()?;
        // The manager's status must never take the tray thread (or the close dialog) down.
        let status = catch_unwind(AssertUnwindSafe(|| state.auto.get_status())).ok()?;
        return parse_status(&Value::Object(status));
    }
    let port = session.origin.port()?;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let answer = http::get(
        addr,
        "/api/auto/status",
        session.token.as_deref(),
        Duration::from_secs(3),
    )
    .ok()?;
    if answer.status != 200 {
        return None;
    }
    parse_status(&serde_json::from_slice(&answer.body).ok()?)
}

fn menu<R: Runtime>(
    app: &AppHandle<R>,
    status: Option<&AutoApply>,
    owned: bool,
) -> tauri::Result<Menu<R>> {
    let label = status.map_or("Auto-Apply: unknown", AutoApply::label);
    let quit = if owned && status.is_some_and(AutoApply::active) {
        "Quit (stops Auto-Apply)"
    } else {
        "Quit"
    };
    Menu::with_items(
        app,
        &[
            &MenuItem::with_id(
                app,
                "open",
                "Open Unemployment Solver Giga",
                true,
                None::<&str>,
            )?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "status", label, false, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "quit", quit, true, None::<&str>)?,
        ],
    )
}

/// Makes the tray icon. Fails without a tray host (e.g. no AppIndicator library or panel).
pub fn build(app: &tauri::App) -> tauri::Result<()> {
    let handle = app.handle();
    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(windows::TITLE)
        .menu(&menu(handle, None, false)?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => windows::show_any(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                windows::show_any(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// Shows `status` in the tray menu and tooltip.
pub fn show<R: Runtime>(app: &AppHandle<R>, status: Option<&AutoApply>, owned: bool) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    if let Ok(m) = menu(app, status, owned) {
        let _ = tray.set_menu(Some(m));
    }
    let tip = match status {
        Some(s) => format!("{} · {}", windows::TITLE, s.label()),
        None => windows::TITLE.into(),
    };
    let _ = tray.set_tooltip(Some(tip));
}

/// Runs until quit: reads the status every few seconds and notices if the server stopped.
pub fn watch<R: Runtime>(app: AppHandle<R>) {
    thread::spawn(move || {
        let mut shown: Option<Option<AutoApply>> = None;
        loop {
            let shared = app.state::<Shared>();
            if shared.is_quitting() {
                break;
            }
            if windows::server_died(&app) {
                shown = None;
            } else if let Some(session) = shared.session() {
                let status = fetch_status(&shared);
                *lock(&shared.auto_apply) = status.clone();
                if shown.as_ref() != Some(&status) {
                    tracing::info!(
                        "{}",
                        status
                            .as_ref()
                            .map_or("Auto-Apply: unknown", AutoApply::label)
                    );
                    if shared.tray_ok.load(Ordering::SeqCst) {
                        show(&app, status.as_ref(), session.owned);
                    }
                    shown = Some(status);
                }
            }
            thread::sleep(POLL);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_servers_status() {
        let on = parse_status(
            &json!({"running": false, "autopilot": {"enabled": true, "phase": "waiting"}}),
        );
        assert_eq!(
            on,
            Some(AutoApply {
                autopilot_on: true,
                busy: false
            })
        );
        assert!(on.unwrap().active());

        let off =
            parse_status(&json!({"running": false, "autopilot": {"enabled": false}})).unwrap();
        assert!(!off.active());
        assert_eq!(off.label(), "Auto-Apply: off");

        // A single application started by hand also keeps working after the window closes.
        let busy =
            parse_status(&json!({"running": true, "autopilot": {"enabled": false}})).unwrap();
        assert!(busy.active());

        assert_eq!(parse_status(&json!({"error": "Forbidden"})), None);
    }
}
