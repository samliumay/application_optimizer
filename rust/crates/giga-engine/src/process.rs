//! Starting the engines: own process group, prompt on stdin, line-by-line watching, timeouts, Stop
//! (`engine.run_streaming`, `engine.kill_group`, `browser_worker.ProcessSlot`).
//!
//! Every engine process is started with `setsid` semantics (Python's `start_new_session=True`), so
//! Stop and timeouts end the browser and `npx` too: SIGTERM to the group, SIGKILL 5 seconds later.
//! On Linux the child also gets `PR_SET_PDEATHSIG(SIGTERM)`, so a desktop app that crashes does not
//! leave a worker applying on its own. (The thread that starts the child waits for it, which the
//! parent-death signal requires: the signal is sent when the *thread* that forked the child ends.)
//!
//! Programs that must outlive the call (the login browser, `notify-send`) are started with
//! [`spawn_detached`]: their own session, but no parent-death signal.

// Unsafe code here: `pre_exec` (setsid, prctl, getppid in the forked child) and `killpg`/`kill`.
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use giga_core::childenv::ChildEnv;
use giga_core::sync::{Event, lock_or_recover};

/// How long `kill_group` waits after SIGTERM (and again after SIGKILL).
const KILL_GRACE: Duration = Duration::from_secs(5);
/// How long the pipe readers may still run after the process ended (Python joins them for 5 s).
const READER_GRACE: Duration = Duration::from_secs(5);

/// A program, its arguments and its environment.
#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: ChildEnv,
}

impl CommandSpec {
    /// A command from an argv whose first item is the program (as the Python code builds them).
    pub fn from_argv(argv: Vec<OsString>, env: ChildEnv) -> Self {
        let mut items = argv.into_iter();
        let program = items.next().map(PathBuf::from).unwrap_or_default();
        Self { program, args: items.collect(), env }
    }

    /// The argv as text: the program, then the arguments (for messages like Python's `TimeoutExpired`).
    pub fn argv_lossy(&self) -> Vec<String> {
        std::iter::once(self.program.to_string_lossy().into_owned())
            .chain(self.args.iter().map(|a| a.to_string_lossy().into_owned()))
            .collect()
    }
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

/// Python's `returncode`: the exit code, or minus the signal that ended the process.
fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return -sig;
        }
    }
    status.code().unwrap_or(-9)
}

/// In this crate's own tests no real program may start: only the fake scripts in a temporary
/// folder and a few harmless system tools. A test that would start a real `claude`, `agy`, `npx`
/// or browser fails here instead.
#[cfg(test)]
fn refuse_real_program(program: &Path) {
    const HARMLESS: [&str; 6] =
        ["/bin/sleep", "/usr/bin/sleep", "/bin/sh", "/usr/bin/sh", "/bin/true", "/usr/bin/true"];
    let tmp = std::env::temp_dir();
    let tmp_real = tmp.canonicalize().unwrap_or_else(|_| tmp.clone());
    let ok =
        program.starts_with(&tmp) || program.starts_with(&tmp_real) || HARMLESS.iter().any(|h| program == Path::new(h));
    assert!(ok, "a test tried to start a real program: {}", program.display());
}

/// Test builds only: forks hold this for reading, the test kit holds it for writing while it writes
/// a fake script. Otherwise a child forked during the write inherits the open file until it execs,
/// and running that script fails with "Text file busy" (ETXTBSY).
#[cfg(test)]
pub(crate) static SPAWN_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// `cmd.spawn()`, in test builds under [`SPAWN_LOCK`].
fn spawn(cmd: &mut Command) -> std::io::Result<Child> {
    #[cfg(test)]
    let _guard = giga_core::sync::lock_or_recover_read(&SPAWN_LOCK);
    cmd.spawn()
}

/// The command with the child environment, the working folder and the start-up steps applied.
/// `engine`: its own session plus the parent-death signal; otherwise only its own session.
fn build_command(spec: &CommandSpec, cwd: Option<&Path>, engine: bool) -> Command {
    #[cfg(test)]
    refuse_real_program(&spec.program);
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args);
    spec.env.apply(&mut cmd);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let parent = std::process::id() as libc::pid_t;
        // SAFETY: the closure runs in the forked child before exec and only makes async-signal-safe
        // system calls (setsid, prctl, getppid); it allocates nothing.
        unsafe {
            cmd.pre_exec(move || {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                #[cfg(target_os = "linux")]
                if engine {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as libc::c_ulong, 0, 0, 0) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // The parent may have died between fork and prctl: then the signal never comes.
                    if libc::getppid() != parent {
                        return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                    }
                }
                #[cfg(not(target_os = "linux"))]
                let _ = (engine, parent);
                Ok(())
            });
        }
    }
    #[cfg(not(unix))]
    let _ = engine;
    cmd
}

/// Waits for `child` on its own thread; sets `exited` and records the code when it is reaped.
fn spawn_waiter(mut child: Child, exited: Arc<Event>, notify: Option<mpsc::Sender<Msg>>) -> Arc<Mutex<Option<i32>>> {
    let code = Arc::new(Mutex::new(None));
    let slot = code.clone();
    std::thread::spawn(move || {
        let status = child.wait().map(exit_code).unwrap_or(-9);
        *lock_or_recover(&slot) = Some(status);
        exited.set();
        if let Some(tx) = notify {
            let _ = tx.send(Msg::Exited);
        }
    });
    code
}

/// Starts an engine child (own session, parent-death signal) without pipes and waits for it on a
/// helper thread. For [`ProcessSlot`] tests and anything that only needs the process to run.
pub fn spawn_watched(spec: &CommandSpec, cwd: Option<&Path>) -> std::io::Result<RunningChild> {
    let child = spawn(build_command(spec, cwd, true).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()))?;
    let exited = Arc::new(Event::new());
    let running = RunningChild { pid: child.id(), exited: exited.clone() };
    spawn_waiter(child, exited, None);
    Ok(running)
}

/// `subprocess.Popen(cmd, stdout=DEVNULL, stderr=DEVNULL, start_new_session=True)`, not waited for:
/// the login browser and `notify-send`. A helper thread reaps the process when it ends. Returns the pid.
pub fn spawn_detached(spec: &CommandSpec) -> std::io::Result<u32> {
    let mut child =
        spawn(build_command(spec, None, false).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()))?;
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

/// What the helper threads tell `run_streaming`.
enum Msg {
    Out(String),
    OutDone,
    Err(String),
    ErrDone,
    Exited,
}

/// Python's text mode turns `\r\n` and lone `\r` into `\n` (universal newlines).
fn universal_newlines(text: String) -> String {
    if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text }
}

/// Reads a pipe line by line (keeping the newline) and sends each line on.
fn spawn_reader(pipe: impl Read + Send + 'static, tx: mpsc::Sender<Msg>, stdout: bool) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let line = universal_newlines(String::from_utf8_lossy(&buf).into_owned());
                    let msg = if stdout { Msg::Out(line) } else { Msg::Err(line) };
                    if tx.send(msg).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = tx.send(if stdout { Msg::OutDone } else { Msg::ErrDone });
    });
}

/// `run_streaming(cmd, stdin_text, cwd, timeout, on_line, on_start)`: run in a new process group,
/// write `stdin_text` and close stdin, read stdout line by line (`on_line` returns true to kill the
/// group at once), kill the group on timeout. Readers are joined with a 5 second limit.
///
/// `on_line` and `on_start` run on the calling thread. stdin is written on its own thread, so a
/// child that does not read cannot hold up the timeout.
pub fn run_streaming(
    cmd: &CommandSpec,
    stdin_text: &str,
    cwd: &Path,
    timeout: Duration,
    mut on_line: Option<&mut (dyn FnMut(&str) -> bool + Send)>,
    on_start: Option<&dyn Fn(RunningChild)>,
) -> std::io::Result<StreamOutcome> {
    let mut child =
        spawn(build_command(cmd, Some(cwd), true).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()))?;
    let started = Instant::now();
    let exited = Arc::new(Event::new());
    let running = RunningChild { pid: child.id(), exited: exited.clone() };
    let (tx, rx) = mpsc::channel::<Msg>();
    let stdin = child.stdin.take();
    if let Some(out) = child.stdout.take() {
        spawn_reader(out, tx.clone(), true);
    } else {
        let _ = tx.send(Msg::OutDone);
    }
    if let Some(err) = child.stderr.take() {
        spawn_reader(err, tx.clone(), false);
    } else {
        let _ = tx.send(Msg::ErrDone);
    }
    let code = spawn_waiter(child, exited.clone(), Some(tx));
    if let Some(start) = on_start {
        start(running.clone());
    }
    if let Some(mut pipe) = stdin {
        let text = stdin_text.to_string();
        std::thread::spawn(move || {
            // A child that exits without reading gives a broken pipe: ignored, as in Python.
            let _ = pipe.write_all(text.as_bytes());
            drop(pipe);
        });
    }

    let deadline = started + timeout;
    let mut drain_until: Option<Instant> = None;
    let (mut out_done, mut err_done) = (false, false);
    let mut stopped = Stopped::No;
    let (mut stdout, mut stderr) = (String::new(), String::new());
    loop {
        if out_done && err_done && exited.is_set() {
            break;
        }
        let limit = drain_until.unwrap_or(deadline);
        let now = Instant::now();
        if now >= limit {
            if drain_until.is_some() {
                break;
            }
            if stopped == Stopped::No {
                stopped = Stopped::Timeout;
            }
            kill_group(&running);
            drain_until = Some(Instant::now() + READER_GRACE);
            continue;
        }
        match rx.recv_timeout(limit - now) {
            Ok(Msg::Out(line)) => {
                stdout.push_str(&line);
                if stopped == Stopped::No
                    && let Some(watch) = on_line.as_deref_mut()
                    && watch(&line)
                {
                    stopped = Stopped::ByWatcher;
                    kill_group(&running);
                }
            }
            Ok(Msg::Err(line)) => stderr.push_str(&line),
            Ok(Msg::OutDone) => out_done = true,
            Ok(Msg::ErrDone) => err_done = true,
            Ok(Msg::Exited) => {
                if drain_until.is_none() {
                    drain_until = Some(Instant::now() + READER_GRACE);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let code = lock_or_recover(&code).unwrap_or(-9);
    Ok(StreamOutcome { code, stdout, stderr, stopped })
}

/// What [`run_capture`] can fail with (Python's `OSError` and `TimeoutExpired`).
#[derive(Debug)]
pub(crate) enum CaptureError {
    Os(std::io::Error),
    Timeout,
}

/// `subprocess.run(argv, stdin=DEVNULL, capture_output=True, timeout=T)`, but in its own process
/// group (killed as a group on timeout) and with the parent-death signal. Runs in the current folder.
pub(crate) fn run_capture(spec: &CommandSpec, timeout: Duration) -> Result<(i32, String, String), CaptureError> {
    let out = run_streaming(spec, "", Path::new("."), timeout, None, None).map_err(CaptureError::Os)?;
    if out.stopped == Stopped::Timeout {
        return Err(CaptureError::Timeout);
    }
    Ok((out.code, out.stdout, out.stderr))
}

/// Python's `str(TimeoutExpired)`: `Command '['/x/agy', 'usage']' timed out after 20 seconds`.
pub(crate) fn timeout_message(spec: &CommandSpec, seconds: u64) -> String {
    let argv: Vec<serde_json::Value> = spec.argv_lossy().into_iter().map(serde_json::Value::String).collect();
    format!(
        "Command '{}' timed out after {seconds} seconds",
        giga_core::pyjson::py_repr(&serde_json::Value::Array(argv))
    )
}

/// `killpg(pid, sig)`; the error number on failure.
fn killpg(pid: u32, sig: libc::c_int) -> Result<(), i32> {
    let Ok(pgid) = libc::pid_t::try_from(pid) else {
        return Err(libc::ESRCH);
    };
    if pgid <= 0 {
        return Err(libc::ESRCH);
    }
    // SAFETY: killpg only sends a signal; the group id is the positive pid of a child we started
    // with setsid, which is not reaped yet (checked by the callers through `exited`).
    let rc = unsafe { libc::killpg(pgid, sig) };
    if rc == 0 { Ok(()) } else { Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::ESRCH)) }
}

/// `kill(pid, sig)` for the one process (the fallback when the group cannot be signalled).
fn kill_one(pid: u32, sig: libc::c_int) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: kill only sends a signal to a positive pid of a child we started.
    pid > 0 && unsafe { libc::kill(pid, sig) } == 0
}

/// `kill_group(proc)`: SIGTERM the process group, then SIGKILL if it is still there after 5 seconds.
pub fn kill_group(child: &RunningChild) {
    if child.exited.is_set() {
        return;
    }
    if killpg(child.pid, libc::SIGTERM).is_err() {
        return;
    }
    if child.exited.wait(KILL_GRACE) {
        return;
    }
    let _ = killpg(child.pid, libc::SIGKILL);
    child.exited.wait(KILL_GRACE);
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
        let stopped = {
            let mut current = lock_or_recover(&self.current);
            *current = Some(child);
            self.stop.is_set()
        };
        if stopped {
            self.terminate();
        }
    }

    /// Forget the process (only if it is still `pid`, when one is given).
    pub fn finished(&self, pid: Option<u32>) {
        let mut current = lock_or_recover(&self.current);
        if pid.is_none() || current.as_ref().map(|c| c.pid) == pid {
            *current = None;
        }
    }

    /// The pid of the process held now, if any (for tests and the status page).
    pub fn current_pid(&self) -> Option<u32> {
        lock_or_recover(&self.current).as_ref().map(|c| c.pid)
    }

    /// SIGTERM the worker's whole process group, then SIGKILL after 5 seconds. False if nothing ran.
    pub fn terminate(&self) -> bool {
        let Some(child) = lock_or_recover(&self.current).clone() else {
            return false;
        };
        if child.exited.is_set() {
            return false;
        }
        match killpg(child.pid, libc::SIGTERM) {
            Ok(()) => {}
            Err(e) if e == libc::ESRCH => return false,
            Err(_) => {
                if !kill_one(child.pid, libc::SIGTERM) {
                    return false;
                }
            }
        }
        if !child.exited.wait(KILL_GRACE) && killpg(child.pid, libc::SIGKILL).is_err() {
            kill_one(child.pid, libc::SIGKILL);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleeper(secs: &str) -> CommandSpec {
        let sleep = if Path::new("/usr/bin/sleep").exists() { "/usr/bin/sleep" } else { "/bin/sleep" };
        CommandSpec { program: sleep.into(), args: vec![secs.into()], env: ChildEnv::default() }
    }

    /// tests/test_browser_worker.py TestProcessSlot.test_terminate_without_a_process
    #[test]
    fn terminate_without_a_process() {
        assert!(!ProcessSlot::new(Arc::new(Event::new())).terminate());
    }

    /// tests/test_browser_worker.py TestProcessSlot.test_finished_forgets_only_its_own_process
    #[test]
    fn finished_forgets_only_its_own_process() {
        let slot = ProcessSlot::new(Arc::new(Event::new()));
        let first = spawn_watched(&sleeper("30"), None).unwrap();
        let second = spawn_watched(&sleeper("30"), None).unwrap();
        slot.started(first.clone());
        slot.started(second.clone());
        slot.finished(Some(first.pid));
        assert_eq!(slot.current_pid(), Some(second.pid));
        assert!(slot.terminate());
        assert!(second.exited.wait(Duration::from_secs(5)), "the held process was not ended");
        assert!(!first.exited.is_set(), "a forgotten process was signalled");
        kill_group(&first);
        assert!(first.exited.is_set());
    }

    /// tests/test_fixes.py TestStopBeforeTheWorkerStarts.test_a_stop_that_lands_while_the_process_starts_ends_it
    #[test]
    fn a_stop_that_lands_while_the_process_starts_ends_it() {
        let stop = Arc::new(Event::new());
        let slot = ProcessSlot::new(stop.clone());
        stop.set(); // pressed after the run's own check, before the process was registered
        let child = spawn_watched(&sleeper("30"), None).unwrap();
        slot.started(child.clone());
        assert!(child.exited.wait(Duration::from_secs(5)), "Stop did not end the process that had just started");
    }

    /// A process that has been reaped is never signalled again (its pid may belong to someone else).
    #[test]
    fn an_ended_process_is_not_signalled() {
        let slot = ProcessSlot::new(Arc::new(Event::new()));
        let child = spawn_watched(&sleeper("0"), None).unwrap();
        assert!(child.exited.wait(Duration::from_secs(5)));
        slot.started(child);
        assert!(!slot.terminate());
    }

    /// Every engine child gets PR_SET_PDEATHSIG(SIGTERM): when the thread that started it ends
    /// without waiting, the child is ended by SIGTERM.
    #[cfg(target_os = "linux")]
    #[test]
    fn engine_children_die_with_the_thread_that_started_them() {
        let child = std::thread::spawn(|| spawn_watched(&sleeper("30"), None).unwrap()).join().unwrap();
        assert!(child.exited.wait(Duration::from_secs(5)), "the child outlived the thread that started it");
        // The detached kind (login browser, notify-send) has no such signal.
        let pid = std::thread::spawn(|| spawn_detached(&sleeper("2")).unwrap()).join().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(kill_one(pid, 0), "a detached program was ended with the thread that started it");
        let _ = killpg(pid, libc::SIGKILL);
    }

    #[test]
    fn signals_give_negative_codes_and_timeouts_kill() {
        let spec = sleeper("30");
        let out = run_streaming(&spec, "", Path::new("/"), Duration::from_millis(300), None, None).unwrap();
        assert_eq!(out.stopped, Stopped::Timeout);
        assert_eq!(out.code, -libc::SIGTERM);
    }

    #[test]
    fn python_timeout_text() {
        let spec = CommandSpec { program: "/x/agy".into(), args: vec!["usage".into()], env: ChildEnv::default() };
        assert_eq!(timeout_message(&spec, 20), "Command '['/x/agy', 'usage']' timed out after 20 seconds");
    }
}
