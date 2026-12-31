//! Reading what a browser worker left behind: its JSON answer and the files in its run folder
//! (`core/worker_output.py`).
//!
//! The worker ends its reply with a JSON object between two marker lines (see `giga_jobs::playbooks`).
//! Models do not always follow the format exactly, so [`parse_tagged_json`] also accepts the JSON
//! inside a Markdown fence, or a bare object near the end of the reply.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use giga_core::text::{py_strip, tail_chars};

pub const SCREENSHOT_PATTERNS: [&str; 4] = ["*.png", "*.jpg", "*.jpeg", "*.webp"];
/// Playwright's page dumps and console logs, and the copied CV and transcript. Screenshots stay.
pub const WORKER_LEFTOVERS: [&str; 4] = ["*.yml", "*.yaml", "*.log", "*.pdf"];

/// `FENCE_RE`: a Markdown fence at the start or the end of the (stripped) answer.
static FENCE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)^```(?:json)?\s*|\s*```$").expect("valid regex"));
/// The fenced ```json blocks anywhere in the reply.
static FENCED_BLOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)```(?:json)?\s*(\{.*?\})\s*```").expect("valid regex"));

/// The JSON value that starts at the beginning of `text`, and where it ends (a byte offset), like
/// `json.JSONDecoder().raw_decode(blob, idx)`. `None` if no value parses there.
fn raw_decode(text: &str) -> Option<(Value, usize)> {
    let mut stream = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    match stream.next() {
        Some(Ok(value)) => Some((value, stream.byte_offset())),
        _ => None,
    }
}

/// `_last_json_object(blob)`: the last `{...}` object that parses anywhere in `blob`
/// (`json.JSONDecoder.raw_decode` from each `{`).
pub fn last_json_object(blob: &str) -> Option<Map<String, Value>> {
    let mut idx = 0;
    let mut last = None;
    while idx < blob.len() {
        let Some(found) = blob[idx..].find('{') else {
            break;
        };
        let brace = idx + found;
        match raw_decode(&blob[brace..]) {
            Some((value, consumed)) => {
                if let Value::Object(map) = value {
                    last = Some(map);
                }
                // `max(end, brace + 1)`; '{' is one byte, so the next index is a character boundary.
                idx = (brace + consumed).max(brace + 1);
            }
            None => idx = brace + 1,
        }
    }
    last
}

/// `parse_tagged_json(text, start_tag, end_tag)`: the answer after the LAST start tag (fence removed),
/// else the last fenced ```json block with a "status", else the last bare object with a "status" in
/// the final 12 000 characters.
///
/// The prompt, with its own example answer, may be echoed before the real answer; that is why the
/// last start tag wins.
pub fn parse_tagged_json(text: &str, start_tag: &str, end_tag: &str) -> Option<Map<String, Value>> {
    if text.is_empty() {
        return None;
    }

    if let Some(start) = text.rfind(start_tag) {
        let after_start = &text[start + start_tag.len()..];
        let candidate = match after_start.find(end_tag) {
            Some(end) => &after_start[..end],
            None => after_start,
        };
        let unfenced = FENCE_RE.replace_all(py_strip(candidate), "");
        let candidate = py_strip(&unfenced);
        match serde_json::from_str::<Value>(candidate) {
            Ok(Value::Object(map)) => return Some(map),
            Ok(_) => {}
            Err(_) => {
                if let Some(found) = last_json_object(candidate) {
                    return Some(found);
                }
            }
        }
    }

    let blocks: Vec<&str> = FENCED_BLOCK_RE.captures_iter(text).filter_map(|c| c.get(1)).map(|m| m.as_str()).collect();
    for block in blocks.iter().rev() {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(py_strip(block))
            && map.contains_key("status")
        {
            return Some(map);
        }
    }

    last_json_object(tail_chars(text, 12_000)).filter(|map| map.contains_key("status"))
}

/// The entries of `dir` whose names match a `*.ext` or `prefix*` pattern, sorted by name.
///
/// Only the two pattern shapes the app uses are supported; like `pathlib.Path.glob`, `*` also matches
/// names that start with a dot, and a missing folder has no entries.
pub(crate) fn matching(dir: &Path, pattern: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let test = |name: &str| match (pattern.strip_prefix('*'), pattern.strip_suffix('*')) {
        (Some(suffix), _) => name.ends_with(suffix),
        (None, Some(prefix)) => name.starts_with(prefix),
        (None, None) => name == pattern,
    };
    let mut paths: Vec<PathBuf> =
        entries.filter_map(|e| e.ok()).filter(|e| test(&e.file_name().to_string_lossy())).map(|e| e.path()).collect();
    paths.sort();
    paths
}

/// `collect_screenshots(shot_dir, reported)`: absolute paths of the run's screenshots, the reported
/// ones first, then the folder's (sorted per pattern), no repeats, only existing files.
pub fn collect_screenshots(shot_dir: &Path, reported: Option<&Value>) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let mut add = |p: &Path| {
        if p.as_os_str().is_empty() {
            return;
        }
        let p = if p.is_absolute() { p.to_path_buf() } else { shot_dir.join(p) };
        let resolved = fs::canonicalize(&p).unwrap_or(p);
        let text = resolved.to_string_lossy().into_owned();
        if resolved.is_file() && !paths.contains(&text) {
            paths.push(text);
        }
    };

    if let Some(Value::Array(items)) = reported {
        for item in items {
            if let Value::String(s) = item {
                add(Path::new(s));
            }
        }
    }
    if shot_dir.is_dir() {
        for pattern in SCREENSHOT_PATTERNS {
            for found in matching(shot_dir, pattern) {
                add(&found);
            }
        }
    }
    paths
}

/// `clean_worker_files(shot_dir)`: delete page dumps, logs and document copies; screenshots stay.
pub fn clean_worker_files(shot_dir: &Path) {
    for pattern in WORKER_LEFTOVERS {
        for found in matching(shot_dir, pattern) {
            let _ = fs::remove_file(found);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const S: &str = "<<<APPLY_RESULT_JSON>>>";
    const E: &str = "<<<END_APPLY_RESULT_JSON>>>";

    /// golden/parse_tagged_json.json: the Python function on the same texts.
    #[test]
    fn parse_tagged_json_golden() {
        let golden: Value =
            serde_json::from_str(include_str!("../../../testdata/golden/parse_tagged_json.json")).unwrap();
        for case in golden.as_array().unwrap() {
            let got = parse_tagged_json(case["text"].as_str().unwrap(), S, E).map(Value::Object).unwrap_or(Value::Null);
            assert_eq!(got, case["parsed"], "{}", case["name"]);
            if let (Value::Object(g), Value::Object(w)) = (&got, &case["parsed"]) {
                assert_eq!(g.keys().collect::<Vec<_>>(), w.keys().collect::<Vec<_>>(), "key order {}", case["name"]);
            }
        }
    }

    // TestParseTaggedJson.
    #[test]
    fn clean_fenced_noisy_and_fallbacks() {
        let raw = format!(
            "{S}\n{{\"status\": \"applied\", \"steps\": [\"Navigated\", \"Submitted\"], \"confirmation_text\": \"Done\"}}\n{E}"
        );
        assert_eq!(
            Value::Object(parse_tagged_json(&raw, S, E).unwrap()),
            json!({"status": "applied", "steps": ["Navigated", "Submitted"], "confirmation_text": "Done"})
        );
        let fenced = format!(
            "{S}\n```json\n{{\"status\": \"paused_review\", \"steps\": [\"Filled form\"], \"screenshots\": [\"/tmp/pre_submit.png\"]}}\n```\n{E}"
        );
        let parsed = parse_tagged_json(&fenced, S, E).unwrap();
        assert_eq!(parsed["status"], "paused_review");
        assert_eq!(parsed["screenshots"], json!(["/tmp/pre_submit.png"]));
        let noisy = format!(
            "Prompt echoed: {S}\n{{\"status\": \"applied|failed\"}}\n{E}\nNavigating to page...\nUploaded CV successfully.\n{S}\n{{\"status\": \"paused_question\", \"question_needed\": \"Salary expectation?\"}}\n{E}\nTrailing debug log line.\n"
        );
        let parsed = parse_tagged_json(&noisy, S, E).unwrap();
        assert_eq!(
            (parsed["status"].as_str(), parsed["question_needed"].as_str()),
            (Some("paused_question"), Some("Salary expectation?"))
        );
        let fenced_only = "Here is the summary:\n```json\n{\"status\": \"paused_captcha\", \"error_message\": \"Turnstile detected\"}\n```\n";
        assert_eq!(parse_tagged_json(fenced_only, S, E).unwrap()["status"], "paused_captcha");
        let raw_only = r#"Done processing. {"status": "already_applied", "steps": ["Checked status"]}"#;
        assert_eq!(parse_tagged_json(raw_only, S, E).unwrap()["status"], "already_applied");
        assert!(parse_tagged_json("", S, E).is_none());
        assert!(parse_tagged_json("No JSON here at all", S, E).is_none());
        assert!(parse_tagged_json(r#"{"not_status": 123}"#, S, E).is_none());
    }

    #[test]
    fn last_object_wins_and_strings_hide_braces() {
        assert_eq!(Value::Object(last_json_object(r#"a {"x": 1} b {"y": "}{"} c {"#).unwrap()), json!({"y": "}{"}));
        assert!(last_json_object("{ not json").is_none());
        assert_eq!(Value::Object(last_json_object("ğ {\"a\": \"ş\"}").unwrap()), json!({"a": "ş"}));
    }

    #[test]
    fn screenshots_and_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for name in ["b.png", "a.png", "c.jpg", "page-1.yml", "console.log", "CV.pdf", "notes.txt"] {
            fs::write(d.join(name), "x").unwrap();
        }
        let real = fs::canonicalize(d).unwrap();
        let shots =
            collect_screenshots(d, Some(&json!(["c.jpg", "missing.png", 3, real.join("b.png").to_str().unwrap()])));
        let names: Vec<String> =
            shots.iter().map(|p| Path::new(p).file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["c.jpg", "b.png", "a.png"]);
        assert!(shots.iter().all(|p| Path::new(p).is_absolute()));
        clean_worker_files(d);
        let mut left: Vec<String> =
            fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["a.png", "b.png", "c.jpg", "notes.txt"]);
        clean_worker_files(&d.join("missing"));
        assert!(collect_screenshots(&d.join("missing"), None).is_empty());
    }
}
