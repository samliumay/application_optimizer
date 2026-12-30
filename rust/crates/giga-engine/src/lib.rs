//! The AI command lines that do the work: Claude Code (`claude`) and Antigravity (`agy`).
//!
//! Ported from `core/engine.py`, `core/browser_worker.py`, `core/mcp_config.py`, `core/agy_guard.py`
//! and the text runners of `core/claude_helper.py`.
//!
//! THE LOCK-DOWN (do not weaken it; docs/engines.md and docs/rust-port/inventory.md list every flag).
//! The browser worker may use the Playwright MCP tools and nothing else:
//! * Claude Code: `--strict-mcp-config` with only the Playwright server, `--tools ""`,
//!   `--allowedTools mcp__playwright__*`, `--permission-mode dontAsk`, `--no-session-persistence`.
//! * Antigravity: session settings with deny rules ([`agy::agy_settings`]), the PreToolUse guard hook
//!   ([`guard`], run by agy as `<this binary> agy-guard browser|none`), and the tripwire
//!   ([`agy::Tripwire`]) that kills the process group when any other tool completes.
//! * Text calls have no tools at all on either engine ([`text`]).
//!
//! Every program is started with a [`giga_core::childenv::ChildEnv`], in its own process group, with
//! the prompt on stdin (command lines are visible to every user of the computer).

pub mod agy;
pub mod browser;
pub mod choice;
pub mod guard;
pub mod host;
pub mod limits;
pub mod mcp;
pub mod names;
pub mod process;
pub mod status;
pub mod text;
pub mod toolbox;

pub use names::{AiEngine, normalize};
pub use toolbox::Toolbox;

#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod testkit;
