//! The automation settings (`core/automation_config.py`): model, browser, timeouts, limits, cool-downs
//! and the AI engine choice.
//!
//! They come from two places, later wins: the `automation` block of `config/profile.json` (with a few
//! older key names), then `config/automation.json` (written by the engine picker and `giga engine`).
//! The merged object is kept as it is ([`AutomationConfig`] wraps it) because the Python code passes
//! it around as a dict and reads it with `cfg.get(key) or default`; the getters below do the same.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::config::Profile;
use crate::jsonfile::read_json_object;
use crate::pyjson::{py_float, py_int, py_str, truthy};

/// `DEFAULT_AUTOMATION_CFG`: what the browser worker falls back to for any key the files leave out.
pub fn default_automation_cfg() -> Map<String, Value> {
    let Value::Object(map) = json!({
        "model": "sonnet",
        "preferred_browser": "/usr/bin/brave",
        "headless": false,
        "max_per_day": 50,
        "max_per_run": 50,
        "cooldown_min": 35,
        "cooldown_max": 65,
        "apply_timeout_seconds": 420,
        "discover_timeout_seconds": 240,
        "default_mode": "draft_and_pause",
        "default_engine": "playwright_mcp",
    }) else {
        unreachable!("a JSON object literal")
    };
    map
}

/// `LEGACY_KEYS`: older names in the profile's `automation` block, and the names used now.
pub const LEGACY_KEYS: [(&str, &str); 4] = [
    ("browser_executable", "preferred_browser"),
    ("cooldown_min_sec", "cooldown_min"),
    ("cooldown_max_sec", "cooldown_max"),
    ("claude_timeout_sec", "apply_timeout_seconds"),
];

/// The merged automation settings, as a JSON object.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AutomationConfig(pub Map<String, Value>);

/// `read_automation_config(profile, config_dir)`: the profile's block, legacy names copied to the new
/// ones (when the new one is not set), then `config_dir/automation.json` on top. No defaults. A broken
/// automation.json is ignored.
pub fn read_automation_config(profile: &Profile, config_dir: &Path) -> AutomationConfig {
    let raw = profile.automation_block().cloned().unwrap_or_default();
    let mut cfg = raw.clone();
    for (old, new) in LEGACY_KEYS {
        if let Some(value) = raw.get(old)
            && !cfg.contains_key(new)
        {
            cfg.insert(new.to_string(), value.clone());
        }
    }
    // `dict.update`: a key already there keeps its place, new keys are appended.
    for (k, v) in read_json_object(&config_dir.join("automation.json")) {
        cfg.insert(k, v);
    }
    AutomationConfig(cfg)
}

impl AutomationConfig {
    pub fn from_map(map: Map<String, Value>) -> Self {
        Self(map)
    }

    /// `with_defaults(loaded)`: these settings on top of [`default_automation_cfg`].
    pub fn with_defaults(&self) -> Self {
        let mut cfg = default_automation_cfg();
        for (k, v) in &self.0 {
            cfg.insert(k.clone(), v.clone());
        }
        Self(cfg)
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }

    /// `str(cfg.get(key) or default)`.
    pub fn text_or(&self, key: &str, default: &str) -> String {
        match self.0.get(key) {
            Some(v) if truthy(v) => py_str(v),
            _ => default.to_string(),
        }
    }

    /// `int(cfg.get(key) or default)`. A value `int()` refuses is a 500 in Python; here it falls back
    /// to `default` and logs a warning (documented in docs/rust-port/architecture.md).
    pub fn int_or(&self, key: &str, default: i64) -> i64 {
        match self.0.get(key) {
            Some(v) if truthy(v) => py_int(v).unwrap_or_else(|e| {
                tracing::warn!("automation setting {key}: {e}; using {default}");
                default
            }),
            _ => default,
        }
    }

    /// `float(cfg.get(key) or default)`.
    pub fn float_or(&self, key: &str, default: f64) -> f64 {
        match self.0.get(key) {
            Some(v) if truthy(v) => py_float(v).unwrap_or(default),
            _ => default,
        }
    }

    /// `bool(cfg.get(key, False))`.
    pub fn flag(&self, key: &str) -> bool {
        self.0.get(key).is_some_and(truthy)
    }

    /// `str(cfg.get("model") or "sonnet")`: the Claude Code model alias.
    pub fn model(&self) -> String {
        self.text_or("model", "sonnet")
    }

    /// `str(cfg.get("preferred_browser") or "/usr/bin/brave")`.
    pub fn preferred_browser(&self) -> String {
        self.text_or("preferred_browser", "/usr/bin/brave")
    }

    /// `str(cfg.get("default_mode") or "draft_and_pause")`.
    pub fn default_mode(&self) -> String {
        self.text_or("default_mode", "draft_and_pause")
    }

    /// `str(cfg.get("default_engine") or "playwright_mcp")` (the *browser* engine).
    pub fn default_engine(&self) -> String {
        self.text_or("default_engine", "playwright_mcp")
    }

    /// `cfg.get("ai_engine")`, raw (normalised by `giga_engine::normalize`).
    pub fn ai_engine(&self) -> Option<&Value> {
        self.0.get("ai_engine")
    }
}
