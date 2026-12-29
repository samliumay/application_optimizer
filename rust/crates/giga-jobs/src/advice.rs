//! Text-only AI calls (`core/claude_helper.py`): reading a CV, fit notes, CV advice, answers to form
//! questions and NATO texts. Each has a `*_prompt` builder (pinned by golden/prompts.json) and a
//! function that sends it through a [`TextModel`].

use serde_json::{Map, Value};

use giga_core::Result;
use giga_core::ai::TextModel;
use giga_core::config::Profile;
use giga_core::models::Job;

/// `PROFILE_FACTS`: the parts of the profile the prompts may use as facts.
pub const PROFILE_FACTS: [&str; 5] =
    ["identity", "education", "experience_summary", "embedded_and_systems", "certifications"];
pub const CV_FIELDS: [&str; 8] =
    ["full_name", "email", "phone", "location", "nationality", "website", "linkedin", "github"];
/// `NO_AI_RULE`.
pub const NO_AI_RULE: &str = r"(?i)generative[\s-]+(?:artificial[\s-]+intelligence|AI\b)";
/// `NO_AI_NOTICE`.
pub const NO_AI_NOTICE: &str = "NO LETTER: this vacancy rejects applications prepared even partly with AI tools or translation tools. Write every text yourself. The notes below only help you decide and plan; do not paste them.";
/// The default question of `/api/jobs/<id>/draft`.
pub const DEFAULT_DRAFT_QUESTION: &str =
    "Write a concise 3-4 sentence cover note explaining why I am a strong fit for this role.";

/// `read_cv`'s prompt.
pub fn read_cv_prompt(text: &str) -> String {
    let _ = text;
    todo!("WP2: claude_helper.read_cv prompt")
}

/// `read_cv(text)`: CV text to profile fields (the user checks them). `Error::Runtime("The CV could not
/// be read. Try again, or type your details in.")` if the answer has no usable JSON. Timeout 150 s.
pub fn read_cv(model: &dyn TextModel, text: &str) -> Result<Map<String, Value>> {
    let _ = (model, text);
    todo!("WP2: claude_helper.read_cv")
}

/// `suggest_cv_changes`' prompt.
pub fn cv_advice_prompt(job: &Job, cv_name: &str, text: &str, other_cvs: &[String], profile: &Profile) -> String {
    let _ = (job, cv_name, text, other_cvs, profile);
    todo!("WP2: claude_helper.suggest_cv_changes prompt")
}

/// `suggest_cv_changes(...)`. Timeout 150 s.
pub fn suggest_cv_changes(
    model: &dyn TextModel,
    job: &Job,
    cv_name: &str,
    text: &str,
    other_cvs: &[String],
    profile: &Profile,
) -> Result<String> {
    let _ = (model, job, cv_name, text, other_cvs, profile);
    todo!("WP2: claude_helper.suggest_cv_changes")
}

/// `analyze_fit`'s prompt. `Error::Internal` (Python's KeyError → 500) if the profile lacks a fact.
pub fn analyze_fit_prompt(job: &Job, profile: &Profile) -> Result<String> {
    let _ = (job, profile);
    todo!("WP2: claude_helper.analyze_fit prompt")
}

/// `analyze_fit(job, profile)`. Timeout 90 s.
pub fn analyze_fit(model: &dyn TextModel, job: &Job, profile: &Profile) -> Result<String> {
    let _ = (model, job, profile);
    todo!("WP2: claude_helper.analyze_fit")
}

/// `prepare_nato_application`'s prompt, and whether the vacancy forbids AI (`NO_AI_RULE`).
pub fn nato_prompt(job: &Job, posting: &str, profile: &Profile) -> Result<(String, bool)> {
    let _ = (job, posting, profile);
    todo!("WP2: claude_helper.prepare_nato_application prompt")
}

/// `prepare_nato_application(job, posting, profile)`. Timeout 180 s; `NO_AI_NOTICE` first when the
/// vacancy forbids AI.
pub fn prepare_nato_application(model: &dyn TextModel, job: &Job, posting: &str, profile: &Profile) -> Result<String> {
    let _ = (model, job, posting, profile);
    todo!("WP2: claude_helper.prepare_nato_application")
}

/// `draft_answer`'s prompt.
pub fn draft_prompt(job: &Job, question: &str, profile: &Profile, language: &str) -> Result<String> {
    let _ = (job, question, profile, language);
    todo!("WP2: claude_helper.draft_answer prompt")
}

/// `draft_answer(job, question, profile, language)`. Timeout 90 s.
pub fn draft_answer(
    model: &dyn TextModel,
    job: &Job,
    question: &str,
    profile: &Profile,
    language: &str,
) -> Result<String> {
    let _ = (model, job, question, profile, language);
    todo!("WP2: claude_helper.draft_answer")
}
