//! Choosing the engine and the model, saving the choice, and the readiness check
//! (`engine.choose`, `agy_model`, `save_engine_choice`, `agy_signed_in`, `engine_status`).

use std::path::Path;

use serde_json::{Map, Value};

use giga_core::Result;
use giga_core::automation_config::AutomationConfig;

use crate::names::AiEngine;
use crate::status::{EngineStatus, QuotaRow};
use crate::toolbox::Toolbox;

/// `AGY_DEFAULT_MODEL`.
pub const AGY_DEFAULT_MODEL: &str = "gemini-4-neon-medium";
/// `CLAUDE_TO_AGY_MODEL`: Claude Code's aliases and what they mean on Antigravity.
pub const CLAUDE_TO_AGY_MODEL: [(&str, &str); 3] =
    [("sonnet", "gemini-4-neon-medium"), ("opus", "gemini-4-neon-high"), ("haiku", "gemini-helium-medium")];
/// `AGY_MODEL_RE`.
pub const AGY_MODEL_PATTERN: &str = r"^[a-z0-9][a-z0-9.-]{2,80}$";
/// `LOGIN_OK_TTL` / `LOGIN_BAD_TTL`: how long a sign-in check is cached (seconds).
pub const LOGIN_OK_TTL: f64 = 300.0;
pub const LOGIN_BAD_TTL: f64 = 30.0;

/// `choose(cfg)`: the engine picked in the config if it is installed, otherwise one that is; with
/// nothing picked Claude Code comes first. With nothing installed: the picked one, else Claude.
pub fn choose(tools: &Toolbox, cfg: &AutomationConfig) -> AiEngine {
    let _ = (tools, cfg);
    todo!("WP3: engine.choose")
}

/// `agy_model(cfg, claude_model, text)`: `agy_text_model` (text calls) / `agy_model`, else the alias
/// mapped, else a `gemini-*` name as given, else the default.
pub fn agy_model(cfg: &AutomationConfig, claude_model: &str, text: bool) -> String {
    let _ = (cfg, claude_model, text);
    todo!("WP3: engine.agy_model")
}

/// `save_engine_choice(config_dir, ai_engine, agy_model)`: store the engine (and optionally the
/// Antigravity model) in `config/automation.json`, keeping its other keys. `Error::Value` with Python's
/// messages for a bad engine, a bad model name, or a broken file.
pub fn save_engine_choice(
    config_dir: &Path,
    ai_engine: Option<&Value>,
    agy_model: Option<&Value>,
) -> Result<Map<String, Value>> {
    let _ = (config_dir, ai_engine, agy_model);
    todo!("WP3: engine.save_engine_choice")
}

/// One cached sign-in check: when it ran, signed in (or unknown), the detail, the quota rows.
pub type LoginEntry = (f64, Option<bool>, String, Vec<QuotaRow>);

/// The cache behind `agy_signed_in` (one per process; tests make their own).
#[derive(Debug, Default)]
pub struct LoginCache {
    entries: std::sync::Mutex<std::collections::HashMap<String, LoginEntry>>,
}

impl LoginCache {
    /// `agy_signed_in(agy_bin, refresh)`: whether `agy` is signed in, from `agy usage` (cached
    /// [`LOGIN_OK_TTL`] / [`LOGIN_BAD_TTL`]). `None` when it cannot tell.
    pub fn agy_signed_in(
        &self,
        tools: &Toolbox,
        agy_bin: &Path,
        refresh: bool,
    ) -> (Option<bool>, String, Vec<QuotaRow>) {
        let _ = (tools, agy_bin, refresh, &self.entries);
        todo!("WP3: engine.agy_signed_in")
    }
}

/// `engine_status(cfg, check_login)`.
pub fn engine_status(tools: &Toolbox, logins: &LoginCache, cfg: &AutomationConfig, check_login: bool) -> EngineStatus {
    let _ = (tools, logins, cfg, check_login);
    todo!("WP3: engine.engine_status")
}
