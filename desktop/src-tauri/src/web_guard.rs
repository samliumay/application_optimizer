//! Keeping the main window on the local server's page.
//!
//! The main window shows `http://127.0.0.1:<port>`: the app's own page, but it renders text from
//! job sites, so it is treated as untrusted. It gets no Tauri IPC (no capability names it), and:
//! * it may only navigate within that exact origin (scheme, host and port);
//! * an `http(s)` or `mailto` link anywhere else opens in the system browser, never in the window;
//! * anything else (`file:`, `data:`, `javascript:`, custom schemes) is blocked;
//! * a same-origin link that opens a new window (the CV PDF) is fetched by the app and opened in
//!   the system's viewer; a same-origin download (Export CSV) is saved to the Downloads folder.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use tauri::Url;

use giga_core::childenv::ChildEnv;

use crate::http;

/// The folder name for opened files (unlike the Python-based app's `application-optimizer`).
const OPENED_DIR_NAME: &str = "unemployment-solver-giga";

/// What to do with a URL the main window wants to go to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkAction {
    /// The server's own page: let the window go there.
    Stay,
    /// Somewhere else on the web: hand it to the system browser.
    OpenInBrowser,
    /// Anything else: refuse.
    Block,
}

/// The server origin as a URL (`http://127.0.0.1:<port>/`).
pub fn server_origin(port: u16) -> Url {
    Url::parse(&format!("http://127.0.0.1:{port}/")).expect("a valid loopback URL")
}

pub fn classify(url: &Url, server: &Url) -> LinkAction {
    if url.origin() == server.origin() {
        return LinkAction::Stay;
    }
    match url.scheme() {
        "about" if url.path() == "blank" => LinkAction::Stay,
        "http" | "https" if url.host_str().is_some() => LinkAction::OpenInBrowser,
        "mailto" => LinkAction::OpenInBrowser,
        _ => LinkAction::Block,
    }
}

/// Opens `target` (a URL or a file) with the desktop's default program, outside the AppImage's
/// environment. Returns immediately. Only called with an `http(s)`/`mailto` URL (`classify`) or a
/// file this app wrote itself (an opened PDF, a finished download).
pub fn open_with_system(target: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut cmd = Command::new(opener);
    ChildEnv::from_process().apply(&mut cmd);
    let spawned = cmd
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match spawned {
        // Reap it in the background so it does not linger as a zombie.
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => tracing::warn!("could not run {opener}: {e}"),
    }
}

/// Handles a URL the main window wanted to open in a new window. Never opens a Tauri window.
pub fn open_new_window_request(url: &Url, server: &Url, token: Option<String>, files_dir: PathBuf) {
    match classify(url, server) {
        LinkAction::OpenInBrowser => open_with_system(url.as_str()),
        LinkAction::Block => tracing::warn!("blocked a new window ({})", url.scheme()),
        LinkAction::Stay => {
            // e.g. /api/cv/view?path=…: fetch it with the secret and open it in the PDF viewer.
            let url = url.clone();
            std::thread::spawn(move || {
                if let Err(e) = fetch_and_open(&url, token.as_deref(), &files_dir) {
                    tracing::warn!("could not open {}: {e}", url.path());
                }
            });
        }
    }
}

/// File types the server hands out (CVs, screenshots, the CSV export), by content type.
fn extension_for(content_type: &str) -> Option<&'static str> {
    let mime = content_type.split(';').next().unwrap_or("").trim();
    match mime {
        "application/pdf" => Some("pdf"),
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "text/csv" => Some("csv"),
        _ => None,
    }
}

/// A plain file name: letters, digits, dot, dash, underscore and space; never a path.
pub fn safe_file_name(raw: &str, extension: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mut name: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' '))
        .take(100)
        .collect();
    name = name.trim_matches(|c| c == '.' || c == ' ').to_string();
    if name.is_empty() {
        name = "file".into();
    }
    if !name
        .to_ascii_lowercase()
        .ends_with(&format!(".{extension}"))
    {
        name.push('.');
        name.push_str(extension);
    }
    name
}

fn fetch_and_open(url: &Url, token: Option<&str>, files_dir: &Path) -> Result<(), String> {
    let port = url.port_or_known_default().ok_or("no port")?;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut target = url.path().to_string();
    if let Some(q) = url.query() {
        target.push('?');
        target.push_str(q);
    }
    let answer =
        http::get(addr, &target, token, Duration::from_secs(20)).map_err(|e| e.to_string())?;
    if answer.status != 200 {
        return Err(format!("the server answered {}", answer.status));
    }
    let ext = answer
        .header("content-type")
        .and_then(extension_for)
        .ok_or("not a file type the app opens")?;
    // The name from ?path=… (CV) or the last path segment.
    let hint = url
        .query_pairs()
        .find(|(k, _)| k == "path")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| url.path().to_string());
    let file = unique_path(files_dir, &safe_file_name(&hint, ext));
    write_private(&file, &answer.body).map_err(|e| e.to_string())?;
    open_with_system(&file.to_string_lossy());
    Ok(())
}

/// `dir/name`, or `dir/name (2).ext` etc. if that exists.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    (2..1000)
        .map(|n| dir.join(format!("{stem} ({n}).{ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// Writes a file only this user can read, in a folder only this user can open.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    std::fs::write(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Where opened files go: `$XDG_RUNTIME_DIR/unemployment-solver-giga` (memory only, private, emptied
/// at logout), else the app's cache folder.
pub fn opened_files_dir(cache_dir: Option<PathBuf>) -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|d| d.is_dir())
        .map(|d| d.join(OPENED_DIR_NAME))
        .or_else(|| cache_dir.map(|d| d.join("opened")))
        .unwrap_or_else(|| std::env::temp_dir().join(OPENED_DIR_NAME))
}

/// Where a download goes: the Downloads folder (else home), under the name WebKit suggests (the
/// server's `Content-Disposition`) or the URL's last segment, made plain and unique.
pub fn download_target(downloads: Option<PathBuf>, suggested: Option<&str>, url: &Url) -> PathBuf {
    let dir = downloads
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    let last = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or("download");
    let name = suggested.filter(|s| !s.is_empty()).unwrap_or(last);
    let ext: String = name
        .rsplit_once('.')
        .map(|(_, e)| e)
        .unwrap_or("bin")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    let ext = if ext.is_empty() {
        "bin".to_string()
    } else {
        ext
    };
    unique_path(&dir, &safe_file_name(name, &ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn only_the_exact_server_origin_stays() {
        let server = server_origin(43123);
        assert_eq!(
            classify(&u("http://127.0.0.1:43123/"), &server),
            LinkAction::Stay
        );
        assert_eq!(
            classify(&u("http://127.0.0.1:43123/api/export.csv?x=1#y"), &server),
            LinkAction::Stay
        );
        assert_eq!(classify(&u("about:blank"), &server), LinkAction::Stay);
        // Same host, other port; other host name for the same machine; https.
        for other in [
            "http://127.0.0.1:8787/",
            "http://localhost:43123/",
            "https://127.0.0.1:43123/",
        ] {
            assert_eq!(
                classify(&u(other), &server),
                LinkAction::OpenInBrowser,
                "{other}"
            );
        }
    }

    #[test]
    fn web_links_go_to_the_browser_and_the_rest_is_blocked() {
        let server = server_origin(43123);
        assert_eq!(
            classify(&u("https://www.linkedin.com/jobs/view/1"), &server),
            LinkAction::OpenInBrowser
        );
        assert_eq!(
            classify(&u("mailto:hr@example.com"), &server),
            LinkAction::OpenInBrowser
        );
        for bad in [
            "file:///etc/passwd",
            "data:text/html,<script>alert(1)</script>",
            "javascript:alert(1)",
            "tauri://localhost/index.html",
            "ipc://localhost/x",
            "about:config",
            "vscode://file/x",
        ] {
            assert_eq!(classify(&u(bad), &server), LinkAction::Block, "{bad}");
        }
    }

    #[test]
    fn file_names_are_plain() {
        assert_eq!(
            safe_file_name("/home/u/CVs/My CV (en).pdf", "pdf"),
            "My CV en.pdf"
        );
        assert_eq!(safe_file_name("../../etc/passwd", "pdf"), "passwd.pdf");
        assert_eq!(safe_file_name("..", "csv"), "file.csv");
        assert_eq!(safe_file_name("a.PDF", "pdf"), "a.PDF");
        assert_eq!(extension_for("application/pdf"), Some("pdf"));
        assert_eq!(extension_for("text/csv; charset=utf-8"), Some("csv"));
        assert_eq!(extension_for("text/html; charset=utf-8"), None);
    }

    #[test]
    fn downloads_get_a_free_name_in_the_folder() {
        let dir = std::env::temp_dir().join(format!("ao-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let url = u("http://127.0.0.1:1/api/export.csv");
        let first = download_target(Some(dir.clone()), None, &url);
        assert_eq!(first, dir.join("export.csv"));
        std::fs::write(&first, "x").unwrap();
        assert_eq!(
            download_target(Some(dir.clone()), None, &url),
            dir.join("export (2).csv")
        );
        assert_eq!(
            download_target(Some(dir.clone()), Some("applications_export.csv"), &url),
            dir.join("applications_export.csv")
        );
    }
}
