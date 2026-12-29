//! Finding a server that already runs on the same checkout (someone ran `python3 app.py` by hand).
//!
//! Two servers on one checkout would share `data/` (the job database, the browser profile, the
//! automation lock), so the app does not start a second one. It looks through `/proc` for a
//! process of this user whose command line runs this checkout's `app.py`, and reads its `--port`.
//! A command line proves nothing by itself (any program can write any), so the start-up also checks
//! that the process really listens on that port before it offers to use it (`listener`).

use std::fs;
use std::path::{Path, PathBuf};

/// `app.py`'s own default (`--port 8787`).
pub const DEFAULT_PORT: u16 = 8787;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningServer {
    pub pid: u32,
    /// Where to reach it: always loopback (a server bound to 0.0.0.0 also answers there).
    pub port: u16,
}

/// Servers running `checkout/app.py`, except `skip_pid` (our own child).
#[cfg(target_os = "linux")]
pub fn find(checkout: &Path, skip_pid: Option<u32>) -> Vec<RunningServer> {
    let target = checkout.join("app.py");
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        // Only this user's own processes: another account can name any file in its command line.
        if Some(pid) == skip_pid || pid == std::process::id() || !crate::listener::owned_by_me(pid)
        {
            continue;
        }
        let Ok(raw) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let argv: Vec<String> = raw
            .split(|b| *b == 0)
            .filter(|a| !a.is_empty())
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect();
        let cwd = fs::read_link(entry.path().join("cwd")).ok();
        if let Some(port) = server_port(&argv, cwd.as_deref(), &target) {
            found.push(RunningServer { pid, port });
        }
    }
    found
}

#[cfg(not(target_os = "linux"))]
pub fn find(_checkout: &Path, _skip_pid: Option<u32>) -> Vec<RunningServer> {
    Vec::new()
}

/// The port, if `argv` is a Python running `target` (resolved against the process's `cwd`).
pub fn server_port(argv: &[String], cwd: Option<&Path>, target: &Path) -> Option<u16> {
    let program = Path::new(argv.first()?)
        .file_name()?
        .to_string_lossy()
        .into_owned();
    if !program.starts_with("python") {
        return None;
    }
    // The script is the first argument that is not an interpreter option.
    let script = argv.iter().skip(1).find(|a| !a.starts_with('-'))?;
    let script = PathBuf::from(script);
    let script = if script.is_absolute() {
        script
    } else {
        cwd?.join(script)
    };
    let same = script.canonicalize().ok()? == target.canonicalize().ok()?;
    same.then(|| port_argument(argv).unwrap_or(DEFAULT_PORT))
}

/// `--port 9000` or `--port=9000`.
fn port_argument(argv: &[String]) -> Option<u16> {
    argv.iter().enumerate().find_map(|(i, a)| {
        if a == "--port" {
            argv.get(i + 1)?.parse().ok()
        } else {
            a.strip_prefix("--port=")?.parse().ok()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout::tests::fake_checkout;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn recognises_app_py_of_this_checkout() {
        let repo = fake_checkout("running");
        let target = repo.join("app.py");
        assert_eq!(
            server_port(&args(&["python3", "app.py"]), Some(&repo), &target),
            Some(DEFAULT_PORT)
        );
        assert_eq!(
            server_port(
                &args(&[
                    "/usr/bin/python3.14",
                    "-u",
                    target.to_str().unwrap(),
                    "--port",
                    "9001"
                ]),
                None,
                &target
            ),
            Some(9001)
        );
        assert_eq!(
            server_port(
                &args(&["python3", "app.py", "--port=9002"]),
                Some(&repo),
                &target
            ),
            Some(9002)
        );
    }

    #[test]
    fn ignores_other_programs_and_other_checkouts() {
        let repo = fake_checkout("running-other");
        let target = repo.join("app.py");
        // Another clone's app.py.
        let other = fake_checkout("running-elsewhere");
        assert_eq!(
            server_port(&args(&["python3", "app.py"]), Some(&other), &target),
            None
        );
        // Not Python (an editor with app.py open).
        assert_eq!(
            server_port(&args(&["nvim", "app.py"]), Some(&repo), &target),
            None
        );
        // Another script of the same checkout.
        assert_eq!(
            server_port(&args(&["python3", "cli.py"]), Some(&repo), &target),
            None
        );
    }

    #[test]
    fn finds_a_real_process() {
        let repo = fake_checkout("running-real");
        // A python that runs this checkout's app.py (which here just sleeps).
        fs::write(repo.join("app.py"), "import time; time.sleep(30)\n").unwrap();
        let mut child = std::process::Command::new("python3")
            .args(["app.py", "--port", "9123"])
            .current_dir(&repo)
            .spawn()
            .unwrap();
        let mut seen = Vec::new();
        for _ in 0..40 {
            seen = find(&repo, None);
            if !seen.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            seen.contains(&RunningServer {
                pid: child.id(),
                port: 9123
            }),
            "{seen:?}"
        );
        assert!(find(&repo, Some(child.id())).is_empty());
        let _ = child.kill();
        let _ = child.wait();
    }
}
