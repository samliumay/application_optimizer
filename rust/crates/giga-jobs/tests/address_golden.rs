//! golden/clean_page_url.json and detect_portal.json, and the address tests of the Python suite
//! (TestCareerPageAddress, TestCareerPages.test_a_page_address_keeps_its_fragment / private addresses).

mod common;

use serde_json::{Value, json};

use giga_jobs::career_pages::{ADDRESS_HELP, clean_page_url};
use giga_jobs::playbooks::detect_portal;

#[test]
fn clean_page_url_golden() {
    for case in common::golden("clean_page_url.json").as_array().unwrap() {
        assert_eq!(common::ok_or_error(clean_page_url(&case["raw"])), case["result"], "{}", case["raw"]);
    }
}

#[test]
fn detect_portal_golden() {
    for case in common::golden("detect_portal.json").as_array().unwrap() {
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        let got = detect_portal(&text(&case["job"]["ats"]), &text(&case["job"]["url"]));
        assert_eq!(got, case["portal"].as_str().unwrap(), "{}", case["job"]);
    }
}

#[test]
fn accepted_addresses() {
    for (raw, want) in [
        ("https://company.com/careers", "https://company.com/careers"),
        ("company.com/careers", "https://company.com/careers"),
        ("  http://jobs.firm.example/#/jobs ", "http://jobs.firm.example/#/jobs"),
        ("https://şirket.com.tr/kariyer", "https://şirket.com.tr/kariyer"),
    ] {
        assert_eq!(clean_page_url(&json!(raw)).unwrap(), want);
    }
}

/// The worker must never be pointed at this computer, its network, a script or a local file.
#[test]
fn refused_addresses_keep_the_exact_rules() {
    for raw in [
        json!("javascript:alert(1)"),
        json!("JAVASCRIPT:alert(1)"),
        json!("file:///etc/passwd"),
        json!("file://localhost/etc/passwd"),
        json!("ftp://firm.example"),
        json!("data:text/html,x"),
        json!("https://user@firm.example"),
        json!("https://user:pw@firm.example"),
        json!("https://10.0.0.1/jobs"),
        json!("https://127.0.0.1:8787/"),
        json!("https://192.168.1.1/"),
        json!("https://[::1]/"),
        json!("https://[fe80::1%25eth0]/"),
        json!("https://localhost/"),
        json!("https://nas/"),
        json!("https://printer.local/"),
        json!("https://app.localhost/"),
        json!("https://x.internal/"),
        json!("https://a b.com/"),
        json!("https://a.com/\tx"),
        json!("https://[bad/"),
        json!(""),
        json!(null),
        json!(5),
    ] {
        let err = clean_page_url(&raw).unwrap_err();
        assert_eq!(err.to_string(), ADDRESS_HELP, "{raw}");
        assert_eq!(err.http_status(), 400);
    }
}
