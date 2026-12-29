//! Finding the Python that runs the server, and checking its version.
//!
//! Order: `APPLICATION_OPTIMIZER_PYTHON` (a path), the checkout's own `.venv/bin/python3`, then
//! `python3` on `PATH`. The server needs Python 3.12 or newer and nothing else from PyPI.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::child_env;

pub const PYTHON_ENV: &str = "APPLICATION_OPTIMIZER_PYTHON";
pub const MIN_VERSION: (u32, u32) = (3, 12);

pub fn find(
    checkout: &Path,
    env_python: Option<OsString>,
    path: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(p) = env_python.filter(|p| !p.is_empty()) {
        let p = PathBuf::from(p);
        // A bare name ("python3.13") is looked up on PATH.
        return if p.components().count() == 1 {
            child_env::which(&p.to_string_lossy(), path)
        } else {
            child_env::is_executable(&p).then_some(p)
        };
    }
    let venv = checkout.join(".venv/bin/python3");
    if child_env::is_executable(&venv) {
        return Some(venv);
    }
    child_env::which("python3", path)
}

/// Runs `python -c` to read its version, with the same environment the server will get.
pub fn version(python: &Path, env: &[(OsString, OsString)]) -> Result<(u32, u32), String> {
    let out = Command::new(python)
        .args(["-c", "import sys; print('%d.%d' % sys.version_info[:2])"])
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{} could not be started: {e}", python.display()))?;
    if !out.status.success() {
        return Err(format!(
            "{} failed: {}",
            python.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    parse_version(&String::from_utf8_lossy(&out.stdout))
        .ok_or_else(|| format!("{} printed no version", python.display()))
}

pub fn parse_version(text: &str) -> Option<(u32, u32)> {
    let (major, minor) = text.trim().split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

pub fn is_new_enough(v: (u32, u32)) -> bool {
    v >= MIN_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("3.12\n"), Some((3, 12)));
        assert_eq!(parse_version("nope"), None);
        assert!(is_new_enough((3, 12)) && is_new_enough((3, 14)) && is_new_enough((4, 0)));
        assert!(!is_new_enough((3, 11)));
    }

    #[test]
    fn finds_python_on_path_and_reads_its_version() {
        let path = std::env::var_os("PATH");
        let checkout = std::env::temp_dir();
        let py = find(&checkout, None, path.as_deref()).expect("python3 on PATH for the tests");
        let env: Vec<_> = std::env::vars_os().collect();
        let v = version(&py, &env).unwrap();
        assert!(v.0 == 3, "{v:?}");
    }

    #[test]
    fn env_override_must_exist() {
        let path = std::env::var_os("PATH");
        let checkout = std::env::temp_dir();
        assert_eq!(
            find(
                &checkout,
                Some("/nonexistent/python3".into()),
                path.as_deref()
            ),
            None
        );
        assert!(find(&checkout, Some("python3".into()), path.as_deref()).is_some());
    }
}
