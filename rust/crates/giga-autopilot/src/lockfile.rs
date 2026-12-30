//! `data/automation.lock`: one browser task at a time, also across processes.
//!
//! The lock is `flock(2)` (`File::try_lock` on Linux), the same lock the Python app takes with
//! `fcntl.flock(fh, LOCK_EX | LOCK_NB)`, so the Python app, another Rust window and the CLI all exclude
//! each other. The lock lives as long as the [`AutomationLock`]: dropping it closes the file and frees
//! the lock, also when the holder panics or the process dies.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;

/// A held lock on `data/automation.lock`.
#[derive(Debug)]
pub struct AutomationLock {
    _file: File,
}

impl AutomationLock {
    /// Take the lock without waiting. `Ok(None)` when another holder (this or another process) has it.
    /// The file is created if needed (Python opens it with mode `"a"`).
    pub fn try_acquire(path: &Path) -> io::Result<Option<Self>> {
        let file = OpenOptions::new().append(true).create(true).open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_a_second_holder_and_frees_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("automation.lock");
        let first = AutomationLock::try_acquire(&path).unwrap().expect("free at first");
        assert!(AutomationLock::try_acquire(&path).unwrap().is_none(), "the same process is refused too");
        // Another open file description holding flock(2), as the Python app's fcntl.flock does.
        drop(first);
        let other = OpenOptions::new().append(true).open(&path).unwrap();
        other.lock().unwrap();
        assert!(AutomationLock::try_acquire(&path).unwrap().is_none());
        other.unlock().unwrap();
        assert!(AutomationLock::try_acquire(&path).unwrap().is_some());
    }

    /// The Python app's lock (`fcntl.flock`) and this one exclude each other. Runs only where python3
    /// exists; Python runs isolated (`-I`) and touches only the temporary file.
    #[test]
    fn python_flock_excludes_rust_and_back() {
        let Ok(python) = which_python() else { return };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("automation.lock");
        let held = AutomationLock::try_acquire(&path).unwrap().unwrap();
        let script = "import fcntl,sys\nf=open(sys.argv[1],'a')\ntry:\n fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB);print('free')\nexcept OSError:\n print('busy')";
        let run = || {
            let out = std::process::Command::new(&python).args(["-I", "-c", script]).arg(&path).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        assert_eq!(run(), "busy");
        drop(held);
        assert_eq!(run(), "free");

        let mut child = std::process::Command::new(&python)
            .args(["-I", "-c", "import fcntl,sys,time\nf=open(sys.argv[1],'a')\nfcntl.flock(f,fcntl.LOCK_EX)\nprint('held',flush=True)\nsys.stdin.read()"])
            .arg(&path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        io::BufRead::read_line(&mut io::BufReader::new(child.stdout.take().unwrap()), &mut line).unwrap();
        assert_eq!(line.trim(), "held");
        assert!(AutomationLock::try_acquire(&path).unwrap().is_none(), "the Python app holds it");
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(AutomationLock::try_acquire(&path).unwrap().is_some());
    }

    fn which_python() -> Result<std::path::PathBuf, ()> {
        let path = std::env::var_os("PATH").ok_or(())?;
        std::env::split_paths(&path).map(|d| d.join("python3")).find(|p| p.is_file()).ok_or(())
    }
}
