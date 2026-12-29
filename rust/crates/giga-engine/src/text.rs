//! Text-only calls with no tools at all (`claude_helper._run_claude_code`, `engine.run_agy_text`).
//!
//! * Claude Code: `claude -p --model M --tools "" --strict-mcp-config --permission-mode dontAsk
//!   --no-session-persistence`, prompt on stdin.
//! * Antigravity: in an empty temporary folder (`ao-agy-*`), deny rules for every tool and the guard in
//!   deny-all mode, `timeout + 60` seconds (agy starts slower), the conversation deleted afterwards.

use std::sync::Arc;

use giga_core::Result;
use giga_core::ai::TextModel;
use giga_core::automation_config::AutomationConfig;

use crate::agy::GuardCommand;
use crate::toolbox::Toolbox;

/// `_run_claude_code(prompt, model, timeout)`. `Error::Runtime` with Python's messages:
/// "`claude` CLI not found in PATH. Install Claude Code or check PATH." and
/// "Claude CLI failed (code N): <first 400 chars of stderr or stdout>".
pub fn run_claude_text(tools: &Toolbox, prompt: &str, model: &str, timeout_secs: u64) -> Result<String> {
    let _ = (tools, prompt, model, timeout_secs);
    todo!("WP3: claude_helper._run_claude_code")
}

/// `run_agy_text(prompt, model, timeout, cfg)`. `Error::Runtime` with Python's messages (not found,
/// "Antigravity used a tool it is not allowed to use (...); stopped.", timed out, failed).
pub fn run_agy_text(
    tools: &Toolbox,
    guard: &GuardCommand,
    prompt: &str,
    model: &str,
    timeout_secs: u64,
    cfg: &AutomationConfig,
) -> Result<String> {
    let _ = (tools, guard, prompt, model, timeout_secs, cfg);
    todo!("WP3: engine.run_agy_text")
}

/// The real [`TextModel`]: reads the automation config on every call (`ai.current_config()`), picks
/// the engine (`choose`) and runs the call there (Antigravity gets `timeout + 60`).
pub struct EngineTextModel {
    pub tools: Toolbox,
    pub guard: GuardCommand,
    pub config: Arc<dyn Fn() -> AutomationConfig + Send + Sync>,
}

impl TextModel for EngineTextModel {
    fn complete(&self, prompt: &str, claude_model: &str, timeout_secs: u64) -> Result<String> {
        let _ = (prompt, claude_model, timeout_secs);
        todo!("WP3: claude_helper._run_claude (TEXT_RUNNERS[choose(cfg)])")
    }
}
