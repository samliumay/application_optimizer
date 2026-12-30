//! The user's config files: `config/profile.json`, `qa_bank.json`, `companies.json`.
//!
//! These files are written by people and by the "About you" page, and the Python code reads them with
//! `dict.get(...) or default`, so a missing key or a value of an unexpected type never stops the app
//! from starting. To keep that, and to write the files back with their keys in the same order, each
//! file is a newtype over a JSON object ([`Profile`], [`QaBank`], [`Companies`]) with typed accessors
//! that reproduce the Python lookups. Unknown keys are kept as they are.
//!
//! Files the app owns (autopilot.json, career_pages.json, site_profiles.json) have typed structs in
//! [`crate::state`].

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::Result;
use crate::pyjson::{py_str, truthy};

/// The example files, built into the binary. A new installation starts from them when `config/`
/// has neither the file nor its `.example.json` (`setup.load_config`).
pub mod examples {
    pub const PROFILE: &str = include_str!("../../../../config/profile.example.json");
    pub const QA_BANK: &str = include_str!("../../../../config/qa_bank.example.json");
    pub const COMPANIES: &str = include_str!("../../../../config/companies.example.json");

    /// The built-in example for `config/<name>`, if there is one.
    pub fn for_name(name: &str) -> Option<&'static str> {
        match name {
            "profile.json" => Some(PROFILE),
            "qa_bank.json" => Some(QA_BANK),
            "companies.json" => Some(COMPANIES),
            _ => None,
        }
    }
}

/// `setup.load_config(config_dir, name)`: read `config/<name>`. On a new installation it is first
/// created as a copy of `config/<stem>.example.json` (or of the built-in example if that file is not
/// there either). A file that is not valid JSON is an error, as in Python (the app does not start).
pub fn load_config(config_dir: &Path, name: &str) -> Result<Value> {
    let path = config_dir.join(name);
    if !path.is_file() {
        // `path.with_suffix(".example.json")`: the last extension replaced.
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let example = path.with_file_name(format!("{stem}.example.json"));
        // `shutil.copyfile`: the bytes only, the new file gets the default mode.
        match std::fs::read(&example) {
            Ok(bytes) => std::fs::write(&path, bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match examples::for_name(name) {
                Some(text) => std::fs::write(&path, text)?,
                None => return Err(e.into()),
            },
            Err(e) => return Err(e.into()),
        }
    }
    Ok(serde_json::from_str(&std::fs::read_to_string(&path)?)?)
}

/// `.get(key)` on an object, as an `Option`.
fn get<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    map.get(key)
}

/// `str(map.get(key) or "")`.
fn text(map: &Map<String, Value>, key: &str) -> String {
    match get(map, key) {
        Some(v) if truthy(v) => py_str(v),
        _ => String::new(),
    }
}

/// `map.get(key) or {}` when it is an object.
fn object<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    get(map, key).and_then(Value::as_object)
}

/// `map.get(key) or []` when it is a list.
fn list<'a>(map: &'a Map<String, Value>, key: &str) -> &'a [Value] {
    get(map, key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// `config/profile.json`: identity, education, experience, CVs, guidance and the old `automation` block.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Profile(pub Map<String, Value>);

impl Profile {
    pub fn from_value(value: Value) -> Self {
        match value {
            Value::Object(map) => Self(map),
            _ => Self::default(),
        }
    }

    pub fn as_map(&self) -> &Map<String, Value> {
        &self.0
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }

    /// `profile.get("identity") or {}`, in file order (the order matters to `save_about_you`).
    pub fn identity(&self) -> Option<&Map<String, Value>> {
        object(&self.0, "identity")
    }

    /// `str((profile.get("identity") or {}).get(key) or "")`.
    pub fn identity_text(&self, key: &str) -> String {
        self.identity().map(|m| text(m, key)).unwrap_or_default()
    }

    /// A list section (`education`, `experience_summary`, `embedded_and_systems`, `certifications`).
    pub fn list(&self, key: &str) -> &[Value] {
        list(&self.0, key)
    }

    /// `profile.get("guidance") or {}`.
    pub fn guidance(&self) -> Option<&Map<String, Value>> {
        object(&self.0, "guidance")
    }

    /// `str((profile.get("guidance") or {}).get("text") or "").strip()`.
    pub fn guidance_text(&self) -> String {
        self.guidance().map(|g| crate::text::py_strip(&text(g, "text")).to_string()).unwrap_or_default()
    }

    /// A guidance list (`want_companies`, `avoid_companies`, `avoid_words`, `search_titles`).
    pub fn guidance_list(&self, key: &str) -> &[Value] {
        self.guidance().map(|g| list(g, key)).unwrap_or(&[])
    }

    /// `str(profile.get("master_cv") or "")`.
    pub fn master_cv(&self) -> String {
        text(&self.0, "master_cv")
    }

    /// `str(profile.get("cv_root") or "")`.
    pub fn cv_root(&self) -> String {
        text(&self.0, "cv_root")
    }

    /// `str(profile.get("transcript") or "")`.
    pub fn transcript(&self) -> String {
        text(&self.0, "transcript")
    }

    /// `profile.get("cvs") or {}`: tier -> track -> path.
    pub fn cvs(&self) -> Option<&Map<String, Value>> {
        object(&self.0, "cvs")
    }

    /// `profile.get("cvs", {}).get(tier, {}).get(track)`, when it is a non-empty value.
    pub fn routed_cv(&self, tier: &str, track: &str) -> Option<String> {
        let path = self.cvs()?.get(tier)?.as_object()?.get(track)?;
        truthy(path).then(|| py_str(path))
    }

    /// The old `automation` block (read by `read_automation_config`).
    pub fn automation_block(&self) -> Option<&Map<String, Value>> {
        object(&self.0, "automation")
    }
}

/// `config/qa_bank.json`: the answers the worker may use.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QaBank(pub Map<String, Value>);

impl QaBank {
    pub fn from_value(value: Value) -> Self {
        match value {
            Value::Object(map) => Self(map),
            _ => Self::default(),
        }
    }

    pub fn as_map(&self) -> &Map<String, Value> {
        &self.0
    }

    /// `quick_fields`: `[{"label", "value"}]`.
    pub fn quick_fields(&self) -> &[Value] {
        list(&self.0, "quick_fields")
    }

    /// `standard_answers`: `[{"label", "value"}]`.
    pub fn standard_answers(&self) -> &[Value] {
        list(&self.0, "standard_answers")
    }

    /// `auto_answers`: `{"key": "answer"}`.
    pub fn auto_answers(&self) -> Option<&Map<String, Value>> {
        object(&self.0, "auto_answers")
    }

    /// `learned_answers`: `[{"question", "answer", "portal", "added_at"}]`.
    pub fn learned_answers(&self) -> &[Value] {
        list(&self.0, "learned_answers")
    }
}

/// `config/companies.json`: the sources the harvester and the browser searches use.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Companies(pub Map<String, Value>);

impl Companies {
    pub fn from_value(value: Value) -> Self {
        match value {
            Value::Object(map) => Self(map),
            _ => Self::default(),
        }
    }

    pub fn as_map(&self) -> &Map<String, Value> {
        &self.0
    }

    /// A list of sources: `ats_boards`, `linkedin_queries`, `tr_direct_feeds`, `kariyer_queries`,
    /// `nato_feeds`, `public_feeds`, `manual_portals`, `linkedin_easy_apply_queries`.
    pub fn sources(&self, key: &str) -> &[Value] {
        list(&self.0, key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn examples_are_built_in_and_parse() {
        for name in ["profile.json", "qa_bank.json", "companies.json"] {
            let text = examples::for_name(name).unwrap();
            assert!(serde_json::from_str::<Value>(text).unwrap().is_object(), "{name}");
        }
    }

    #[test]
    fn accessors_follow_python_get_or() {
        let p = Profile::from_value(json!({
            "identity": {"full_name": "Ada", "email": null},
            "cvs": {"general": {"ai": "/cv/ai.pdf", "cyber": ""}},
            "guidance": {"text": "  be brief  ", "search_titles": ["Rust Engineer"]},
            "master_cv": "/cv/m.pdf"
        }));
        assert_eq!(p.identity_text("full_name"), "Ada");
        assert_eq!(p.identity_text("email"), "");
        assert_eq!(p.routed_cv("general", "ai").as_deref(), Some("/cv/ai.pdf"));
        assert_eq!(p.routed_cv("general", "cyber"), None);
        assert_eq!(p.routed_cv("nato", "ai"), None);
        assert_eq!(p.guidance_text(), "be brief");
        assert_eq!(p.guidance_list("search_titles").len(), 1);
        assert_eq!(p.master_cv(), "/cv/m.pdf");
        assert!(p.list("education").is_empty());
    }
}
