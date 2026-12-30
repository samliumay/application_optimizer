//! Finding a server that already runs on the same root: someone ran `python3 app.py` or
//! `giga serve` by hand, or the Python-based desktop app runs this folder.
//!
//! Two servers on one root would share `data/` (the job database, the browser profile, the
//! automation lock), so the app does not start a second one. It looks through `/proc` for a process
//! of this user whose command line serves this root, and reads its `--port`. A command line proves
//! nothing by itself (any program can write any), so the start-up also checks that the process really
//! listens on that port ([`pid_listens_on`]) before it offers to use it: only then does it send that
//! server a request.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use giga_core::paths::{HOME_ENV, Root};

/// The default port of `app.py` and `giga serve` (`--port 8787`).
pub const DEFAULT_PORT: u16 = 8787;

/// How many folders above a `giga` binary its own root lookup searches (as far as is useful here).
const MAX_EXE_LEVELS_UP: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningServer {
    pub pid: u32,
    /// Where to reach it: always loopback (a server bound to 0.0.0.0 also answers there).
    pub port: u16,
}

/// What `/proc/<pid>` says about one process (only what is needed to recognise a server).
#[derive(Debug, Default, Clone)]
pub struct ProcessInfo {
    pub argv: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// `APPLICATION_OPTIMIZER_HOME` in its environment, if set.
    pub env_home: Option<PathBuf>,
    /// `/proc/<pid>/exe`.
    pub exe: Option<PathBuf>,
}

/// Servers running on `root`, other than this process.
#[cfg(target_os = "linux")]
pub fn find(root: &Path) -> Vec<RunningServer> {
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
        if pid == std::process::id() || !owned_by_me(pid) {
            continue;
        }
        let Ok(raw) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let info = ProcessInfo {
            argv: nul_separated(&raw),
            cwd: fs::read_link(entry.path().join("cwd")).ok(),
            env_home: fs::read(entry.path().join("environ"))
                .ok()
                .and_then(|raw| environ_value(&raw, HOME_ENV)),
            exe: fs::read_link(entry.path().join("exe")).ok(),
        };
        if let Some(port) = server_port(&info, root) {
            found.push(RunningServer { pid, port });
        }
    }
    found
}

#[cfg(not(target_os = "linux"))]
pub fn find(_root: &Path) -> Vec<RunningServer> {
    Vec::new()
}

fn nul_separated(raw: &[u8]) -> Vec<String> {
    raw.split(|b| *b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect()
}

/// `KEY=value` from a `/proc/<pid>/environ` (NUL-separated); an empty value counts as unset.
fn environ_value(raw: &[u8], key: &str) -> Option<PathBuf> {
    let prefix = format!("{key}=");
    raw.split(|b| *b == 0)
        .find_map(|item| item.strip_prefix(prefix.as_bytes()))
        .filter(|v| !v.is_empty())
        .map(|v| PathBuf::from(String::from_utf8_lossy(v).into_owned()))
}

/// The port, if the process serves `root`: a Python running `root/app.py`, or `giga serve` whose root
/// (found as `giga` finds it) is `root`.
pub fn server_port(info: &ProcessInfo, root: &Path) -> Option<u16> {
    let argv = &info.argv;
    let program = Path::new(argv.first()?)
        .file_name()?
        .to_string_lossy()
        .into_owned();
    let serves_root = if program.starts_with("python") {
        python_serves(argv, info.cwd.as_deref(), &root.join("app.py"))
    } else if program == "giga" {
        giga_serves(info, root)
    } else {
        false
    };
    serves_root.then(|| port_argument(argv).unwrap_or(DEFAULT_PORT))
}

/// The script is the first argument that is not an interpreter option; it must be `target`.
fn python_serves(argv: &[String], cwd: Option<&Path>, target: &Path) -> bool {
    let Some(script) = argv.iter().skip(1).find(|a| !a.starts_with('-')) else {
        return false;
    };
    let Some(script) = absolute(Path::new(script), cwd) else {
        return false;
    };
    same_dir(&script, target)
}

/// `giga [--root DIR] serve …`: the root is `--root`, else `APPLICATION_OPTIMIZER_HOME`, else the
/// current folder if it looks like a root, else a folder above the binary that does (giga-cli's
/// `find_root`).
fn giga_serves(info: &ProcessInfo, root: &Path) -> bool {
    let argv = &info.argv;
    if !argv.iter().skip(1).any(|a| a == "serve") {
        return false;
    }
    let given = argv.iter().enumerate().skip(1).find_map(|(i, a)| {
        if a == "--root" {
            argv.get(i + 1).map(PathBuf::from)
        } else {
            a.strip_prefix("--root=").map(PathBuf::from)
        }
    });
    let theirs = given
        .or_else(|| info.env_home.clone())
        .and_then(|dir| absolute(&dir, info.cwd.as_deref()))
        .or_else(|| {
            info.cwd
                .clone()
                .filter(|cwd| Root::looks_like_root(cwd))
        })
        .or_else(|| {
            info.exe.as_ref().and_then(|exe| {
                exe.ancestors()
                    .skip(1)
                    .take(MAX_EXE_LEVELS_UP)
                    .find(|d| Root::looks_like_root(d))
                    .map(Path::to_path_buf)
            })
        });
    theirs.is_some_and(|dir| same_dir(&dir, root))
}

fn absolute(path: &Path, cwd: Option<&Path>) -> Option<PathBuf> {
    if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        Some(cwd?.join(path))
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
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

/// True if process `pid` holds the socket listening on TCP `port` (any local address, IPv4 or IPv6),
/// read from `/proc/net/tcp{,6}` and the process's open files.
#[cfg(target_os = "linux")]
pub fn pid_listens_on(pid: u32, port: u16) -> bool {
    let inodes: Vec<u64> = ["/proc/net/tcp", "/proc/net/tcp6"]
        .iter()
        .filter_map(|table| fs::read_to_string(table).ok())
        .flat_map(|text| listening_inodes(&text, port))
        .collect();
    if inodes.is_empty() {
        return false;
    }
    let Ok(fds) = fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    fds.flatten().any(|fd| {
        fs::read_link(fd.path())
            .ok()
            .and_then(|target| socket_inode(OsStr::new(&target)))
            .is_some_and(|inode| inodes.contains(&inode))
    })
}

/// Elsewhere there is no `/proc` to ask: no running server is ever found there (see [`find`]).
#[cfg(not(target_os = "linux"))]
pub fn pid_listens_on(_pid: u32, _port: u16) -> bool {
    false
}

/// True if `/proc/<pid>` belongs to this user (a process another account runs is never trusted).
#[cfg(unix)]
pub fn owned_by_me(pid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: getuid has no preconditions and cannot fail.
    let me = unsafe { libc::getuid() };
    fs::metadata(format!("/proc/{pid}")).is_ok_and(|m| m.uid() == me)
}

#[cfg(not(unix))]
pub fn owned_by_me(_pid: u32) -> bool {
    false
}

/// The inodes of sockets in LISTEN state (`0A`) on `port`, from one `/proc/net/tcp*` table.
pub fn listening_inodes(table: &str, port: u16) -> Vec<u64> {
    let want = format!("{port:04X}");
    table
        .lines()
        .skip(1) // the column titles
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            // sl local_address rem_address st tx:rx tr:when retrnsmt uid timeout inode
            let local_port = cols.get(1)?.rsplit_once(':')?.1;
            let listening = *cols.get(3)? == "0A";
            (listening && local_port.eq_ignore_ascii_case(&want))
                .then(|| cols.get(9)?.parse().ok())
                .flatten()
        })
        .collect()
}

/// `socket:[12345]` → 12345.
fn socket_inode(link: &OsStr) -> Option<u64> {
    link.to_str()?
        .strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout::tests::fake_checkout;

    fn info(list: &[&str], cwd: Option<&Path>) -> ProcessInfo {
        ProcessInfo {
            argv: list.iter().map(|s| s.to_string()).collect(),
            cwd: cwd.map(Path::to_path_buf),
            ..ProcessInfo::default()
        }
    }

    #[test]
    fn recognises_app_py_of_this_checkout() {
        let repo = fake_checkout("running");
        let target = repo.join("app.py");
        assert_eq!(
            server_port(&info(&["python3", "app.py"], Some(&repo)), &repo),
            Some(DEFAULT_PORT)
        );
        assert_eq!(
            server_port(
                &info(
                    &[
                        "/usr/bin/python3.14",
                        "-u",
                        target.to_str().unwrap(),
                        "--port",
                        "9001"
                    ],
                    None
                ),
                &repo
            ),
            Some(9001)
        );
        assert_eq!(
            server_port(
                &info(&["python3", "app.py", "--port=9002"], Some(&repo)),
                &repo
            ),
            Some(9002)
        );
    }

    #[test]
    fn ignores_other_programs_and_other_checkouts() {
        let repo = fake_checkout("running-other");
        // Another clone's app.py.
        let other = fake_checkout("running-elsewhere");
        assert_eq!(
            server_port(&info(&["python3", "app.py"], Some(&other)), &repo),
            None
        );
        // Not Python (an editor with app.py open).
        assert_eq!(
            server_port(&info(&["nvim", "app.py"], Some(&repo)), &repo),
            None
        );
        // Another script of the same checkout.
        assert_eq!(
            server_port(&info(&["python3", "cli.py"], Some(&repo)), &repo),
            None
        );
    }

    #[test]
    fn recognises_giga_serve_on_this_root() {
        let repo = fake_checkout("running-giga");
        let other = fake_checkout("running-giga-other");
        let repo_s = repo.to_str().unwrap();
        // --root, in either spelling, before or after the subcommand.
        assert_eq!(
            server_port(
                &info(&["giga", "--root", repo_s, "serve", "--port", "9100"], None),
                &repo
            ),
            Some(9100)
        );
        assert_eq!(
            server_port(
                &info(
                    &["/opt/bin/giga", "serve", &format!("--root={repo_s}")],
                    Some(&other)
                ),
                &repo
            ),
            Some(DEFAULT_PORT)
        );
        // APPLICATION_OPTIMIZER_HOME, then the current folder.
        let mut by_env = info(&["giga", "serve"], Some(&other));
        by_env.env_home = Some(repo.clone());
        assert_eq!(server_port(&by_env, &repo), Some(DEFAULT_PORT));
        assert_eq!(
            server_port(&info(&["giga", "serve"], Some(&repo)), &repo),
            Some(DEFAULT_PORT)
        );
        assert_eq!(
            server_port(&info(&["giga", "serve"], Some(&other)), &repo),
            None
        );
        // A giga binary built inside the clone.
        let mut built = info(&["giga", "serve"], Some(Path::new("/")));
        built.exe = Some(repo.join("rust/target/release/giga"));
        assert_eq!(server_port(&built, &repo), Some(DEFAULT_PORT));
        // Other subcommands are not servers.
        assert_eq!(
            server_port(&info(&["giga", "top"], Some(&repo)), &repo),
            None
        );
    }

    #[test]
    fn reads_the_root_from_an_environ_file() {
        let raw = b"PATH=/usr/bin\0APPLICATION_OPTIMIZER_HOME=/srv/giga\0HOME=/home/u\0";
        assert_eq!(
            environ_value(raw, HOME_ENV),
            Some(PathBuf::from("/srv/giga"))
        );
        assert_eq!(environ_value(b"APPLICATION_OPTIMIZER_HOME=\0", HOME_ENV), None);
        assert_eq!(environ_value(b"", HOME_ENV), None);
    }

    #[test]
    fn finds_a_real_process() {
        let repo = fake_checkout("running-real");
        // A process whose command line is `python3 -f <repo>/app.py`: `tail -f` started under the
        // name python3, so no Python runs. The script is the first argument that is not an option.
        let app_py = repo.join("app.py");
        let mut child = std::process::Command::new("bash")
            .arg("-c")
            .arg("exec -a python3 tail -f \"$0\"")
            .arg(&app_py)
            .current_dir(&repo)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut seen = Vec::new();
        for _ in 0..40 {
            seen = find(&repo);
            if !seen.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            seen.contains(&RunningServer {
                pid: child.id(),
                port: DEFAULT_PORT
            }),
            "{seen:?}"
        );
        assert!(find(&fake_checkout("running-real-other")).is_empty());
    }

    const TABLE: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:A8D3 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 424242 1 0000000000000000 100 0 0 10 0
   1: 0100007F:A8D3 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 515151 1 0000000000000000 20 4 30 10 -1
   2: 00000000:2253 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1001        0 636363 1 0000000000000000 100 0 0 10 0
";

    #[test]
    fn reads_only_listening_sockets_on_the_port() {
        assert_eq!(listening_inodes(TABLE, 0xA8D3), vec![424242]); // not the ESTABLISHED one
        assert_eq!(listening_inodes(TABLE, 8787), vec![636363]); // 0.0.0.0:8787 too
        assert!(listening_inodes(TABLE, 1).is_empty());
        assert!(listening_inodes("garbage\nmore garbage", 1).is_empty());
        assert_eq!(socket_inode(OsStr::new("socket:[99]")), Some(99));
        assert_eq!(socket_inode(OsStr::new("/dev/null")), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tells_our_listener_from_someone_elses() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(pid_listens_on(std::process::id(), port));
        // PID 1 does not hold it (and its fds are not ours to read anyway).
        assert!(!pid_listens_on(1, port));
        drop(listener);
        assert!(!pid_listens_on(std::process::id(), port));
        assert!(owned_by_me(std::process::id()));
        assert!(!owned_by_me(1));
    }
}
