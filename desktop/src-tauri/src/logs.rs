//! The app's log: the shell's own messages and the built-in server's (`tracing`), written to
//! `server.log` in the app's log folder and to stderr. The file is started fresh at each launch and
//! only this user can read it (it names jobs and companies). The launcher shows its last lines when
//! something fails.
//!
//! `GIGA_LOG` picks the level, as for `giga` (default `info`). The desktop secret is never logged.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::writer::MakeWriterExt;

/// The variable that sets the log level (`GIGA_LOG=debug`).
pub const LEVEL_ENV: &str = "GIGA_LOG";

/// Starts logging to `path` (and stderr). If the file cannot be made, logs go to stderr only.
/// Calling it again does nothing (the first subscriber stays).
pub fn init(path: &Path) {
    let filter = EnvFilter::try_from_env(LEVEL_ENV).unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_target(false);
    let result = match open_private(path) {
        Ok(file) => builder
            .with_writer(Mutex::new(file).and(io::stderr))
            .try_init(),
        Err(e) => {
            eprintln!(
                "unemployment-solver-giga: no log file {}: {e}",
                path.display()
            );
            builder.with_writer(io::stderr).try_init()
        }
    };
    let _ = result; // already set up (a second call): keep the first
}

/// Creates (or empties) the log file, readable by this user only.
fn open_private(path: &Path) -> io::Result<File> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let file = options.open(path)?;
        // An older file keeps its mode on open: make it private too.
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        options.open(path)
    }
}

/// The last `max_lines` lines of the log (at most its last 64 KiB), for error messages.
pub fn tail(path: &Path, max_lines: usize) -> String {
    const WINDOW: u64 = 64 * 1024;
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len > WINDOW && file.seek(SeekFrom::Start(len - WINDOW)).is_err() {
        return String::new();
    }
    let mut raw = Vec::new();
    if file.take(WINDOW).read_to_end(&mut raw).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&raw);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(max_lines)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_keeps_the_last_lines() {
        let dir = std::env::temp_dir().join(format!("ao-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("logs/server.log");
        assert_eq!(tail(&path, 5), "");
        let mut file = open_private(&path).unwrap();
        use std::io::Write;
        for i in 0..100 {
            writeln!(file, "line {i}").unwrap();
        }
        assert_eq!(tail(&path, 2), "line 98\nline 99");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Opening it again at the next launch starts it fresh.
        drop(open_private(&path).unwrap());
        assert_eq!(tail(&path, 2), "");
    }
}
