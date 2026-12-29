//! The job harvester (`core/harvester.py`): Lever, Greenhouse, Ashby, LinkedIn's public guest search,
//! NATO (UNjobnet), Baykar, Remotive and Arbeitnow, fetched concurrently (8 threads) and scored.
//!
//! The network is behind [`Fetch`], so tests use canned pages and nothing reaches a job site.

use serde_json::{Map, Value};

use giga_core::Result;
use giga_core::config::{Companies, Profile};
use giga_core::models::NewJob;

/// `BROWSER_UA`.
pub const BROWSER_UA: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

/// A failed fetch. `status` is the HTTP status when there was one (429 stops the LinkedIn batch).
/// `message` is shown under the source's errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchError {
    pub status: Option<u16>,
    pub message: String,
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FetchError {}

/// `_fetch_text(url, timeout, accept)`: GET with the browser user agent, `Accept-Language:
/// en-US,en;q=0.9`, the body decoded as UTF-8 with replacement characters.
pub trait Fetch: Send + Sync {
    fn text(&self, url: &str, timeout_secs: u64, accept: &str) -> std::result::Result<String, FetchError>;
}

/// The real network, through `ureq`.
#[derive(Debug, Default)]
pub struct HttpFetch;

impl Fetch for HttpFetch {
    fn text(&self, url: &str, timeout_secs: u64, accept: &str) -> std::result::Result<String, FetchError> {
        let _ = (url, timeout_secs, accept);
        todo!("WP2: harvester._fetch_text with ureq (status in FetchError for HTTP errors)")
    }
}

/// `strip_html(raw)`: tags removed (`<[^>]+>` → space), entities decoded (`html.unescape`), spaces
/// squeezed, stripped. Note Python unescapes *before* removing tags.
pub fn strip_html(raw: &str) -> String {
    let _ = raw;
    todo!("WP2: harvester.strip_html")
}

/// One error entry of a harvest: `{"company": name, "error": message}`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HarvestError {
    pub company: String,
    pub error: String,
}

/// `harvest_all`'s answer: the scored jobs (best first), the count, jobs per source and errors.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HarvestResult {
    pub jobs: Vec<NewJob>,
    pub count: i64,
    pub per_company: indexmap::IndexMap<String, i64>,
    pub errors: Vec<HarvestError>,
}

/// `harvest_all(companies_cfg, profile, mode, min_score, max_workers)`. `mode`: all, TR, ats,
/// linkedin, NATO, public. Sources run concurrently; LinkedIn queries run one after another with
/// 2.5 s between them (stopping on HTTP 429). `per_company` follows completion order in Python; here
/// it follows completion order too (callers must not depend on it).
pub fn harvest_all(
    fetch: &dyn Fetch,
    companies: &Companies,
    profile: &Profile,
    mode: &str,
    min_score: i64,
    max_workers: usize,
) -> HarvestResult {
    let _ = (fetch, companies, profile, mode, min_score, max_workers);
    todo!("WP2: harvester.harvest_all")
}

/// `harvest_board(board, profile, min_score)`: one Lever/Greenhouse/Ashby board.
pub fn harvest_board(
    fetch: &dyn Fetch,
    board: &Map<String, Value>,
    profile: &Profile,
    min_score: i64,
) -> (String, Vec<NewJob>, Option<String>) {
    let _ = (fetch, board, profile, min_score);
    todo!("WP2: harvester.harvest_board")
}

/// `fetch_nato_posting(url)`: the full text of one NATO vacancy, or "" if the page has none.
pub fn fetch_nato_posting(fetch: &dyn Fetch, url: &str) -> Result<String> {
    let _ = (fetch, url);
    todo!("WP2: harvester.fetch_nato_posting")
}
