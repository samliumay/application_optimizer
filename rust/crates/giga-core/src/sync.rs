//! Python's `threading.Event`, used for Stop and the autopilot's wake-up.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A flag threads can wait on: `set`, `clear`, `is_set`, and `wait(timeout)` that returns early
/// when the flag is set (it returns the flag, like Python).
#[derive(Debug, Default)]
pub struct Event {
    flag: Mutex<bool>,
    cond: Condvar,
}

fn lock(m: &Mutex<bool>) -> MutexGuard<'_, bool> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Event {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self) {
        *lock(&self.flag) = true;
        self.cond.notify_all();
    }

    pub fn clear(&self) {
        *lock(&self.flag) = false;
    }

    pub fn is_set(&self) -> bool {
        *lock(&self.flag)
    }

    /// Waits until the flag is set or `timeout` passes. Returns the flag.
    pub fn wait(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut flag = lock(&self.flag);
        while !*flag {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            flag = match self.cond.wait_timeout(flag, deadline - now) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        *flag
    }

    /// `wait` with a timeout in (fractional) seconds, as the Python code passes them.
    pub fn wait_secs(&self, seconds: f64) -> bool {
        self.wait(Duration::from_secs_f64(seconds.max(0.0)))
    }
}

/// Locks a mutex, recovering the data if another thread panicked while holding it.
pub fn lock_or_recover<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Read-locks an RwLock, recovering the data if a writer panicked.
pub fn lock_or_recover_read<T>(m: &std::sync::RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    m.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Write-locks an RwLock, recovering the data if a writer panicked.
pub fn lock_or_recover_write<T>(m: &std::sync::RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    m.write().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn wait_returns_early_when_set() {
        let ev = Arc::new(Event::new());
        assert!(!ev.wait(Duration::from_millis(10)));
        let ev2 = ev.clone();
        let t = std::thread::spawn(move || ev2.wait(Duration::from_secs(10)));
        std::thread::sleep(Duration::from_millis(20));
        ev.set();
        assert!(t.join().unwrap());
        ev.clear();
        assert!(!ev.is_set());
    }
}
