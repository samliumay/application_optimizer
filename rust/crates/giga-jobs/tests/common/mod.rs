//! Shared helpers of the golden tests: the golden files of `rust/testdata/golden/` and job rows built
//! from the partial job dicts they use.

#![allow(dead_code)]

use serde_json::{Map, Value, json};

use giga_core::models::Job;

/// `rust/testdata/golden/<name>`.
pub fn golden(name: &str) -> Value {
    let path = format!("{}/../../testdata/golden/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Writes a golden file back (`GIGA_BLESS_SCORER=1`), pretty-printed like the others.
pub fn write_golden(name: &str, value: &Value) {
    let path = format!("{}/../../testdata/golden/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::write(&path, serde_json::to_string_pretty(value).unwrap() + "\n")
        .unwrap_or_else(|e| panic!("{path}: {e}"));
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

/// `{"ok": value}` or `{"error": [type, message]}` for a result, as gen_golden.py's `error_of`.
pub fn ok_or_error<T: serde::Serialize>(result: giga_core::Result<T>) -> Value {
    match result {
        Ok(v) => json!({"ok": serde_json::to_value(v).unwrap()}),
        Err(giga_core::Error::Value(msg)) => json!({"error": ["ValueError", msg]}),
        Err(e) => json!({"error": ["Other", e.to_string()]}),
    }
}

/// gen_golden.py's `QA`.
pub fn qa() -> Value {
    json!({
        "quick_fields": [{"label": "Full Name", "value": "Deniz Fixture"}],
        "standard_answers": [{"label": "Bio", "value": "Engineer."}],
        "auto_answers": {"english_proficiency": "Professional", "turkish_proficiency": "Native"},
        "learned_answers": [{"question": "Notice?", "answer": "One month", "portal": "generic", "added_at": "2026-01-01T00:00:00+00:00"}]
    })
}

/// gen_golden.py's `PROFILES[key]` ("plain", "with_guidance", "empty"), from golden/scorer.json.
pub fn profile(key: &str) -> giga_core::config::Profile {
    giga_core::config::Profile::from_value(golden("scorer.json")["profiles"][key].clone())
}

/// gen_golden.py's prompt `job`.
pub fn prompt_job() -> Value {
    json!({
        "id": 7, "company": "Fixture Security", "title": "Security Engineer", "location": "İstanbul, Türkiye", "region": "TR",
        "ats": "linkedin", "url": "https://www.linkedin.com/jobs/view/4100000001/", "track": "cyber", "tier": "general",
        "description": "Rust detection engineering. ".repeat(200), "cv_path": "/cv/general_cyber.pdf"
    })
}

/// The first line where two texts differ, for readable failures.
pub fn first_difference(a: &str, b: &str) -> String {
    for (i, (x, y)) in a.lines().zip(b.lines()).enumerate() {
        if x != y {
            return format!("line {}:\n  got:  {x:?}\n  want: {y:?}", i + 1);
        }
    }
    format!("lengths differ: {} vs {} lines", a.lines().count(), b.lines().count())
}
