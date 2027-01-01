//! The browser worker: one headless AI session that fills in a form or reads a page
//! (`core/browser_worker.py`). One runner per engine, chosen by name.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use giga_core::automation_config::AutomationConfig;
use giga_core::paths::Root;
use giga_core::text::py_strip;
use giga_core::{Error, Result};

use crate::agy::{
    AGY_BROWSER_PREAMBLE, GuardCommand, Tripwire, agy_command, agy_stdin, forget_conversation, parse_agy_output,
    remove_agy_workspace, write_agy_workspace,
};
use crate::choice::agy_model;
use crate::mcp::{playwright_mcp_server, write_playwright_mcp_config};
use crate::names::AiEngine;
use crate::process::{CommandSpec, ProcessSlot, RunningChild, Stopped, StreamOutcome, run_streaming};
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
    let mut cmd: Vec<OsString> = vec![claude_bin.into(), "-p".into(), "--model".into(), model.into()];
    let allowed = match mcp_config {
        // --strict-mcp-config keeps the built-in Claude in Chrome server and drops the user's own ones.
        None => {
            cmd.extend(["--chrome".into(), "--strict-mcp-config".into()]);
            "mcp__claude-in-chrome__*"
        }
        Some(path) => {
            cmd.extend(["--mcp-config".into(), path.into(), "--strict-mcp-config".into()]);
            "mcp__playwright__*"
        }
    };
    cmd.extend([
        // No built-in tools at all: no shell, no files, no web fetch.
        "--tools".into(),
        "".into(),
        "--allowedTools".into(),
        allowed.into(),
        // Deny everything not allowed above, without asking (never bypassPermissions).
        "--permission-mode".into(),
        "dontAsk".into(),
        "--no-session-persistence".into(),
    ]);
    cmd
}

/// `_browser_engine(engine)`: `(engine or "playwright_mcp").strip().lower()`.
fn browser_engine_name(engine: &str) -> String {
    let name = if engine.is_empty() { "playwright_mcp" } else { engine };
    py_strip(name).to_lowercase()
}

/// Runs the worker with the prompt on stdin, registered in `slot` while it runs, and forgets it after.
fn run_in_slot(
    slot: &ProcessSlot,
    spec: &CommandSpec,
    stdin: &str,
    cwd: &Path,
    wall: Duration,
    on_line: Option<&mut (dyn FnMut(&str) -> bool + Send)>,
    forget_any: bool,
) -> Result<StreamOutcome> {
    let pid = Cell::new(None);
    let on_start = |child: RunningChild| {
        pid.set(Some(child.pid));
        slot.started(child);
    };
    let outcome = run_streaming(spec, stdin, cwd, wall, on_line, Some(&on_start));
    slot.finished(if forget_any { None } else { pid.get() });
    Ok(outcome?)
}

/// The worker on Claude Code: `claude -p`, locked to Playwright MCP (or to Claude in Chrome).
pub struct ClaudeCodeRunner {
    pub root: Root,
    pub tools: Toolbox,
    pub slot: Arc<ProcessSlot>,
    pub target: PlaywrightTarget,
    /// The app's own binary, run as the hook that keeps the worker out of Gmail's settings and the
    /// Google account while it may use Gmail (`email_codes`, `email_applications`); `None`: no hook.
    pub guard: Option<GuardCommand>,
}

/// `--settings` for a Claude Code worker that may open Gmail: a PreToolUse hook on Playwright's
/// navigation tools, `<guard> claude` (see `guard::decide_claude`).
pub fn claude_hook_settings(guard: &GuardCommand) -> String {
    serde_json::json!({"hooks": {"PreToolUse": [{
        "matcher": crate::guard::CLAUDE_NAVIGATION_TOOLS.join("|"),
        "hooks": [{"type": "command", "command": guard.command_line_for("claude"), "timeout": 15}],
    }]}})
    .to_string()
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
        let Some(claude_bin) = self.tools.find_engine(AiEngine::Claude) else {
            return Err(Error::runtime("`claude` CLI not found in PATH."));
        };
        let timeout = effective_timeout(timeout_secs, cfg);
        let mut mcp_config = None;
        if browser_engine_name(browser_engine) != "chrome" {
            let (browser_exe, cdp_endpoint) = (self.target)(cfg)?;
            mcp_config = Some(write_playwright_mcp_config(
                &self.root,
                browser_exe.as_deref(),
                screenshot_dir,
                cfg.flag("headless"),
                cdp_endpoint.as_deref(),
            )?);
        }
        let mut argv = claude_browser_command(&claude_bin, &cfg.model(), mcp_config.as_deref());
        if let Some(guard) =
            self.guard.as_ref().filter(|_| mcp_config.is_some() && (cfg.email_codes() || cfg.email_applications()))
        {
            argv.extend(["--settings".into(), claude_hook_settings(guard).into()]);
        }
        let spec = CommandSpec::from_argv(argv, self.tools.env.clone());
        // Its own process group, so Stop and timeouts end the browser too; cwd is the run folder,
        // because Playwright only reads and uploads files below it.
        let out = run_in_slot(&self.slot, &spec, prompt, screenshot_dir, Duration::from_secs(timeout), None, false)?;
        if out.stopped == Stopped::Timeout {
            let note = format!("\nTimed out after {timeout}s waiting for Claude browser worker.");
            return Ok(WorkerResult { code: TIMEOUT_EXIT, stdout: out.stdout, stderr: out.stderr + &note });
        }
        Ok(WorkerResult { code: out.code, stdout: out.stdout, stderr: out.stderr })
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
        if browser_engine_name(browser_engine) == "chrome" {
            return Err(Error::runtime(
                "The Chrome extension engine needs Claude Code. With Antigravity, use the Playwright browser.",
            ));
        }
        let Some(agy_bin) = self.tools.find_engine(AiEngine::Antigravity) else {
            return Err(Error::runtime("`agy` CLI not found in PATH."));
        };
        let model = agy_model(cfg, &cfg.model(), false);
        let timeout = effective_timeout(timeout_secs, cfg);

        let (browser_exe, cdp_endpoint) = (self.target)(cfg)?;
        // No element boxes in Antigravity's page snapshots: they make every snapshot bigger, and agy
        // puts a result that is too big into a file, which this worker may not read.
        let server = playwright_mcp_server(
            &self.root,
            browser_exe.as_deref(),
            screenshot_dir,
            cfg.flag("headless"),
            cdp_endpoint.as_deref(),
            false,
        )?;
        // Layers 1 and 2: deny rules and the guard hook, in the run folder's own .agents/.
        let home = self.tools.env.home();
        let run = || -> Result<(StreamOutcome, Vec<String>)> {
            let settings = write_agy_workspace(screenshot_dir, Some(&server), &self.guard, &home)?;
            let argv = agy_command(&agy_bin, &model, &settings, i64::try_from(timeout).unwrap_or(i64::MAX));
            let spec = CommandSpec::from_argv(argv, self.tools.env.clone());
            // Layer 3: the tripwire reads every event as it arrives and stops the run on a forbidden tool.
            let mut wire = Tripwire::new(true);
            let mut watch = |line: &str| wire.watch(line);
            let stdin = agy_stdin(&format!("{AGY_BROWSER_PREAMBLE}{prompt}"));
            let wall = Duration::from_secs(timeout.saturating_add(30));
            let out = run_in_slot(&self.slot, &spec, &stdin, screenshot_dir, wall, Some(&mut watch), true)?;
            Ok((out, wire.violations))
        };
        let result = run();
        self.slot.finished(None);
        remove_agy_workspace(screenshot_dir);
        let (out, violations) = result?;
        let res = parse_agy_output(&out.stdout, true);
        forget_conversation(&self.tools, &agy_bin, &res.conversation_id, cfg.flag("agy_keep_conversations"));

        let mut notes: Vec<String> = Vec::new();
        if !res.error.is_empty() {
            let status = if res.status.is_empty() { "ERROR" } else { res.status.as_str() };
            notes.push(format!("[Antigravity {status}] {}", res.error));
        }
        let join = |stderr: &str, notes: &[String]| {
            let all: Vec<&str> = std::iter::once(stderr).chain(notes.iter().map(String::as_str)).collect();
            py_strip(&all.join("\n")).to_string()
        };
        if !violations.is_empty() {
            notes.push(format!(
                "SECURITY STOP: the worker used a tool it is not allowed to use ({}).",
                violations.join(", ")
            ));
            return Ok(WorkerResult {
                code: SECURITY_STOP_EXIT,
                stdout: String::new(),
                stderr: join(&out.stderr, &notes),
            });
        }
        let mut code = out.code;
        if out.stopped == Stopped::Timeout {
            notes.push(format!("Timed out after {timeout}s waiting for the Antigravity browser worker."));
            code = TIMEOUT_EXIT;
        } else if out.stopped == Stopped::ByWatcher || (code != 0 && res.text.is_empty()) {
            notes.push(format!("agy exited with code {code}."));
        }
        Ok(WorkerResult { code, stdout: res.text, stderr: join(&out.stderr, &notes) })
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
            guard: Some(guard.clone()),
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
