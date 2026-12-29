//! The JSON the readiness check and the page show: `engine_status` and `preflight_check`.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

/// One row of `agy usage` (`parse_agy_usage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaRow {
    pub group: String,
    pub window: String,
    /// Percent remaining.
    pub remaining: i64,
    /// Unix time of the reset, or `null`.
    pub reset: Option<f64>,
}

/// `engine_status(cfg)`: the engine the app will use and whether it can run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineStatus {
    /// "claude" or "antigravity".
    pub name: String,
    pub label: String,
    /// The engine picked in the settings, or "" for automatic.
    pub chosen: String,
    pub ok: bool,
    pub path: String,
    /// Antigravity only, when checked: true, false, or `null` when it cannot tell.
    pub signed_in: Option<bool>,
    pub model: String,
    pub agy_model: String,
    pub agy_model_set: String,
    /// `{"claude": bool, "antigravity": bool}`.
    pub installed: IndexMap<String, bool>,
    pub quota: Vec<QuotaRow>,
    pub chrome_engine: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCheck {
    pub ok: bool,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpCheck {
    pub active: bool,
    pub endpoint: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserProfileCheck {
    pub exists: bool,
    pub has_cookies: bool,
    pub locked: bool,
    pub lock_reason: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CvCheck {
    pub ok: bool,
    pub total: i64,
    pub existing: i64,
    pub missing: Vec<String>,
}

/// `preflight_check(...)`: everything the browser worker needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preflight {
    pub ready: bool,
    pub engine: EngineStatus,
    pub claude: ToolCheck,
    pub npx: ToolCheck,
    pub browser: ToolCheck,
    pub cdp: CdpCheck,
    pub browser_profile: BrowserProfileCheck,
    pub cvs: CvCheck,
    pub warnings: Vec<String>,
}
