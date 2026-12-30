//! Career pages the user added (`core/career_pages.py`): the address check and the saved list in
//! `data/career_pages.json`.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use serde_json::{Map, Number, Value, json};

use giga_core::jsonfile::{atomic_write_json, read_json_object};
use giga_core::pyjson::{py_int, str_or_empty, truthy};
use giga_core::state::CareerPage;
use giga_core::sync::lock_or_recover;
use giga_core::text::{char_len, py_is_space, py_strip};
use giga_core::{Error, Result};

use giga_core::pyurl::urlsplit;

/// `CAREER_PAGE`: the `ats` (source) of jobs found on these pages.
pub const CAREER_PAGE: &str = "career_page";
/// `CAREER_PAGE_EVERY`: auto-apply reads each saved page once a day (seconds).
pub const CAREER_PAGE_EVERY: f64 = 24.0 * 3600.0;
pub const MAX_CAREER_PAGES: usize = 50;
/// `_ADDRESS_HELP`: the one error message of [`clean_page_url`].
pub const ADDRESS_HELP: &str = "Enter the web address of a career page, such as https://company.com/careers.";

/// `clean_page_url(raw)`: a public web address, or `Error::Value(ADDRESS_HELP)`. A missing scheme
/// becomes `https://`; refused: other schemes (so `javascript:` and `file:`), user names, IP addresses,
/// names without a real top-level domain, `.local`/`.localhost`/`.internal`, whitespace, over 1000
/// characters. The fragment is kept (some career pages are only reachable as `company.com/#/jobs`).
/// `raw` is any JSON value (`str(raw or "")`).
///
/// The worker opens these addresses in the user's signed-in browser, so it must not be pointed at
/// this computer or its network. The check is on the name only: a public name that resolves to a
/// private address is not caught (as in Python).
pub fn clean_page_url(raw: &Value) -> Result<String> {
    clean_page_url_str(&str_or_empty(Some(raw)))
}

/// [`clean_page_url`] for text.
pub fn clean_page_url_str(raw: &str) -> Result<String> {
    let refuse = || Error::value(ADDRESS_HELP);
    let mut url = py_strip(raw).to_string();
    if !url.is_empty() && !url.contains("://") {
        url = format!("https://{url}");
    }
    let parts = urlsplit(&url).map_err(|_| refuse())?;
    let mut host = parts.hostname().unwrap_or_default().trim_end_matches('.').to_lowercase();
    if host.parse::<IpAddr>().is_ok() || is_scoped_ipv6(&host) {
        host.clear(); // any IP address, public or private
    }
    let has_user = parts.username().is_some_and(|u| !u.is_empty());
    if host.is_empty()
        || !matches!(parts.scheme.as_str(), "http" | "https")
        || has_user
        || char_len(&url) > 1000
        || url.chars().any(py_is_space)
        || !TLD.is_match(&host)
        || host.ends_with(".local")
        || host.ends_with(".localhost")
        || host.ends_with(".internal")
    {
        return Err(refuse());
    }
    Ok(url)
}

/// `re.search(r"\.[a-z][a-z0-9-]+$", host)`. Python's `$` also matches before a final newline, but
/// an address with whitespace is refused anyway.
static TLD: LazyLock<Regex> = LazyLock::new(|| match Regex::new(r"\.[a-z][a-z0-9-]+$") {
    Ok(re) => re,
    Err(err) => panic!("bad constant pattern: {err}"),
});

/// `ipaddress.ip_address` also takes an IPv6 address with a `%zone`.
fn is_scoped_ipv6(host: &str) -> bool {
    match host.split_once('%') {
        Some((addr, zone)) => !zone.is_empty() && addr.parse::<std::net::Ipv6Addr>().is_ok(),
        None => false,
    }
}

/// A saved page as the typed record. Values of an unexpected type (a hand-edited file) read as their
/// defaults; the file itself is kept as it is (see [`CareerPageStore`]).
fn page_record(raw: &Map<String, Value>) -> CareerPage {
    let mut extra = raw.clone();
    for key in ["url", "read_at", "found", "new", "message", "apply_all"] {
        extra.shift_remove(key);
    }
    CareerPage {
        url: str_or_empty(raw.get("url")),
        read_at: raw.get("read_at").and_then(Value::as_number).cloned().unwrap_or_else(|| Number::from(0)),
        found: raw.get("found").and_then(|v| py_int(v).ok()).unwrap_or(0),
        new: raw.get("new").and_then(|v| py_int(v).ok()).unwrap_or(0),
        message: str_or_empty(raw.get("message")),
        apply_all: raw.get("apply_all").is_some_and(truthy),
        extra,
    }
}

/// `p["url"] == url` for a raw page.
fn has_url(page: &Map<String, Value>, url: &str) -> bool {
    page.get("url").and_then(Value::as_str) == Some(url)
}

/// `CareerPageStore`: every change reads the file, changes it and writes it back under one lock.
///
/// The pages are kept as the JSON objects of the file, so unknown keys and the key order survive a
/// rewrite, as with Python's dicts.
#[derive(Debug)]
pub struct CareerPageStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl CareerPageStore {
    pub fn new(path: &Path) -> Self {
        Self { path: path.to_path_buf(), lock: Mutex::new(()) }
    }

    /// The pages of the file that are objects with an address. A broken file reads as no pages.
    fn raw_pages(&self) -> Vec<Map<String, Value>> {
        match read_json_object(&self.path).remove("pages") {
            Some(Value::Array(pages)) => pages
                .into_iter()
                .filter_map(|p| match p {
                    Value::Object(m) if m.get("url").is_some_and(truthy) => Some(m),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn write(&self, pages: Vec<Map<String, Value>>) -> Result<()> {
        let pages: Vec<Value> = pages.into_iter().map(Value::Object).collect();
        atomic_write_json(&self.path, &json!({ "pages": pages }))
    }

    /// Every saved page that has an address. A broken file reads as no pages.
    pub fn all(&self) -> Vec<CareerPage> {
        self.raw_pages().iter().map(page_record).collect()
    }

    /// The saved page with exactly this address.
    pub fn find(&self, url: &str) -> Option<CareerPage> {
        self.raw_pages().iter().find(|p| has_url(p, url)).map(page_record)
    }

    /// Add `url` (already cleaned) or update its `apply_all`. Returns an error message, or "".
    pub fn save(&self, url: &str, apply_all: bool) -> Result<String> {
        let _guard = lock_or_recover(&self.lock);
        let mut pages = self.raw_pages();
        let index = match pages.iter().position(|p| has_url(p, url)) {
            Some(i) => i,
            None => {
                if pages.len() >= MAX_CAREER_PAGES {
                    return Ok(format!("You can save up to {MAX_CAREER_PAGES} career pages."));
                }
                let page = json!({"url": url, "read_at": 0, "found": 0, "new": 0, "message": ""});
                pages.push(page.as_object().cloned().unwrap_or_default());
                pages.len() - 1
            }
        };
        pages[index].insert("apply_all".into(), Value::Bool(apply_all));
        self.write(pages)?;
        Ok(String::new())
    }

    /// Update one saved page (`page.update(changes)`); a page removed meanwhile stays removed.
    pub fn change(&self, url: &str, changes: &Map<String, Value>) -> Result<()> {
        let _guard = lock_or_recover(&self.lock);
        let mut pages = self.raw_pages();
        for page in pages.iter_mut().filter(|p| has_url(p, url)) {
            for (k, v) in changes {
                page.insert(k.clone(), v.clone());
            }
        }
        self.write(pages)
    }

    /// Forget a saved page (no error if it is not saved).
    pub fn remove(&self, url: &str) -> Result<()> {
        let _guard = lock_or_recover(&self.lock);
        let pages = self.raw_pages().into_iter().filter(|p| !has_url(p, url)).collect();
        self.write(pages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, CareerPageStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = CareerPageStore::new(&dir.path().join("data").join("career_pages.json"));
        (dir, store)
    }

    #[test]
    fn save_change_remove() {
        let (_dir, store) = store();
        assert!(store.all().is_empty());
        assert_eq!(store.save("https://firm.example/careers", false).unwrap(), "");
        assert_eq!(store.save("https://firm.example/careers", true).unwrap(), "");
        let pages = store.all();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].apply_all);
        let text = std::fs::read_to_string(&store.path).unwrap();
        assert_eq!(
            text,
            "{\n  \"pages\": [\n    {\n      \"url\": \"https://firm.example/careers\",\n      \"read_at\": 0,\n      \"found\": 0,\n      \"new\": 0,\n      \"message\": \"\",\n      \"apply_all\": true\n    }\n  ]\n}\n"
        );
        let changes = json!({"read_at": 1735000000.5, "found": 3, "new": 1, "message": "ok"});
        store.change("https://firm.example/careers", changes.as_object().unwrap()).unwrap();
        let page = store.find("https://firm.example/careers").unwrap();
        assert_eq!((page.found, page.new, page.message.as_str()), (3, 1, "ok"));
        assert_eq!(page.read_at_secs(), 1735000000.5);
        // A page removed meanwhile stays removed.
        store.change("https://gone.example/", changes.as_object().unwrap()).unwrap();
        assert_eq!(store.all().len(), 1);
        store.remove("https://firm.example/careers").unwrap();
        store.remove("https://firm.example/careers").unwrap();
        assert!(store.all().is_empty());
    }

    #[test]
    fn at_most_fifty_pages() {
        let (_dir, store) = store();
        for i in 0..MAX_CAREER_PAGES {
            assert_eq!(store.save(&format!("https://firm{i}.example/"), false).unwrap(), "");
        }
        assert_eq!(store.save("https://one-more.example/", false).unwrap(), "You can save up to 50 career pages.");
        // An existing page can still be changed.
        assert_eq!(store.save("https://firm0.example/", true).unwrap(), "");
    }

    /// TestBrokenStateFilesDoNotCrash.test_career_pages: a broken file reads as no pages, and entries
    /// that are not pages with an address are left out.
    #[test]
    fn broken_files_read_as_no_pages() {
        let (_dir, store) = store();
        std::fs::create_dir_all(store.path.parent().unwrap()).unwrap();
        for text in
            ["not json", "[1, 2]", "{\"pages\": \"x\"}", "{\"pages\": [1, null, {\"url\": \"\"}, {\"x\": 1}]}", ""]
        {
            std::fs::write(&store.path, text).unwrap();
            assert!(store.all().is_empty(), "{text}");
            assert!(store.find("x").is_none());
        }
        std::fs::write(
            &store.path,
            "{\"pages\": [{\"url\": \"https://a.example/\", \"found\": \"many\", \"keep\": 1}]}",
        )
        .unwrap();
        let page = &store.all()[0];
        assert_eq!((page.found, page.extra["keep"].clone()), (0, json!(1)));
        assert_eq!(store.save("https://b.example/", false).unwrap(), "");
        let text = std::fs::read_to_string(&store.path).unwrap();
        assert!(text.contains("\"found\": \"many\"") && text.contains("\"keep\": 1"), "{text}");
    }
}
