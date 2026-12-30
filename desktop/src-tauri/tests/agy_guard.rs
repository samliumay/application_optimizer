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
