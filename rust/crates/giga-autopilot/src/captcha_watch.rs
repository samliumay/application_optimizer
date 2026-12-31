//! Telling the user when a worker waits for them to solve a CAPTCHA.
//!
//! The apply prompt tells the worker to save `waiting_captcha.png` as soon as it starts waiting (see
//! `giga_jobs::playbooks::WAITING_CAPTCHA_SHOT`). The worker itself cannot reach the desktop, so the
//! run watches its screenshot folder and sends one desktop notification when the file appears.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use giga_engine::host::Host;

/// How often the folder is looked at.
const POLL: Duration = Duration::from_millis(250);

/// While a worker runs: tells the user once (`notify-send`) when the worker saves
/// `waiting_captcha.png`, the sign that it is waiting for them to solve a CAPTCHA in the browser.
/// Stops when dropped.
pub(crate) struct CaptchaWatch {
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl CaptchaWatch {
    /// Starts watching for `shot`; `job` and `wait_secs` go into the notification.
    pub(crate) fn start(shot: PathBuf, host: Arc<dyn Host>, job: String, wait_secs: u64) -> Self {
        // A screenshot left over from an earlier attempt of this run is not a new CAPTCHA.
        let _ = fs::remove_file(&shot);
        let done = Arc::new(AtomicBool::new(false));
        let stop = done.clone();
        let thread = std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if shot.exists() {
                    host.notify(
                        "Solve the CAPTCHA",
                        &format!("{job}: the application waits up to {wait_secs} s for you in the browser window."),
                    );
                    return;
                }
                std::thread::sleep(POLL);
            }
        });
        Self { done, thread: Some(thread) }
    }
}

impl Drop for CaptchaWatch {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
