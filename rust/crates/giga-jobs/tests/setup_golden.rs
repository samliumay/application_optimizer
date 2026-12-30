//! tests/data/setup.json (written by gen_setup.py from the Python code): `about_you`,
//! `save_about_you`, `list_cvs` and `setup_problem` give Python's answers on the same files.

use serde_json::{Map, Value, json};

use giga_core::childenv::ChildEnv;
use giga_core::config::{Profile, QaBank};
use giga_jobs::setup::{about_you, list_cvs, save_about_you, setup_problem};

const OLD_TIMES: [&str; 2] = ["2026-01-01T00:00:00+00:00", "2026-01-02T00:00:00+00:00"];

/// The time of a new learned answer as `{NOW}`, as the generator writes it.
fn mask_now(qa: &mut Value) {
    for x in qa["learned_answers"].as_array_mut().into_iter().flatten() {
        if let Some(t) = x.get("added_at").and_then(Value::as_str)
            && t.starts_with("20")
            && !OLD_TIMES.contains(&t)
        {
            x["added_at"] = json!("{NOW}");
        }
    }
}

#[test]
fn about_you_like_python() {
    let home = tempfile::tempdir().unwrap();
    let home_text = home.path().display().to_string();
    let path = format!("{}/tests/data/setup.json", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap().replace("{HOME}", &home_text);
    let data: Value = serde_json::from_str(&text).unwrap();
    for f in data["files"].as_array().unwrap() {
        let p = home.path().join(f.as_str().unwrap());
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"%PDF-1.4").unwrap();
    }
    let env = ChildEnv::from_vars([]).with("HOME", home.path());
    let cv_dir = home.path().join("cvs");
    assert_eq!(data["cases"].as_array().unwrap().len(), 13);
    for case in data["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let profile = Profile::from_value(case["profile"].clone());
        let qa = QaBank::from_value(case["qa"].clone());
        if case.get("about").is_some() {
            let got = Value::Object(about_you(&env, &profile, &qa, &cv_dir));
            assert_eq!(got, case["result"]["ok"], "{name}");
            assert_eq!(json!(list_cvs(&env, &profile, &cv_dir)), case["list_cvs"], "{name}");
            assert_eq!(setup_problem(&env, &profile), case["problem"].as_str().unwrap(), "{name}");
            continue;
        }
        let sent: Map<String, Value> = case["sent"].as_object().cloned().unwrap();
        match save_about_you(&env, &profile, &qa, &sent, &cv_dir) {
            Ok((p, q)) => {
                let mut q = Value::Object(q.0);
                mask_now(&mut q);
                let want = &case["result"]["ok"];
                assert!(want.is_array(), "{name}: Python refused it: {}", case["result"]);
                assert_eq!(Value::Object(p.0.clone()), want[0], "{name}: profile");
                assert_eq!(q, want[1], "{name}: Q&A");
                // Key order too: the files are rewritten from these.
                let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
                assert_eq!(keys(&Value::Object(p.0.clone())), keys(&want[0]), "{name}: profile key order");
                assert_eq!(keys(&p.0["identity"]), keys(&want[0]["identity"]), "{name}: identity key order");
                assert_eq!(keys(&q), keys(&want[1]), "{name}: Q&A key order");
                for (g, w) in
                    q["learned_answers"].as_array().unwrap().iter().zip(want[1]["learned_answers"].as_array().unwrap())
                {
                    assert_eq!(keys(g), keys(w), "{name}: learned answer key order");
                }
            }
            Err(e) => {
                assert_eq!(e.http_status(), 400, "{name}");
                assert_eq!(json!({"error": e.to_string()}), case["result"], "{name}");
            }
        }
    }
}
