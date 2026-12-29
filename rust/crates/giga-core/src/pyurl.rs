//! Python's `urllib.parse` functions the app uses, with the same results.
//!
//! The `url` crate follows the WHATWG standard, which differs from Python on purpose (it punycodes
//! host names, normalises paths, rejects some inputs Python accepts). The address checks
//! (`career_pages.clean_page_url`, `detect_portal`, `site_key`) and the query parsing of the server
//! must give the same answers as the Python app, so these are ports of the Python functions.

use indexmap::IndexMap;

use crate::error::Result;

/// The parts of `urllib.parse.urlsplit(url)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SplitUrl {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

impl SplitUrl {
    /// `.hostname`: the host, lowercased, without user info, port or IPv6 brackets; `None` if empty.
    pub fn hostname(&self) -> Option<String> {
        todo!("WP1: SplitResult.hostname")
    }

    /// `.username`, `None` if there is no user info.
    pub fn username(&self) -> Option<String> {
        todo!("WP1: SplitResult.username")
    }
}

/// `urlsplit(url)`. Python raises `ValueError` for a few malformed inputs (an unclosed `[` in the
/// host, a bad port when `.port` is read); those are `Error::Value`.
pub fn urlsplit(url: &str) -> Result<SplitUrl> {
    let _ = url;
    todo!("WP1: urllib.parse.urlsplit")
}

/// `urlparse(url).netloc` (the app only reads `.netloc` and `.path` of `urlparse`).
pub fn netloc(url: &str) -> String {
    let _ = url;
    todo!("WP1: urlparse(url).netloc")
}

/// `urljoin(base, url)`.
pub fn urljoin(base: &str, url: &str) -> String {
    let _ = (base, url);
    todo!("WP1: urllib.parse.urljoin")
}

/// `quote(text)` with Python's default `safe="/"` (letters, digits, `_.-~` are never quoted).
pub fn quote(text: &str) -> String {
    let _ = text;
    todo!("WP1: urllib.parse.quote")
}

/// `quote_plus(text)`: like `quote` with `safe=""`, and spaces become `+`.
pub fn quote_plus(text: &str) -> String {
    let _ = text;
    todo!("WP1: urllib.parse.quote_plus")
}

/// `parse_qs(query)`: `keep_blank_values=False` (a key with an empty value is left out), `+` is a
/// space, percent escapes are decoded as UTF-8 with replacement characters.
pub fn parse_qs(query: &str) -> IndexMap<String, Vec<String>> {
    let _ = query;
    todo!("WP1: urllib.parse.parse_qs")
}

/// `qs.get(key, [default])[0]`: the first value of a query parameter.
pub fn first<'a>(qs: &'a IndexMap<String, Vec<String>>, key: &str, default: &'a str) -> &'a str {
    qs.get(key).and_then(|v| v.first()).map(String::as_str).unwrap_or(default)
}
