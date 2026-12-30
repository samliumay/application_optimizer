//! Shared helpers of the golden tests: the golden files of `rust/parity/golden/` and job rows built
//! from the partial job dicts they use.

#![allow(dead_code)]

use serde_json::{Map, Value, json};

use giga_core::models::Job;

/// `rust/parity/golden/<name>`.
pub fn golden(name: &str) -> Value {
    let path = format!("{}/../../parity/golden/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A `Job` from a partial dict: missing keys get the database defaults.
pub fn job(partial: &Value) -> Job {
    let mut row: Map<String, Value> = json!({
        "id": 0, "external_id": "", "company": "", "ats": "", "title": "", "location": "", "region": "",
        "url": "", "description": "", "score": 0, "track": "", "tier": "", "cv_path": "", "status": "new",
        "notes": "", "claude_analysis": "", "claude_draft": "", "created_at": "", "updated_at": "",
        "applied_at": "", "human_reason": "", "human_detail": "", "prepared": "", "interview_at": "",
        "cv_advice": "", "reasons": []
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    for (k, v) in partial.as_object().into_iter().flatten() {
        let v = if v.is_null() && k != "reasons" { row[k].clone() } else { v.clone() };
        row.insert(k.clone(), v);
    }
    serde_json::from_value(Value::Object(row)).unwrap()
}
