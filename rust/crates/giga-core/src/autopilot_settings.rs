//! The autopilot's settings in `data/autopilot.json`, and the check of settings sent by the page
//! (`core/autopilot_settings.py`).
//!
//! Two keys are bookkeeping, not settings, and the page never sees them: `last_harvest_at` (when jobs
//! were last searched for) and `discover_index` (whose turn it is among the Kariyer.net searches).

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::jsonfile::read_json_object;
use crate::pyjson::{py_float, py_int, py_str, truthy};
use crate::text::py_strip;

pub const BOOKKEEPING_KEYS: [&str; 2] = ["last_harvest_at", "discover_index"];
/// The wait between Auto-Apply rounds, in minutes: at least 10, at most an hour (job searches still run at
/// most once an hour, see the manager's JOB_SEARCH_EVERY).
pub const MIN_ROUND_MINUTES: i64 = 10;
pub const MAX_ROUND_MINUTES: i64 = 60;
pub const REGIONS: [&str; 3] = ["all", "turkey_first", "turkey"];
/// Whole-number settings and their allowed range, both ends included.
pub const NUMBER_LIMITS: [(&str, i64, i64); 5] = [
    ("min_score", 0, 100),
    ("kariyer_min_score", 0, 100),
    ("interval_minutes", MIN_ROUND_MINUTES, MAX_ROUND_MINUTES),
    ("max_per_day", 0, 1000),
    ("max_per_company", 0, 50),
];
pub const SWITCHES: [&str; 4] = ["only_shortlisted", "discover", "easy_apply_first", "prepare_nato"];

/// `data/autopilot.json`, on top of `DEFAULT_AUTOPILOT`. Field order is the file's key order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutopilotSettings {
    pub enabled: bool,
    pub min_score: i64,
    /// Kariyer.net listings are short, so good matches score lower there.
    pub kariyer_min_score: i64,
    /// Empty: every source.
    pub sources: Vec<String>,
    pub only_shortlisted: bool,
    pub easy_apply_first: bool,
    /// "all", "turkey_first" or "turkey".
    pub region: String,
    /// Minutes from the end of one round to the start of the next ([`MIN_ROUND_MINUTES`]..=[`MAX_ROUND_MINUTES`]).
    pub interval_minutes: i64,
    /// 0: use `max_per_day` from the automation config.
    pub max_per_day: i64,
    pub max_per_company: i64,
    pub discover: bool,
    pub prepare_nato: bool,
    /// Bookkeeping: Unix time of the last job search (0.0: search now).
    pub last_harvest_at: f64,
    /// Bookkeeping: whose turn it is among the Kariyer.net searches.
    pub discover_index: i64,
}

impl Default for AutopilotSettings {
    /// `DEFAULT_AUTOPILOT`.
    fn default() -> Self {
        Self {
            enabled: false,
            min_score: 65,
            kariyer_min_score: 55,
            sources: Vec::new(),
            only_shortlisted: false,
            easy_apply_first: false,
            region: "all".into(),
            interval_minutes: 30,
            max_per_day: 0,
            max_per_company: 3,
            discover: true,
            prepare_nato: true,
            last_harvest_at: 0.0,
            discover_index: 0,
        }
    }
}

/// `load_autopilot_settings(path)`: the saved settings on top of the defaults. Unknown keys are ignored.
/// A known key whose value has the wrong type keeps its default (Python would keep the bad value).
pub fn load_autopilot_settings(path: &Path) -> AutopilotSettings {
    let mut settings = AutopilotSettings::default();
    settings.apply(&read_json_object(path));
    settings
}

/// The settings the user sent, checked (`clean_autopilot_settings`). Unknown keys are dropped. The
/// result holds only the keys that were sent, in the order of the checks, as JSON values.
///
/// Errors (`Error::Value`, shown on the page) are Python's messages: `"<key> must be a whole number."`,
/// `"<key> must be between <low> and <high>."`, `"<key> must be true or false."`,
/// `"region must be all, turkey_first or turkey."`, `"sources must be a list of names."`.
pub fn clean_autopilot_settings(raw: &Map<String, Value>) -> Result<Map<String, Value>> {
    let mut clean = Map::new();
    for (key, low, high) in NUMBER_LIMITS {
        if let Some(value) = raw.get(key) {
            // `int(raw[key])`; its TypeError and ValueError both become this message.
            let value = py_int(value).map_err(|_| Error::Value(format!("{key} must be a whole number.")))?;
            if !(low..=high).contains(&value) {
                return Err(Error::Value(format!("{key} must be between {low} and {high}.")));
            }
            clean.insert(key.to_string(), Value::from(value));
        }
    }
    for key in SWITCHES {
        if let Some(value) = raw.get(key) {
            if !value.is_boolean() {
                return Err(Error::Value(format!("{key} must be true or false.")));
            }
            clean.insert(key.to_string(), value.clone());
        }
    }
    if let Some(region) = raw.get("region") {
        if !region.as_str().is_some_and(|r| REGIONS.contains(&r)) {
            return Err(Error::value("region must be all, turkey_first or turkey."));
        }
        clean.insert("region".into(), region.clone());
    }
    if let Some(sources) = raw.get("sources") {
        let names: Option<Vec<&str>> = sources.as_array().and_then(|items| items.iter().map(Value::as_str).collect());
        let Some(names) = names else {
            return Err(Error::value("sources must be a list of names."));
        };
        let cleaned: Vec<Value> = names
            .into_iter()
            .map(py_strip)
            .filter(|name| !name.is_empty())
            .map(|name| Value::from(name.to_lowercase()))
            .collect();
        clean.insert("sources".into(), Value::Array(cleaned));
    }
    Ok(clean)
}

impl AutopilotSettings {
    /// Applies changes (from [`clean_autopilot_settings`], bookkeeping, or the saved file) to these
    /// settings, as `dict.update` does for the known keys; unknown keys are ignored.
    ///
    /// The values are read the way the Python code later uses them (`int(...)`, `bool(...)`,
    /// `str(...)`, `float(...)`); a value that cannot be read so leaves the setting as it is.
    pub fn apply(&mut self, changes: &Map<String, Value>) {
        for (key, value) in changes {
            let int = || py_int(value).ok();
            match key.as_str() {
                "enabled" => self.enabled = truthy(value),
                "only_shortlisted" => self.only_shortlisted = truthy(value),
                "easy_apply_first" => self.easy_apply_first = truthy(value),
                "discover" => self.discover = truthy(value),
                "prepare_nato" => self.prepare_nato = truthy(value),
                "min_score" => self.min_score = int().unwrap_or(self.min_score),
                "kariyer_min_score" => self.kariyer_min_score = int().unwrap_or(self.kariyer_min_score),
                "interval_minutes" => {
                    self.interval_minutes =
                        int().map_or(self.interval_minutes, |m| m.clamp(MIN_ROUND_MINUTES, MAX_ROUND_MINUTES));
                }
                // Saved before rounds were set in minutes: hours, read as minutes up to the hour.
                "interval_hours" if !changes.contains_key("interval_minutes") => {
                    if let Some(h) = int() {
                        self.interval_minutes = h.saturating_mul(60).clamp(MIN_ROUND_MINUTES, MAX_ROUND_MINUTES);
                    }
                }
                "max_per_day" => self.max_per_day = int().unwrap_or(self.max_per_day),
                "max_per_company" => self.max_per_company = int().unwrap_or(self.max_per_company),
                "discover_index" => self.discover_index = int().unwrap_or(self.discover_index),
                "last_harvest_at" => self.last_harvest_at = py_float(value).unwrap_or(self.last_harvest_at),
                "region" => self.region = py_str(value),
                "sources" => {
                    if let Some(items) = value.as_array() {
                        self.sources = items.iter().map(py_str).collect();
                    }
                }
                _ => {}
            }
        }
    }

    /// The whole settings as `data/autopilot.json` holds them, in `DEFAULT_AUTOPILOT`'s key order.
    pub fn to_map(&self) -> Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        }
    }

    /// The settings without the bookkeeping keys, as the page sees them (`autopilot_state`).
    pub fn public_view(&self) -> Map<String, Value> {
        let mut map = self.to_map();
        for key in BOOKKEEPING_KEYS {
            map.shift_remove(key);
        }
        map
    }
}
