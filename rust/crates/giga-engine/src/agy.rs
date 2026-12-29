//! Antigravity sessions: the session files, the command, the output and the tripwire
//! (`engine.agy_settings`, `guard_hooks`, `write_agy_workspace`, `agy_command`, `agy_stdin`,
//! `parse_agy_output`, `tool_allowed`, `tool_violation`, `tripwire`, `forget_conversation`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::Value;

use giga_core::Result;

use crate::toolbox::Toolbox;

pub use crate::guard::{BLOCKED_PLAYWRIGHT_TOOLS, PLAYWRIGHT_SERVER};

/// The session folder inside the run folder; removed when the run ends.
pub const AGENTS_DIR: &str = ".agents";
/// The hook's name in `.agents/hooks.json`.
pub const HOOK_NAME: &str = "application-optimizer-guard";

/// `AGY_BROWSER_PREAMBLE`: told to the Antigravity browser worker before the shared playbooks, which
/// name Claude Code's tool names. Verbatim from core/engine.py (pinned by golden/prompts.json).
pub const AGY_BROWSER_PREAMBLE: &str = "ANTIGRAVITY SESSION RULES (READ FIRST):
- Your only tools are the Playwright MCP browser tools of the MCP server named `playwright`. Call them with `call_mcp_tool`, ServerName `playwright` and ToolName set to the Playwright tool, for example `browser_navigate`, `browser_snapshot`, `browser_click`, `browser_type`, `browser_fill_form`, `browser_select_option`, `browser_file_upload`, `browser_take_screenshot`, `browser_wait_for`, `browser_evaluate`.
- Where the instructions below say `mcp__playwright__<name>` or just `<name>`, they mean that Playwright tool through `call_mcp_tool`.
- Antigravity's own browser_* tools, the terminal, file reading and writing, web search and URL reading, subagents and every other MCP server are switched off for this session. Do not try them: they are denied.
- If a `browser_snapshot` result is too large and saved to a file, do NOT try `read_file` (it is denied). Use a compact read-only `browser_evaluate` DOM query or `browser_take_screenshot` instead.

";

/// How agy starts the guard hook: this binary with `agy-guard <mode>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardCommand {
    pub program: PathBuf,
    /// Arguments before the mode (normally just `agy-guard`).
    pub args: Vec<String>,
}

impl GuardCommand {
    /// The running binary (`std::env::current_exe()`) with `agy-guard`. The `giga` CLI and the desktop
    /// app both answer `agy-guard` before anything else.
    pub fn current_exe() -> std::io::Result<Self> {
        Ok(Self { program: std::env::current_exe()?, args: vec![crate::guard::SUBCOMMAND.to_string()] })
    }

    /// The shell command line for hooks.json: each part quoted like Python's `shlex.quote`.
    pub fn command_line(&self, browser: bool) -> String {
        let _ = browser;
        todo!("WP3: ' '.join(shlex.quote(part) for part in (program, *args, 'browser' | 'none'))")
    }
}

/// Python's `shlex.quote`.
pub fn shlex_quote(part: &str) -> String {
    let _ = part;
    todo!("WP3: shlex.quote")
}

/// Names of the user's global Antigravity MCP servers (`~/.gemini/config/mcp_config.json`; only the
/// names are read), sorted, without `playwright` and without names outside `[\w.-]+`.
pub fn global_mcp_servers(home: &Path) -> Vec<String> {
    let _ = home;
    todo!("WP3: engine._global_mcp_servers")
}

/// `agy_settings(browser)`: session-only settings (`--settings`); deny rules win over every allow rule.
pub fn agy_settings(home: &Path, browser: bool) -> Value {
    let _ = (home, browser);
    todo!("WP3: engine.agy_settings")
}

/// `guard_hooks(browser)`: the `.agents/hooks.json` content that runs the guard before every tool call.
pub fn guard_hooks(guard: &GuardCommand, browser: bool) -> Value {
    let _ = (guard, browser);
    todo!("WP3: engine.guard_hooks")
}

/// `write_agy_workspace(workspace, browser_mcp)`: write `.agents/` (hooks.json, mcp_config.json when
/// `browser_mcp` is given, else remove it, agy_settings.json). Returns the settings path.
pub fn write_agy_workspace(
    workspace: &Path,
    browser_mcp: Option<&Value>,
    guard: &GuardCommand,
    home: &Path,
) -> Result<PathBuf> {
    let _ = (workspace, browser_mcp, guard, home);
    todo!("WP3: engine.write_agy_workspace")
}

/// `remove_agy_workspace(workspace)`: delete `.agents/` (errors ignored).
pub fn remove_agy_workspace(workspace: &Path) {
    let _ = workspace;
    todo!("WP3: engine.remove_agy_workspace")
}

/// `agy_command(agy_bin, model, settings_path, timeout)`: headless agy reading one stream-json prompt
/// from stdin: `--input-format stream-json --output-format stream-json --model M --sandbox
/// --disable-slash-commands --settings S --print-timeout <max(1, timeout)>s`.
pub fn agy_command(agy_bin: &Path, model: &str, settings_path: &Path, timeout_secs: i64) -> Vec<OsString> {
    let _ = (agy_bin, model, settings_path, timeout_secs);
    todo!("WP3: engine.agy_command")
}

/// `agy_stdin(prompt)`: `{"event": "user", "message": {"content": prompt}}` + newline (Python JSON).
pub fn agy_stdin(prompt: &str) -> String {
    let _ = prompt;
    todo!("WP3: engine.agy_stdin")
}

/// What one agy run reported (`AgyResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgyResult {
    pub text: String,
    pub status: String,
    pub error: String,
    pub conversation_id: String,
    /// Forbidden tools that completed.
    pub violations: Vec<String>,
}

impl AgyResult {
    pub fn ok(&self) -> bool {
        self.status == "SUCCESS"
    }
}

/// `tool_allowed(name, params, browser)`: only `call_mcp_tool` on the playwright server, not a blocked
/// tool, and only in a browser session.
pub fn tool_allowed(name: &str, params: Option<&Value>, browser: bool) -> bool {
    let _ = (name, params, browser);
    todo!("WP3: engine.tool_allowed")
}

/// `tool_violation(event, browser)`: a tool step that finished although it is not allowed, as a short
/// description (`"run_command"`, `"call_mcp_tool planning/get_today"`), else "". Steps with an
/// `error` in their tool info were denied, so they are not violations.
pub fn tool_violation(event: &Value, browser: bool) -> String {
    let _ = (event, browser);
    todo!("WP3: engine.tool_violation")
}

/// `parse_agy_output(stdout, browser)`: the final response (or the joined text deltas), status, error,
/// conversation id and violations. Accepts `--output-format json` too.
pub fn parse_agy_output(stdout: &str, browser: bool) -> AgyResult {
    let _ = (stdout, browser);
    todo!("WP3: engine.parse_agy_output")
}

/// `tripwire(violations, browser)`: the third layer. Fed every stdout line; returns true (stop now)
/// when a forbidden tool completed, and records it.
#[derive(Debug, Default)]
pub struct Tripwire {
    pub browser: bool,
    pub violations: Vec<String>,
}

impl Tripwire {
    pub fn new(browser: bool) -> Self {
        Self { browser, violations: Vec::new() }
    }

    /// One stdout line. True: kill the process group now.
    pub fn watch(&mut self, line: &str) -> bool {
        let _ = line;
        todo!("WP3: engine.tripwire.watch")
    }
}

/// `forget_conversation(agy_bin, conversation_id, cfg)`: `agy conversations clean --yes <id>` (60 s,
/// stdin/out/err null) unless `agy_keep_conversations` is set or the id is not `[0-9a-fA-F-]{8,64}`.
pub fn forget_conversation(tools: &Toolbox, agy_bin: &Path, conversation_id: &str, keep: bool) {
    let _ = (tools, agy_bin, conversation_id, keep);
    todo!("WP3: engine.forget_conversation")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// golden/prompts.json "agy_browser_preamble" (generated from core/engine.py).
    #[test]
    fn preamble_is_verbatim() {
        let golden: serde_json::Value =
            serde_json::from_str(include_str!("../../../parity/golden/prompts.json")).expect("golden/prompts.json");
        assert_eq!(golden["agy_browser_preamble"].as_str(), Some(AGY_BROWSER_PREAMBLE));
    }
}
