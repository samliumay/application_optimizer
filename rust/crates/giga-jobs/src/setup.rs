//! The user's own details (`core/setup.py`): the "About you" page, CV files, the setup check, the
//! user's instructions (wanted / unwanted companies) and their own job searches.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use giga_core::Result;
use giga_core::childenv::ChildEnv;
use giga_core::config::{Companies, Profile, QaBank};
use giga_core::models::Job;

pub const TIERS: [&str; 3] = ["general", "global", "nato"];
pub const TRACKS: [&str; 5] = ["ai", "cyber", "devsecops", "software", "embedded"];
pub const MAX_CV_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_SEARCH_TITLES: usize = 8;
/// For companies the user always wants to apply to.
pub const WANTED_MIN_SCORE: i64 = 40;
pub const LISTS: [&str; 3] = ["experience_summary", "embedded_and_systems", "certifications"];
/// Rules rather than facts about the example person, so a new user keeps them.
pub const GENERIC_ANSWERS: [&str; 2] = ["eeo_policy", "salary_policy"];

/// `is_example(profile)`: still the example person (no email, or an @example.com one).
pub fn is_example(profile: &Profile) -> bool {
    let _ = profile;
    todo!("WP2: setup.is_example")
}

/// `configured_cvs(profile)`: every CV path the profile names, `~` expanded, without repeats.
pub fn configured_cvs(env: &ChildEnv, profile: &Profile) -> Vec<String> {
    let _ = (env, profile);
    todo!("WP2: setup.configured_cvs")
}

/// `setup_problem(profile)`: why applications cannot be sent yet, or "".
pub fn setup_problem(env: &ChildEnv, profile: &Profile) -> String {
    let _ = (env, profile);
    todo!("WP2: setup.setup_problem")
}

/// `list_cvs(profile, cv_dir)`: every PDF the user can pick (configured ones that exist, then up to
/// 100 sorted `*.pdf` under the CV folder and under the upload folder).
pub fn list_cvs(env: &ChildEnv, profile: &Profile, cv_dir: &Path) -> Vec<String> {
    let _ = (env, profile, cv_dir);
    todo!("WP2: setup.list_cvs")
}

/// `store_cv(cv_dir, name, data)`: save an uploaded base64 PDF; `Error::Value` with Python's messages.
pub fn store_cv(cv_dir: &Path, name: &str, data: &str) -> Result<PathBuf> {
    let _ = (cv_dir, name, data);
    todo!("WP2: setup.store_cv")
}

/// `cv_text(path)`: the text of a PDF via `pdftotext -layout <path> -` (30 s), at most 20 000
/// characters; `Error::Value` with Python's messages when the tool is missing or the text is short.
pub fn cv_text(env: &ChildEnv, path: &Path) -> Result<String> {
    let _ = (env, path);
    todo!("WP2: setup.cv_text")
}

/// `about_you(profile, qa_bank, cv_dir)`: the "About you" page's data. The example person's facts are
/// never shown as the user's.
pub fn about_you(env: &ChildEnv, profile: &Profile, qa_bank: &QaBank, cv_dir: &Path) -> Map<String, Value> {
    let _ = (env, profile, qa_bank, cv_dir);
    todo!("WP2: setup.about_you")
}

/// `save_about_you(profile, qa_bank, sent, cv_dir)`: new copies of the profile and Q&A bank, with the
/// page merged in. `Error::Value` with Python's messages for bad input.
pub fn save_about_you(
    env: &ChildEnv,
    profile: &Profile,
    qa_bank: &QaBank,
    sent: &Map<String, Value>,
    cv_dir: &Path,
) -> Result<(Profile, QaBank)> {
    let _ = (env, profile, qa_bank, sent, cv_dir);
    todo!("WP2: setup.save_about_you")
}

/// `unwanted(job, profile)`: the user asked never to apply to this company or kind of title
/// (shortlisting overrides it).
pub fn unwanted(job: &Job, profile: &Profile) -> bool {
    let _ = (job, profile);
    todo!("WP2: setup.unwanted (+ _mentions with (?<!\\w)...(?!\\w))")
}

/// `wanted(job, profile)`: the user always wants to apply to this company.
pub fn wanted(job: &Job, profile: &Profile) -> bool {
    let _ = (job, profile);
    todo!("WP2: setup.wanted")
}

/// `with_own_searches(companies, profile)`: the job titles from "About you" added to the searches.
pub fn with_own_searches(companies: &Companies, profile: &Profile) -> Companies {
    let _ = (companies, profile);
    todo!("WP2: setup.with_own_searches")
}
