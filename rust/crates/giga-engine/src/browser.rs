//! The browser worker: one headless AI session that fills in a form or reads a page
//! (`core/browser_worker.py`). One runner per engine, chosen by name.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use giga_core::Result;
use giga_core::automation_config::AutomationConfig;
use giga_core::paths::Root;

use crate::agy::GuardCommand;
use crate::names::AiEngine;
use crate::process::ProcessSlot;
use crate::toolbox::Toolbox;

/// `TIMEOUT_EXIT`: the exit code reported when the worker ran out of time.
pub const TIMEOUT_EXIT: i32 = 124;
/// `SECURITY_STOP_EXIT`: the exit code reported when the tripwire stopped the worker.
pub const SECURITY_STOP_EXIT: i32 = 125;
/// `DEFAULT_TIMEOUT` (seconds).
pub const DEFAULT_TIMEOUT: u64 = 420;

/// `WorkerResult`: (exit code, the worker's final text, stderr plus any notes from the app).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkerResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Where to point Playwright: `(browser executable, address of an open login browser to attach to)`.
/// `Error::Runtime` when the profile is locked or no browser exists (`_playwright_target`).
pub type PlaywrightTarget = Arc<dyn Fn(&AutomationConfig) -> Result<(Option<String>, Option<String>)> + Send + Sync>;

/// `BrowserRunner`: runs one browser task on one AI engine.
pub trait BrowserRunner: Send + Sync {
    /// Run the task. `browser_engine` is "playwright_mcp" or "chrome" (not the AI engine).
    /// `Error::Runtime` if it cannot start (command not found, chrome on Antigravity, ...).
    fn run(
        &self,
        prompt: &str,
        screenshot_dir: &Path,
        browser_engine: &str,
        timeout_secs: Option<u64>,
        cfg: &AutomationConfig,
    ) -> Result<WorkerResult>;
}

/// `claude_browser_command(claude_bin, model, mcp_config)`: Playwright MCP from `mcp_config`, or the
/// Claude in Chrome extension when `None`.
pub fn claude_browser_command(claude_bin: &Path, model: &str, mcp_config: Option<&Path>) -> Vec<OsString> {
    let _ = (claude_bin, model, mcp_config);
    todo!("WP3: browser_worker.claude_browser_command")
}

/// The worker on Claude Code: `claude -p`, locked to Playwright MCP (or to Claude in Chrome).
pub struct ClaudeCodeRunner {
    pub root: Root,
    pub tools: Toolbox,
    pub slot: Arc<ProcessSlot>,
    pub target: PlaywrightTarget,
}

impl BrowserRunner for ClaudeCodeRunner {
    fn run(
        &self,
        prompt: &str,
        screenshot_dir: &Path,
        browser_engine: &str,
        timeout_secs: Option<u64>,
        cfg: &AutomationConfig,
    ) -> Result<WorkerResult> {
        let _ = (
            prompt,
            screenshot_dir,
            browser_engine,
            timeout_secs,
            cfg,
            &self.root,
            &self.tools,
            &self.slot,
            &self.target,
        );
        todo!("WP3: ClaudeCodeRunner.run")
    }
}

/// The worker on Antigravity: headless `agy`, locked down in three layers.
pub struct AntigravityRunner {
    pub root: Root,
    pub tools: Toolbox,
    pub slot: Arc<ProcessSlot>,
    pub target: PlaywrightTarget,
    pub guard: GuardCommand,
}

impl BrowserRunner for AntigravityRunner {
    fn run(
        &self,
        prompt: &str,
        screenshot_dir: &Path,
        browser_engine: &str,
        timeout_secs: Option<u64>,
        cfg: &AutomationConfig,
    ) -> Result<WorkerResult> {
        let _ = (
            prompt,
            screenshot_dir,
            browser_engine,
            timeout_secs,
            cfg,
            &self.root,
            &self.tools,
            &self.slot,
            &self.target,
            &self.guard,
        );
        todo!("WP3: AntigravityRunner.run")
    }
}

/// `make_runners(root, slot, playwright_target)`: one runner per engine.
pub fn make_runners(
    root: &Root,
    tools: &Toolbox,
    slot: Arc<ProcessSlot>,
    target: PlaywrightTarget,
    guard: GuardCommand,
) -> HashMap<AiEngine, Arc<dyn BrowserRunner>> {
    let mut runners: HashMap<AiEngine, Arc<dyn BrowserRunner>> = HashMap::new();
    runners.insert(
        AiEngine::Claude,
        Arc::new(ClaudeCodeRunner {
            root: root.clone(),
            tools: tools.clone(),
            slot: slot.clone(),
            target: target.clone(),
        }),
    );
    runners.insert(
        AiEngine::Antigravity,
        Arc::new(AntigravityRunner { root: root.clone(), tools: tools.clone(), slot, target, guard }),
    );
    runners
}

/// The timeout a runner uses: `int(timeout or cfg.get("apply_timeout_seconds") or DEFAULT_TIMEOUT)`.
pub fn effective_timeout(timeout_secs: Option<u64>, cfg: &AutomationConfig) -> u64 {
    match timeout_secs {
        Some(t) if t > 0 => t,
        _ => cfg.int_or("apply_timeout_seconds", DEFAULT_TIMEOUT as i64).max(0) as u64,
    }
}
