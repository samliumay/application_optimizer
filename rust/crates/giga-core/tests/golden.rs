//! The golden files of WP1 (`rust/testdata/golden/`, generated from the Python code), a wider
//! CPython-generated fixture for `pyurl` (`tests/data/pyurl.json`), and the Python tests of the
//! config files: `TestAutopilotSettingsCheck`, `TestAutomationConfigFiles`,
//! `TestAboutYou.test_new_installation_copies_the_example`.

use giga_core::automation_config::read_automation_config;
use giga_core::autopilot_settings::{AutopilotSettings, clean_autopilot_settings, load_autopilot_settings};
use giga_core::config::{Profile, load_config};
use giga_core::pyurl;
use serde_json::{Map, Value, json};

fn golden(name: &str) -> Value {
    let text = match name {
        "clean_autopilot_settings" => include_str!("../../../testdata/golden/clean_autopilot_settings.json"),
        "read_automation_config" => include_str!("../../../testdata/golden/read_automation_config.json"),
        "urlsplit" => include_str!("../../../testdata/golden/urlsplit.json"),
        "urljoin" => include_str!("../../../testdata/golden/urljoin.json"),
        "quote" => include_str!("../../../testdata/golden/quote.json"),
        "parse_qs" => include_str!("../../../testdata/golden/parse_qs.json"),
        _ => unreachable!("{name}"),
    };
    serde_json::from_str(text).unwrap()
}

fn obj(v: &Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

/// golden/clean_autopilot_settings.json.
#[test]
fn golden_clean_autopilot_settings() {
    for case in golden("clean_autopilot_settings").as_array().unwrap() {
        let got = match clean_autopilot_settings(&obj(&case["raw"])) {
            Ok(map) => json!({"ok": map}),
            Err(e) => {
                assert_eq!(e.http_status(), 400);
                json!({"error": ["ValueError", e.to_string()]})
            }
        };
        assert_eq!(got, case["result"], "{}", case["raw"]);
        if let Some(ok) = case["result"]["ok"].as_object() {
            let keys: Vec<_> = got["ok"].as_object().unwrap().keys().collect();
            assert_eq!(keys, ok.keys().collect::<Vec<_>>());
        }
    }
}

/// `TestAutopilotSettingsCheck.test_good_settings` and `test_bad_settings`.
#[test]
fn autopilot_settings_check() {
    let raw = json!({"min_score": "70", "interval_minutes": 20, "max_per_day": 1000, "discover": false, "region": "turkey",
                     "sources": [" LinkedIn ", ""], "unknown": 1});
    assert_eq!(
        Value::Object(clean_autopilot_settings(&obj(&raw)).unwrap()),
        json!({"min_score": 70, "interval_minutes": 20, "max_per_day": 1000, "discover": false, "region": "turkey", "sources": ["linkedin"]})
    );
    for bad in [
        json!({"min_score": 101}),
        json!({"min_score": "x"}),
        json!({"interval_minutes": 9}),
        json!({"interval_minutes": 61}),
        json!({"max_per_day": 1001}),
        json!({"max_per_company": 51}),
        json!({"discover": "yes"}),
        json!({"region": "eu"}),
        json!({"sources": "linkedin"}),
        json!({"sources": [1]}),
        json!({"min_score": [1]}),
        json!({"region": 1}),
    ] {
        assert!(clean_autopilot_settings(&obj(&bad)).is_err(), "{bad}");
    }
}

/// `load_autopilot_settings`, `apply` and `public_view`.
#[test]
fn autopilot_settings_file() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("autopilot.json");
    let defaults = load_autopilot_settings(&path);
    assert_eq!(defaults, AutopilotSettings::default());
    std::fs::write(
        &path,
        r#"{"enabled": true, "min_score": 70, "sources": ["ats"], "region": "turkey", "last_harvest_at": 17.5,
            "discover_index": 3, "unknown": 1, "interval_minutes": "x", "max_per_day": "7"}"#,
    )
    .unwrap();
    let mut s = load_autopilot_settings(&path);
    assert!(s.enabled);
    assert_eq!((s.min_score, s.interval_minutes, s.max_per_day), (70, 30, 7)); // "x" keeps the default
    assert_eq!(
        (s.sources.clone(), s.region.as_str(), s.last_harvest_at, s.discover_index),
        (vec!["ats".into()], "turkey", 17.5, 3)
    );
    let full = Value::Object(s.to_map());
    let keys: Vec<_> = full.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "enabled",
            "min_score",
            "kariyer_min_score",
            "sources",
            "only_shortlisted",
            "easy_apply_first",
            "region",
            "interval_minutes",
            "max_per_day",
            "max_per_company",
            "discover",
            "prepare_nato",
            "last_harvest_at",
            "discover_index"
        ]
    );
    assert_eq!(
        giga_core::pyjson::to_string(&AutopilotSettings::default().to_map()).unwrap(),
        r#"{"enabled": false, "min_score": 65, "kariyer_min_score": 55, "sources": [], "only_shortlisted": false, "easy_apply_first": false, "region": "all", "interval_minutes": 30, "max_per_day": 0, "max_per_company": 3, "discover": true, "prepare_nato": true, "last_harvest_at": 0.0, "discover_index": 0}"#
    );
    let public = s.public_view();
    assert!(!public.contains_key("last_harvest_at") && !public.contains_key("discover_index"));
    assert_eq!(public.len(), 12);
    let changes = clean_autopilot_settings(&obj(&json!({"easy_apply_first": true, "max_per_company": "5"}))).unwrap();
    s.apply(&changes);
    s.apply(&obj(&json!({"last_harvest_at": 0.0, "discover_index": 4})));
    assert!(s.easy_apply_first);
    assert_eq!((s.max_per_company, s.last_harvest_at, s.discover_index), (5, 0.0, 4));
}

/// golden/read_automation_config.json.
#[test]
fn golden_read_automation_config() {
    for case in golden("read_automation_config").as_array().unwrap() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("automation.json"), s(&case["automation_json"])).unwrap();
        let cfg = read_automation_config(&Profile::from_value(case["profile"].clone()), tmp.path());
        let got = Value::Object(cfg.0.clone());
        assert_eq!(got, case["result"], "{case}");
        let keys: Vec<_> = cfg.0.keys().collect();
        assert_eq!(keys, case["result"].as_object().unwrap().keys().collect::<Vec<_>>(), "key order");
    }
}

/// `TestAutomationConfigFiles.test_both_entry_points_merge_the_same_way`.
#[test]
fn both_entry_points_merge_the_same_way() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("automation.json"), r#"{"model": "opus", "ai_engine": "claude"}"#).unwrap();
    let profile = Profile::from_value(json!({"automation": {"browser_executable": "/opt/brave", "cooldown_min_sec": 1,
        "cooldown_max_sec": 2, "claude_timeout_sec": 3, "model": "haiku"}}));
    let expected = json!({"browser_executable": "/opt/brave", "cooldown_min_sec": 1, "cooldown_max_sec": 2,
        "claude_timeout_sec": 3, "model": "opus", "preferred_browser": "/opt/brave", "cooldown_min": 1,
        "cooldown_max": 2, "apply_timeout_seconds": 3, "ai_engine": "claude"});
    assert_eq!(Value::Object(read_automation_config(&profile, tmp.path()).0), expected);
    std::fs::write(tmp.path().join("automation.json"), "not json").unwrap();
    let odd = Profile::from_value(json!({"automation": "x"}));
    assert!(read_automation_config(&odd, tmp.path()).0.is_empty());
    // No file at all.
    assert!(read_automation_config(&odd, &tmp.path().join("missing")).0.is_empty());
}

/// `TestAboutYou.test_new_installation_copies_the_example`, plus the built-in examples.
#[test]
fn new_installation_copies_the_example() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path();
    std::fs::write(folder.join("x.example.json"), r#"{"a": 1}"#).unwrap();
    assert_eq!(load_config(folder, "x.json").unwrap(), json!({"a": 1}));
    assert!(folder.join("x.json").is_file());
    // The file wins once it exists.
    std::fs::write(folder.join("x.json"), r#"{"a": 2}"#).unwrap();
    assert_eq!(load_config(folder, "x.json").unwrap(), json!({"a": 2}));
    // No example file: the one built into the binary.
    let profile = load_config(folder, "profile.json").unwrap();
    assert!(profile.get("identity").is_some());
    assert_eq!(std::fs::read_to_string(folder.join("profile.json")).unwrap(), giga_core::config::examples::PROFILE);
    // Neither: Python's FileNotFoundError; a broken file: the JSON error (the app does not start).
    assert!(load_config(folder, "nothing.json").is_err());
    std::fs::write(folder.join("broken.json"), "{").unwrap();
    assert!(load_config(folder, "broken.json").is_err());
}

// ---------------------------------------------------------------- pyurl

/// golden/urlsplit.json.
#[test]
fn golden_urlsplit() {
    for case in golden("urlsplit").as_array().unwrap() {
        let p = pyurl::urlsplit(s(&case["url"])).unwrap();
        let got = json!({"url": case["url"], "scheme": p.scheme, "netloc": p.netloc, "path": p.path,
            "query": p.query, "fragment": p.fragment, "hostname": p.hostname(), "username": p.username()});
        assert_eq!(&got, case);
    }
}

/// golden/urljoin.json.
#[test]
fn golden_urljoin() {
    for case in golden("urljoin").as_array().unwrap() {
        assert_eq!(pyurl::urljoin(s(&case["base"]), s(&case["url"])), s(&case["joined"]), "{case}");
    }
}

/// golden/quote.json.
#[test]
fn golden_quote() {
    for case in golden("quote").as_array().unwrap() {
        assert_eq!(pyurl::quote(s(&case["text"])), s(&case["quote"]), "{case}");
        assert_eq!(pyurl::quote_plus(s(&case["text"])), s(&case["quote_plus"]), "{case}");
    }
}

/// golden/parse_qs.json.
#[test]
fn golden_parse_qs() {
    for case in golden("parse_qs").as_array().unwrap() {
        let got = serde_json::to_value(pyurl::parse_qs(s(&case["query"]))).unwrap();
        assert_eq!(got, case["parsed"], "{case}");
    }
    let qs = pyurl::parse_qs("a=1&a=2");
    assert_eq!((pyurl::first(&qs, "a", "x"), pyurl::first(&qs, "b", "x")), ("1", "x"));
}

/// tests/data/pyurl.json: about 900 more cases from CPython 3.14 (tests/data/gen_pyurl.py), errors
/// included.
#[test]
fn pyurl_like_cpython() {
    let data: Value = serde_json::from_str(include_str!("data/pyurl.json")).unwrap();
    let mut wrong = Vec::new();
    for case in data["urlsplit"].as_array().unwrap() {
        let url = s(&case[0]);
        let got = match pyurl::urlsplit(url) {
            Ok(p) => json!({"ok": [p.scheme, p.netloc, p.path, p.query, p.fragment, p.hostname(), p.username()]}),
            Err(e) => json!({"error": e.to_string()}),
        };
        if got != case[1] {
            wrong.push(format!("urlsplit({url:?}): {got} vs Python {}", case[1]));
        }
    }
    for case in data["urljoin"].as_array().unwrap() {
        let (base, url) = (s(&case[0]), s(&case[1]));
        let got = match pyurl::try_urljoin(base, url) {
            Ok(j) => json!({"ok": j}),
            Err(e) => json!({"error": e.to_string()}),
        };
        if got != case[2] {
            wrong.push(format!("urljoin({base:?}, {url:?}): {got} vs Python {}", case[2]));
        }
    }
    for case in data["quote"].as_array().unwrap() {
        let t = s(&case[0]);
        if pyurl::quote(t) != s(&case[1]) || pyurl::quote_plus(t) != s(&case[2]) {
            wrong.push(format!(
                "quote({t:?}): {} {} vs Python {} {}",
                pyurl::quote(t),
                pyurl::quote_plus(t),
                case[1],
                case[2]
            ));
        }
    }
    for case in data["parse_qs"].as_array().unwrap() {
        let got = serde_json::to_value(pyurl::parse_qs(s(&case[0]))).unwrap();
        if got != case[1] {
            wrong.push(format!("parse_qs({:?}): {got} vs Python {}", s(&case[0]), case[1]));
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn netloc_and_bad_addresses() {
    assert_eq!(pyurl::netloc("https://Jobs.Lever.co/x"), "Jobs.Lever.co");
    assert_eq!(pyurl::netloc("http://[::1/"), "");
    assert_eq!(pyurl::urljoin("http://[::1/", "x"), "");
    let err = pyurl::urlsplit("http://[::1/").unwrap_err();
    assert_eq!((err.to_string(), err.http_status()), ("Invalid IPv6 URL".into(), 400));
}

/// Rounds were set in hours before: a saved `interval_hours` is read as minutes up to the hour, and a
/// saved `interval_minutes` out of range is brought back into 10..=60.
#[test]
fn round_interval_from_older_files() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("autopilot.json");
    let minutes = |text: &str| {
        std::fs::write(&path, text).unwrap();
        load_autopilot_settings(&path).interval_minutes
    };
    assert_eq!(minutes(r#"{"interval_hours": 3}"#), 60);
    assert_eq!(minutes(r#"{"interval_hours": 0}"#), 10);
    assert_eq!(minutes(r#"{"interval_hours": 3, "interval_minutes": 15}"#), 15, "minutes win");
    assert_eq!(minutes(r#"{"interval_minutes": 15, "interval_hours": 3}"#), 15, "in either order");
    assert_eq!(minutes(r#"{"interval_minutes": 5}"#), 10);
    assert_eq!(minutes(r#"{"interval_minutes": 500}"#), 60);
    let mut s = AutopilotSettings::default();
    s.apply(&serde_json::from_str(r#"{"interval_hours": 2}"#).unwrap());
    assert!(!s.to_map().contains_key("interval_hours"), "saved as minutes from now on");
}
