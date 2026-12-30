//! golden/prompts.json `text/*`, `profile_check/*` and `profile_fill/*`: the text helpers' prompts
//! (with the model alias and timeout they ask for) and the profile prompts, byte for byte.

mod common;

use std::sync::Mutex;

use serde_json::json;

use giga_core::Result;
use giga_core::ai::TextModel;
use giga_jobs::advice::{analyze_fit, draft_answer, prepare_nato_application, read_cv, suggest_cv_changes};
use giga_jobs::profile_sync::{SITES, build_check_prompt, build_fill_prompt, clean_changes};

/// Records `[model=<alias> timeout=<s>]\n<prompt>` like gen_golden.py's fake `_run_claude`, and
/// answers `{"identity": {}}`.
#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl TextModel for Recorder {
    fn complete(&self, prompt: &str, claude_model: &str, timeout_secs: u64) -> Result<String> {
        self.0.lock().unwrap().push(format!("[model={claude_model} timeout={timeout_secs}]\n{prompt}"));
        Ok("{\"identity\": {}}".into())
    }
}

impl Recorder {
    fn pop(&self) -> String {
        self.0.lock().unwrap().pop().unwrap()
    }
}

fn check(key: &str, got: &str) {
    let golden = common::golden("prompts.json");
    let want = golden[key].as_str().unwrap_or_else(|| panic!("no golden {key}"));
    assert!(got == want, "{key}: {}", common::first_difference(got, want));
}

#[test]
fn text_helper_prompts() {
    let rec = Recorder::default();
    read_cv(&rec, "CV TEXT\nDeniz Fixture\nRust").unwrap();
    check("text/read_cv", &rec.pop());
    let job = common::job(&common::prompt_job());
    let cvs: Vec<String> = (0..45).map(|i| format!("cv{i}.pdf")).collect();
    for key in ["plain", "with_guidance"] {
        let profile = common::profile(key);
        analyze_fit(&rec, &job, &profile).unwrap();
        check(&format!("text/analyze_fit/{key}"), &rec.pop());
        draft_answer(&rec, &job, "Why us?", &profile, "Turkish").unwrap();
        check(&format!("text/draft_answer/{key}"), &rec.pop());
        suggest_cv_changes(&rec, &job, "general_cyber.pdf", &"CV TEXT ".repeat(3000), &cvs, &profile).unwrap();
        check(&format!("text/cv_advice/{key}"), &rec.pop());
    }
    let profile = common::profile("with_guidance");
    for (name, posting) in
        [("nato", "Duties: SOC work."), ("nato_no_ai", "Applications prepared with Generative AI are rejected.")]
    {
        let mut nato = common::prompt_job();
        nato["ats"] = json!("nato_unjobnet");
        nato["description"] = json!("NATO official vacancy. Closing: 05 Jan 2099.");
        let result = prepare_nato_application(&rec, &common::job(&nato), posting, &profile).unwrap();
        check(&format!("text/{name}"), &rec.pop());
        check(&format!("text/{name}/result"), &result);
    }
}

#[test]
fn profile_prompts() {
    let changes = clean_changes(Some(&json!([
        {"section": "Headline", "current": "", "new": "Security Engineer | Rust", "reason": "Missing."},
        {"section": "About", "current": "old", "new": "old"},
        "junk",
        {"section": "Skills", "current": "Python", "new": "Python, Rust", "reason": 5},
    ])));
    assert_eq!(changes.len(), 2);
    assert_eq!((changes[1].id, changes[1].reason.as_str()), (2, "5"));
    let qa = common::qa();
    let answers = qa["auto_answers"].as_object().unwrap();
    let none = serde_json::Map::new();
    for site in &SITES {
        check(
            &format!("profile_check/{}", site.key),
            &build_check_prompt(site, &common::profile("with_guidance"), answers),
        );
        check(
            &format!("profile_check/{}/no_guidance", site.key),
            &build_check_prompt(site, &common::profile("plain"), &none),
        );
        check(&format!("profile_fill/{}", site.key), &build_fill_prompt(site, &changes));
    }
}

#[test]
fn clean_changes_limits() {
    let many: Vec<_> = (0..40).map(|i| json!({"section": format!("S{i}"), "new": "x".repeat(3000)})).collect();
    let out = clean_changes(Some(&json!(many)));
    assert_eq!(out.len(), 25);
    assert_eq!(out[24].id, 25);
    assert_eq!(out[0].new.chars().count(), 2600);
    assert_eq!(out[0].state, "open");
    assert!(clean_changes(Some(&json!({"a": 1}))).is_empty());
    assert!(clean_changes(None).is_empty());
}
