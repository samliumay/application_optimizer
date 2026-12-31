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
}
