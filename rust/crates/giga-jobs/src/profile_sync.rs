//! Checking and filling in the user's own LinkedIn and Kariyer.net profiles (`core/profile_sync.py`).
//! Prompts verbatim, pinned by golden/prompts.json.

use serde_json::{Map, Value};

use giga_core::config::Profile;
use giga_core::state::ProfileChange;

pub const PROFILE_RESULT_START: &str = "===PROFILE_RESULT_START===";
pub const PROFILE_RESULT_END: &str = "===PROFILE_RESULT_END===";
pub const MAX_CHANGES: usize = 25;
/// LinkedIn's longest field (About).
pub const MAX_TEXT: usize = 2600;

/// One entry of `SITES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Site {
    pub key: &'static str,
    pub name: &'static str,
    pub start: &'static str,
    pub language: &'static str,
    pub save: &'static str,
}

/// `SITES`, in Python's order (linkedin, kariyer).
pub const SITES: [Site; 2] = [
    Site {
        key: "linkedin",
        name: "LinkedIn",
        start: "Open https://www.linkedin.com/in/me/ . Each section has its own 'Show all' page; open it to read every entry.",
        language: "Write in the language the profile already uses.",
        save: "Turn OFF 'Notify network' / 'Share with network' in every dialog that has it. Never create a post.",
    },
    Site {
        key: "kariyer",
        name: "Kariyer.net",
        start: "Open https://www.kariyer.net/ and go to 'Özgeçmişim' (My CV) from the account menu.",
        language: "Write in Turkish.",
        save: "Edit the existing CV. Do not create a second one and do not change who can see it.",
    },
];

/// The site with this key.
pub fn site(key: &str) -> Option<&'static Site> {
    SITES.iter().find(|s| s.key == key)
}

/// `build_check_prompt(site, profile, answers)`: reads one profile page and lists what is missing or
/// wrong. `answers` is the Q&A bank's `auto_answers`.
pub fn build_check_prompt(site: &Site, profile: &Profile, answers: &Map<String, Value>) -> String {
    let _ = (site, profile, answers);
    todo!("WP2: profile_sync.build_check_prompt")
}

/// `build_fill_prompt(site, changes)`: enters exactly the approved changes.
pub fn build_fill_prompt(site: &Site, changes: &[ProfileChange]) -> String {
    let _ = (site, changes);
    todo!("WP2: profile_sync.build_fill_prompt")
}

/// `clean_changes(raw)`: the worker's list, reduced to usable changes with an id (at most 25).
pub fn clean_changes(raw: Option<&Value>) -> Vec<ProfileChange> {
    let _ = raw;
    todo!("WP2: profile_sync.clean_changes")
}
