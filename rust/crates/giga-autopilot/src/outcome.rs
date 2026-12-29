//! What one application run reports back to its caller and to the [`crate::gates::GateTracker`]
//! (the dicts `_execute_apply_run` returns).

use serde_json::{Map, Value};

/// The result of one apply run. Optional fields are keys that are only sometimes present in Python;
/// presence matters (`"steps" not in result` tells a worker that died from one that answered).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApplyOutcome {
    pub run_id: Option<i64>,
    pub job_id: Option<i64>,
    /// applied, already_applied, paused_*, skipped, failed, cancelled.
    pub status: String,
    /// For a skipped run: the gate (paused_login, paused_captcha, paused_question, closed, not_wanted,
    /// paused_unverified).
    pub gate: Option<String>,
    /// The domain that showed the login wall or robot test, lowercased.
    pub gate_site: Option<String>,
    /// A used-up usage limit's message (non-empty means "stop the round").
    pub limit: Option<String>,
    /// Present only when the worker answered with its JSON.
    pub steps: Option<Vec<Value>>,
    pub filled_fields: Option<Map<String, Value>>,
    pub screenshots: Option<Vec<String>>,
    pub question_needed: Option<String>,
    pub confirmation_text: Option<String>,
    pub error_message: Option<String>,
}
