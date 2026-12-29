//! The autopilot's settings in `data/autopilot.json`, and the check of settings sent by the page
//! (`core/autopilot_settings.py`).
//!
//! Two keys are bookkeeping, not settings, and the page never sees them: `last_harvest_at` (when jobs
//! were last searched for) and `discover_index` (whose turn it is among the Kariyer.net searches).

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::Result;

pub const BOOKKEEPING_KEYS: [&str; 2] = ["last_harvest_at", "discover_index"];
pub const REGIONS: [&str; 3] = ["all", "turkey_first", "turkey"];
/// Whole-number settings and their allowed range, both ends included.
pub const NUMBER_LIMITS: [(&str, i64, i64); 5] = [
    ("min_score", 0, 100),
    ("kariyer_min_score", 0, 100),
    ("interval_hours", 1, 48),
    ("max_per_day", 0, 100),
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
    pub interval_hours: i64,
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
            interval_hours: 3,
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
    let _ = path;
    todo!("WP1: autopilot_settings.load_autopilot_settings")
}

/// The settings the user sent, checked (`clean_autopilot_settings`). Unknown keys are dropped. The
/// result holds only the keys that were sent, in the order of the checks, as JSON values.
///
/// Errors (`Error::Value`, shown on the page) are Python's messages: `"<key> must be a whole number."`,
/// `"<key> must be between <low> and <high>."`, `"<key> must be true or false."`,
/// `"region must be all, turkey_first or turkey."`, `"sources must be a list of names."`.
pub fn clean_autopilot_settings(raw: &Map<String, Value>) -> Result<Map<String, Value>> {
    let _ = raw;
    todo!("WP1: autopilot_settings.clean_autopilot_settings")
}

impl AutopilotSettings {
    /// Applies checked changes (from [`clean_autopilot_settings`] or bookkeeping) to these settings.
    pub fn apply(&mut self, changes: &Map<String, Value>) {
        let _ = changes;
        todo!("WP1: dict.update for the typed settings")
    }

    /// The settings without the bookkeeping keys, as the page sees them (`autopilot_state`).
    pub fn public_view(&self) -> Map<String, Value> {
        todo!("WP1: the settings without BOOKKEEPING_KEYS")
    }
}
