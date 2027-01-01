//! golden/with_own_searches.json, wanted_unwanted.json and is_example.json, and TestAboutYou
//! (without the load_config test, which is WP1's), ported from tests/test_setup.py.

mod common;

use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::{Map, Value, json};

use giga_core::childenv::ChildEnv;
use giga_core::config::{Companies, Profile, QaBank, examples};
use giga_jobs::playbooks::{ApplyPrompt, build_apply_prompt};
use giga_jobs::setup::{
    about_you, cv_text, is_example, list_cvs, save_about_you, setup_problem, store_cv, unwanted, wanted,
    with_own_searches,
};

#[test]
fn golden_with_own_searches() {
    let companies = Companies::from_value(
        json!({"linkedin_queries": [{"name": "LI", "keywords": "k"}], "kariyer_queries": [{"name": "K"}], "ats_boards": []}),
    );
    for case in common::golden("with_own_searches.json").as_array().unwrap() {
        let got = with_own_searches(&companies, &Profile::from_value(case["profile"].clone()));
        assert_eq!(Value::Object(got.0), case["result"], "{}", case["profile"]);
    }
}

#[test]
fn golden_wanted_unwanted() {
    let profile = common::profile("with_guidance");
    for case in common::golden("wanted_unwanted.json").as_array().unwrap() {
        let job = common::job(&case["job"]);
        assert_eq!(unwanted(&job, &profile), case["unwanted"].as_bool().unwrap(), "{}", case["job"]);
        assert_eq!(wanted(&job, &profile), case["wanted"].as_bool().unwrap(), "{}", case["job"]);
    }
}

#[test]
fn golden_is_example() {
    for case in common::golden("is_example.json").as_array().unwrap() {
        assert_eq!(
            is_example(&Profile::from_value(case["profile"].clone())),
            case["is_example"].as_bool().unwrap(),
            "{case}"
        );
    }
}

struct Case {
    _tmp: tempfile::TempDir,
    cvs: PathBuf,
    env: ChildEnv,
    pdf: String,
}

impl Case {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let cvs = tmp.path().join("cvs");
        let env = ChildEnv::from_vars([]).with("HOME", tmp.path()).with("PATH", tmp.path().join("bin"));
        Self { cvs, env, pdf: b64(b"%PDF-1.4 x"), _tmp: tmp }
    }

    fn page(&self, extra: Value) -> Map<String, Value> {
        let mut page = json!({"identity": {"full_name": "Işıl Güneş Öz", "email": "isil@mail.test", "phone": "+90 555 000", "location": "İzmir, Turkey"}})
            .as_object()
            .cloned()
            .unwrap();
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            page.insert(k, v);
        }
        page
    }

    fn save(&self, profile: &Profile, qa: &QaBank, page: &Map<String, Value>) -> giga_core::Result<(Profile, QaBank)> {
        save_about_you(&self.env, profile, qa, page, &self.cvs)
    }

    fn saved(&self, extra: Value) -> (Profile, QaBank) {
        self.save(&example_profile(), &example_qa(), &self.page(extra)).unwrap()
    }

    fn shown(&self, profile: &Profile, qa: &QaBank) -> Map<String, Value> {
        about_you(&self.env, profile, qa, &self.cvs)
    }
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn example_profile() -> Profile {
    Profile::from_value(serde_json::from_str(examples::PROFILE).unwrap())
}

fn example_qa() -> QaBank {
    QaBank::from_value(serde_json::from_str(examples::QA_BANK).unwrap())
}

fn text(v: &impl serde::Serialize) -> String {
    serde_json::to_string(v).unwrap()
}

#[test]
fn example_person_never_leaks_into_a_real_profile() {
    let c = Case::new();
    let (profile, qa) = (example_profile(), example_qa());
    let shown = c.shown(&profile, &qa);
    assert!(!text(&shown).contains("Example"), "{}", text(&shown));
    assert!(!setup_problem(&c.env, &profile).is_empty());
    let mut page = shown.clone();
    for (k, v) in c.page(json!({})) {
        page.insert(k, v);
    }
    let (new, new_qa) = c.save(&profile, &qa, &page).unwrap();
    assert!(!text(&(&new, &new_qa)).contains("Example"));
    assert!(!text(&(&new.0["identity"], &new_qa)).contains("example.com"));
    assert_eq!(new.0["identity"]["first_name"], "Isil Gunes");
    assert_eq!(new.0["identity"]["last_name"], "Oz");
    assert_eq!(new.0["identity"]["city"], "İzmir");
    assert_eq!(new.0["automation"], profile.0["automation"]);
    assert!(setup_problem(&c.env, &new).contains("CV"));
}

#[test]
fn saving_without_changes_keeps_everything() {
    let c = Case::new();
    let (profile, qa) = c.saved(json!({
        "education": [{"degree": "BSc", "extra": "kept"}], "experience_summary": ["Job"],
        "answers": {"learned_answers": [{"question": "Q", "answer": "A"}], "quick_fields": [{"label": "Address", "value": "Street"}]}
    }));
    let mut page = c.shown(&profile, &qa);
    let labels: Vec<&Value> = page["answers"]["quick_fields"].as_array().unwrap().iter().map(|q| &q["label"]).collect();
    assert_eq!(labels, [&json!("Address")]);
    assert_eq!(c.save(&profile, &qa, &page).unwrap(), (profile.clone(), qa.clone()));
    page["identity"]["phone"] = json!("+90 111");
    let (changed, changed_qa) = c.save(&profile, &qa, &page).unwrap();
    assert_eq!(changed.0["identity"]["phone_digits"], "90111");
    assert!(changed_qa.0["quick_fields"].as_array().unwrap().contains(&json!({"label": "Phone", "value": "+90 111"})));
    assert!(!text(&changed_qa).contains("555"));
}

#[test]
fn answers_learned_meanwhile_are_kept() {
    let c = Case::new();
    let answer = |q: &str| json!({"question": q, "answer": "A"});
    let (profile, mut qa) = c.saved(json!({"answers": {"learned_answers": [answer("one"), answer("two")]}}));
    let mut extra = answer("new");
    extra["portal"] = json!("x");
    extra["added_at"] = json!("t");
    qa.0.get_mut("learned_answers").unwrap().as_array_mut().unwrap().push(extra);
    let mut page = c.shown(&profile, &qa);
    page["answers"]["learned_answers"] = json!([answer("one")]);
    page["answers"]["learned_loaded"] = json!(["one", "two"]);
    let (_, after) = c.save(&profile, &qa, &page).unwrap();
    let questions: Vec<&Value> =
        after.0["learned_answers"].as_array().unwrap().iter().map(|x| &x["question"]).collect();
    assert_eq!(questions, [&json!("one"), &json!("new")]);
    // The answer that was already there keeps its portal and date.
    assert_eq!(after.0["learned_answers"][1]["portal"], "x");
    assert_eq!(after.0["learned_answers"][1]["added_at"], "t");
}

#[test]
fn corrected_name_and_unclear_location() {
    let c = Case::new();
    let mut first = c.page(json!({}));
    first["identity"]["full_name"] = json!("Isil Oz");
    let (profile, qa) = c.save(&example_profile(), &example_qa(), &first).unwrap();
    let mut page = c.shown(&profile, &qa);
    page["identity"]["full_name"] = json!("Işıl Öz");
    let (_, after) = c.save(&profile, &qa, &page).unwrap();
    let values: Map<String, Value> = after.0["quick_fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| (q["label"].as_str().unwrap().to_string(), q["value"].clone()))
        .collect();
    assert_eq!((&values["Full Name"], &values["Full Name (ASCII)"]), (&json!("Işıl Öz"), &json!("Isil Oz")));
    page["identity"]["location"] = json!("Berlin");
    let err = c.save(&profile, &qa, &page).unwrap_err();
    assert!(err.to_string().contains("city and country"));
    assert_eq!(err.http_status(), 400);
}

#[test]
fn missing_cv_stays_chosen_and_home_paths_work() {
    let c = Case::new();
    let cv = store_cv(&c.cvs, "a.pdf", &c.pdf).unwrap();
    let (mut profile, qa) = c.saved(json!({"master_cv": cv.display().to_string()}));
    profile.0.insert("cv_root".into(), json!("/not/mounted"));
    std::fs::remove_file(&cv).unwrap();
    let page = c.shown(&profile, &qa);
    let (again, _) = c.save(&profile, &qa, &page).unwrap();
    assert_eq!(
        (again.0["master_cv"].clone(), again.0["cv_root"].clone()),
        (json!(cv.display().to_string()), json!("/not/mounted"))
    );
    store_cv(&c.cvs, "a.pdf", &c.pdf).unwrap();
    let mut home = profile.clone();
    home.0.insert("master_cv".into(), json!("~/cvs/a.pdf"));
    assert_eq!(setup_problem(&c.env, &home), "");
}

#[test]
fn bad_input_is_refused() {
    let c = Case::new();
    let mut bad = vec![json!({"identity": {"full_name": "A"}}).as_object().cloned().unwrap()];
    bad.push(c.page(json!({"master_cv": "/etc/passwd"})));
    bad.push(c.page(json!({"education": ["x"]})));
    bad.push(c.page(json!({"experience_summary": "x"})));
    bad.push(c.page(json!({"guidance": {"text": ["x"]}})));
    for page in bad {
        let err = c.save(&example_profile(), &example_qa(), &page).unwrap_err();
        assert_eq!(err.http_status(), 400, "{page:?}: {err}");
    }
    let mut no_mail = c.page(json!({}));
    no_mail["identity"]["email"] = json!("me@example.com");
    assert_eq!(
        c.save(&example_profile(), &example_qa(), &no_mail).unwrap_err().to_string(),
        "Enter your email address."
    );
}

#[test]
fn cv_upload() {
    let c = Case::new();
    let first = store_cv(&c.cvs, "../../My CV.pdf", &c.pdf).unwrap();
    assert_eq!(first, c.cvs.join("My_CV.pdf"));
    assert_eq!(store_cv(&c.cvs, "My CV.pdf", &c.pdf).unwrap(), first);
    let other = store_cv(&c.cvs, "My CV.pdf", &b64(b"%PDF-1.4 y")).unwrap();
    assert_eq!(other.file_name().unwrap(), "My_CV_2.pdf");
    for bad in [b64(b"<html>"), "not base64!".to_string()] {
        assert_eq!(store_cv(&c.cvs, "a.pdf", &bad).unwrap_err().http_status(), 400);
    }
    assert_eq!(store_cv(&c.cvs, "C:\\Users\\x\\..pdf", &c.pdf).unwrap().file_name().unwrap(), "pdf.pdf");
    assert_eq!(store_cv(&c.cvs, "...", &c.pdf).unwrap().file_name().unwrap(), "CV.pdf");
    assert_eq!(
        store_cv(&c.cvs, "Çağrı ŞAHİN cv.v2.pdf", &c.pdf).unwrap().file_name().unwrap(),
        "Çağrı_ŞAHİN_cv.v2.pdf"
    );
    let (new, _) = c.saved(json!({"master_cv": first.display().to_string()}));
    assert_eq!(setup_problem(&c.env, &new), "");
    let files = list_cvs(&c.env, &new, &c.cvs);
    assert_eq!(files[0], first.display().to_string());
    assert_eq!(files.len(), 5, "{files:?}");
}

/// Python's `b64decode(validate=True)`, case by case (answers taken from Python 3.14).
#[test]
fn base64_is_checked_like_python() {
    let c = Case::new();
    let msg = "The file did not arrive correctly. Try again.";
    for (data, ok) in [
        ("QR==", true),
        ("QUI", false),
        ("QUI=", true),
        ("QUI==", false),
        ("=QUI", false),
        ("QU=I", false),
        ("QUJD\n", false),
        ("QUJDRA==QUJD", false),
        ("", true),
        ("QUJDRA=", false),
        ("QUJD====", false),
        ("ÄUJD", false),
        ("QUJ D", false),
    ] {
        let got = store_cv(&c.cvs, "a.pdf", data).unwrap_err().to_string();
        // Decoded data is never a PDF here, so a good encoding gets the PDF message.
        assert_eq!(got == msg, !ok, "{data:?}: {got}");
    }
}

/// TestAboutYou.test_guidance.
#[test]
fn guidance() {
    let profile = Profile::from_value(
        json!({"guidance": {"text": "Skip shift work", "avoid_companies": ["acme"], "avoid_words": ["intern", "Satış"], "search_titles": ["Data Engineer"]}, "identity": {"country": "Türkiye"}}),
    );
    let job = |company: &str, title: &str, status: &str| {
        common::job(&json!({"company": company, "title": title, "status": status}))
    };
    assert!(unwanted(&job("ACME Corp", "Engineer", "new"), &profile));
    assert!(unwanted(&job("B", "Software Intern", "new"), &profile));
    assert!(unwanted(&job("B", "SATIŞ Uzmanı", "new"), &profile));
    assert!(!unwanted(&job("B", "International Engineer", "new"), &profile));
    assert!(!unwanted(&job("ACME", "Engineer", "shortlisted"), &profile));
    let found = with_own_searches(&Companies::from_value(json!({"linkedin_queries": [{"name": "old"}]})), &profile);
    assert_eq!(found.0["linkedin_queries"].as_array().unwrap().len(), 2);
    assert!(found.0["kariyer_queries"][0]["url"].as_str().unwrap().contains("kw=Data+Engineer"));
    let j = job("A", "T", "new");
    let prompt = build_apply_prompt(&ApplyPrompt {
        job: &j,
        profile: &profile,
        qa_bank: &QaBank::default(),
        cv_path: "/cv.pdf",
        mode: "auto_submit",
        run_screenshot_dir: Path::new("/tmp/x"),
        human_answer: None,
        engine: "playwright_mcp",
        transcript_path: "",
        captcha_wait_secs: 0,
        email_codes: false,
        application_emails: &[],
    });
    assert!(prompt.contains("Skip shift work"));
    assert!(prompt.contains("never change the safety contract"));
}

/// `cv_text` runs `pdftotext -layout <path> -` from the given PATH (a fake script here).
#[test]
fn cv_text_uses_pdftotext() {
    let c = Case::new();
    let none = cv_text(&c.env, Path::new("/x.pdf")).unwrap_err();
    assert!(none.to_string().contains("needs `pdftotext`"));
    let bin = c._tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = bin.join("pdftotext");
    std::fs::write(&script, "#!/bin/sh\n[ \"$1\" = -layout ] && [ \"$3\" = - ] || exit 3\nif [ \"$2\" = short.pdf ]; then echo hi; exit 0; fi\nprintf '  %0300d  \\n' 0\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let got = cv_text(&c.env, Path::new("cv.pdf")).unwrap();
    assert_eq!(got, "0".repeat(300));
    let short = cv_text(&c.env, Path::new("short.pdf")).unwrap_err();
    assert!(short.to_string().starts_with("No text could be read"));
}
