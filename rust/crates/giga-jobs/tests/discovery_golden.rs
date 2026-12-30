//! golden/external_ids.json and jobs_from_discovery.json, and TestDiscoveredJobsToday /
//! TestDiscoveredAddressesAreChecked.

mod common;

use serde_json::{Value, json};

use giga_jobs::discovery::{jobs_from_discovery, make_discover_external_id};

#[test]
fn external_ids() {
    for case in common::golden("external_ids.json").as_array().unwrap() {
        let a: Vec<&str> = case["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(make_discover_external_id(a[0], a[1], a[2], a[3]), case["id"].as_str().unwrap(), "{a:?}");
    }
}

#[test]
fn rows_from_discovery() {
    let g = common::golden("jobs_from_discovery.json");
    let items = g["items"].as_array().unwrap();
    let page_items = g["page_items"].as_array().unwrap();
    for key in ["plain", "with_guidance"] {
        let profile = common::profile(key);
        let runs: [(&str, &[Value], &str, &str, usize); 3] = [
            ("linkedin", items, "https://www.linkedin.com/jobs/search/?x", "LinkedIn · X", 8),
            ("kariyer", items, "https://www.kariyer.net/is-ilanlari?kw=x", "Kariyer · X", 40),
            ("career_page", page_items, "https://firm.example/careers", "firm.example", 40),
        ];
        for (portal, raw, url, name, cap) in runs {
            let got = serde_json::to_value(jobs_from_discovery(raw, portal, url, name, cap, &profile)).unwrap();
            assert_eq!(got, g["results"][format!("{portal}/{key}")], "{portal}/{key}");
        }
    }
}

/// Only public web addresses are kept: scripts, local files and private networks are dropped.
#[test]
fn only_public_web_addresses_are_kept() {
    let profile = common::profile("plain");
    let items = json!([
        {"title": "Security Engineer", "url": "javascript:alert(1)"},
        {"title": "Security Engineer", "url": "file:///etc/passwd"},
        {"title": "Security Engineer", "url": "http://127.0.0.1:8787/api/auto/start"},
        {"title": "Security Engineer", "url": "https://192.168.1.10/job"},
        {"title": "Security Engineer", "url": "https://router.local/job"},
        {"title": "Security Engineer", "url": "https://www.linkedin.com/jobs/view/4100000009/"},
        {"title": "Security Engineer", "url": ""}
    ]);
    let rows = jobs_from_discovery(
        items.as_array().unwrap(),
        "linkedin",
        "https://www.linkedin.com/jobs/search/",
        "X",
        40,
        &profile,
    );
    let urls: Vec<&str> = rows.iter().map(|r| r.url.as_str()).collect();
    assert_eq!(urls, ["https://www.linkedin.com/jobs/view/4100000009/", ""]);
    let page = json!([{"title": "A", "url": "javascript:alert(1)"}, {"title": "B", "url": "file:///x"}, {"title": "C", "url": "http://10.0.0.1/"}]);
    assert!(
        jobs_from_discovery(
            page.as_array().unwrap(),
            "career_page",
            "https://firm.example/careers",
            "firm",
            40,
            &profile
        )
        .is_empty()
    );
}
