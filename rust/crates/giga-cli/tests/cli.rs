//! `giga` against a temporary root made from the parity fixture (tests/test_auto_applier.py
//! `TestCliSmoke`, plus the output formats of cli.py). The binary runs with an empty environment, a
//! fake HOME and a PATH without the AI engines or a browser; the fixture has no job sources, so
//! nothing reaches the network.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn copy_fixture(from: &Path, to: &Path, root: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if src.is_dir() {
            copy_fixture(&src, &dst, root);
        } else {
            let text = std::fs::read_to_string(&src).unwrap();
            std::fs::write(&dst, text.replace("{ROOT}", &root.display().to_string())).unwrap();
        }
    }
}

struct Root {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
}

fn root() -> Root {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parity/fixture");
    copy_fixture(&fixture.join("config"), &dir.join("config"), &dir);
    copy_fixture(&fixture.join("data"), &dir.join("data"), &dir);
    std::fs::create_dir_all(dir.join("data/cvs")).unwrap();
    std::fs::write(dir.join("data/cvs/Fixture_CV.pdf"), b"%PDF-1.4\n%%EOF\n").unwrap();
    let db = giga_core::db::JobDb::open(&dir.join("data/applications.db")).unwrap();
    let seed = std::fs::read_to_string(fixture.join("seed.sql")).unwrap().replace("{ROOT}", &dir.display().to_string());
    db.connect().unwrap().execute_batch(&seed).unwrap();
    std::fs::create_dir_all(dir.join("home")).unwrap();
    Root { _tmp: tmp, dir }
}

fn giga(root: &Root, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_giga"))
        .env_clear()
        .env("HOME", root.dir.join("home"))
        .env("PATH", "/nonexistent")
        // No /usr/bin/claude or /usr/bin/agy fallback either (this machine may have them).
        .env(giga_engine::toolbox::NO_FALLBACKS_ENV, "1")
        .arg("--root")
        .arg(&root.dir)
        .args(args)
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// TestCliSmoke.test_cli_runs_exit_zero, and the runs table of `_print_runs_table`.
#[test]
fn runs() {
    let r = root();
    let o = giga(&r, &["runs"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let text = stdout(&o);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "  ID  STATUS           PORTAL      MODE             COMPANY             TITLE                             INFO"
    );
    assert_eq!(lines[1], "-".repeat(lines[0].len()));
    assert_eq!(lines.len(), 5);
    assert!(text.contains("   1  paused_question  linkedin    draft_and_pause  Fixture Security    Security Engineer                 Q: Expected salary (TRY)?\n"));
    assert!(text.contains("ERR: The browser worker exited (code 1)."));

    let o = giga(&r, &["runs", "--status", "paused"]);
    assert_eq!((o.status.code(), stdout(&o).lines().count()), (Some(0), 3));
    let o = giga(&r, &["runs", "--status", "Bogus"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&o.stderr)
            .starts_with("ERROR: Invalid status 'bogus'. Use 'all', 'paused', or one of: queued, running,")
    );
    let o = giga(&r, &["runs", "--status", "cancelled"]);
    assert_eq!(stdout(&o), "No automation runs found.\n");
}

/// TestCliSmoke.test_cli_top_exit_zero and the `top` line format.
#[test]
fn top() {
    let r = root();
    let o = giga(&r, &["top", "--limit", "2"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let text = stdout(&o);
    assert_eq!(text.lines().count(), 2);
    assert!(text.starts_with("#   6 [ 90] (ai       ) Interview Inc    | AI Security Engineer"), "{text}");
    let o = giga(&r, &["top", "--region", "TR"]);
    assert!(stdout(&o).contains("| İstanbul, Türkiye      | Fixture_CV.pdf\n"), "{}", stdout(&o));
}

/// `export` writes data/applications_export.csv.
#[test]
fn export() {
    let r = root();
    let o = giga(&r, &["export"]);
    let path = r.dir.join("data/applications_export.csv");
    assert_eq!(stdout(&o), format!("Exported to {}\n", path.display()));
    let csv = std::fs::read_to_string(path).unwrap();
    assert!(csv.starts_with("ID,Status,Score,Track,Tier,Company,Title,Location,CV,URL,AppliedAt,Notes\r\n"));
}

/// `harvest` with no sources: nothing found, the counts as Python's dict repr.
#[test]
fn harvest_without_sources() {
    let r = root();
    let o = giga(&r, &["harvest"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let text = stdout(&o);
    assert!(
        text.starts_with("Harvested 0 matching jobs | inserted=0 updated=0\nStats: {'total': 7, 'high_match': "),
        "{text}"
    );
}

/// TestCliSmoke.test_cli_preflight_exit_zero needs the engine (WP3) and the manager (WP4).
#[test]
#[ignore = "probes the CDP port 127.0.0.1:9333: run inside `unshare -rn` with GIGA_PARITY_SANDBOXED=1"]
fn preflight_runs() {
    if std::env::var_os("GIGA_PARITY_SANDBOXED").is_none() {
        eprintln!("skipped outside a private network namespace");
        return;
    }
    let r = root();
    let o = giga(&r, &["preflight"]);
    let text = stdout(&o);
    assert!(text.starts_with("=== Application Optimizer · Auto-Applier Preflight ===\n"), "{o:?}");
    // TestPreflightShowsTheRealDailyLimit: the profile's max_per_day (7) is the cap shown.
    assert!(text.contains(" / 7 applied today"), "{text}");
    assert!(text.contains("\nOverall Status: "));
}

/// `engine` shows the engine (needs WP3).
#[test]
fn engine_shows_and_chooses() {
    let r = root();
    let o = giga(&r, &["engine"]);
    assert!(stdout(&o).starts_with("AI engine : Claude Code ("), "{o:?}");
    let o = giga(&r, &["engine", "antigravity", "--model", "BAD MODEL"]);
    assert_eq!(o.status.code(), Some(1));
}

/// The hooks.json command (`GuardCommand::command_line`) run through `sh`, as agy runs it, with the
/// real `giga` binary in a folder whose path needs quoting: the playwright tools pass, nothing else.
#[test]
fn agy_guard_answers_through_sh_from_a_quoted_path() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("app's folder (x86) $HOME");
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("giga");
    std::fs::copy(env!("CARGO_BIN_EXE_giga"), &program).unwrap();
    let guard = giga_engine::agy::GuardCommand { program, args: vec!["agy-guard".into()] };
    let ask = |browser: bool, payload: &str| -> serde_json::Value {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(guard.command_line(browser))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), payload.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let navigate = r#"{"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": "playwright", "ToolName": "browser_navigate"}}}"#;
    let shell = r#"{"toolCall": {"name": "run_command", "args": {"CommandLine": "id"}}}"#;
    assert_eq!(ask(true, navigate)["decision"], "allow");
    assert_eq!(ask(true, shell)["decision"], "deny");
    assert_eq!(ask(false, navigate)["decision"], "deny");
    assert_eq!(ask(true, "not json")["decision"], "deny");
}

/// `giga serve` started with APPLICATION_OPTIMIZER_TOKEN (as a launcher starts `python3 app.py`)
/// answers only requests that carry the secret. Only /api/stats is asked: nothing starts.
#[test]
fn serve_checks_the_secret_from_the_environment() {
    use std::io::{BufRead, BufReader, Read, Write};
    let r = root();
    let token = "f".repeat(64);
    let mut server = Command::new(env!("CARGO_BIN_EXE_giga"))
        .env_clear()
        .env("HOME", r.dir.join("home"))
        .env("PATH", "/nonexistent")
        // No /usr/bin/claude or /usr/bin/agy fallback either (this machine may have them).
        .env(giga_engine::toolbox::NO_FALLBACKS_ENV, "1")
        .env("APPLICATION_OPTIMIZER_TOKEN", format!(" {token}\n"))
        .arg("--root")
        .arg(&r.dir)
        .args(["serve", "--port", "0"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut first = String::new();
    // Kept open until the end: the server prints more lines, and a closed pipe would end it.
    let mut lines = BufReader::new(server.stdout.take().unwrap());
    lines.read_line(&mut first).unwrap();
    let port: u16 = first.trim().rsplit(':').next().unwrap().parse().expect(&first);
    let status = |extra: &str| -> String {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET /api/stats HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}Connection: close\r\n\r\n").unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).unwrap();
        answer.lines().next().unwrap_or("").to_string()
    };
    let without = status("");
    let wrong = status(&format!("X-Desktop-Token: {}\r\n", "e".repeat(64)));
    let with = status(&format!("X-Desktop-Token: {token}\r\n"));
    let cookie = status(&format!("Cookie: ao_desktop={token}\r\n"));
    let _ = server.kill();
    let _ = server.wait();
    drop(lines);
    assert!(without.contains(" 403 "), "{without}");
    assert!(wrong.contains(" 403 "), "{wrong}");
    assert!(with.contains(" 200 "), "{with}");
    assert!(cookie.contains(" 200 "), "{cookie}");
}

/// A secret too short to be safe stops `giga serve` instead of serving without one.
#[test]
fn serve_refuses_a_short_secret() {
    let r = root();
    let mut server = Command::new(env!("CARGO_BIN_EXE_giga"))
        .env_clear()
        .env("HOME", r.dir.join("home"))
        .env("PATH", "/nonexistent")
        // No /usr/bin/claude or /usr/bin/agy fallback either (this machine may have them).
        .env(giga_engine::toolbox::NO_FALLBACKS_ENV, "1")
        .env("APPLICATION_OPTIMIZER_TOKEN", "short")
        .arg("--root")
        .arg(&r.dir)
        .args(["serve", "--port", "0"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = server.try_wait().unwrap() {
            break Some(status);
        }
        if start.elapsed() > std::time::Duration::from_secs(10) {
            let _ = server.kill();
            let _ = server.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let mut stderr = String::new();
    std::io::Read::read_to_string(&mut server.stderr.take().unwrap(), &mut stderr).unwrap();
    assert!(status.is_some_and(|s| !s.success()), "it served with a short secret: {status:?}");
    assert!(stderr.contains("at least 32 characters"), "{stderr}");
}

/// The `test-guard` feature is on in this crate's tests: starting a real engine panics instead.
#[test]
#[should_panic(expected = "a test tried to start a real program")]
fn no_test_may_start_a_real_engine() {
    giga_engine::process::refuse_real_program(std::path::Path::new("/usr/bin/claude"));
}
