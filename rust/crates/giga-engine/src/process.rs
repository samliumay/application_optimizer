//! Starting the engines: own process group, prompt on stdin, line-by-line watching, timeouts, Stop
//! (`engine.run_streaming`, `engine.kill_group`, `browser_worker.ProcessSlot`).
//!
//! Every engine process is started with `setsid` semantics (Python's `start_new_session=True`), so
//! Stop and timeouts end the browser and `npx` too: SIGTERM to the group, SIGKILL 5 seconds later.
//! On Linux the child also gets `PR_SET_PDEATHSIG(SIGTERM)`, so a desktop app that crashes does not
//! leave a worker applying on its own. (The thread that starts the child waits for it, which the
//! parent-death signal requires.)

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use giga_core::childenv::ChildEnv;
use giga_core::sync::Event;

/// A program, its arguments and its environment.
#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: ChildEnv,
}

/// Why a run ended early (`why_stopped`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// It ran to the end.
    No,
    /// `on_line` asked to stop it (the tripwire).
    ByWatcher,
    /// It ran past the timeout.
    Timeout,
}

/// `run_streaming`'s answer: `(code, stdout, stderr, why_stopped)`.
#[derive(Debug, Clone)]
pub struct StreamOutcome {
    /// The exit code; minus the signal number if a signal ended it (as Python's `returncode`); -9 if
    /// unknown.
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub stopped: Stopped,
}

/// A started process, as the [`ProcessSlot`] sees it.
#[derive(Debug, Clone)]
pub struct RunningChild {
    pub pid: u32,
    /// Set once the process has been waited for (its pid may then be reused: never signal it again).
    pub exited: Arc<Event>,
}

/// `run_streaming(cmd, stdin_text, cwd, timeout, on_line, on_start)`: run in a new process group,
/// write `stdin_text` and close stdin, read stdout line by line (`on_line` returns true to kill the
/// group at once), kill the group on timeout. Readers are joined with a 5 second limit.
pub fn run_streaming(
    cmd: &CommandSpec,
    stdin_text: &str,
    cwd: &Path,
    timeout: Duration,
    on_line: Option<&mut (dyn FnMut(&str) -> bool + Send)>,
    on_start: Option<&dyn Fn(RunningChild)>,
) -> std::io::Result<StreamOutcome> {
    let _ = (cmd, stdin_text, cwd, timeout, on_line, on_start);
    todo!("WP3: engine.run_streaming")
}

/// `kill_group(proc)`: SIGTERM the process group, then SIGKILL if it is still there after 5 seconds.
pub fn kill_group(child: &RunningChild) {
    let _ = child;
    todo!("WP3: engine.kill_group")
}

/// The one worker process that may be running, so Stop (from another thread) can end it.
///
/// A Stop can land between "the run checked that nobody pressed Stop" and "the process is registered
/// here"; [`ProcessSlot::started`] closes that gap: if Stop was pressed by then, the process is ended
/// at once.
#[derive(Debug)]
pub struct ProcessSlot {
    stop: Arc<Event>,
    current: Mutex<Option<RunningChild>>,
}

impl ProcessSlot {
    pub fn new(stop: Arc<Event>) -> Self {
        Self { stop, current: Mutex::new(None) }
    }

    /// Remember a worker that has just started. If Stop was pressed meanwhile, end it now.
    pub fn started(&self, child: RunningChild) {
        let _ = (child, &self.stop, &self.current);
        todo!("WP3: ProcessSlot.started")
    }

    /// Forget the process (only if it is still `pid`, when one is given).
    pub fn finished(&self, pid: Option<u32>) {
        let _ = pid;
        todo!("WP3: ProcessSlot.finished")
    }

    /// SIGTERM the worker's whole process group, then SIGKILL after 5 seconds. False if nothing ran.
    pub fn terminate(&self) -> bool {
        todo!("WP3: ProcessSlot.terminate")
    }
}
