//! Turning the jobs a discovery worker read off a search page into job rows (`core/discovery.py`).

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};
use sha1::{Digest, Sha1};

use giga_core::config::Profile;
use giga_core::models::NewJob;
use giga_core::pyjson::{py_str, str_or_empty, truthy};
use giga_core::text::{py_strip, py_title, take_chars};

use crate::career_pages::{CAREER_PAGE, clean_page_url_str};
use crate::scorer::{ScoreInput, is_engineering_role, matches_own_title, score_and_route};
use giga_core::pyurl::{try_urljoin as urljoin, urlsplit};

/// `DEFAULT_DISCOVER_URLS`: the search to run when none is given, `(portal, address, label)`.
pub const DEFAULT_DISCOVER_URLS: [(&str, &str, &str); 3] = [
    ("kariyer", "https://www.kariyer.net/is-ilanlari?kw=siber+guvenlik", "Kariyer.net · Siber Güvenlik"),
    (
        "linkedin",
        "https://www.linkedin.com/jobs/search/?keywords=cyber%20security%20engineer&location=Turkey&f_AL=true",
        "LinkedIn Easy Apply · Cyber Security (TR)",
    ),
    ("indeed", "https://tr.indeed.com/jobs?q=cyber+security+engineer&sort=date", "Indeed TR · Cyber Security"),
];
pub const TURKEY_WORDS: [&str; 5] = ["turkey", "türkiye", "ankara", "istanbul", "izmir"];

/// `DEFAULT_DISCOVER_URLS.get(portal, DEFAULT_DISCOVER_URLS["kariyer"])`: `(address, label)`.
pub fn default_discover_url(portal: &str) -> (&'static str, &'static str) {
    let found = DEFAULT_DISCOVER_URLS.iter().find(|(p, _, _)| *p == portal).unwrap_or(&DEFAULT_DISCOVER_URLS[0]);
    (found.1, found.2)
}

/// `make_discover_external_id(portal, url, company, title)`: `linkedin:<6+ digits>`,
/// `kariyer:<5+ digits>`, `indeed:<jk>`, else `<portal>:<first 16 hex of sha1(url or "company|title", lowercased)>`.
///
/// Stable, so finding the same job again updates the same row.
pub fn make_discover_external_id(portal: &str, url: &str, company: &str, title: &str) -> String {
    let p = py_strip(if portal.is_empty() { "portal" } else { portal }).to_lowercase();
    let clean_url = py_strip(url);
    if p == "linkedin" {
        if let Some(m) = LINKEDIN_ID.captures(clean_url).and_then(|c| c.get(1)) {
            return format!("linkedin:{}", m.as_str());
        }
    } else if p == "kariyer"
        && let Some(m) = KARIYER_ID.captures(clean_url).and_then(|c| c.get(1))
    {
        return format!("kariyer:{}", m.as_str());
    } else if p == "indeed"
        && let Some(m) = INDEED_ID.captures(clean_url).and_then(|c| c.get(1))
    {
        return format!("indeed:{}", m.as_str().to_lowercase());
    }
    let digest_src = if clean_url.is_empty() {
        format!("{}|{}", company.to_lowercase(), title.to_lowercase())
    } else {
        clean_url.to_lowercase()
    };
    let digest = Sha1::digest(digest_src.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{p}:{}", &hex[..16])
}

static LINKEDIN_ID: LazyLock<Regex> = LazyLock::new(|| compile(r"(\d{6,})"));
static KARIYER_ID: LazyLock<Regex> = LazyLock::new(|| compile(r"(\d{5,})(?:[/?#]|$)"));
/// Indeed's job key: `jk=` followed by 16 hex digits, the same on every Indeed country site.
static INDEED_ID: LazyLock<Regex> = LazyLock::new(|| compile(r"[?&]jk=([0-9A-Fa-f]{16})(?:[&#]|$)"));

fn compile(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(re) => re,
        Err(err) => panic!("bad constant pattern {pattern:?}: {err}"),
    }
}

/// `_job_url(portal, target_url, raw_url)`: the job's absolute address, or `None` if it is not a
/// public web address. The worker copies these from a web page and the apply worker opens them
/// later, so a `javascript:`, `file:` or private-network address is refused. An empty address stays
/// empty (except on career pages, where it means the page itself).
fn job_url(portal: &str, target_url: &str, raw_url: &str) -> Option<String> {
    if portal == CAREER_PAGE {
        let joined = urljoin(target_url, raw_url).ok()?;
        return clean_page_url_str(&joined).ok();
    }
    // The sign-in portals (Indeed has a site per country): relative links belong to the search page's
    // own site.
    if crate::portals::sign_in_portal(portal).is_some() {
        let joined = urljoin(target_url, raw_url).ok()?;
        return if raw_url.is_empty() { Some(String::new()) } else { clean_page_url_str(&joined).ok() };
    }
    let base_origin = if portal == "kariyer" { "https://www.kariyer.net" } else { "https://www.linkedin.com" };
    let url = if raw_url.starts_with('/') { urljoin(base_origin, raw_url).ok()? } else { raw_url.to_string() };
    if url.is_empty() { Some(url) } else { clean_page_url_str(&url).ok() }
}

/// Yenibiriş, SecretCV and Youthall: every job is in Turkey, like on Kariyer.net.
fn turkish_site(portal: &str) -> bool {
    crate::portals::sign_in_portal(portal).is_some_and(|p| p.turkish)
}

/// Whether `target_url` is Turkey's own Indeed site (`tr.indeed.com`).
fn is_turkey_indeed(portal: &str, target_url: &str) -> bool {
    portal == "indeed"
        && urlsplit(target_url).ok().and_then(|s| s.hostname()).is_some_and(|h| h.eq_ignore_ascii_case("tr.indeed.com"))
}

/// `_region(portal, target_url, location)`: `(region, tier)`: Turkey (every Kariyer.net, Turkish
/// portal, and `tr.indeed.com` job is), Europe, or anywhere else.
fn region(portal: &str, target_url: &str, location: &str) -> (&'static str, &'static str) {
    // "İstanbul" lowercases to a dotted i.
    let loc_low = location.to_lowercase().replace("i\u{307}", "i");
    if portal == "kariyer"
        || turkish_site(portal)
        || is_turkey_indeed(portal, target_url)
        || TURKEY_WORDS.iter().any(|w| loc_low.contains(w))
    {
        return ("TR", "general");
    }
    (if loc_low.contains("europe") || loc_low.contains("emea") { "EU" } else { "Global" }, "global")
}

/// `jobs_from_discovery(raw_jobs, portal, target_url, target_name, cap, profile)`: rows ready for
/// `upsert_jobs` from the first `cap` items, each with `easy_apply` in `extra`.
///
/// Dropped: items without a title, titles that are not engineering roles or one of the user's own
/// job titles (on a career page the user chose, every title counts), unsafe addresses and repeats.
pub fn jobs_from_discovery(
    raw_jobs: &[Value],
    portal: &str,
    target_url: &str,
    target_name: &str,
    cap: usize,
    profile: &Profile,
) -> Vec<NewJob> {
    let own_page = portal == CAREER_PAGE;
    let mut jobs = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    for item in raw_jobs.iter().take(cap) {
        let Some(item) = item.as_object() else { continue };
        let title = py_strip(&str_or_empty(item.get("title"))).to_string();
        let mut company = py_strip(&str_or_empty(item.get("company"))).to_string();
        if company.is_empty() {
            company = if own_page {
                // `urlsplit(target_url).hostname`; Python would carry `None` on (never for a saved page).
                urlsplit(target_url).ok().and_then(|s| s.hostname()).unwrap_or_default()
            } else {
                format!("{} Employer", py_title(portal))
            };
        }
        if title.is_empty() || !(own_page || is_engineering_role(&title) || matches_own_title(&title, profile)) {
            continue;
        }
        let location_raw = match item.get("location") {
            Some(v) if truthy(v) => py_str(v),
            _ if portal == "kariyer" || turkish_site(portal) => "Turkey".into(),
            _ => String::new(),
        };
        let mut location = py_strip(&location_raw).to_string();
        let Some(url) = job_url(portal, target_url, py_strip(&str_or_empty(item.get("url")))) else { continue };
        let easy_apply = item.get("easy_apply").is_some_and(truthy) && !own_page;

        // Positions without a page of their own share the career page's address, so the title tells
        // them apart.
        let same_page = own_page && url.trim_end_matches('/') == target_url.trim_end_matches('/');
        let id_url = if same_page { format!("{url}#{title}") } else { url.clone() };
        let ext_id = make_discover_external_id(portal, &id_url, &company, &title);
        if !seen_ids.insert(ext_id.clone()) {
            continue;
        }

        let (region, tier) = region(portal, target_url, &location);
        if location.is_empty() {
            location = if region == "TR" { "Turkey".into() } else { "Remote".into() };
        }
        let mut desc = py_strip(&str_or_empty(item.get("description_snippet"))).to_string();
        if desc.is_empty() {
            desc = format!("Discovered via {target_name} ({portal}).");
        }
        if easy_apply {
            desc = format!("[Easy Apply] {desc}");
        }
        let scored = score_and_route(
            &ScoreInput {
                title: &title,
                location: &location,
                description: &desc,
                company_region: region,
                company_tier: tier,
                ats: portal,
            },
            profile,
        );
        let mut extra = Map::new();
        extra.insert("easy_apply".into(), Value::Bool(easy_apply));
        jobs.push(NewJob {
            external_id: ext_id,
            company,
            ats: portal.to_string(),
            title,
            location,
            region: region.to_string(),
            url,
            description: take_chars(&desc, 8000).to_string(),
            score: scored.score,
            track: scored.track,
            tier: scored.tier,
            cv_path: scored.cv_path,
            reasons: scored.reasons,
            extra,
        });
    }
    jobs
}
