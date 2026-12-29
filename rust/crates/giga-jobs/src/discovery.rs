//! Turning the jobs a discovery worker read off a search page into job rows (`core/discovery.py`).

use serde_json::Value;

use giga_core::config::Profile;
use giga_core::models::NewJob;

/// `DEFAULT_DISCOVER_URLS`: the search to run when none is given, `(portal, address, label)`.
pub const DEFAULT_DISCOVER_URLS: [(&str, &str, &str); 2] = [
    ("kariyer", "https://www.kariyer.net/is-ilanlari?kw=siber+guvenlik", "Kariyer.net · Siber Güvenlik"),
    (
        "linkedin",
        "https://www.linkedin.com/jobs/search/?keywords=cyber%20security%20engineer&location=Turkey&f_AL=true",
        "LinkedIn Easy Apply · Cyber Security (TR)",
    ),
];
pub const TURKEY_WORDS: [&str; 5] = ["turkey", "türkiye", "ankara", "istanbul", "izmir"];

/// `DEFAULT_DISCOVER_URLS.get(portal, DEFAULT_DISCOVER_URLS["kariyer"])`: `(address, label)`.
pub fn default_discover_url(portal: &str) -> (&'static str, &'static str) {
    let found = DEFAULT_DISCOVER_URLS.iter().find(|(p, _, _)| *p == portal).unwrap_or(&DEFAULT_DISCOVER_URLS[0]);
    (found.1, found.2)
}

/// `make_discover_external_id(portal, url, company, title)`: `linkedin:<6+ digits>`,
/// `kariyer:<5+ digits>`, else `<portal>:<first 16 hex of sha1(url or "company|title", lowercased)>`.
pub fn make_discover_external_id(portal: &str, url: &str, company: &str, title: &str) -> String {
    let _ = (portal, url, company, title);
    todo!("WP2: discovery.make_discover_external_id")
}

/// `jobs_from_discovery(raw_jobs, portal, target_url, target_name, cap, profile)`: rows ready for
/// `upsert_jobs` from the first `cap` items, each with `easy_apply` in `extra`.
pub fn jobs_from_discovery(
    raw_jobs: &[Value],
    portal: &str,
    target_url: &str,
    target_name: &str,
    cap: usize,
    profile: &Profile,
) -> Vec<NewJob> {
    let _ = (raw_jobs, portal, target_url, target_name, cap, profile);
    todo!("WP2: discovery.jobs_from_discovery")
}
