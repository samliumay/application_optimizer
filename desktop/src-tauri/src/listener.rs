//! Who is listening on a local port, so the secret is only ever sent to our own server.
//!
//! The app picks a free port, lets it go and starts the server on it. Until Python has imported
//! everything and bound the port (a fraction of a second), any other program, including one run by
//! another user account, could bind it first: the port is visible to everyone in the server's
//! command line (`/proc/<pid>/cmdline`). Without a check, the readiness poll would send that program
//! the secret in the `X-Desktop-Token` header, and the window would open its page.
//!
//! So before talking to a port, the app checks in `/proc/net/tcp{,6}` that the socket listening there
//! belongs to the expected process (its inode is one of that process's open files).

use std::fs;

/// True if process `pid` holds the socket listening on TCP `port` (any local address, IPv4 or IPv6).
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
            .and_then(|target| socket_inode(&target.to_string_lossy()))
            .is_some_and(|inode| inodes.contains(&inode))
    })
}

/// Elsewhere there is no `/proc` to ask; the check is skipped (the app is Linux-first).
#[cfg(not(target_os = "linux"))]
pub fn pid_listens_on(_pid: u32, _port: u16) -> bool {
    true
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
    true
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
fn socket_inode(link: &str) -> Option<u64> {
    link.strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(socket_inode("socket:[99]"), Some(99));
        assert_eq!(socket_inode("/dev/null"), None);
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
