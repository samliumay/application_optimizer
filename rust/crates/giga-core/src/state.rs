//! Typed records of the state files the app owns: `data/career_pages.json` and
//! `data/site_profiles.json` (`data/autopilot.json` is in [`crate::autopilot_settings`]).
//!
//! Unknown keys are kept (`extra`), and numbers that Python writes as int or float (`read_at` is `0`
//! until the page is read, then `time.time()`) are kept as JSON numbers, so files written by the Python
//! app round-trip unchanged.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

/// One saved career page: `{"url", "read_at", "found", "new", "message", "apply_all"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CareerPage {
    pub url: String,
    /// Unix time of the last read; `0` until the page has been read.
    #[serde(default = "zero")]
    pub read_at: Number,
    #[serde(default)]
    pub found: i64,
    #[serde(default)]
    pub new: i64,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub apply_all: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn zero() -> Number {
    Number::from(0)
}

impl CareerPage {
    /// `read_at` as seconds.
    pub fn read_at_secs(&self) -> f64 {
        self.read_at.as_f64().unwrap_or(0.0)
    }
}

/// One suggested change to the user's own profile (`profile_sync.clean_changes`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileChange {
    pub id: i64,
    pub section: String,
    pub current: String,
    pub new: String,
    pub reason: String,
    /// "open", "saved" or "failed".
    pub state: String,
    pub detail: String,
}

/// The last check of one site in `data/site_profiles.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteProfile {
    pub checked_at: String,
    pub status: String,
    pub message: String,
    pub changes: Vec<ProfileChange>,
}
