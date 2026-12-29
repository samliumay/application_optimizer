//! Reading what a browser worker left behind: its JSON answer and the files in its run folder
//! (`core/worker_output.py`).

use std::path::Path;

use serde_json::{Map, Value};

pub const SCREENSHOT_PATTERNS: [&str; 4] = ["*.png", "*.jpg", "*.jpeg", "*.webp"];
/// Playwright's page dumps and console logs, and the copied CV and transcript. Screenshots stay.
pub const WORKER_LEFTOVERS: [&str; 4] = ["*.yml", "*.yaml", "*.log", "*.pdf"];

/// `_last_json_object(blob)`: the last `{...}` object that parses anywhere in `blob`
/// (`json.JSONDecoder.raw_decode` from each `{`).
pub fn last_json_object(blob: &str) -> Option<Map<String, Value>> {
    let _ = blob;
    todo!("WP4: worker_output._last_json_object")
}

/// `parse_tagged_json(text, start_tag, end_tag)`: the answer after the LAST start tag (fence removed),
/// else the last fenced ```json block with a "status", else the last bare object with a "status" in
/// the final 12 000 characters.
pub fn parse_tagged_json(text: &str, start_tag: &str, end_tag: &str) -> Option<Map<String, Value>> {
    let _ = (text, start_tag, end_tag);
    todo!("WP4: worker_output.parse_tagged_json")
}

/// `collect_screenshots(shot_dir, reported)`: absolute paths of the run's screenshots, the reported
/// ones first, then the folder's (sorted per pattern), no repeats, only existing files.
pub fn collect_screenshots(shot_dir: &Path, reported: Option<&Value>) -> Vec<String> {
    let _ = (shot_dir, reported);
    todo!("WP4: worker_output.collect_screenshots")
}

/// `clean_worker_files(shot_dir)`: delete page dumps, logs and document copies; screenshots stay.
pub fn clean_worker_files(shot_dir: &Path) {
    let _ = shot_dir;
    todo!("WP4: worker_output.clean_worker_files")
}
