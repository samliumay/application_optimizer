//! Playwright MCP, finding the browser, the login browser and the preflight check
//! (`core/mcp_config.py`).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use giga_core::Result;
use giga_core::automation_config::AutomationConfig;
use giga_core::config::Profile;
use giga_core::paths::Root;

use crate::status::{EngineStatus, Preflight};
use crate::toolbox::Toolbox;

/// `DEFAULT_CDP_PORT`: the login browser's remote-debugging port, which the worker attaches to.
pub const DEFAULT_CDP_PORT: u16 = 9333;
/// `DEFAULT_LOGIN_URLS`.
pub const DEFAULT_LOGIN_URLS: [&str; 2] = ["https://www.linkedin.com/login", "https://www.kariyer.net/aday/giris"];

/// `DEFAULT_BROWSER_CANDIDATES` (`~` is HOME).
pub fn default_browser_candidates(home: &Path) -> Vec<String> {
    vec![
        "/usr/bin/brave".into(),
        home.join(".local/bin/brave-browser").to_string_lossy().into_owned(),
        "/usr/bin/chromium".into(),
        "/usr/bin/google-chrome".into(),
    ]
}

/// `find_browser_executable(preferred)`: the preferred browser (as a path or a name on PATH), the
/// candidates, then Playwright's cached Chromium builds (newest first). The path is resolved.
pub fn find_browser_executable(tools: &Toolbox, preferred: &str) -> Option<String> {
    let _ = (tools, preferred);
    todo!("WP3: mcp_config.find_browser_executable")
}

/// `is_profile_locked(profile_dir)`: whether Chromium's `SingletonLock` is held by a live process,
/// and why (the exact messages are shown on the page).
pub fn is_profile_locked(profile_dir: &Path) -> (bool, String) {
    let _ = profile_dir;
    todo!("WP3: mcp_config.is_profile_locked")
}

/// `detect_cdp_endpoint(port)`: `http://127.0.0.1:<port>` if a Chromium CDP endpoint answers
/// `/json/version` with a `webSocketDebuggerUrl` within 0.5 s.
pub fn detect_cdp_endpoint(port: u16) -> Option<String> {
    let _ = port;
    todo!("WP3: mcp_config.detect_cdp_endpoint")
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
    let _ = (root, browser_exe, screenshot_dir, headless, cdp_endpoint, snapshot_boxes);
    todo!("WP3: mcp_config.playwright_mcp_server")
}

/// `write_playwright_mcp_config(...)`: `data/playwright_mcp_config.json` with only the playwright server.
pub fn write_playwright_mcp_config(
    root: &Root,
    browser_exe: Option<&str>,
    screenshot_dir: &Path,
    headless: bool,
    cdp_endpoint: Option<&str>,
) -> Result<PathBuf> {
    let _ = (root, browser_exe, screenshot_dir, headless, cdp_endpoint);
    todo!("WP3: mcp_config.write_playwright_mcp_config")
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
    let _ = (tools, root, preferred_browser, urls);
    todo!("WP3: mcp_config.launch_login_browser")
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
    let _ = (tools, engine, root, profile, preferred_browser, cfg);
    todo!("WP3: mcp_config.preflight_check")
}
