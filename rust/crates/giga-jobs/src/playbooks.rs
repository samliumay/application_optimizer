//! Portal detection and the browser worker's prompts (`core/playbooks.py`). The prompt text is
//! behaviour: every string is Python's, verbatim, pinned by golden/prompts.json.

use std::path::Path;

use giga_core::config::{Profile, QaBank};
use giga_core::models::Job;

pub const APPLY_RESULT_START: &str = "<<<APPLY_RESULT_JSON>>>";
pub const APPLY_RESULT_END: &str = "<<<END_APPLY_RESULT_JSON>>>";
pub const DISCOVER_RESULT_START: &str = "<<<DISCOVER_RESULT_JSON>>>";
pub const DISCOVER_RESULT_END: &str = "<<<END_DISCOVER_RESULT_JSON>>>";
pub const VALID_APPLY_MODES: [&str; 2] = ["draft_and_pause", "auto_submit"];
pub const VALID_APPLY_STATUSES: [&str; 9] = [
    "applied",
    "already_applied",
    "paused_review",
    "paused_captcha",
    "paused_login",
    "paused_question",
    "closed",
    "not_wanted",
    "failed",
];

/// `detect_portal(job)` from `ats` and `url`: linkedin, kariyer, greenhouse, lever, ashby, baykar,
/// workday or generic.
pub fn detect_portal(ats: &str, url: &str) -> &'static str {
    let _ = (ats, url);
    todo!("WP2: playbooks.detect_portal")
}

/// `detect_portal` for a job row.
pub fn detect_job_portal(job: &Job) -> &'static str {
    detect_portal(&job.ats, &job.url)
}

/// The arguments of `build_apply_prompt`.
#[derive(Debug, Clone, Copy)]
pub struct ApplyPrompt<'a> {
    pub job: &'a Job,
    pub profile: &'a Profile,
    pub qa_bank: &'a QaBank,
    pub cv_path: &'a str,
    pub mode: &'a str,
    pub run_screenshot_dir: &'a Path,
    pub human_answer: Option<&'a str>,
    /// The browser engine: "playwright_mcp" or "chrome".
    pub engine: &'a str,
    pub transcript_path: &'a str,
}

/// `build_apply_prompt(...)`: the whole prompt for applying to one job. The screenshot folder is
/// resolved (`Path.resolve()`) as in Python.
pub fn build_apply_prompt(args: &ApplyPrompt<'_>) -> String {
    let _ = args;
    todo!("WP2: playbooks.build_apply_prompt (+ _portal_playbook, _mode_rules)")
}

/// `build_discover_prompt(portal, query_url, query_name, max_jobs, engine)`.
pub fn build_discover_prompt(portal: &str, query_url: &str, query_name: &str, max_jobs: i64, engine: &str) -> String {
    let _ = (portal, query_url, query_name, max_jobs, engine);
    todo!("WP2: playbooks.build_discover_prompt")
}
