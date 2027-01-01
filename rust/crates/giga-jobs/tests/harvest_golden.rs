//! tests/data/harvest.json (written by gen_harvest.py from the Python harvester): the same canned
//! pages give the same jobs, scores, reasons, sources and errors. One worker, so the order is fixed.
//! The scores and reasons follow the scorer: `GIGA_BLESS_SCORER=1` rewrites the results after a
//! deliberate scorer change (see scorer_golden.rs), and the diff is reviewed.

mod common;

use std::collections::HashMap;

use serde_json::{Value, json};

use giga_core::config::Companies;
use giga_jobs::harvester::{Fetch, FetchError, harvest_all};

struct Pages(HashMap<String, Value>);

impl Fetch for Pages {
    fn text(&self, url: &str, _timeout_secs: u64, _accept: &str) -> Result<String, FetchError> {
        match self.0.get(url) {
            Some(Value::String(body)) => Ok(body.clone()),
            Some(Value::Array(err)) => {
                let code = err[0].as_u64().unwrap() as u16;
                Err(FetchError {
                    status: Some(code),
                    message: format!("HTTP Error {code}: {}", err[1].as_str().unwrap()),
                })
            }
            _ => Err(FetchError { status: Some(404), message: "HTTP Error 404: Not Found".into() }),
        }
    }

    fn pause(&self, _seconds: f64) {}
}

#[test]
fn harvests_like_python() {
    let path = format!("{}/tests/data/harvest.json", env!("CARGO_MANIFEST_DIR"));
    let cases: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let bless = std::env::var_os("GIGA_BLESS_SCORER").is_some();
    let mut blessed = cases.clone();
    for (name, case) in cases.as_object().unwrap() {
        let pages = Pages(case["pages"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        let profile = common::profile(case["profile"].as_str().unwrap());
        let companies = Companies::from_value(case["companies"].clone());
        let res = harvest_all(
            &pages,
            &companies,
            &profile,
            case["mode"].as_str().unwrap(),
            case["min_score"].as_i64().unwrap(),
            1,
        );
        let got = serde_json::to_value(&res).unwrap();
        if bless {
            for key in ["jobs", "per_company", "errors", "count"] {
                blessed[name]["result"][key] = got[key].clone();
            }
            continue;
        }
        let want = &case["result"];
        let (gj, wj) = (got["jobs"].as_array().unwrap(), want["jobs"].as_array().unwrap());
        assert_eq!(gj.len(), wj.len(), "{name}: {:#}", json!(gj.iter().map(|j| &j["title"]).collect::<Vec<_>>()));
        for (g, w) in gj.iter().zip(wj) {
            assert_eq!(g, w, "{name}");
        }
        assert_eq!(got["per_company"], want["per_company"], "{name}");
        assert_eq!(got["errors"], want["errors"], "{name}");
        assert_eq!(got["count"], want["count"], "{name}");
    }
    if bless {
        std::fs::write(&path, serde_json::to_string_pretty(&blessed).unwrap() + "\n").unwrap();
    }
}
