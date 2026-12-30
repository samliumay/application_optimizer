//! Choosing the engine and the model, saving the choice, and the readiness check
//! (`engine.choose`, `agy_model`, `save_engine_choice`, `agy_signed_in`, `engine_status`).

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value};

use giga_core::automation_config::AutomationConfig;
use giga_core::jsonfile::atomic_write_json;
use giga_core::pyjson::{py_str, str_or_empty};
use giga_core::sync::lock_or_recover;
use giga_core::text::{py_strip, take_chars};
use giga_core::time::unix_now;
use giga_core::{Error, Result};

use crate::limits::parse_agy_usage;
use crate::names::{AiEngine, ENGINES, normalize, normalize_value};
use crate::process::{CaptureError, CommandSpec, run_capture, timeout_message};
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
    let wanted = normalize_value(cfg.ai_engine());
    let order = wanted.into_iter().chain(ENGINES.into_iter().filter(|e| Some(*e) != wanted));
    for engine in order {
        if tools.find_engine(engine).is_some() {
            return engine;
        }
    }
    wanted.unwrap_or(AiEngine::Claude)
}

/// `AGY_MODEL_RE.match(name)`.
fn is_agy_model_name(name: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(AGY_MODEL_PATTERN).unwrap_or_else(|_| unreachable!("a valid pattern"))).is_match(name)
}

/// `agy_model(cfg, claude_model, text)`: `agy_text_model` (text calls) / `agy_model`, else the alias
/// mapped, else a `gemini-*` name as given, else the default.
pub fn agy_model(cfg: &AutomationConfig, claude_model: &str, text: bool) -> String {
    let keys: &[&str] = if text { &["agy_text_model", "agy_model"] } else { &["agy_model"] };
    for key in keys {
        let value = str_or_empty(cfg.get(key));
        let value = py_strip(&value);
        if !value.is_empty() {
            return value.to_string();
        }
    }
    let name = py_strip(claude_model).to_lowercase();
    if let Some((_, mapped)) = CLAUDE_TO_AGY_MODEL.iter().find(|(alias, _)| *alias == name) {
        return mapped.to_string();
    }
    if name.starts_with("gemini-") && is_agy_model_name(&name) { name } else { AGY_DEFAULT_MODEL.to_string() }
}

/// `save_engine_choice(config_dir, ai_engine, agy_model)`: store the engine (and optionally the
/// Antigravity model) in `config/automation.json`, keeping its other keys. `Error::Value` with Python's
/// messages for a bad engine, a bad model name, or a broken file.
pub fn save_engine_choice(
    config_dir: &Path,
    ai_engine: Option<&Value>,
    agy_model: Option<&Value>,
) -> Result<Map<String, Value>> {
    let raw = py_strip(&str_or_empty(ai_engine)).to_lowercase();
    let engine = normalize(&raw);
    if !raw.is_empty() && raw != "auto" && engine.is_none() {
        return Err(Error::value("ai_engine must be claude, antigravity or empty."));
    }
    let path = config_dir.join("automation.json");
    let mut current = if path.is_file() {
        let parsed = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
        match parsed {
            None => return Err(Error::value("automation.json is not valid JSON; fix or remove it first.")),
            Some(Value::Object(map)) => map,
            Some(_) => return Err(Error::value("automation.json must hold a JSON object.")),
        }
    } else {
        Map::new()
    };
    current.insert("ai_engine".into(), Value::String(engine.map(AiEngine::as_str).unwrap_or("").to_string()));
    if let Some(model) = agy_model.filter(|v| !v.is_null()) {
        let model = py_str(model);
        let model = py_strip(&model);
        if !model.is_empty() && !is_agy_model_name(model) {
            return Err(Error::value(
                "The Antigravity model must be a model name from `agy models`, such as gemini-4-neon-medium.",
            ));
        }
        if model.is_empty() {
            current.shift_remove("agy_model");
        } else {
            current.insert("agy_model".into(), Value::String(model.to_string()));
        }
    }
    atomic_write_json(&path, &current)?;
    Ok(current)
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
        let key = agy_bin.to_string_lossy().into_owned();
        if !refresh && let Some((at, ok, detail, rows)) = lock_or_recover(&self.entries).get(&key) {
            let ttl = if *ok == Some(true) { LOGIN_OK_TTL } else { LOGIN_BAD_TTL };
            if unix_now() - at < ttl {
                return (*ok, detail.clone(), rows.clone());
            }
        }
        let spec = CommandSpec::from_argv(vec![agy_bin.into(), "usage".into()], tools.env.clone());
        let (ok, detail, rows) = match run_capture(&spec, Duration::from_secs(20)) {
            Ok((code, stdout, stderr)) => {
                let output = format!("{stdout}\n{stderr}");
                let rows = if code == 0 { parse_agy_usage(&stdout) } else { Vec::new() };
                if code == 0 && !rows.is_empty() {
                    (Some(true), String::new(), rows)
                } else if sign_in_re().is_match(&output) {
                    (
                        Some(false),
                        "Antigravity is not signed in. Run `agy` in a terminal once and sign in.".to_string(),
                        rows,
                    )
                } else {
                    let shown = take_chars(py_strip(&output), 200);
                    (None, format!("Could not check the Antigravity sign-in: {shown}"), rows)
                }
            }
            Err(CaptureError::Timeout) => {
                (None, format!("Could not check the Antigravity sign-in: {}", timeout_message(&spec, 20)), Vec::new())
            }
            Err(CaptureError::Os(e)) => (None, format!("Could not check the Antigravity sign-in: {e}"), Vec::new()),
        };
        lock_or_recover(&self.entries).insert(key, (unix_now(), ok, detail.clone(), rows.clone()));
        (ok, detail, rows)
    }
}

/// `re.search(r"sign in|signed in|log ?in|authenticat", output, re.I)`.
fn sign_in_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)sign in|signed in|log ?in|authenticat").unwrap_or_else(|_| unreachable!("a valid pattern"))
    })
}

/// `engine_status(cfg, check_login)`.
pub fn engine_status(tools: &Toolbox, logins: &LoginCache, cfg: &AutomationConfig, check_login: bool) -> EngineStatus {
    let chosen = normalize_value(cfg.ai_engine());
    let engine = choose(tools, cfg);
    let path = tools.find_engine(engine);
    let mut installed = IndexMap::new();
    for e in ENGINES {
        installed.insert(e.as_str().to_string(), tools.find_engine(e).is_some());
    }
    let mut signed_in = None;
    let mut quota = Vec::new();
    let mut warnings = Vec::new();
    if let Some(chosen) = chosen
        && chosen != engine
        && path.is_some()
    {
        warnings.push(format!(
            "{} is chosen in the settings, but its command was not found. Using {}.",
            chosen.label(),
            engine.label()
        ));
    }
    match &path {
        None => warnings.push(format!("`{}` CLI not found in PATH (needed for {}).", engine.command(), engine.label())),
        Some(bin) if engine == AiEngine::Antigravity && check_login => {
            let (ok, detail, rows) = logins.agy_signed_in(tools, bin, false);
            signed_in = ok;
            quota = rows;
            if !detail.is_empty() {
                warnings.push(detail);
            }
        }
        Some(_) => {}
    }
    let claude_model = cfg.model();
    let model =
        if engine == AiEngine::Antigravity { agy_model(cfg, &claude_model, false) } else { claude_model.clone() };
    EngineStatus {
        name: engine.as_str().to_string(),
        label: engine.label().to_string(),
        chosen: chosen.map(AiEngine::as_str).unwrap_or("").to_string(),
        ok: path.is_some() && signed_in != Some(false),
        path: path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        signed_in,
        model,
        agy_model: agy_model(cfg, &claude_model, false),
        agy_model_set: str_or_empty(cfg.get("agy_model")),
        installed,
        quota,
        chrome_engine: engine == AiEngine::Claude,
        warnings,
    }
}
