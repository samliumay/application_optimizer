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

impl ApplyOutcome {
    /// A result given as a JSON object (a discovery's or a career page's answer, or a golden case),
    /// read with the keys the [`crate::gates::GateTracker`] looks at. A present `steps` key counts as
    /// present whatever its value, as `"steps" in result` does.
    pub fn from_map(map: &Map<String, Value>) -> Self {
        let text = |key: &str| map.get(key).map(|v| giga_core::pyjson::str_or_empty(Some(v)));
        Self {
            run_id: map.get("run_id").and_then(Value::as_i64),
            job_id: map.get("job_id").and_then(Value::as_i64),
            status: text("status").unwrap_or_default(),
            gate: text("gate"),
            gate_site: text("gate_site"),
            limit: text("limit"),
            steps: map.get("steps").map(|s| s.as_array().cloned().unwrap_or_default()),
            filled_fields: map.get("filled_fields").map(|f| f.as_object().cloned().unwrap_or_default()),
            screenshots: map
                .get("screenshots")
                .map(|s| s.as_array().map(|a| a.iter().map(giga_core::pyjson::py_str).collect()).unwrap_or_default()),
            question_needed: text("question_needed"),
            confirmation_text: text("confirmation_text"),
            error_message: text("error_message"),
        }
    }

    /// Only the used-up limit's message (`{"limit": limit}`).
    pub fn limit_only(limit: &str) -> Self {
        Self { limit: Some(limit.to_string()), ..Self::default() }
    }

    /// `result.get(key)` is truthy for the limit.
    pub fn has_limit(&self) -> bool {
        self.limit.as_deref().is_some_and(|l| !l.is_empty())
    }
}
