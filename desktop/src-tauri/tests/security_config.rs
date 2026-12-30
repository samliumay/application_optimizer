//! Security regression tests on the configuration files. They fail if someone widens what a page
//! may do: gives the server's page (the main window) a capability or remote IPC, adds a plugin
//! permission to the launcher, loosens the launcher's CSP, turns on the global Tauri object,
//! enables devtools in release, or adds an unpinned dependency.

use std::fs;
use std::path::PathBuf;

use serde_json::Value;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn json(rel: &str) -> Value {
    serde_json::from_str(&read(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// The command names declared in build.rs.
fn declared_commands() -> Vec<String> {
    read("build.rs")
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('"') && l.ends_with("\","))
        .map(|l| l.trim_matches(|c| c == '"' || c == ',').to_string())
        .collect()
}

#[test]
fn only_the_launcher_has_a_capability() {
    let mut files: Vec<String> = fs::read_dir(root().join("capabilities"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    assert_eq!(files, ["launcher.json"]);

    let conf = json("tauri.conf.json");
    assert_eq!(
        conf["app"]["security"]["capabilities"],
        serde_json::json!(["launcher"])
    );

    let cap = json("capabilities/launcher.json");
    assert_eq!(cap["windows"], serde_json::json!(["launcher"]));
    // No remote origins, no webview labels: the main window ("main") is never granted anything.
    assert!(cap.get("remote").is_none(), "a capability for remote URLs");
    assert!(cap.get("webviews").is_none());
    assert!(!read("capabilities/launcher.json").contains("\"main\""));
}

#[test]
fn the_launcher_may_only_call_its_own_commands() {
    let cap = json("capabilities/launcher.json");
    let granted: Vec<String> = cap["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().expect("plain permission names").to_string())
        .collect();
    // No plugin or core permission at all (no dialog, shell, fs, opener, window, webview, event…).
    for p in &granted {
        assert!(!p.contains(':'), "plugin/core permission granted: {p}");
    }
    let commands = declared_commands();
    assert_eq!(commands.len(), 5);
    let mut expected: Vec<String> = commands
        .iter()
        .map(|c| format!("allow-{}", c.replace('_', "-")))
        .collect();
    expected.sort();
    let mut granted_sorted = granted.clone();
    granted_sorted.sort();
    assert_eq!(granted_sorted, expected);
    // The commands take no paths or URLs from the page.
    for c in &commands {
        assert!(c.starts_with("launcher_"), "{c}");
        for bad in [
            "path", "url", "open", "exec", "shell", "file", "eval", "token", "fetch",
        ] {
            assert!(!c.contains(bad), "{c}");
        }
    }
}

#[test]
fn every_handler_is_declared_and_every_declaration_has_a_handler() {
    let lib = read("src/lib.rs");
    let mut handlers: Vec<String> = lib
        .lines()
        .map(str::trim)
        .filter_map(|l| l.strip_prefix("launcher::"))
        .map(|l| l.trim_end_matches(',').to_string())
        .collect();
    handlers.sort();
    let mut commands = declared_commands();
    commands.sort();
    assert_eq!(handlers, commands);
}

#[test]
fn no_global_tauri_object_and_no_remote_ipc() {
    let conf = json("tauri.conf.json");
    assert_eq!(conf["app"]["withGlobalTauri"], false);
    assert_eq!(conf["app"]["security"]["freezePrototype"], true);
    let text = read("tauri.conf.json");
    for bad in ["dangerous", "remote", "assetProtocol", "devUrl", "devCsp"] {
        assert!(!text.contains(bad), "tauri.conf.json mentions {bad}");
    }
    // The only window in the config is the launcher on the app's own page; the main window is
    // made in windows.rs.
    let windows = conf["app"]["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["label"], "launcher");
    assert_eq!(windows[0]["url"], "index.html");
}

#[test]
fn the_launcher_csp_allows_only_the_app_itself_and_ipc() {
    let conf = json("tauri.conf.json");
    let csp = conf["app"]["security"]["csp"].as_object().unwrap();
    let get = |k: &str| csp[k].as_str().unwrap().to_string();
    assert_eq!(get("default-src"), "'self'");
    assert_eq!(get("script-src"), "'self'");
    assert_eq!(get("style-src"), "'self'");
    assert_eq!(get("img-src"), "'self' data:");
    assert_eq!(get("connect-src"), "ipc: http://ipc.localhost");
    assert_eq!(get("object-src"), "'none'");
    assert_eq!(get("base-uri"), "'none'");
    assert_eq!(get("form-action"), "'none'");
    assert_eq!(get("frame-ancestors"), "'none'");
    let all: String = csp
        .values()
        .map(|v| v.as_str().unwrap())
        .collect::<Vec<_>>()
        .join(" ");
    for bad in [
        "unsafe-inline",
        "unsafe-eval",
        "*",
        "https:",
        "127.0.0.1",
        "ws:",
    ] {
        assert!(!all.contains(bad), "CSP contains {bad}");
    }
}

#[test]
fn the_appimage_override_only_renames_the_bundle() {
    let o = json("tauri.appimage.conf.json");
    let keys: Vec<&String> = o
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| *k != "$schema")
        .collect();
    assert_eq!(keys, ["productName"]);
    assert!(!o["productName"].as_str().unwrap().contains(' '));
}

#[test]
fn the_main_window_has_no_devtools_in_release_and_guards_navigation() {
    let w = read("src/windows.rs");
    assert!(w.contains(".devtools(cfg!(debug_assertions))"));
    assert!(w.contains(".on_navigation("));
    assert!(w.contains(".on_new_window("));
    assert!(w.contains("NewWindowResponse::Deny"));
    assert!(!w.contains("NewWindowResponse::Allow"));
    // The probe that tries IPC from the page exists only in debug builds.
    assert!(read("src/lib.rs").contains("#[cfg(debug_assertions)]\nmod probe;"));
    let cargo = read("Cargo.toml");
    let tauri_line = cargo.lines().find(|l| l.starts_with("tauri = ")).unwrap();
    assert!(!tauri_line.contains("devtools"), "{tauri_line}");
}

fn dependency_lines(toml: &str) -> Vec<String> {
    let mut in_deps = false;
    let mut out = Vec::new();
    for line in toml.lines() {
        if line.starts_with('[') {
            in_deps = line.contains("dependencies]");
        } else if in_deps && line.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
            out.push(line.to_string());
        }
    }
    out
}

#[test]
fn no_shell_fs_http_or_opener_plugin_and_every_crate_pinned() {
    let cargo = read("Cargo.toml");
    for bad in [
        "tauri-plugin-shell",
        "tauri-plugin-fs",
        "tauri-plugin-http",
        "tauri-plugin-opener",
        "tauri-plugin-updater",
        "tauri-plugin-process",
        "tauri-plugin-store",
        "tauri-plugin-websocket",
        "tauri-plugin-deep-link",
    ] {
        assert!(!cargo.contains(bad), "{bad}");
    }
    let deps = dependency_lines(&cargo);
    assert!(deps.len() >= 7, "{deps:?}");
    for line in deps {
        let version = line.split('"').nth(1).unwrap_or("");
        assert!(
            version.starts_with('=') && version[1..].split('.').count() == 3,
            "not pinned exactly: {line}"
        );
    }
}

#[test]
fn every_npm_package_is_pinned() {
    let pkg: Value =
        serde_json::from_str(&fs::read_to_string(root().join("../package.json")).unwrap()).unwrap();
    for section in ["dependencies", "devDependencies"] {
        if let Some(map) = pkg.get(section).and_then(Value::as_object) {
            for (name, v) in map {
                let v = v.as_str().unwrap();
                assert!(
                    v.split('.').count() == 3 && v.chars().all(|c| c.is_ascii_digit() || c == '.'),
                    "{name}@{v} is not an exact version"
                );
            }
        }
    }
}

#[test]
fn the_launcher_page_puts_text_in_as_text() {
    let dir = root().join("../ui");
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let text = fs::read_to_string(&path).unwrap();
        for bad in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
            "new Function",
        ] {
            assert!(!text.contains(bad), "{} uses {bad}", path.display());
        }
        if path.extension().is_some_and(|e| e == "html") {
            // No inline scripts or styles (the CSP would block them anyway).
            assert!(
                !text.contains("<script>") && !text.contains("style="),
                "{}",
                path.display()
            );
        }
    }
}

#[test]
fn the_giga_crates_are_this_repositorys_and_pinned() {
    let cargo = read("Cargo.toml");
    let giga: Vec<&str> = cargo.lines().filter(|l| l.starts_with("giga-")).collect();
    assert_eq!(giga.len(), 3, "{giga:?}");
    for line in giga {
        let name = line.split(' ').next().unwrap();
        // A path inside this repository's rust/ workspace, and the exact workspace version.
        assert!(
            line.contains(&format!("path = \"../../rust/crates/{name}\"")),
            "{line}"
        );
        assert!(line.contains("version = \"=0.1.1\""), "{line}");
        assert!(!line.contains("git ="), "{line}");
    }
    // A panic in one request must stay a 500, not end the app (and Auto-Apply) at once.
    assert!(!cargo.contains("panic ="), "a panic setting in Cargo.toml");
}

#[test]
fn the_rust_build_never_shares_the_python_apps_identity() {
    // The Python-based desktop app is io.github.samliumay.applicationoptimizer, installed as
    // Application-Optimizer-*.AppImage; its settings, logs and single-instance lock must stay its own.
    let conf = json("tauri.conf.json");
    assert_eq!(
        conf["identifier"],
        "io.github.samliumay.unemploymentsolvergiga"
    );
    assert_eq!(conf["mainBinaryName"], "unemployment-solver-giga");
    assert_eq!(conf["productName"], "Unemployment Solver Giga");
    let appimage = json("tauri.appimage.conf.json");
    assert_eq!(appimage["productName"], "Unemployment-Solver-Giga");
    let text = read("tauri.conf.json") + &read("tauri.appimage.conf.json");
    assert!(!text.to_lowercase().contains("applicationoptimizer"));
    assert!(!text.contains("Application-Optimizer"));
    // No Python anywhere: the server is built in.
    assert!(
        !text.contains("python"),
        "a python dependency in the bundle"
    );
    for module in ["python.rs", "listener.rs", "child_env.rs", "server.rs"] {
        assert!(
            !root().join("src").join(module).exists(),
            "{module} is back"
        );
    }
}

#[test]
fn the_guard_hook_is_answered_before_anything_else() {
    let main = read("src/main.rs");
    let body = main.split("fn main() {").nth(1).unwrap();
    let guard = body.find("giga_engine::guard::dispatch_from_args").unwrap();
    for later in ["set_var", "run()"] {
        assert!(
            guard < body.find(later).unwrap(),
            "{later} before the guard"
        );
    }
    // The secret only ever goes to the server as a value, never into the environment.
    let startup = read("src/startup.rs");
    assert!(startup.contains("desktop_token: Some(token)"));
    for file in [
        "src/startup.rs",
        "src/state.rs",
        "src/lib.rs",
        "src/windows.rs",
    ] {
        let whole = read(file);
        let text = whole.split("#[cfg(test)]").next().unwrap();
        assert!(!text.contains("TOKEN_ENV"), "{file}");
        assert!(!text.contains(".env(\""), "{file}");
    }
}
