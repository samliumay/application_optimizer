// Generates `allow-<command>` permissions for every app command listed here. Because the commands
// are declared, a page can ONLY call the ones a capability file grants (see capabilities/). The
// launcher page is the only page with a capability; the server's page (the main window) has none.
const COMMANDS: &[&str] = &[
    "launcher_state",
    "launcher_retry",
    "launcher_choose_folder",
    "launcher_use_running",
    "launcher_quit",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("failed to run tauri-build");
}
