//! Playwright MCP, finding the browser, the login browser and the preflight check
//! (`core/mcp_config.py`).

use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use giga_core::Result;
use giga_core::automation_config::AutomationConfig;
use giga_core::childenv::is_executable;
use giga_core::config::Profile;
use giga_core::jsonfile::atomic_write_json;
use giga_core::paths::Root;
use giga_core::pyjson::truthy;
use giga_core::text::py_strip;

use crate::process::{CommandSpec, spawn_detached};
use crate::status::{BrowserProfileCheck, CdpCheck, CvCheck, EngineStatus, Preflight, ToolCheck};
use crate::toolbox::Toolbox;

/// `DEFAULT_CDP_PORT`: the login browser's remote-debugging port, which the worker attaches to.
pub const DEFAULT_CDP_PORT: u16 = 9333;
/// `DEFAULT_LOGIN_URLS`: one tab per site the worker needs signed in. Gmail is there so the worker can
/// read verification codes that sites email to the candidate (`email_codes`).
pub const DEFAULT_LOGIN_URLS: [&str; 5] = [
    "https://www.linkedin.com/login",
    "https://www.kariyer.net/aday/giris",
    "https://secure.indeed.com/auth",
    "https://mail.google.com/mail/u/0/",
    "https://kariyer.baykartech.com/",
];

/// `DEFAULT_BROWSER_CANDIDATES` (`~` is HOME).
pub fn default_browser_candidates(home: &Path) -> Vec<String> {
    vec![
        "/usr/bin/brave".into(),
        home.join(".local/bin/brave-browser").to_string_lossy().into_owned(),
        "/usr/bin/chromium".into(),
        "/usr/bin/google-chrome".into(),
    ]
}

/// Python's `Path(p).resolve()` (strict=False): the longest existing part is canonicalised, the
/// rest is appended as it is.
pub fn resolve(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|cwd| cwd.join(path)).unwrap_or_else(|_| path.to_path_buf())
    };
    if let Ok(real) = absolute.canonicalize() {
        return real;
    }
    let mut rest = Vec::new();
    let mut base = absolute.as_path();
    while let Some(parent) = base.parent() {
        if let Some(name) = base.file_name() {
            rest.push(name.to_os_string());
        }
        if let Ok(real) = parent.canonicalize() {
            return rest.iter().rev().fold(real, |acc, part| acc.join(part));
        }
        base = parent;
    }
    absolute
}

/// `get_profile_dir(root)`: `<root, resolved>/data/browser_profile`.
pub fn profile_dir(root: &Root) -> PathBuf {
    resolve(root.dir()).join("data").join("browser_profile")
}

/// `get_mcp_config_path(root)`: `<root, resolved>/data/playwright_mcp_config.json`.
pub fn mcp_config_path(root: &Root) -> PathBuf {
    resolve(root.dir()).join("data").join("playwright_mcp_config.json")
}

/// `Path(p).expanduser()` with this process's HOME (as the Python app does).
fn expand_user(path: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match (path, home) {
        ("~", Some(home)) => home,
        (p, Some(home)) if p.starts_with("~/") => home.join(&p[2..]),
        (p, _) => PathBuf::from(p),
    }
}

/// `find_browser_executable(preferred)`: the preferred browser (as a path or a name on PATH), the
/// candidates, then Playwright's cached Chromium builds (newest first). The path is resolved.
pub fn find_browser_executable(tools: &Toolbox, preferred: &str) -> Option<String> {
    let home = tools.env.home();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if !preferred.is_empty() {
        candidates.push(tools.env.expand_user(preferred));
        if let Some(found) = tools.which(preferred) {
            candidates.push(found);
        }
    }
    candidates.extend(default_browser_candidates(&home).iter().map(|c| tools.env.expand_user(c)));
    if let Some(found) = candidates.iter().find(|c| is_executable(c)) {
        return Some(resolve(found).to_string_lossy().into_owned());
    }
    let cache = home.join(".cache").join("ms-playwright");
    let cache = glob::Pattern::escape(&cache.to_string_lossy());
    let mut matches: Vec<String> = Vec::new();
    for linux in ["chrome-linux", "chrome-linux64"] {
        if let Ok(paths) = glob::glob(&format!("{cache}/chromium-*/{linux}/chrome")) {
            matches.extend(paths.flatten().map(|p| p.to_string_lossy().into_owned()));
        }
    }
    matches.sort();
    matches.dedup();
    matches
        .iter()
        .rev()
        .find(|m| is_executable(Path::new(m)))
        .map(|m| resolve(Path::new(m)).to_string_lossy().into_owned())
}

/// `os.kill(pid, 0)`: Ok if the process exists, else the error number.
#[allow(unsafe_code)]
fn probe_pid(pid: i64) -> Result<(), i32> {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return Err(libc::ESRCH);
    };
    // SAFETY: signal 0 only checks that the process exists and may be signalled; nothing is sent.
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 { Ok(()) } else { Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::ESRCH)) }
}

/// `is_profile_locked(profile_dir)`: whether Chromium's `SingletonLock` is held by a live process,
/// and why (the exact messages are shown on the page).
pub fn is_profile_locked(profile_dir: &Path) -> (bool, String) {
    let lock = profile_dir.join("SingletonLock");
    let Ok(meta) = std::fs::symlink_metadata(&lock) else {
        return (false, String::new());
    };
    if !meta.file_type().is_symlink() {
        return (true, "Browser profile SingletonLock is present.".to_string());
    }
    let Ok(target) = std::fs::read_link(&lock) else {
        return (true, "Browser profile lockfile exists and could not be inspected.".to_string());
    };
    let target = target.to_string_lossy().into_owned();
    // Chromium writes "<hostname>-<pid>" as the symlink target on Linux.
    if let Some((_, pid_text)) = target.rsplit_once('-')
        && !pid_text.is_empty()
        && pid_text.chars().all(|c| c.is_ascii_digit())
        && let Ok(pid) = pid_text.parse::<i64>()
    {
        return match probe_pid(pid) {
            Ok(()) => (true, format!("Browser profile is currently held by active PID {pid} ({target}).")),
            // A stale symlink left after an unclean browser exit; Chromium cleans it on launch.
            Err(e) if e == libc::ESRCH => (false, String::new()),
            Err(_) => (true, format!("Browser profile is held by PID {pid} ({target}).")),
        };
    }
    (true, format!("Browser profile lockfile exists ({target})."))
}

/// `detect_cdp_endpoint(port)`: `http://127.0.0.1:<port>` if a Chromium CDP endpoint answers
/// `/json/version` with a `webSocketDebuggerUrl` within 0.5 s.
pub fn detect_cdp_endpoint(port: u16) -> Option<String> {
    let body = http_get_local(port, "/json/version", Duration::from_millis(500))?;
    let data: Value = serde_json::from_slice(&body).ok()?;
    data.get("webSocketDebuggerUrl").is_some_and(truthy).then(|| format!("http://127.0.0.1:{port}"))
}

/// A plain HTTP/1.1 GET to 127.0.0.1 (never anywhere else): the body when the answer is 200.
/// `timeout` applies to connecting and to each read, as Python's `urlopen(timeout=...)`.
fn http_get_local(port: u16, path: &str, timeout: Duration) -> Option<Vec<u8>> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: Python-urllib/3.12\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    let started = Instant::now();
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
        // A CDP answer is a few hundred bytes; never read for long or much.
        if raw.len() > 1 << 20 || started.elapsed() > timeout * 4 {
            break;
        }
        if let Some(body) = complete_body(&raw, false) {
            return body;
        }
    }
    complete_body(&raw, true).flatten()
}

/// Once the whole answer is in: `Some(Some(body))` for a 200, `Some(None)` for anything else, `None`
/// while more bytes are needed (`eof`: the server has closed the connection).
fn complete_body(raw: &[u8], eof: bool) -> Option<Option<Vec<u8>>> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let body = &raw[split + 4..];
    let ok = head.lines().next().is_some_and(|status| status.split_whitespace().nth(1) == Some("200"));
    let header = |name: &str| {
        head.lines()
            .skip(1)
            .find_map(|l| l.split_once(':').filter(|(k, _)| k.trim() == name).map(|(_, v)| v.trim().to_string()))
    };
    if header("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
        let mut out = Vec::new();
        let mut rest = body;
        loop {
            let line_end = rest.windows(2).position(|w| w == b"\r\n")?;
            let size_text = String::from_utf8_lossy(&rest[..line_end]);
            let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16).ok()?;
            rest = &rest[line_end + 2..];
            if size == 0 {
                return Some(ok.then_some(out));
            }
            if rest.len() < size + 2 {
                return None;
            }
            out.extend_from_slice(&rest[..size]);
            rest = &rest[size + 2..];
        }
    }
    if let Some(len) = header("content-length").and_then(|v| v.parse::<usize>().ok()) {
        if body.len() < len {
            return None;
        }
        return Some(ok.then(|| body[..len].to_vec()));
    }
    // No length: the body ends when the server closes the connection.
    eof.then(|| ok.then(|| body.to_vec()))
}

/// `playwright_mcp_server(...)`: the `npx -y @playwright/mcp@latest ...` entry, shared by both engines.
/// Creates the browser profile and screenshot folders.
pub fn playwright_mcp_server(
    root: &Root,
    browser_exe: Option<&str>,
    screenshot_dir: &Path,
    headless: bool,
    cdp_endpoint: Option<&str>,
    snapshot_boxes: bool,
) -> Result<Value> {
    let profile = profile_dir(root);
    std::fs::create_dir_all(&profile)?;
    let shot_dir = resolve(screenshot_dir);
    std::fs::create_dir_all(&shot_dir)?;
    let mut args: Vec<String> = vec!["-y".into(), "@playwright/mcp@latest".into(), "--caps".into(), "vision".into()];
    if snapshot_boxes {
        args.push("--snapshot-boxes".into());
    }
    args.extend([
        "--output-dir".into(),
        shot_dir.to_string_lossy().into_owned(),
        "--viewport-size".into(),
        "1366x900".into(),
        "--image-responses".into(),
        "allow".into(),
    ]);
    match cdp_endpoint.filter(|e| !e.is_empty()) {
        // Attach to the already-open, signed-in login browser (no profile lock conflict).
        Some(endpoint) => args.extend(["--cdp-endpoint".into(), endpoint.to_string()]),
        None => {
            args.extend(["--user-data-dir".into(), profile.to_string_lossy().into_owned()]);
            if let Some(exe) = browser_exe.filter(|e| !e.is_empty()) {
                args.extend(["--executable-path".into(), resolve(&expand_user(exe)).to_string_lossy().into_owned()]);
            }
            if headless {
                args.push("--headless".into());
            }
        }
    }
    Ok(json!({"command": "npx", "args": args}))
}

/// `write_playwright_mcp_config(...)`: `data/playwright_mcp_config.json` with only the playwright server.
pub fn write_playwright_mcp_config(
    root: &Root,
    browser_exe: Option<&str>,
    screenshot_dir: &Path,
    headless: bool,
    cdp_endpoint: Option<&str>,
) -> Result<PathBuf> {
    let server = playwright_mcp_server(root, browser_exe, screenshot_dir, headless, cdp_endpoint, true)?;
    let path = mcp_config_path(root);
    atomic_write_json(&path, &json!({"mcpServers": {"playwright": server}}))?;
    Ok(path)
}

/// `launch_login_browser(root, preferred_browser, urls)`: a detached visible browser with the app's
/// profile and CDP on 127.0.0.1:9333. The answer's keys vary (`ok`, `locked`, `pid`, `browser`,
/// `profile_dir`, `urls`, `error`), so it is a JSON object. Only `http(s)://` addresses are passed on.
pub fn launch_login_browser(
    tools: &Toolbox,
    root: &Root,
    preferred_browser: &str,
    urls: Option<&[Value]>,
) -> Map<String, Value> {
    let profile = profile_dir(root);
    let _ = std::fs::create_dir_all(&profile);
    let profile_text = profile.to_string_lossy().into_owned();
    let answer = |v: Value| match v {
        Value::Object(map) => map,
        _ => Map::new(),
    };

    let (locked, reason) = is_profile_locked(&profile);
    if locked {
        return answer(json!({
            "ok": false,
            "locked": true,
            "profile_dir": profile_text,
            "error": format!("{reason} Close the existing browser/automation session before opening the login browser."),
        }));
    }
    let Some(browser) = find_browser_executable(tools, preferred_browser) else {
        return answer(json!({
            "ok": false,
            "locked": false,
            "profile_dir": profile_text,
            "error": "No Brave/Chromium browser executable found on this machine.",
        }));
    };

    // Only web addresses: anything else (such as "--gpu-launcher=...") would reach the browser as a switch.
    let given: Vec<Value> = match urls {
        Some(list) if !list.is_empty() => list.to_vec(),
        _ => DEFAULT_LOGIN_URLS.iter().map(|u| json!(u)).collect(),
    };
    let mut targets: Vec<String> = given
        .iter()
        .filter_map(Value::as_str)
        .map(py_strip)
        .filter(|u| {
            let lower = u.to_lowercase();
            lower.starts_with("http://") || lower.starts_with("https://")
        })
        .map(str::to_string)
        .collect();
    if targets.is_empty() {
        targets = DEFAULT_LOGIN_URLS.iter().map(|u| u.to_string()).collect();
    }

    let mut argv: Vec<OsString> = vec![
        browser.clone().into(),
        format!("--user-data-dir={profile_text}").into(),
        format!("--remote-debugging-port={DEFAULT_CDP_PORT}").into(),
        "--remote-debugging-address=127.0.0.1".into(),
        "--remote-allow-origins=*".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
    ];
    argv.extend(targets.iter().map(OsString::from));
    match spawn_detached(&CommandSpec::from_argv(argv, tools.env.clone())) {
        Ok(pid) => answer(json!({
            "ok": true,
            "locked": false,
            "pid": pid,
            "browser": browser,
            "profile_dir": profile_text,
            "urls": targets,
        })),
        Err(e) => answer(json!({
            "ok": false,
            "locked": false,
            "browser": browser,
            "profile_dir": profile_text,
            "error": format!("Failed to launch login browser: {e}"),
        })),
    }
}

/// `_collect_profile_cvs(profile)`: `master_cv`, then every path under `cvs`, without repeats.
fn collect_profile_cvs(profile: &Profile) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let mut add = |value: &Value| {
        if let Value::String(s) = value
            && !py_strip(s).is_empty()
            && !paths.contains(s)
        {
            paths.push(s.clone());
        }
    };
    if let Some(master) = profile.get("master_cv") {
        add(master);
    }
    if let Some(Value::Object(cvs)) = profile.get("cvs") {
        for tier in cvs.values() {
            match tier {
                Value::Object(tracks) => tracks.values().for_each(&mut add),
                other => add(other),
            }
        }
    }
    paths
}

/// `_profile_has_cookies(profile_dir)`.
fn profile_has_cookies(profile_dir: &Path) -> bool {
    if !profile_dir.is_dir() {
        return false;
    }
    ["Default/Cookies", "Default/Network/Cookies", "Profile 1/Cookies", "Profile 1/Network/Cookies"]
        .iter()
        .any(|p| std::fs::metadata(profile_dir.join(p)).is_ok_and(|m| m.is_file() && m.len() > 0))
}

/// `preflight_check(root, profile, preferred_browser, automation_cfg)`.
pub fn preflight_check(
    tools: &Toolbox,
    engine: EngineStatus,
    root: &Root,
    profile: &Profile,
    preferred_browser: &str,
    cfg: &AutomationConfig,
) -> Preflight {
    let find = |preferred: &str| find_browser_executable(tools, preferred);
    let cdp = || detect_cdp_endpoint(DEFAULT_CDP_PORT);
    preflight_check_with(tools, engine, root, profile, preferred_browser, cfg, &cdp, &find)
}

/// [`preflight_check`] with the CDP probe and the browser search given (tests pass fakes, so they
/// never reach the login browser's port or depend on the browsers of the computer).
#[allow(clippy::too_many_arguments)]
pub fn preflight_check_with(
    tools: &Toolbox,
    engine: EngineStatus,
    root: &Root,
    profile: &Profile,
    preferred_browser: &str,
    cfg: &AutomationConfig,
    cdp_probe: &dyn Fn() -> Option<String>,
    find_browser: &dyn Fn(&str) -> Option<String>,
) -> Preflight {
    let _ = cfg; // the engine status was made from it by the caller
    let claude = tools.find_engine(crate::names::AiEngine::Claude);
    let npx = tools.which("npx");
    let browser = find_browser(preferred_browser);
    let profile_path = profile_dir(root);
    let exists = profile_path.is_dir();
    let has_cookies = profile_has_cookies(&profile_path);
    let (locked, lock_reason) = is_profile_locked(&profile_path);
    let cdp = cdp_probe();

    let cv_paths = collect_profile_cvs(profile);
    let missing: Vec<String> = cv_paths.iter().filter(|p| !Path::new(p).is_file()).cloned().collect();
    let existing = cv_paths.len() - missing.len();
    let cvs_ok = !cv_paths.is_empty() && missing.is_empty();

    let mut warnings = engine.warnings.clone();
    if npx.is_none() {
        warnings.push("`npx` binary not found in PATH (required for @playwright/mcp).".into());
    }
    if browser.is_none() {
        warnings.push("No Brave or Chromium executable found.".into());
    }
    if !has_cookies {
        warnings.push(
            "Persistent browser profile has no saved session cookies yet — open the Login Browser and sign in to LinkedIn and Kariyer.net once."
                .into(),
        );
    }
    if locked && cdp.is_none() {
        warnings.push(format!(
            "{lock_reason} Close that Brave window and re-open it via 'Login Browser' (which enables live CDP attach on port {DEFAULT_CDP_PORT}) — OR leave it closed for Playwright MCP to launch automatically."
        ));
    }
    if !missing.is_empty() {
        warnings.push(format!("{} configured CV PDF file(s) missing on disk.", missing.len()));
    }

    let path_text = |p: &Option<PathBuf>| p.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let browser_ok = browser.is_some();
    let cdp_active = cdp.is_some();
    Preflight {
        ready: engine.ok && npx.is_some() && browser_ok && cvs_ok,
        claude: ToolCheck { ok: claude.is_some(), path: path_text(&claude) },
        npx: ToolCheck { ok: npx.is_some(), path: path_text(&npx) },
        browser: ToolCheck { ok: browser_ok, path: browser.unwrap_or_default() },
        cdp: CdpCheck { active: cdp_active, endpoint: cdp.unwrap_or_default() },
        browser_profile: BrowserProfileCheck {
            exists,
            has_cookies,
            locked: locked && !cdp_active,
            lock_reason: if cdp_active { String::new() } else { lock_reason },
            path: profile_path.to_string_lossy().into_owned(),
        },
        cvs: CvCheck { ok: cvs_ok, total: cv_paths.len() as i64, existing: existing as i64, missing },
        engine,
        warnings,
    }
}
