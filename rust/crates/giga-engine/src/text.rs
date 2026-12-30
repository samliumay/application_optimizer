//! Text-only calls with no tools at all (`claude_helper._run_claude_code`, `engine.run_agy_text`).
//!
//! * Claude Code: `claude -p --model M --tools "" --strict-mcp-config --permission-mode dontAsk
//!   --no-session-persistence`, prompt on stdin.
//! * Antigravity: in an empty temporary folder (`ao-agy-*`), deny rules for every tool and the guard in
//!   deny-all mode, `timeout + 60` seconds (agy starts slower), the conversation deleted afterwards.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use giga_core::ai::TextModel;
use giga_core::automation_config::AutomationConfig;
use giga_core::text::{py_strip, take_chars};
use giga_core::{Error, Result};

use crate::agy::{
    GuardCommand, Tripwire, agy_command, agy_stdin, forget_conversation, parse_agy_output, write_agy_workspace,
};
use crate::choice::{agy_model, choose};
use crate::names::AiEngine;
use crate::process::{CommandSpec, Stopped, run_streaming, timeout_message};
use crate::toolbox::Toolbox;

/// `_run_claude_code(prompt, model, timeout)`. `Error::Runtime` with Python's messages:
/// "`claude` CLI not found in PATH. Install Claude Code or check PATH." and
/// "Claude CLI failed (code N): <first 400 chars of stderr or stdout>".
pub fn run_claude_text(tools: &Toolbox, prompt: &str, model: &str, timeout_secs: u64) -> Result<String> {
    let Some(claude_bin) = tools.find_engine(AiEngine::Claude) else {
        return Err(Error::runtime("`claude` CLI not found in PATH. Install Claude Code or check PATH."));
    };
    let spec = CommandSpec::from_argv(claude_text_command(&claude_bin, model), tools.env.clone());
    // The prompt goes on stdin, not as an argument: `--tools` would swallow it, and other users could
    // read it in `ps`. Python runs this in the app's own folder (the process's current folder).
    let out = run_streaming(&spec, prompt, Path::new("."), Duration::from_secs(timeout_secs), None, None)?;
    if out.stopped == Stopped::Timeout {
        return Err(Error::runtime(timeout_message(&spec, timeout_secs)));
    }
    if out.code != 0 {
        let source = if !out.stderr.is_empty() {
            out.stderr.as_str()
        } else if !out.stdout.is_empty() {
            out.stdout.as_str()
        } else {
            "Unknown claude CLI error"
        };
        let err = take_chars(py_strip(source), 400);
        return Err(Error::runtime(format!("Claude CLI failed (code {}): {err}", out.code)));
    }
    Ok(py_strip(&out.stdout).to_string())
}

/// The text call's command: no tools at all. `--tools ""` removes the built-in ones,
/// `--strict-mcp-config` without a config loads none of the user's own MCP servers, and `dontAsk`
/// denies anything else. The job text and the CV are untrusted, so they must not be able to make
/// this call do anything but answer.
pub fn claude_text_command(claude_bin: &Path, model: &str) -> Vec<OsString> {
    let mut cmd: Vec<OsString> = vec![claude_bin.into()];
    for arg in ["-p", "--model", model, "--tools", "", "--strict-mcp-config", "--permission-mode", "dontAsk"] {
        cmd.push(arg.into());
    }
    cmd.push("--no-session-persistence".into());
    cmd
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
    let Some(agy_bin) = tools.find_engine(AiEngine::Antigravity) else {
        return Err(Error::runtime("`agy` CLI not found in PATH. Install Antigravity or check PATH."));
    };
    // An empty throwaway folder, never the app folder with the personal config. Removed on drop.
    let workspace = tempfile::Builder::new().prefix("ao-agy-").tempdir()?;
    let settings = write_agy_workspace(workspace.path(), None, guard, &tools.env.home())?;
    let argv = agy_command(&agy_bin, model, &settings, i64::try_from(timeout_secs).unwrap_or(i64::MAX));
    let spec = CommandSpec::from_argv(argv, tools.env.clone());
    let mut wire = Tripwire::new(false);
    let mut watch = |line: &str| wire.watch(line);
    let wall = Duration::from_secs(timeout_secs.saturating_add(30));
    let out = run_streaming(&spec, &agy_stdin(prompt), workspace.path(), wall, Some(&mut watch), None)?;
    let res = parse_agy_output(&out.stdout, false);
    forget_conversation(tools, &agy_bin, &res.conversation_id, cfg.flag("agy_keep_conversations"));
    let _ = workspace.close();
    if !wire.violations.is_empty() {
        return Err(Error::runtime(format!(
            "Antigravity used a tool it is not allowed to use ({}); stopped.",
            wire.violations.join(", ")
        )));
    }
    if out.stopped == Stopped::Timeout {
        return Err(Error::runtime(format!("Antigravity timed out after {timeout_secs}s.")));
    }
    if out.code != 0 || !res.ok() {
        let source = [res.error.as_str(), out.stderr.as_str(), res.text.as_str()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("Unknown agy error");
        let status = if res.status.is_empty() { "no result" } else { res.status.as_str() };
        let err = take_chars(py_strip(source), 400);
        return Err(Error::runtime(format!("Antigravity failed (code {}, {status}): {err}", out.code)));
    }
    Ok(py_strip(&res.text).to_string())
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
        let cfg = (self.config)();
        match choose(&self.tools, &cfg) {
            AiEngine::Claude => run_claude_text(&self.tools, prompt, claude_model, timeout_secs),
            // Antigravity starts slower than Claude Code, so it gets a minute more.
            AiEngine::Antigravity => run_agy_text(
                &self.tools,
                &self.guard,
                prompt,
                &agy_model(&cfg, claude_model, true),
                timeout_secs.saturating_add(60),
                &cfg,
            ),
        }
    }
}
