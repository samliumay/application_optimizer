//! The desktop binary is Antigravity's PreToolUse hook: giga-engine writes `<current exe> agy-guard
//! browser|none` into each session's hooks.json, so inside the desktop app that exe is this binary.
//! These tests run the real binary that way, with no display, no home folder of its own and no
//! network, and check that it answers at once, writes nothing and never starts the window.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_application-optimizer-desktop");

fn mcp(server: &str, tool: &str) -> String {
    json!({"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": server, "ToolName": tool, "Arguments": {}}}})
        .to_string()
}

/// Runs `BIN agy-guard <mode>` with `payload` on stdin, in an empty environment whose HOME and XDG
/// folders are `home` (so anything it wrote would show up there).
fn hook(home: &Path, mode: &str, payload: &str) -> (Output, Duration) {
    let started = Instant::now();
    let mut child = Command::new(BIN)
        .args(["agy-guard", mode])
        .env_clear()
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the desktop binary starts");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (out, started.elapsed())
}

fn decision(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn scratch_home(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ao-guard-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_desktop_binary_allows_only_playwright_in_browser_mode() {
    let home = scratch_home("browser");
    let (out, took) = hook(&home, "browser", &mcp("playwright", "browser_navigate"));
    assert!(out.status.success(), "{out:?}");
    assert_eq!(decision(&out)["decision"], "allow");
    // Answered by main() before Tauri: no GTK, no display needed, nothing on stderr, and fast.
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(took < Duration::from_secs(5), "{took:?}");

    for payload in [
        mcp("playwright", "browser_run_code_unsafe"),
        mcp("filesystem", "read_file"),
        json!({"toolCall": {"name": "run_command", "args": {"CommandLine": "id"}}}).to_string(),
        json!({"toolCall": {"name": "read_url_content", "args": {"Url": "https://example.com"}}})
            .to_string(),
        "not json".to_string(),
        String::new(),
    ] {
        let (out, _) = hook(&home, "browser", &payload);
        assert!(out.status.success());
        assert_eq!(decision(&out)["decision"], "deny", "{payload}");
    }
    // It wrote nothing: no settings, no log, no single-instance socket in the home folder.
    let written: Vec<_> = std::fs::read_dir(&home).unwrap().collect();
    assert!(written.is_empty(), "{written:?}");
}

#[test]
fn the_desktop_binary_denies_every_tool_in_text_mode() {
    let home = scratch_home("none");
    for mode in ["none", "anything-else"] {
        let (out, _) = hook(&home, mode, &mcp("playwright", "browser_navigate"));
        assert!(out.status.success());
        assert_eq!(decision(&out)["decision"], "deny", "{mode}");
    }
    // The exact bytes Python's json.dumps writes.
    let (out, _) = hook(&home, "browser", &mcp("playwright", "browser_click"));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        r#"{"decision": "allow"}"#
    );
}

/// The hook inside a built AppImage, end to end (run by hand after `npm run build:appimage`):
///
/// ```sh
/// APPIMAGE_UNDER_TEST=$PWD/target/release/bundle/appimage/Unemployment-Solver-Giga_0.1.1_amd64.AppImage \
///   unshare -rn cargo test --test agy_guard -- --ignored --nocapture
/// ```
///
/// The app, started from the AppImage, has `APPIMAGE` and `APPDIR` set by the runtime and runs from
/// `$APPDIR/usr/bin/`. The real `write_agy_workspace` writes the hooks.json the session gets, and the
/// command in it is run through `sh` with the cleaned child environment (as agy runs it): no AppImage
/// library path. Inside `unshare -rn` FUSE cannot mount, so the runtime is told to extract instead
/// (`APPIMAGE_EXTRACT_AND_RUN=1`, into a scratch `TMPDIR`); outside, agy's call mounts it.
#[test]
#[ignore = "needs a built AppImage in APPIMAGE_UNDER_TEST"]
fn the_hook_in_a_generated_hooks_json_runs_from_the_appimage() {
    use giga_core::childenv::ChildEnv;
    use giga_engine::agy::{GuardCommand, appimage_of, write_agy_workspace};

    let image = std::path::PathBuf::from(
        std::env::var_os("APPIMAGE_UNDER_TEST").expect("APPIMAGE_UNDER_TEST"),
    );
    let scratch = scratch_home("appimage");
    let appdir = Path::new("/tmp/.mount_UnempXyZ123");
    let exe = appdir.join("usr/bin/unemployment-solver-giga");

    // What GuardCommand::current_exe() picks inside the AppImage.
    let program = appimage_of(&exe, Some(&image), Some(appdir)).expect("the AppImage is the hook");
    let guard = GuardCommand {
        program,
        args: vec!["agy-guard".into()],
    };
    let workspace = scratch.join("run");
    let home = scratch.join("home");
    std::fs::create_dir_all(&home).unwrap();
    write_agy_workspace(&workspace, Some(&json!({"command": "npx"})), &guard, &home).unwrap();
    let hooks: Value = serde_json::from_str(
        &std::fs::read_to_string(workspace.join(".agents/hooks.json")).unwrap(),
    )
    .unwrap();
    println!("hooks.json: {hooks}");
    let command = hooks["application-optimizer-guard"]["PreToolUse"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(command, format!("{} agy-guard browser", image.display()));

    // The environment of an app started from the AppImage, then cleaned for its children.
    let lib = appdir.join("usr/lib");
    let env = ChildEnv::from_vars(
        [
            (
                "PATH",
                format!("{}:/usr/bin:/bin", appdir.join("usr/bin").display()),
            ),
            ("LD_LIBRARY_PATH", lib.display().to_string()),
            ("APPDIR", appdir.display().to_string()),
            ("APPIMAGE", image.display().to_string()),
            ("HOME", home.display().to_string()),
        ]
        .map(|(k, v)| (k.into(), v.into())),
    );
    assert!(env.get("APPDIR").is_none() && env.get("LD_LIBRARY_PATH").is_none());
    let tmp = scratch.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let env = env
        .with("APPIMAGE_EXTRACT_AND_RUN", "1")
        .with("TMPDIR", tmp.as_os_str());

    let run = |payload: &str| {
        let mut cmd = Command::new("/bin/sh");
        env.apply(&mut cmd);
        let mut child = cmd
            .arg("-c")
            .arg(&command)
            .current_dir(&workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        println!(
            "payload {payload:?}\n  exit {:?}, stdout {stdout}\n  stderr {:?}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success());
        stdout
    };
    let allow = run(&mcp("playwright", "browser_navigate"));
    assert_eq!(allow, r#"{"decision": "allow"}"#);
    let deny = run(
        &json!({"toolCall": {"name": "run_command", "args": {"CommandLine": "id"}}}).to_string(),
    );
    assert_eq!(
        serde_json::from_str::<Value>(&deny).unwrap()["decision"],
        "deny"
    );
    let garbage = run("{not json");
    assert_eq!(
        serde_json::from_str::<Value>(&garbage).unwrap()["decision"],
        "deny"
    );
}
