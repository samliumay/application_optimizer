//! The job harvester (`core/harvester.py`): Lever, Greenhouse, Ashby, LinkedIn's public guest search,
//! NATO (UNjobnet), Baykar, Remotive and Arbeitnow, fetched concurrently (8 threads) and scored.
//!
//! The network is behind [`Fetch`], so tests use canned pages and nothing reaches a job site.

use std::collections::{HashSet, VecDeque};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value};

use giga_core::config::{Companies, Profile};
use giga_core::models::{NATO_ATS, NewJob, Score};
use giga_core::pyjson::{self, py_str, str_or_empty, truthy};
use giga_core::pyurl::quote_plus;
use giga_core::sync::lock_or_recover;
use giga_core::text::{char_len, py_strip, take_chars};
use giga_core::{Error, Result};

use crate::pyre::py_ignorecase;
use crate::scorer::{ScoreInput, is_engineering_role, same_title, score_and_route};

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
///
/// Every network call of the harvester goes through this trait, so tests use canned pages and
/// nothing reaches a job site.
pub trait Fetch: Send + Sync {
    fn text(&self, url: &str, timeout_secs: u64, accept: &str) -> std::result::Result<String, FetchError>;

    /// `time.sleep(seconds)` between LinkedIn searches. Fakes override it so tests do not wait.
    fn pause(&self, seconds: f64) {
        std::thread::sleep(Duration::from_secs_f64(seconds));
    }
}

/// The real network, through `ureq` (http and https only).
#[derive(Debug, Default)]
pub struct HttpFetch;

impl Fetch for HttpFetch {
    fn text(&self, url: &str, timeout_secs: u64, accept: &str) -> std::result::Result<String, FetchError> {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(timeout_secs)))
            .http_status_as_error(false)
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let fail = |e: ureq::Error| FetchError { status: None, message: format!("<urlopen error {e}>") };
        let mut response = agent
            .get(url)
            .header("User-Agent", BROWSER_UA)
            .header("Accept", accept)
            .header("Accept-Language", "en-US,en;q=0.9")
            .call()
            .map_err(fail)?;
        let status = response.status();
        if status.as_u16() >= 400 {
            // urllib's HTTPError: "HTTP Error 429: Too Many Requests".
            return Err(FetchError {
                status: Some(status.as_u16()),
                message: format!("HTTP Error {}: {}", status.as_u16(), status.canonical_reason().unwrap_or("")),
            });
        }
        let bytes = response.body_mut().with_config().limit(64 * 1024 * 1024).read_to_vec().map_err(fail)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Python's `\s` (`str.isspace()`), which also has U+001C..U+001F.
fn py_space_pattern(pattern: &str) -> String {
    pattern.replace(r"\s", r"[\s\x1c-\x1f]")
}

fn compile(pattern: &str) -> Regex {
    match Regex::new(&py_space_pattern(pattern)) {
        Ok(re) => re,
        Err(err) => panic!("bad constant pattern {pattern:?}: {err}"),
    }
}

/// The harvester's patterns, compiled once.
struct Patterns {
    tag: Regex,
    ws: Regex,
    nato_tech: Regex,
    nato_exclude: Regex,
    baykar_skip: Regex,
    li_split: Regex,
    li_title: Regex,
    li_company: Regex,
    li_location: Regex,
    li_url: Regex,
    digits6: Regex,
    non_word: Regex,
    nato_link: Regex,
    nato_country: Regex,
    nato_grade: Regex,
    nato_closes: Regex,
}

static P: LazyLock<Patterns> = LazyLock::new(|| Patterns {
    tag: compile(r"<[^>]+>"),
    ws: compile(r"\s+"),
    nato_tech: py_ignorecase(&py_space_pattern(
        r"\b(cyber|security|software|network|cis\b|data|ai\b|cloud|digital|information|osint|cryptograph|system|linux|splunk|risk|ikm|interoperab|devsecops|cdao)\b",
    )),
    nato_exclude: py_ignorecase(
        r"\b(climate control|air conditioning|conference services|civil engineer|nurse|medical|travel clerk)\b",
    ),
    baykar_skip: py_ignorecase(
        r"\b(honing|machin|cnc|welding|composite|paint|mechanical manufacturing|structural|thermal|propulsion|aerodynamic|quality technician|sheet metal)\b",
    ),
    li_split: compile(r"<li\b"),
    li_title: compile(r"(?s)base-search-card__title[^>]*>\s*(.*?)\s*<"),
    li_company: compile(r"(?s)base-search-card__subtitle[^>]*>(.*?)</h4>"),
    li_location: compile(r"(?s)job-search-card__location[^>]*>\s*(.*?)\s*<"),
    li_url: compile(r#"base-card__full-link[^>]*href="([^"]+)""#),
    digits6: compile(r"(\d{6,})"),
    non_word: compile(r"\W+"),
    nato_link: compile(r#"(?s)href="(/jobs/detail/[^"]+)"[^>]*>(.*?)</a>"#),
    nato_country: compile(r#"href="/countries/[^"]+"[^>]*>([^<]+)</a>"#),
    nato_grade: compile(r"NATO Grade\s+([A-Z0-9\-]+)"),
    nato_closes: py_ignorecase(&py_space_pattern(r"Closes\s+([^<]+)")),
});

/// `strip_html(raw)`: tags removed (`<[^>]+>` → space), entities decoded (`html.unescape`), spaces
/// squeezed, stripped. Note Python unescapes *before* removing tags.
pub fn strip_html(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let text = htmlize::unescape(raw);
    let text = P.tag.replace_all(&text, " ");
    py_strip(&P.ws.replace_all(&text, " ")).to_string()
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

/// Why one source failed: the text Python's `str(exc)` would show (network errors may be worded
/// differently), and the HTTP status if there was one.
#[derive(Debug, Clone)]
struct SourceError {
    message: String,
    status: Option<u16>,
}

impl From<FetchError> for SourceError {
    fn from(e: FetchError) -> Self {
        Self { message: e.message, status: e.status }
    }
}

impl From<String> for SourceError {
    fn from(message: String) -> Self {
        Self { message, status: None }
    }
}

type SourceResult<T> = std::result::Result<T, SourceError>;

/// A job as the fetchers build it: Python's dict, in Python's key order.
type RawJob = Map<String, Value>;

/// `d[key]`: Python's `KeyError` text when it is missing.
fn key<'a>(map: &'a Map<String, Value>, k: &str) -> SourceResult<&'a Value> {
    map.get(k).ok_or_else(|| SourceError::from(format!("'{k}'")))
}

/// `d.get(key, default)`.
fn get_or(map: &Map<String, Value>, k: &str, default: &str) -> Value {
    map.get(k).cloned().unwrap_or_else(|| Value::String(default.into()))
}

/// The value as a dict, or Python's `AttributeError` text for `.get` on anything else.
fn as_dict(value: &Value) -> SourceResult<&Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| SourceError::from(format!("'{}' object has no attribute 'get'", pyjson::py_type_name(value))))
}

/// `(d.get(key) or {})` as a dict.
fn dict_or_empty<'a>(
    map: &'a Map<String, Value>,
    k: &str,
    empty: &'a Map<String, Value>,
) -> SourceResult<&'a Map<String, Value>> {
    match map.get(k) {
        Some(v) if truthy(v) => as_dict(v),
        _ => Ok(empty),
    }
}

/// The items of a list Python iterates; a missing value is no items.
fn items(value: Option<&Value>) -> SourceResult<&[Value]> {
    match value {
        None => Ok(&[]),
        Some(Value::Array(a)) => Ok(a),
        Some(v) if !truthy(v) && !v.is_null() => Ok(&[]),
        Some(v) => Err(format!("'{}' object is not iterable", pyjson::py_type_name(v)).into()),
    }
}

/// `(d.get(key) or "").strip()` (a value that is not text is written with `str()`).
fn text(map: &Map<String, Value>, k: &str) -> String {
    py_strip(&str_or_empty(map.get(k))).to_string()
}

/// `a or b or ""` over keys.
fn first_text(map: &Map<String, Value>, keys: &[&str]) -> String {
    keys.iter().find_map(|k| map.get(*k).filter(|v| truthy(v)).map(py_str)).unwrap_or_default()
}

/// `_fetch_json(url, timeout)`. A body that is not JSON fails the source (serde's wording, not
/// Python's).
fn fetch_json(fetch: &dyn Fetch, url: &str, timeout: u64) -> SourceResult<Value> {
    let body = fetch.text(url, timeout, "application/json")?;
    serde_json::from_str(&body).map_err(|e| SourceError::from(e.to_string()))
}

fn s(text: impl Into<String>) -> Value {
    Value::String(text.into())
}

fn fetch_lever(fetch: &dyn Fetch, board: &Map<String, Value>) -> SourceResult<Vec<RawJob>> {
    let slug = py_str(key(board, "slug")?);
    let data = fetch_json(fetch, &format!("https://api.lever.co/v0/postings/{slug}?mode=json"), 12)?;
    let mut out = Vec::new();
    let empty = Map::new();
    for item in data.as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let item = as_dict(item)?;
        let title = text(item, "text");
        if title.is_empty() || !is_engineering_role(&title) {
            continue;
        }
        let cats = dict_or_empty(item, "categories", &empty)?;
        let loc =
            match cats.get("location").filter(|v| truthy(v)).or_else(|| cats.get("allLocations").filter(|v| truthy(v)))
            {
                Some(Value::Array(list)) => s(list.iter().map(py_str).collect::<Vec<_>>().join(", ")),
                Some(v) => v.clone(),
                None => s(""),
            };
        let desc = strip_html(&first_text(item, &["descriptionPlain", "description"]));
        let mut lists = Vec::new();
        for lst in items(item.get("lists").filter(|v| truthy(v)))? {
            let lst = as_dict(lst)?;
            lists.push(strip_html(&format!("{} {}", str_or_empty(lst.get("text")), str_or_empty(lst.get("content")))));
        }
        let full_desc = py_strip(&format!("{desc} {}", lists.join(" "))).to_string();
        let location = if truthy(&loc) { py_str(&loc) } else { py_str(&get_or(board, "region", "")) };
        let mut j = RawJob::new();
        j.insert("external_id".into(), s(format!("lever:{slug}:{}", py_str(item.get("id").unwrap_or(&Value::Null)))));
        j.insert("company".into(), key(board, "name")?.clone());
        j.insert("ats".into(), s("lever"));
        j.insert("title".into(), s(title));
        j.insert("location".into(), s(location));
        j.insert("region".into(), get_or(board, "region", "Global"));
        j.insert("url".into(), s(first_text(item, &["hostedUrl", "applyUrl"])));
        j.insert("description".into(), s(take_chars(&full_desc, 8000)));
        j.insert("company_tier".into(), get_or(board, "tier", "global"));
        out.push(j);
    }
    Ok(out)
}

fn fetch_greenhouse(fetch: &dyn Fetch, board: &Map<String, Value>) -> SourceResult<Vec<RawJob>> {
    let slug = py_str(key(board, "slug")?);
    let data = fetch_json(fetch, &format!("https://boards-api.greenhouse.io/v1/boards/{slug}/jobs?content=true"), 16)?;
    let jobs = match &data {
        Value::Object(m) => items(m.get("jobs"))?,
        _ => &[],
    };
    let mut out = Vec::new();
    for item in jobs {
        let item = as_dict(item)?;
        let title = text(item, "title");
        if title.is_empty() || !is_engineering_role(&title) {
            continue;
        }
        let loc = match item.get("location").filter(|v| truthy(v)) {
            Some(Value::Object(m)) => get_or(m, "name", ""),
            Some(v) => s(py_str(v)),
            None => s(""),
        };
        let desc = strip_html(&str_or_empty(item.get("content")));
        let mut j = RawJob::new();
        j.insert(
            "external_id".into(),
            s(format!("greenhouse:{slug}:{}", py_str(item.get("id").unwrap_or(&Value::Null)))),
        );
        j.insert("company".into(), key(board, "name")?.clone());
        j.insert("ats".into(), s("greenhouse"));
        j.insert("title".into(), s(title));
        j.insert("location".into(), if truthy(&loc) { loc } else { get_or(board, "region", "") });
        j.insert("region".into(), get_or(board, "region", "Global"));
        j.insert("url".into(), s(str_or_empty(item.get("absolute_url"))));
        j.insert("description".into(), s(take_chars(&desc, 8000)));
        j.insert("company_tier".into(), get_or(board, "tier", "global"));
        out.push(j);
    }
    Ok(out)
}

fn fetch_ashby(fetch: &dyn Fetch, board: &Map<String, Value>) -> SourceResult<Vec<RawJob>> {
    let slug = py_str(key(board, "slug")?);
    let data = fetch_json(fetch, &format!("https://api.ashbyhq.com/posting-api/job-board/{slug}"), 14)?;
    let jobs = match &data {
        Value::Object(m) => items(m.get("jobs"))?,
        _ => &[],
    };
    let mut out = Vec::new();
    for item in jobs {
        let item = as_dict(item)?;
        let title = text(item, "title");
        if title.is_empty() || !is_engineering_role(&title) {
            continue;
        }
        let mut loc = str_or_empty(item.get("location"));
        if item.get("isRemote").is_some_and(truthy) {
            loc = if loc.is_empty() { "Remote".into() } else { py_strip(&format!("{loc} (Remote)")).to_string() };
        }
        let desc = strip_html(&first_text(item, &["descriptionPlain", "descriptionHtml"]));
        let id = item.get("id").filter(|v| truthy(v)).or_else(|| item.get("jobUrl")).unwrap_or(&Value::Null);
        let mut j = RawJob::new();
        j.insert("external_id".into(), s(format!("ashby:{slug}:{}", py_str(id))));
        j.insert("company".into(), key(board, "name")?.clone());
        j.insert("ats".into(), s("ashby"));
        j.insert("title".into(), s(title));
        j.insert("location".into(), if loc.is_empty() { get_or(board, "region", "") } else { s(loc) });
        j.insert("region".into(), get_or(board, "region", "Global"));
        j.insert("url".into(), s(first_text(item, &["jobUrl", "applyUrl"])));
        j.insert("description".into(), s(take_chars(&desc, 8000)));
        j.insert("company_tier".into(), get_or(board, "tier", "global"));
        out.push(j);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// More company boards (Workable, SmartRecruiters, Recruitee, Personio, Teamtailor) and remote job
// boards (Remote OK, Himalayas, We Work Remotely). Added after the Python version, so there is no
// Python counterpart to match; the rows have the same keys as the Lever / Greenhouse ones.

/// At most this many SmartRecruiters postings per board get their description fetched (one request
/// each; the list has none).
const SMARTRECRUITERS_DETAILS: usize = 25;

/// The board's `slug`, refused unless it is a plain name or host (letters, digits, `.`, `-`, `_`), so
/// it cannot change the address it is put into.
fn board_slug(board: &Map<String, Value>) -> SourceResult<String> {
    let slug = py_strip(&py_str(key(board, "slug")?)).to_string();
    let plain = !slug.is_empty() && slug.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if !plain || slug.starts_with('.') || slug.contains("..") {
        return Err(format!("Bad slug: {slug:?}").into());
    }
    Ok(slug)
}

/// `slug` as a host: as given when it has a dot (a company's own domain), else `<slug><suffix>`.
fn board_host(slug: &str, suffix: &str) -> String {
    if slug.contains('.') { slug.to_string() } else { format!("{slug}{suffix}") }
}

/// `place`, marked remote or hybrid: "Berlin (Remote)", or "Remote" alone.
fn with_work_mode(place: &str, mode: &str) -> String {
    let place = py_strip(place);
    match (place.is_empty(), mode) {
        (true, "") => String::new(),
        (true, mode) => mode.to_string(),
        (false, "") => place.to_string(),
        (false, mode) => format!("{place} ({mode})"),
    }
}

/// The non-empty parts, joined with ", ".
fn join_parts(parts: &[String]) -> String {
    parts.iter().map(|p| py_strip(p)).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ")
}

/// A company board's job row (the Lever / Greenhouse keys and order).
fn board_job(
    board: &Map<String, Value>,
    ats: &str,
    id: &str,
    title: String,
    location: String,
    url: String,
    desc: &str,
) -> SourceResult<RawJob> {
    let slug = py_str(key(board, "slug")?);
    let mut j = RawJob::new();
    j.insert("external_id".into(), s(format!("{ats}:{slug}:{id}")));
    j.insert("company".into(), key(board, "name")?.clone());
    j.insert("ats".into(), s(ats));
    j.insert("title".into(), s(title));
    j.insert("location".into(), if location.is_empty() { get_or(board, "region", "") } else { s(location) });
    j.insert("region".into(), get_or(board, "region", "Global"));
    j.insert("url".into(), s(url));
    j.insert("description".into(), s(take_chars(desc, 8000)));
    j.insert("company_tier".into(), get_or(board, "tier", "global"));
    Ok(j)
}

/// A remote board's job row (the Remotive keys and order).
fn remote_job(ats: &str, id: &str, company: String, title: String, location: &str, url: String, desc: &str) -> RawJob {
    let place = py_strip(location);
    let mut j = RawJob::new();
    j.insert("external_id".into(), s(format!("{ats}:{id}")));
    j.insert("company".into(), s(or_default(company, "Remote Employer")));
    j.insert("ats".into(), s(ats));
    j.insert("title".into(), s(title));
    j.insert("location".into(), s(format!("Remote ({})", if place.is_empty() { "Worldwide" } else { place })));
    j.insert("region".into(), s("Global"));
    j.insert("url".into(), s(url));
    j.insert("description".into(), s(take_chars(desc, 8000)));
    j.insert("company_tier".into(), s("global"));
    j
}

/// The text of the first child element called `name` (any namespace), all its text joined.
fn xml_text(node: roxmltree::Node<'_, '_>, name: &str) -> String {
    node.children()
        .find(|c| c.is_element() && c.tag_name().name() == name)
        .map(|c| c.descendants().filter(|d| d.is_text()).filter_map(|d| d.text()).collect::<String>())
        .map(|t| py_strip(&t).to_string())
        .unwrap_or_default()
}

/// The element children of `node` called `name` (any namespace).
fn xml_children<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &'static str,
) -> impl Iterator<Item = roxmltree::Node<'a, 'input>> {
    node.children().filter(move |c| c.is_element() && c.tag_name().name() == name)
}

/// Parse an XML feed. roxmltree refuses DTDs by default, so no entity can be expanded.
fn parse_xml(body: &str) -> SourceResult<roxmltree::Document<'_>> {
    roxmltree::Document::parse(body).map_err(|e| SourceError::from(format!("Not a valid feed: {e}")))
}

/// The address without its query and fragment (tracking parameters).
fn without_query(url: &str) -> String {
    url.split(['?', '#']).next().unwrap_or("").to_string()
}

/// The last non-empty path segment of an address (a stable id for boards whose pages are named).
fn last_segment(url: &str) -> String {
    without_query(url).trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string()
}

/// Workable: `apply.workable.com/api/v1/widget/accounts/<slug>?details=true`.
fn fetch_workable(fetch: &dyn Fetch, board: &Map<String, Value>) -> SourceResult<Vec<RawJob>> {
    let slug = board_slug(board)?;
    let data =
        fetch_json(fetch, &format!("https://apply.workable.com/api/v1/widget/accounts/{slug}?details=true"), 16)?;
    let jobs = match &data {
        Value::Object(m) => items(m.get("jobs"))?,
        _ => &[],
    };
    let mut out = Vec::new();
    for item in jobs {
        let item = as_dict(item)?;
        let title = text(item, "title");
        if title.is_empty() || !is_engineering_role(&title) {
            continue;
        }
        let place = join_parts(&[text(item, "city"), text(item, "country")]);
        let mode = if item.get("telecommuting").is_some_and(truthy) { "Remote" } else { "" };
        let id = first_text(item, &["shortcode", "url"]);
        let url = first_text(item, &["url", "shortlink", "application_url"]);
        let desc = strip_html(&str_or_empty(item.get("description")));
        out.push(board_job(board, "workable", &id, title, with_work_mode(&place, mode), url, &desc)?);
    }
    Ok(out)
}

/// SmartRecruiters: the postings list, then each engineering posting's description (first
/// [`SMARTRECRUITERS_DETAILS`]; a posting whose details fail keeps an empty description).
fn fetch_smartrecruiters(fetch: &dyn Fetch, board: &Map<String, Value>) -> SourceResult<Vec<RawJob>> {
    let slug = board_slug(board)?;
    let base = format!("https://api.smartrecruiters.com/v1/companies/{slug}/postings");
    let data = fetch_json(fetch, &format!("{base}?limit=100"), 16)?;
    let postings = match &data {
        Value::Object(m) => items(m.get("content"))?,
        _ => &[],
    };
    let empty = Map::new();
    let mut out = Vec::new();
    for item in postings {
        let item = as_dict(item)?;
        let title = text(item, "name");
        if title.is_empty() || !is_engineering_role(&title) {
            continue;
        }
        let id = text(item, "id");
        let loc = dict_or_empty(item, "location", &empty)?;
        let place = match text(loc, "fullLocation") {
            full if !full.is_empty() => full,
            _ => join_parts(&[text(loc, "city"), text(loc, "country").to_uppercase()]),
        };
        let mode = if loc.get("remote").is_some_and(truthy) {
            "Remote"
        } else if loc.get("hybrid").is_some_and(truthy) {
            "Hybrid"
        } else {
            ""
        };
        let mut url = format!("https://jobs.smartrecruiters.com/{slug}/{id}");
        let mut desc = String::new();
        if out.len() < SMARTRECRUITERS_DETAILS
            && !id.is_empty()
            && let Ok(Value::Object(detail)) = fetch_json(fetch, &format!("{base}/{id}"), 12)
        {
            if let Some(posting) = detail.get("postingUrl").and_then(Value::as_str).filter(|u| !u.is_empty()) {
                url = posting.to_string();
            }
            let sections = detail.get("jobAd").and_then(|a| a.get("sections")).and_then(Value::as_object);
            let parts: Vec<String> = sections
                .map(|m| m.values().filter_map(|v| v.get("text")).map(|t| strip_html(&py_str(t))).collect())
                .unwrap_or_default();
            desc = parts.join(" ");
        }
        out.push(board_job(board, "smartrecruiters", &id, title, with_work_mode(&place, mode), url, &desc)?);
    }
    Ok(out)
}

/// Recruitee: `<slug>.recruitee.com/api/offers/` (or the company's own host), published offers.
fn fetch_recruitee(fetch: &dyn Fetch, board: &Map<String, Value>) -> SourceResult<Vec<RawJob>> {
    let slug = board_slug(board)?;
    let host = board_host(&slug, ".recruitee.com");
    let data = fetch_json(fetch, &format!("https://{host}/api/offers/"), 16)?;
    let offers = match &data {
        Value::Object(m) => items(m.get("offers"))?,
        _ => &[],
    };
    let mut out = Vec::new();
    for item in offers {
        let item = as_dict(item)?;
        let title = text(item, "title");
        let status = text(item, "status");
        if title.is_empty() || !is_engineering_role(&title) || !(status.is_empty() || status == "published") {
            continue;
        }
        let place = match text(item, "location") {
            loc if !loc.is_empty() => loc,
            _ => join_parts(&[text(item, "city"), text(item, "country")]),
        };
        let mode = if item.get("remote").is_some_and(truthy) {
            "Remote"
        } else if item.get("hybrid").is_some_and(truthy) {
            "Hybrid"
        } else {
            ""
        };
        let id = py_str(item.get("id").unwrap_or(&Value::Null));
        let desc = strip_html(&format!(
            "{} {}",
            str_or_empty(item.get("description")),
            str_or_empty(item.get("requirements"))
        ));
        let url = first_text(item, &["careers_url", "careers_apply_url"]);
        out.push(board_job(board, "recruitee", &id, title, with_work_mode(&place, mode), url, &desc)?);
    }
    Ok(out)
}

/// Personio: the XML feed `<slug>.jobs.personio.de/xml?language=en` (or the company's own host).
fn fetch_personio(fetch: &dyn Fetch, board: &Map<String, Value>) -> SourceResult<Vec<RawJob>> {
    let slug = board_slug(board)?;
    let host = board_host(&slug, ".jobs.personio.de");
    let body = fetch.text(&format!("https://{host}/xml?language=en"), 16, "application/xml, text/xml")?;
    let doc = parse_xml(&body)?;
    let mut out = Vec::new();
    for position in xml_children(doc.root_element(), "position") {
        let title = xml_text(position, "name");
        if title.is_empty() || !is_engineering_role(&title) {
            continue;
        }
        let id = xml_text(position, "id");
        let mut offices = vec![xml_text(position, "office")];
        if let Some(more) = xml_children(position, "additionalOffices").next() {
            offices.extend(xml_children(more, "office").map(|o| py_strip(o.text().unwrap_or("")).to_string()));
        }
        let mut desc_parts = Vec::new();
        if let Some(descs) = xml_children(position, "jobDescriptions").next() {
            for d in xml_children(descs, "jobDescription") {
                desc_parts.push(strip_html(&format!("{} {}", xml_text(d, "name"), xml_text(d, "value"))));
            }
        }
        let url = match xml_text(position, "applyUrl") {
            u if !u.is_empty() => u,
            _ => format!("https://{host}/job/{id}"),
        };
        out.push(board_job(board, "personio", &id, title, join_parts(&offices), url, &desc_parts.join(" "))?);
    }
    Ok(out)
}

/// Teamtailor: the career site's RSS feed `<slug>.teamtailor.com/jobs.rss` (or the company's own host).
fn fetch_teamtailor(fetch: &dyn Fetch, board: &Map<String, Value>) -> SourceResult<Vec<RawJob>> {
    let slug = board_slug(board)?;
    let host = board_host(&slug, ".teamtailor.com");
    let body = fetch.text(&format!("https://{host}/jobs.rss"), 16, "application/rss+xml, application/xml")?;
    let doc = parse_xml(&body)?;
    let mut out = Vec::new();
    for channel in xml_children(doc.root_element(), "channel") {
        for item in xml_children(channel, "item") {
            let title = xml_text(item, "title");
            if title.is_empty() || !is_engineering_role(&title) {
                continue;
            }
            let mut places = Vec::new();
            if let Some(locations) = xml_children(item, "locations").next() {
                for loc in xml_children(locations, "location") {
                    places.push(join_parts(&[xml_text(loc, "city"), xml_text(loc, "country")]));
                }
            }
            let mode = match xml_text(item, "remoteStatus").as_str() {
                "fully" | "remote" => "Remote",
                "hybrid" => "Hybrid",
                _ => "",
            };
            let url = xml_text(item, "link");
            let id = match xml_text(item, "guid") {
                g if !g.is_empty() => g,
                _ => last_segment(&url),
            };
            let desc = strip_html(&xml_text(item, "description"));
            out.push(board_job(
                board,
                "teamtailor",
                &id,
                title,
                with_work_mode(&join_parts(&places), mode),
                url,
                &desc,
            )?);
        }
    }
    Ok(out)
}

/// Remote OK: `remoteok.com/api` (the first item is the API's legal notice, not a job).
fn fetch_remoteok(fetch: &dyn Fetch) -> SourceResult<Vec<RawJob>> {
    let data = fetch_json(fetch, "https://remoteok.com/api", 16)?;
    let mut out = Vec::new();
    for item in data.as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let Some(item) = item.as_object() else { continue };
        let title = text(item, "position");
        if title.is_empty() || !is_engineering_role(&title) {
            continue;
        }
        let id = py_str(item.get("id").unwrap_or(&Value::Null));
        let desc = strip_html(&str_or_empty(item.get("description")));
        let url = first_text(item, &["url", "apply_url"]);
        out.push(remote_job("remoteok", &id, text(item, "company"), title, &text(item, "location"), url, &desc));
    }
    Ok(out)
}

/// Himalayas: `himalayas.app/jobs/api?limit=100`. The page without the API's `utm_source` is the job.
fn fetch_himalayas(fetch: &dyn Fetch) -> SourceResult<Vec<RawJob>> {
    let data = fetch_json(fetch, "https://himalayas.app/jobs/api?limit=100", 16)?;
    let mut out = Vec::new();
    for item in items(as_dict(&data)?.get("jobs"))? {
        let item = as_dict(item)?;
        let title = text(item, "title");
        if title.is_empty() || !is_engineering_role(&title) {
            continue;
        }
        let url = without_query(&first_text(item, &["guid", "applicationLink"]));
        let places: Vec<String> = items(item.get("locationRestrictions"))?.iter().map(py_str).collect();
        let desc = strip_html(&first_text(item, &["description", "excerpt"]));
        out.push(remote_job(
            "himalayas",
            &last_segment(&url),
            text(item, "companyName"),
            title,
            &join_parts(&places),
            url,
            &desc,
        ));
    }
    Ok(out)
}

/// We Work Remotely: the RSS feed of all jobs. Titles are "Company: Title".
fn fetch_weworkremotely(fetch: &dyn Fetch) -> SourceResult<Vec<RawJob>> {
    let body = fetch.text("https://weworkremotely.com/remote-jobs.rss", 16, "application/rss+xml, application/xml")?;
    let doc = parse_xml(&body)?;
    let mut out = Vec::new();
    for channel in xml_children(doc.root_element(), "channel") {
        for item in xml_children(channel, "item") {
            let full = xml_text(item, "title");
            let (company, title) = match full.split_once(": ") {
                Some((c, t)) => (py_strip(c).to_string(), py_strip(t).to_string()),
                None => (String::new(), full.clone()),
            };
            if title.is_empty() || !is_engineering_role(&title) {
                continue;
            }
            let url = without_query(&match xml_text(item, "guid") {
                g if g.starts_with("http") => g,
                _ => xml_text(item, "link"),
            });
            let desc = strip_html(&xml_text(item, "description"));
            let region = xml_text(item, "region");
            out.push(remote_job("weworkremotely", &last_segment(&url), company, title, &region, url, &desc));
        }
    }
    Ok(out)
}

/// `_fetch_linkedin_query(q, pages)`: LinkedIn's public guest search (no sign-in).
fn fetch_linkedin_query(fetch: &dyn Fetch, q: &Map<String, Value>, pages: usize) -> SourceResult<Vec<RawJob>> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let keywords = py_str(key(q, "keywords")?);
    let q_location = py_str(key(q, "location")?);
    let (kw, loc_q) = (quote_plus(&keywords), quote_plus(&q_location));
    for page in 0..pages {
        let start = page * 10;
        let url = format!(
            "https://www.linkedin.com/jobs-guest/jobs/api/seeMoreJobPostings/search?keywords={kw}&location={loc_q}&start={start}"
        );
        let body = fetch.text(&url, 12, "*/*")?;
        for card in P.li_split.split(&body).skip(1) {
            let Some(tm) = P.li_title.captures(card).and_then(|c| c.get(1)) else { continue };
            let title = strip_html(tm.as_str());
            let own = q.get("own").is_some_and(truthy) && same_title(&title, &keywords);
            if title.is_empty() || !(is_engineering_role(&title) || own) {
                continue;
            }
            let company = P
                .li_company
                .captures(card)
                .and_then(|c| c.get(1))
                .map_or_else(|| "LinkedIn Employer".to_string(), |m| strip_html(m.as_str()));
            let location = P
                .li_location
                .captures(card)
                .and_then(|c| c.get(1))
                .map_or_else(|| q_location.clone(), |m| strip_html(m.as_str()));
            let job_url = P
                .li_url
                .captures(card)
                .and_then(|c| c.get(1))
                .map(|m| htmlize::unescape(m.as_str()).split('?').next().unwrap_or("").to_string())
                .unwrap_or_default();
            let jid = match P.digits6.captures(&job_url).and_then(|c| c.get(1)) {
                Some(m) => m.as_str().to_string(),
                None => {
                    take_chars(&P.non_word.replace_all(&format!("{company}{title}").to_lowercase(), ""), 40).to_string()
                }
            };
            let ext_id = format!("linkedin:{jid}");
            if !seen.insert(ext_id.clone()) {
                continue;
            }
            let description = format!(
                "LinkedIn public listing matched by query '{keywords}' in {location}. Open the LinkedIn URL to read full JD or paste JD into Notes/Sonnet."
            );
            let mut j = RawJob::new();
            j.insert("external_id".into(), s(ext_id));
            j.insert("company".into(), s(company));
            j.insert("ats".into(), s("linkedin"));
            j.insert("title".into(), s(title));
            j.insert("location".into(), s(location));
            j.insert("region".into(), get_or(q, "region", "TR"));
            j.insert("url".into(), s(job_url));
            j.insert("description".into(), s(description));
            j.insert("company_tier".into(), get_or(q, "tier", "general"));
            out.push(j);
        }
    }
    Ok(out)
}

/// The byte index of character `n` of `text` (or its end).
fn char_index(text: &str, n: usize) -> usize {
    text.char_indices().nth(n).map_or(text.len(), |(i, _)| i)
}

/// `_fetch_nato_unjobnet(org, pages)`: NATO / NSPA posts from UNjobnet's public listing pages.
fn fetch_nato_unjobnet(fetch: &dyn Fetch, org: &str, pages: i64) -> SourceResult<Vec<RawJob>> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for page in 1..=pages.max(0) {
        let url = format!("https://www.unjobnet.org/jobs?organizations%5B0%5D={}&page={page}", quote_plus(org));
        let body = fetch.text(&url, 12, "*/*")?;
        let matches: Vec<regex::Captures<'_>> = P.nato_link.captures_iter(&body).collect();
        if matches.is_empty() {
            break;
        }
        for m in &matches {
            let rel_url = m.get(1).map_or("", |g| g.as_str()).to_string();
            let title = strip_html(m.get(2).map_or("", |g| g.as_str()));
            if title.is_empty() || char_len(&title) < 4 || seen.contains(&rel_url) {
                continue;
            }
            if !P.nato_tech.is_match(&title) || P.nato_exclude.is_match(&title) {
                continue;
            }
            seen.insert(rel_url.clone());
            // `body[m.end() : m.end() + 900]`: 900 characters.
            let end = m.get(0).map_or(0, |g| g.end());
            let rest = &body[end..];
            let snippet = &rest[..char_index(rest, 900)];
            let loc_parts: Vec<String> = P
                .nato_country
                .captures_iter(snippet)
                .take(2)
                .filter_map(|c| c.get(1))
                .map(|g| strip_html(g.as_str()))
                .collect();
            let mut location = loc_parts.join(", ");
            if location.is_empty() {
                location = "Europe (NATO)".into();
            }
            let grade = P.nato_grade.captures(snippet).and_then(|c| c.get(1)).map_or("", |g| g.as_str()).to_string();
            let closes = P
                .nato_closes
                .captures(snippet)
                .and_then(|c| c.get(1))
                .map(|g| strip_html(g.as_str()))
                .unwrap_or_default();
            let is_temp = title.to_lowercase().contains("temporary");
            let mut desc = format!("{org} official vacancy ({location}). ");
            if !grade.is_empty() {
                desc.push_str(&format!("Grade: NATO {grade}. "));
            }
            if !closes.is_empty() {
                desc.push_str(&format!("Closing: {closes}. "));
            }
            desc.push_str(if is_temp { "Temporary contract/pool. " } else { "Staff / Project post. " });
            desc.push_str("Apply via NATO Talent Acquisition Platform (Taleo) or view full description on UNjobnet.");
            let full_title = if grade.is_empty() { title.clone() } else { format!("{title} [NATO {grade}]") };
            let mut j = RawJob::new();
            j.insert("external_id".into(), s(format!("nato:{rel_url}")));
            j.insert("company".into(), s(format!("NATO ({org})")));
            j.insert("ats".into(), s(NATO_ATS));
            j.insert("title".into(), s(full_title));
            j.insert("location".into(), s(location));
            j.insert("region".into(), s("NATO"));
            j.insert("url".into(), s(format!("https://www.unjobnet.org{rel_url}")));
            j.insert("description".into(), s(desc));
            j.insert("company_tier".into(), s("nato"));
            j.insert("nato_grade".into(), s(grade));
            j.insert("is_temp".into(), Value::Bool(is_temp));
            out.push(j);
        }
    }
    Ok(out)
}

/// `_fetch_baykar(max_pages)`: full-time (type=1) engineering positions from Baykar's public feed.
fn fetch_baykar(fetch: &dyn Fetch, max_pages: i64) -> SourceResult<Vec<RawJob>> {
    let mut out = Vec::new();
    let mut seen: Vec<Value> = Vec::new();
    let empty = Map::new();
    for page in 1..=max_pages.max(0) {
        let url = format!("https://kariyer.baykartech.com/en/application/serializerProgram/?page={page}&type=1");
        let data = fetch_json(fetch, &url, 12)?;
        let results = match &data {
            Value::Object(m) => items(m.get("results"))?,
            _ => &[],
        };
        if results.is_empty() {
            break;
        }
        for item in results {
            let item = as_dict(item)?;
            let pid = item.get("id").cloned().unwrap_or(Value::Null);
            if seen.contains(&pid) {
                continue;
            }
            seen.push(pid.clone());
            let title = text(item, "text");
            let cat = text(dict_or_empty(item, "category", &empty)?, "text");
            let both = format!("{title} {cat}");
            if title.is_empty() || !is_engineering_role(&both) {
                continue;
            }
            // Purely mechanical / manufacturing roles.
            if P.baykar_skip.is_match(&both) {
                continue;
            }
            let slug_raw = str_or_empty(item.get("slug"));
            let slug_raw = slug_raw.trim_matches('/');
            let slug_tail =
                if slug_raw.is_empty() { py_str(&pid) } else { slug_raw.rsplit('/').next().unwrap_or("").to_string() };
            let mut desc = strip_html(&str_or_empty(item.get("description")));
            if desc.is_empty() {
                desc = format!("Baykar Tech ({cat}) full-time engineering role in Istanbul/Turkey. Position: {title}.");
            }
            let mut j = RawJob::new();
            j.insert("external_id".into(), s(format!("baykar:{}", py_str(&pid))));
            j.insert("company".into(), s("Baykar Tech"));
            j.insert("ats".into(), s("baykar"));
            j.insert("title".into(), s(title));
            j.insert("location".into(), s("Istanbul, Turkey"));
            j.insert("region".into(), s("TR"));
            j.insert("url".into(), s(format!("https://kariyer.baykartech.com/en/open-positions/detail/{slug_tail}/")));
            j.insert("description".into(), s(take_chars(&format!("[{cat}] {desc}"), 8000)));
            j.insert("company_tier".into(), s("general"));
            out.push(j);
        }
        if !data.get("next").is_some_and(truthy) {
            break;
        }
    }
    Ok(out)
}

/// `_fetch_remotive` and `_fetch_arbeitnow`.
fn fetch_public(fetch: &dyn Fetch, remotive: bool) -> SourceResult<Vec<RawJob>> {
    let (url, list_key) = if remotive {
        ("https://remotive.com/api/remote-jobs?limit=150", "jobs")
    } else {
        ("https://www.arbeitnow.com/api/job-board-api", "data")
    };
    let data = fetch_json(fetch, url, 14)?;
    let mut out = Vec::new();
    for item in items(as_dict(&data)?.get(list_key))? {
        let item = as_dict(item)?;
        let title = text(item, "title");
        if title.is_empty() || !is_engineering_role(&title) {
            continue;
        }
        let desc = strip_html(&str_or_empty(item.get("description")));
        let mut j = RawJob::new();
        if remotive {
            let loc = first_text(item, &["candidate_required_location"]);
            let loc = if loc.is_empty() { "Remote".to_string() } else { loc };
            j.insert("external_id".into(), s(format!("remotive:{}", py_str(item.get("id").unwrap_or(&Value::Null)))));
            j.insert("company".into(), s(or_default(first_text(item, &["company_name"]), "Remotive Employer")));
            j.insert("ats".into(), s("remotive"));
            j.insert("title".into(), s(title));
            j.insert("location".into(), s(format!("Remote ({loc})")));
            j.insert("region".into(), s("Global"));
        } else {
            let mut loc = or_default(first_text(item, &["location"]), "Europe");
            if item.get("remote").is_some_and(truthy) {
                loc = format!("{loc} (Remote)");
            }
            j.insert(
                "external_id".into(),
                s(format!("arbeitnow:{}", py_str(item.get("slug").unwrap_or(&Value::Null)))),
            );
            j.insert("company".into(), s(or_default(first_text(item, &["company_name"]), "EU Employer")));
            j.insert("ats".into(), s("arbeitnow"));
            j.insert("title".into(), s(title));
            j.insert("location".into(), s(loc));
            j.insert("region".into(), s("EU"));
        }
        j.insert("url".into(), s(first_text(item, &["url"])));
        j.insert("description".into(), s(take_chars(&desc, 8000)));
        j.insert("company_tier".into(), s("global"));
        out.push(j);
    }
    Ok(out)
}

fn or_default(text: String, default: &str) -> String {
    if text.is_empty() { default.to_string() } else { text }
}

/// Python's `re.I` letter test for the names `script` / `style` (see [`crate::pyre`]).
fn letter_eq(c: char, want: char) -> bool {
    c.to_lowercase().eq(std::iter::once(want)) || (want == 'i' && matches!(c, 'ı' | 'İ')) || (want == 's' && c == 'ſ')
}

/// `text[at..]` starts with `name` under `re.I`; the byte length matched.
fn starts_with_ci(text: &str, name: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    for want in name.chars() {
        let (_, c) = chars.next()?;
        if !letter_eq(c, want) {
            return None;
        }
    }
    Some(chars.next().map_or(text.len(), |(i, _)| i))
}

/// `re.sub(r"<(script|style)\b.*?</\1>", "", body, flags=re.S | re.I)`, by hand (the regex crate
/// has no back-references).
fn drop_scripts(body: &str) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(body.len());
    let mut pos = 0;
    'scan: while pos < body.len() {
        let rest = &body[pos..];
        let Some(lt) = rest.find('<') else { break };
        let at = pos + lt;
        out.push_str(&body[pos..at]);
        let after_lt = &body[at + 1..];
        for name in ["script", "style"] {
            let Some(len) = starts_with_ci(after_lt, name) else { continue };
            let name_end = at + 1 + len;
            if body[name_end..].chars().next().is_some_and(is_word) {
                continue; // no \b
            }
            // The first `</name>` after it (lazy `.*?`).
            let mut search = name_end;
            while let Some(off) = body[search..].find("</") {
                let close = search + off + 2;
                if let Some(l) = starts_with_ci(&body[close..], name)
                    && body[close + l..].starts_with('>')
                {
                    pos = close + l + 1;
                    continue 'scan;
                }
                search = search + off + 2;
            }
        }
        out.push('<');
        pos = at + 1;
    }
    if pos < body.len() {
        out.push_str(&body[pos..]);
    }
    out
}

/// `str.partition(sep)`: the part after the first `sep`, if there is one.
fn after<'a>(text: &'a str, sep: &str) -> Option<&'a str> {
    text.find(sep).map(|i| &text[i + sep.len()..])
}

/// `fetch_nato_posting(url)`: the full text of one NATO vacancy, or "" if the page has none.
pub fn fetch_nato_posting(fetch: &dyn Fetch, url: &str) -> Result<String> {
    let body = fetch.text(url, 15, "*/*").map_err(|e| Error::Runtime(e.message))?;
    let text = strip_html(&drop_scripts(&body));
    let Some(posting) = after(&text, " Posted ") else { return Ok(String::new()) };
    let Some(duties) = after(posting, "Job Description ") else { return Ok(String::new()) };
    // The rest is page chrome, including a "no longer open" template that open vacancies carry too.
    let cut = ["{{waiting}}", "Before you apply We review", " Similar Jobs "]
        .iter()
        .filter_map(|m| duties.find(m))
        .min()
        .unwrap_or(duties.len());
    Ok(take_chars(&duties[..cut], 20000).to_string())
}

/// A raw job and its score as the row `upsert_jobs` takes; keys other than the row's columns
/// (`company_tier`, `nato_grade`, `is_temp`) go to `extra`.
fn to_new_job(mut raw: RawJob, score: Score) -> NewJob {
    // `shift_remove` keeps the order of the keys left in `extra`.
    let mut take = |k: &str| raw.shift_remove(k).map(|v| py_str(&v)).unwrap_or_default();
    let (external_id, company, ats, title) = (take("external_id"), take("company"), take("ats"), take("title"));
    let (location, region, url, description) = (take("location"), take("region"), take("url"), take("description"));
    NewJob {
        external_id,
        company,
        ats,
        title,
        location,
        region,
        url,
        description,
        score: score.score,
        track: score.track,
        tier: score.tier,
        cv_path: score.cv_path,
        reasons: score.reasons,
        extra: raw,
    }
}

/// `_score_list(raw_jobs, profile, min_score)`: scored jobs at or above `min_score`, with the NATO
/// grade calibration (G12-G15 permanent posts are the sweet spot; temporary ones lose a little).
fn score_list(raw_jobs: Vec<RawJob>, profile: &Profile, min_score: i64) -> Vec<NewJob> {
    let mut scored = Vec::new();
    for j in raw_jobs {
        let field = |k: &str| j.get(k).map(py_str).unwrap_or_default();
        let (title, location, description, region, tier) =
            (field("title"), field("location"), field("description"), field("region"), field("company_tier"));
        let mut res = score_and_route(
            &ScoreInput {
                title: &title,
                location: &location,
                description: &description,
                company_region: &region,
                company_tier: &tier,
                ats: "",
            },
            profile,
        );
        if j.get("ats").and_then(Value::as_str) == Some(NATO_ATS) {
            let grade = j.get("nato_grade").map(py_str).unwrap_or_default();
            if matches!(grade.as_str(), "G12" | "G13" | "G14" | "G15") {
                res.score = 100.min(res.score + 16);
                res.reasons.push(format!("+16 Ideal NATO grade ({grade})"));
            } else if matches!(grade.as_str(), "G17" | "G18" | "G19" | "G20") {
                res.score = 100.min(res.score + 4);
                res.reasons.push(format!("+4 NATO senior grade ({grade})"));
            }
            if j.get("is_temp").is_some_and(truthy) {
                res.score = 0.max(res.score - 12);
                res.reasons.push("-12 Temporary NATO post".into());
            }
            res.tier = "nato".into();
            if let Some(cv) = profile.routed_cv("nato", &res.track) {
                res.cv_path = cv;
            }
        }
        if res.score < min_score {
            continue;
        }
        scored.push(to_new_job(j, res));
    }
    scored
}

/// One source's answer: `(name, matching jobs, error message or None)`.
type TaskResult = (String, Vec<NewJob>, Option<String>);

/// `harvest_board(board, profile, min_score)`: one Lever/Greenhouse/Ashby board.
pub fn harvest_board(
    fetch: &dyn Fetch,
    board: &Map<String, Value>,
    profile: &Profile,
    min_score: i64,
) -> (String, Vec<NewJob>, Option<String>) {
    let name = board.get("name").map(py_str).unwrap_or_default();
    let ats = board.get("ats").cloned().unwrap_or(Value::Null);
    let raw = match ats.as_str() {
        Some("lever") => fetch_lever(fetch, board),
        Some("greenhouse") => fetch_greenhouse(fetch, board),
        Some("ashby") => fetch_ashby(fetch, board),
        Some("workable") => fetch_workable(fetch, board),
        Some("smartrecruiters") => fetch_smartrecruiters(fetch, board),
        Some("recruitee") => fetch_recruitee(fetch, board),
        Some("personio") => fetch_personio(fetch, board),
        Some("teamtailor") => fetch_teamtailor(fetch, board),
        _ => return (name, Vec::new(), Some(format!("Unsupported ATS: {}", py_str(&ats)))),
    };
    match raw {
        Ok(raw) => (name, score_list(raw, profile, min_score), None),
        Err(e) => (name, Vec::new(), Some(e.message)),
    }
}

/// A source that runs on the pool.
type Task<'a> = Box<dyn FnOnce() -> TaskResult + Send + 'a>;

/// The sources of `mode` as tasks, in Python's order.
fn tasks<'a>(
    fetch: &'a dyn Fetch,
    companies: &'a Companies,
    profile: &'a Profile,
    mode: &str,
    min_score: i64,
) -> Vec<Task<'a>> {
    let mut tasks: Vec<Task<'a>> = Vec::new();
    let region_is_tr = |v: &Value| v.get("region").and_then(Value::as_str) == Some("TR");
    if matches!(mode, "all" | "TR" | "ats") {
        for b in companies.sources("ats_boards").iter().filter(|b| mode != "TR" || region_is_tr(b)) {
            let Some(board) = b.as_object() else { continue };
            tasks.push(Box::new(move || harvest_board(fetch, board, profile, min_score)));
        }
        for tf in companies.sources("tr_direct_feeds") {
            let Some(tf) = tf.as_object() else { continue };
            if tf.get("type").and_then(Value::as_str) != Some("baykar") {
                continue;
            }
            tasks.push(Box::new(move || {
                let name = tf.get("name").map(py_str).unwrap_or_default();
                let pages = match tf.get("max_pages") {
                    None => Ok(14),
                    Some(v) => pyjson::py_int(v).map_err(|e| SourceError::from(e.to_string())),
                };
                match pages.and_then(|p| fetch_baykar(fetch, p)) {
                    Ok(raw) => (name, score_list(raw, profile, min_score), None),
                    Err(e) => (name, Vec::new(), Some(e.message)),
                }
            }));
        }
    }
    if matches!(mode, "all" | "TR" | "linkedin") {
        let queries: Vec<&Map<String, Value>> = companies
            .sources("linkedin_queries")
            .iter()
            .filter(|q| mode != "TR" || region_is_tr(q))
            .filter_map(Value::as_object)
            .collect();
        if !queries.is_empty() {
            tasks.push(Box::new(move || {
                let mut jobs = Vec::new();
                let mut errors: Vec<String> = Vec::new();
                for (idx, q) in queries.iter().enumerate() {
                    if idx > 0 {
                        fetch.pause(2.5);
                    }
                    match fetch_linkedin_query(fetch, q, 1) {
                        Ok(raw) => jobs.extend(score_list(raw, profile, min_score)),
                        Err(e) => {
                            errors.push(format!("{}: {}", q.get("name").map(py_str).unwrap_or_default(), e.message));
                            if e.status == Some(429) {
                                break; // LinkedIn asked us to slow down; the next round tries again
                            }
                        }
                    }
                }
                let err = (!errors.is_empty()).then(|| errors.join("; "));
                ("LinkedIn (Public)".to_string(), jobs, err)
            }));
        }
    }
    if matches!(mode, "all" | "NATO") {
        for nf in companies.sources("nato_feeds") {
            let Some(nf) = nf.as_object() else { continue };
            tasks.push(Box::new(move || {
                let org = nf.get("org").map(py_str).unwrap_or_default();
                let label = format!("NATO ({org})");
                let pages = match nf.get("pages") {
                    None => Ok(3),
                    Some(v) => pyjson::py_int(v).map_err(|e| SourceError::from(e.to_string())),
                };
                match pages.and_then(|p| fetch_nato_unjobnet(fetch, &org, p)) {
                    Ok(raw) => (label, score_list(raw, profile, 25), None),
                    Err(e) => (label, Vec::new(), Some(e.message)),
                }
            }));
        }
    }
    if matches!(mode, "all" | "public") {
        for pf in companies.sources("public_feeds") {
            let Some(pf) = pf.as_object() else { continue };
            tasks.push(Box::new(move || {
                let name = pf.get("name").map(py_str).unwrap_or_default();
                let raw = match pf.get("type").and_then(Value::as_str) {
                    Some("remotive") => fetch_public(fetch, true),
                    Some("remoteok") => fetch_remoteok(fetch),
                    Some("himalayas") => fetch_himalayas(fetch),
                    Some("weworkremotely") => fetch_weworkremotely(fetch),
                    _ => fetch_public(fetch, false),
                };
                match raw {
                    Ok(raw) => (name, score_list(raw, profile, min_score), None),
                    Err(e) => (name, Vec::new(), Some(e.message)),
                }
            }));
        }
    }
    tasks
}

/// `harvest_all(companies_cfg, profile, mode, min_score, max_workers)`. `mode`: all, TR, ats,
/// linkedin, NATO, public. Sources run concurrently on up to `max_workers` threads; LinkedIn queries
/// run one after another with 2.5 s between them (stopping on HTTP 429). `per_company` and the jobs
/// follow completion order, then the jobs are sorted by score (stable), best first.
pub fn harvest_all(
    fetch: &dyn Fetch,
    companies: &Companies,
    profile: &Profile,
    mode: &str,
    min_score: i64,
    max_workers: usize,
) -> HarvestResult {
    let queue = Mutex::new(VecDeque::from(tasks(fetch, companies, profile, mode, min_score)));
    let workers = max_workers.max(1).min(lock_or_recover(&queue).len());
    let mut result = HarvestResult::default();
    let (sender, receiver) = mpsc::channel::<TaskResult>();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let sender = sender.clone();
            let queue = &queue;
            scope.spawn(move || {
                loop {
                    let Some(task) = lock_or_recover(queue).pop_front() else { break };
                    if sender.send(task()).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        for (name, jobs, err) in receiver {
            if let Some(err) = &err {
                result.errors.push(HarvestError { company: name.clone(), error: err.clone() });
            }
            // Some searches of a source can work while another fails.
            if !jobs.is_empty() || err.is_none() {
                result.per_company.insert(name, jobs.len() as i64);
                result.jobs.extend(jobs);
            }
        }
    });
    result.jobs.sort_by_key(|j| std::cmp::Reverse(j.score));
    result.count = result.jobs.len() as i64;
    result
}
