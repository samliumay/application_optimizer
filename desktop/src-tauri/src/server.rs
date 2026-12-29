//! The Python server as a child process: a free port, start, wait until it answers, stop.
//!
//! The server runs in its own process group, so stopping it also stops what it started (the AI
//! engine, `npx @playwright/mcp`, the browser it drives), unless one of those left the group on
//! purpose. On Linux it also gets SIGTERM if this app dies without cleaning up (a crash, `kill -9`).

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::{http, listener};

/// How long the server gets to shut down cleanly (it stops a running application first).
pub const STOP_GRACE: Duration = Duration::from_secs(10);

/// Everything needed to start the server; tests start a fake server script with it.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    /// The complete environment (see `child_env::clean_env`), plus the secret.
    pub env: Vec<(OsString, OsString)>,
    /// stdout and stderr go here (overwritten at each start).
    pub log_path: PathBuf,
}

/// Asks the kernel for a port nobody uses on 127.0.0.1. The port is free again when this returns;
/// another program could take it before the server binds it, which [`is_port_clash`] detects.
pub fn pick_free_port() -> io::Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    Ok(listener.local_addr()?.port())
}

/// True if the server's log says it could not bind its port (start again on another one).
pub fn is_port_clash(log: &str) -> bool {
    log.contains("Address already in use") || log.contains("Errno 98")
}

/// Why the server did not become ready.
#[derive(Debug)]
pub enum NotReady {
    /// It stopped by itself (missing module, bad config, port taken...); see the log.
    Exited(ExitStatus),
    /// It kept running but never answered in time.
    TimedOut(Duration),
}

/// A running server this app started. Dropping it stops it.
#[derive(Debug)]
pub struct ServerProcess {
    child: Child,
    exited: Option<ExitStatus>,
    pub addr: SocketAddr,
    pub log_path: PathBuf,
}

impl ServerProcess {
    /// Starts `spec` listening on `port`. The arguments are expected to pass the port on.
    pub fn spawn(spec: &LaunchSpec, port: u16) -> io::Result<Self> {
        if let Some(dir) = spec.log_path.parent() {
            fs::create_dir_all(dir)?;
        }
        let log = File::create(&spec.log_path)?;
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .env_clear()
            .envs(spec.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        own_process_group(&mut cmd);
        let child = spawn_on_keeper(cmd)?;
        Ok(Self {
            child,
            exited: None,
            addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            log_path: spec.log_path.clone(),
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// `Some(status)` once the process has ended (it is reaped then).
    pub fn exit_status(&mut self) -> Option<ExitStatus> {
        if self.exited.is_none() {
            self.exited = self.child.try_wait().ok().flatten();
        }
        self.exited
    }

    /// Polls `path` every `interval` until it answers 200, the process ends, or `timeout` passes.
    /// Nothing (and so never the secret) is sent until the port's listener is this very process:
    /// another program may have taken the port first (see `listener`).
    pub fn wait_ready(
        &mut self,
        path: &str,
        token: Option<&str>,
        timeout: Duration,
        interval: Duration,
    ) -> Result<(), NotReady> {
        let started = Instant::now();
        loop {
            if let Some(status) = self.exit_status() {
                return Err(NotReady::Exited(status));
            }
            if listener::pid_listens_on(self.pid(), self.addr.port()) {
                let answer = http::get(self.addr, path, token, Duration::from_secs(2));
                if answer.is_ok_and(|r| r.status == 200) {
                    return Ok(());
                }
            }
            if started.elapsed() >= timeout {
                return Err(NotReady::TimedOut(timeout));
            }
            thread::sleep(interval);
        }
    }

    /// The last `max_lines` lines of the server's output, for error messages.
    pub fn log_tail(&self, max_lines: usize) -> String {
        log_tail(&self.log_path, max_lines)
    }

    /// Stops the whole process group: SIGTERM, up to `grace` to finish, then SIGKILL for whatever
    /// is left. Safe to call twice.
    pub fn stop(&mut self, grace: Duration) {
        let pgid = self.child.id() as i32;
        signal_group(pgid, Signal::Term);
        let deadline = Instant::now() + grace;
        // First the server itself (this also reaps it, so it no longer counts as a group member).
        while self.exit_status().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        // Then anything it started that is still in the group.
        while group_alive(pgid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        if self.exit_status().is_none() || group_alive(pgid) {
            signal_group(pgid, Signal::Kill);
            if self.exited.is_none() {
                self.exited = self.child.wait().ok();
            }
        }
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        self.stop(STOP_GRACE);
    }
}

/// Linux sends the parent-death signal when the *thread* that started the child ends, not the
/// process. Start-up runs on short-lived threads, so every server is started from this one thread,
/// which lives as long as the app.
fn spawn_on_keeper(cmd: Command) -> io::Result<Child> {
    type Job = (Command, mpsc::Sender<io::Result<Child>>);
    static KEEPER: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    let keeper = KEEPER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        thread::Builder::new()
            .name("server-keeper".into())
            .spawn(move || {
                for (mut cmd, reply) in rx {
                    let _ = reply.send(cmd.spawn());
                }
            })
            .expect("start the server-keeper thread");
        Mutex::new(tx)
    });
    let (reply, answer) = mpsc::channel();
    keeper
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .send((cmd, reply))
        .map_err(|_| io::Error::other("the server-keeper thread is gone"))?;
    answer
        .recv()
        .map_err(|_| io::Error::other("the server-keeper thread is gone"))?
}

/// The last lines of a log file (reads at most the last 64 KiB).
pub fn log_tail(path: &Path, max_lines: usize) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(len.saturating_sub(64 * 1024)));
    let mut text = String::new();
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_ok() {
        text = String::from_utf8_lossy(&bytes).into_owned();
    }
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(max_lines)..].join("\n")
}

// ------------------------------------------------------------------ process groups (Unix)

enum Signal {
    Term,
    Kill,
}

#[cfg(unix)]
fn own_process_group(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0); // the server's pid becomes its group id
    #[cfg(target_os = "linux")]
    // SAFETY: prctl is async-signal-safe; nothing else runs between fork and exec here.
    unsafe {
        cmd.pre_exec(|| {
            // If this app dies first, the kernel sends the server SIGTERM (it then shuts down).
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn own_process_group(_cmd: &mut Command) {}

#[cfg(unix)]
fn signal_group(pgid: i32, signal: Signal) {
    let sig = match signal {
        Signal::Term => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
    };
    if pgid > 1 {
        // SAFETY: plain syscall; a negative pid addresses the process group.
        unsafe { libc::kill(-pgid, sig) };
    }
}

#[cfg(unix)]
fn group_alive(pgid: i32) -> bool {
    // SAFETY: signal 0 only checks whether any member of the group still exists.
    pgid > 1 && unsafe { libc::kill(-pgid, 0) } == 0
}

#[cfg(not(unix))]
fn signal_group(_pgid: i32, _signal: Signal) {}

#[cfg(not(unix))]
fn group_alive(_pgid: i32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const FAKE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_server.py");

    /// A fresh scratch folder per test.
    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ao-desktop-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn spec(dir: &Path, port: u16, mode: &str, token: Option<&str>) -> LaunchSpec {
        let mut env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        env.push(("FAKE_MODE".into(), mode.into()));
        env.push(("FAKE_DIR".into(), dir.into()));
        if let Some(t) = token {
            env.push((crate::child_env::TOKEN_ENV.into(), t.into()));
        }
        LaunchSpec {
            program: "python3".into(),
            args: vec![FAKE.into(), "--port".into(), port.to_string().into()],
            cwd: dir.to_path_buf(),
            env,
            log_path: dir.join("logs/server.log"),
        }
    }

    fn pid_alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks existence. A zombie still counts, so also read its state.
        let exists = unsafe { libc::kill(pid, 0) } == 0;
        let zombie = fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|s| {
                s.rsplit(')')
                    .next()
                    .unwrap_or("")
                    .trim_start()
                    .starts_with('Z')
            })
            .unwrap_or(false);
        exists && !zombie
    }

    fn wait_for_file(path: &Path) -> String {
        for _ in 0..100 {
            if let Ok(s) = fs::read_to_string(path)
                && !s.trim().is_empty()
            {
                return s.trim().to_string();
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!("{} never appeared", path.display());
    }

    const POLL: Duration = Duration::from_millis(50);

    #[test]
    fn free_ports_are_on_loopback_and_bindable() {
        let a = pick_free_port().unwrap();
        assert!(a >= 1024);
        // The port really is free: binding it again works.
        TcpListener::bind((Ipv4Addr::LOCALHOST, a)).unwrap();
    }

    #[test]
    fn port_clash_is_recognised_in_the_log() {
        assert!(is_port_clash("OSError: [Errno 98] Address already in use"));
        assert!(!is_port_clash(
            "ModuleNotFoundError: No module named 'core'"
        ));
    }

    #[test]
    fn ready_once_the_server_answers_with_the_secret() {
        let dir = scratch("ready");
        let port = pick_free_port().unwrap();
        let mut server = ServerProcess::spawn(&spec(&dir, port, "slow_start", Some("tok")), port)
            .expect("spawn");
        // The fake answers 403 without the right header, so this also proves the secret was
        // passed in the environment and sent back in the header.
        server
            .wait_ready("/api/stats", Some("tok"), Duration::from_secs(15), POLL)
            .expect("ready");
        let wrong = http::get(
            server.addr,
            "/api/stats",
            Some("nope"),
            Duration::from_secs(2),
        );
        assert_eq!(wrong.unwrap().status, 403);
        server.stop(Duration::from_secs(5));
        assert!(server.exit_status().is_some());
    }

    #[test]
    fn a_program_that_took_the_port_first_never_gets_the_secret() {
        use std::io::{Read as _, Write as _};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        // Another program binds the port before the server can, answers 200 to everything and
        // records what it is sent.
        let impostor = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = impostor.local_addr().unwrap().port();
        impostor.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let spy = thread::spawn(move || {
            let mut seen = String::new();
            while !stop2.load(Ordering::SeqCst) {
                match impostor.accept() {
                    Ok((mut s, _)) => {
                        s.set_nonblocking(false).unwrap();
                        s.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
                        let mut buf = [0u8; 4096];
                        let n = s.read(&mut buf).unwrap_or(0);
                        seen.push_str(&String::from_utf8_lossy(&buf[..n]));
                        let _ = s.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 0\r\n\r\n");
                    }
                    Err(_) => thread::sleep(Duration::from_millis(10)),
                }
            }
            seen
        });

        let dir = scratch("impostor");
        let mut server =
            ServerProcess::spawn(&spec(&dir, port, "serve", Some("the-secret")), port).unwrap();
        let result = server.wait_ready(
            "/api/stats",
            Some("the-secret"),
            Duration::from_secs(15),
            POLL,
        );
        stop.store(true, Ordering::SeqCst);
        let seen = spy.join().unwrap();
        // The real server could not bind the port and ended; the impostor's 200 was never asked for.
        assert!(matches!(result, Err(NotReady::Exited(_))), "{result:?}");
        assert!(
            is_port_clash(&server.log_tail(20)),
            "{}",
            server.log_tail(20)
        );
        assert!(
            !seen.contains("the-secret"),
            "the secret was sent to the impostor: {seen}"
        );
    }

    #[test]
    fn a_server_that_exits_is_reported_with_its_log() {
        let dir = scratch("exit");
        let port = pick_free_port().unwrap();
        let mut server = ServerProcess::spawn(&spec(&dir, port, "exit", None), port).unwrap();
        match server.wait_ready("/api/stats", None, Duration::from_secs(15), POLL) {
            Err(NotReady::Exited(status)) => assert_eq!(status.code(), Some(3)),
            other => panic!("expected Exited, got {other:?}"),
        }
        assert!(server.log_tail(5).contains("No module named 'core'"));
    }

    #[test]
    fn a_server_that_never_answers_times_out() {
        let dir = scratch("silent");
        let port = pick_free_port().unwrap();
        let mut server = ServerProcess::spawn(&spec(&dir, port, "silent", None), port).unwrap();
        let result = server.wait_ready("/api/stats", None, Duration::from_millis(600), POLL);
        assert!(matches!(result, Err(NotReady::TimedOut(_))), "{result:?}");
        server.stop(Duration::from_secs(5));
    }

    #[test]
    fn stop_ends_the_server_and_what_it_started() {
        let dir = scratch("group");
        let port = pick_free_port().unwrap();
        let mut server = ServerProcess::spawn(&spec(&dir, port, "with_child", None), port).unwrap();
        server
            .wait_ready("/api/stats", None, Duration::from_secs(15), POLL)
            .unwrap();
        let pid = server.pid() as i32;
        let grandchild: i32 = wait_for_file(&dir.join("child.pid")).parse().unwrap();
        assert!(pid_alive(pid) && pid_alive(grandchild));

        server.stop(Duration::from_secs(5));
        assert!(!pid_alive(pid), "server still running");
        for _ in 0..40 {
            if !pid_alive(grandchild) {
                break;
            }
            thread::sleep(POLL);
        }
        assert!(
            !pid_alive(grandchild),
            "the server's child is still running"
        );
        assert!(!group_alive(pid));
    }

    #[test]
    fn a_server_that_ignores_sigterm_is_killed_after_the_grace_time() {
        let dir = scratch("stubborn");
        let port = pick_free_port().unwrap();
        let mut server =
            ServerProcess::spawn(&spec(&dir, port, "ignore_term", None), port).unwrap();
        server
            .wait_ready("/api/stats", None, Duration::from_secs(15), POLL)
            .unwrap();
        let pid = server.pid() as i32;
        let started = Instant::now();
        server.stop(Duration::from_millis(700));
        assert!(
            started.elapsed() >= Duration::from_millis(600),
            "did not wait for the grace time"
        );
        assert!(!pid_alive(pid));
        assert!(server.exit_status().is_some());
    }

    #[test]
    fn dropping_the_handle_stops_the_server() {
        let dir = scratch("drop");
        let port = pick_free_port().unwrap();
        let pid = {
            let mut server = ServerProcess::spawn(&spec(&dir, port, "serve", None), port).unwrap();
            server
                .wait_ready("/api/stats", None, Duration::from_secs(15), POLL)
                .unwrap();
            server.pid() as i32
        };
        assert!(!pid_alive(pid));
    }

    #[test]
    fn a_server_started_from_a_short_lived_thread_keeps_running() {
        // Start-up runs on a thread that ends; the parent-death signal must not hit the server then.
        let dir = scratch("thread");
        let port = pick_free_port().unwrap();
        let spec = spec(&dir, port, "serve", None);
        let mut server = thread::spawn(move || ServerProcess::spawn(&spec, port).unwrap())
            .join()
            .unwrap();
        server
            .wait_ready("/api/stats", None, Duration::from_secs(15), POLL)
            .unwrap();
        thread::sleep(Duration::from_millis(300));
        assert!(server.exit_status().is_none(), "the server was stopped");
        server.stop(Duration::from_secs(5));
    }

    #[test]
    fn log_tail_keeps_the_last_lines() {
        let dir = scratch("tail");
        let file = dir.join("x.log");
        fs::write(&file, "1\n2\n3\n4\n").unwrap();
        assert_eq!(log_tail(&file, 2), "3\n4");
        assert_eq!(log_tail(&dir.join("missing.log"), 2), "");
    }
}
