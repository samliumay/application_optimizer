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

/// The scores and reasons in it follow the scorer: `GIGA_BLESS_SCORER=1` rewrites the results after a
/// deliberate scorer change (see scorer_golden.rs).
#[test]
fn rows_from_discovery() {
    let g = common::golden("jobs_from_discovery.json");
    let bless = std::env::var_os("GIGA_BLESS_SCORER").is_some();
    let mut blessed = g.clone();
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
            if bless {
                blessed["results"][format!("{portal}/{key}")] = got;
            } else {
                assert_eq!(got, g["results"][format!("{portal}/{key}")], "{portal}/{key}");
            }
        }
    }
    if bless {
        common::write_golden("jobs_from_discovery.json", &blessed);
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

/// TestDiscoveredJobsToday.test_external_ids.
#[test]
fn external_id_rules() {
    let make = make_discover_external_id;
    assert_eq!(make("linkedin", "https://www.linkedin.com/jobs/view/4012345678/", "A", "B"), "linkedin:4012345678");
    assert_eq!(make("kariyer", "https://www.kariyer.net/is-ilani/x-1234567", "A", "B"), "kariyer:1234567");
    let id = make("Career_Page", "https://Firm.com/J", "A", "B");
    assert!(
        id.starts_with("career_page:")
            && id.len() == "career_page:".len() + 16
            && id[12..].chars().all(|c| c.is_ascii_hexdigit())
    );
    assert_eq!(
        make("career_page", "https://Firm.com/J", "A", "B"),
        make("career_page", "https://firm.com/j", "X", "Y")
    );
    assert_ne!(make("", "", "A", "B"), make("", "", "A", "C"));
}

/// TestDiscoveredJobsToday.test_linkedin_rows (the rows part; the manager is WP4's).
#[test]
fn linkedin_rows() {
    let items = json!([
        {"title": "Security Engineer", "company": "Firm", "location": "Berlin, Germany", "url": "/jobs/view/4012345678/", "description_snippet": "SIEM", "easy_apply": true},
        {"title": "Sales Manager", "company": "Firm", "url": "/jobs/view/4012345679/"},
        {"title": "Software Engineer", "location": "EMEA Remote", "url": "https://www.linkedin.com/jobs/view/4012345680/"},
        {"title": "Software Engineer", "location": "EMEA Remote", "url": "https://www.linkedin.com/jobs/view/4012345680/"},
        "junk",
        {"title": "", "url": "/jobs/view/1"}
    ]);
    let rows = jobs_from_discovery(items.as_array().unwrap(), "linkedin", "", "Q", 15, &common::profile("plain"));
    assert_eq!(rows.len(), 2);
    let first = serde_json::to_value(&rows[0]).unwrap();
    for (k, v) in [
        ("external_id", json!("linkedin:4012345678")),
        ("company", json!("Firm")),
        ("ats", json!("linkedin")),
        ("title", json!("Security Engineer")),
        ("location", json!("Berlin, Germany")),
        ("region", json!("Global")),
        ("url", json!("https://www.linkedin.com/jobs/view/4012345678/")),
        ("description", json!("[Easy Apply] SIEM")),
        ("easy_apply", json!(true)),
    ] {
        assert_eq!(first[k], v, "{k}");
    }
    for k in ["score", "track", "tier", "cv_path", "reasons"] {
        assert!(first.get(k).is_some(), "{k}");
    }
    assert_eq!(
        (rows[1].company.as_str(), rows[1].region.as_str(), rows[1].description.as_str()),
        ("Linkedin Employer", "EU", "Discovered via Q (linkedin).")
    );
}

/// TestDiscoveredJobsToday.test_kariyer_rows_are_in_turkey.
#[test]
fn kariyer_rows_are_in_turkey() {
    let items = json!([{"title": "Yazılım Mühendisi", "company": "Firm", "url": "/is-ilani/firm-yazilim-1234567"}]);
    let rows = jobs_from_discovery(items.as_array().unwrap(), "kariyer", "", "Q", 15, &common::profile("plain"));
    let j = &rows[0];
    assert_eq!(
        (j.location.as_str(), j.region.as_str(), j.tier.as_str(), j.url.as_str()),
        ("Turkey", "TR", "general", "https://www.kariyer.net/is-ilani/firm-yazilim-1234567")
    );
}

/// TestDiscoveredJobsToday.test_career_page_rows.
#[test]
fn career_page_rows() {
    let url = "https://www.firm.com.tr/kariyer";
    let items = json!([
        {"title": "Destek Uzmanı", "location": "İstanbul", "url": "/kariyer/1", "easy_apply": true},
        {"title": "A", "url": url}, {"title": "B", "url": ""},
        {"title": "Trap", "url": "http://127.0.0.1/x"}
    ]);
    let rows = jobs_from_discovery(items.as_array().unwrap(), "career_page", url, "Q", 40, &common::profile("plain"));
    let titles: Vec<&str> = rows.iter().map(|j| j.title.as_str()).collect();
    assert_eq!(titles, ["Destek Uzmanı", "A", "B"]);
    assert!(rows.iter().all(|j| j.company == "www.firm.com.tr" && j.extra["easy_apply"] == false));
    assert_eq!((rows[0].url.as_str(), rows[0].region.as_str()), ("https://www.firm.com.tr/kariyer/1", "TR"));
    let ids: std::collections::HashSet<&str> = rows.iter().map(|j| j.external_id.as_str()).collect();
    assert_eq!(ids.len(), 3);
}
