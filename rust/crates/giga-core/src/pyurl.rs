//! Python's `urllib.parse` functions the app uses, with the same results.
//!
//! The `url` crate follows the WHATWG standard, which differs from Python on purpose (it punycodes
//! host names, normalises paths, rejects some inputs Python accepts). The address checks
//! (`career_pages.clean_page_url`, `detect_portal`, `site_key`) and the query parsing of the server
//! must give the same answers as the Python app, so these are ports of the Python functions
//! (CPython 3.14's `Lib/urllib/parse.py`), line by line where it matters.

use std::net::Ipv6Addr;

use indexmap::IndexMap;
use unicode_normalization::UnicodeNormalization;

use crate::error::{Error, Result};

/// The parts of `urllib.parse.urlsplit(url)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SplitUrl {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

/// `str.partition(sep)`: (before, found, after).
fn partition(s: &str, sep: char) -> (&str, bool, &str) {
    match s.split_once(sep) {
        Some((a, b)) => (a, true, b),
        None => (s, false, ""),
    }
}

/// `str.rpartition(sep)`: (before, found, after); not found gives ("", false, s).
fn rpartition(s: &str, sep: char) -> (&str, bool, &str) {
    match s.rsplit_once(sep) {
        Some((a, b)) => (a, true, b),
        None => ("", false, s),
    }
}

impl SplitUrl {
    /// `_hostinfo[0]`: the host part of the netloc, before lowercasing.
    fn raw_host(&self) -> &str {
        let (_, _, hostinfo) = rpartition(&self.netloc, '@');
        let (_, have_open_br, bracketed) = partition(hostinfo, '[');
        if have_open_br { partition(bracketed, ']').0 } else { partition(hostinfo, ':').0 }
    }

    /// `.hostname`: the host, lowercased, without user info, port or IPv6 brackets; `None` if empty.
    /// The zone of a scoped IPv6 address (after `%`) keeps its case, as in Python.
    pub fn hostname(&self) -> Option<String> {
        let host = self.raw_host();
        if host.is_empty() {
            return None;
        }
        let (name, percent, zone) = partition(host, '%');
        Some(format!("{}{}{}", name.to_lowercase(), if percent { "%" } else { "" }, zone))
    }

    /// `.username`, `None` if there is no user info.
    pub fn username(&self) -> Option<String> {
        let (userinfo, have_info, _) = rpartition(&self.netloc, '@');
        have_info.then(|| partition(userinfo, ':').0.to_string())
    }
}

/// `_urlsplit` with Python's `None` for parts that are absent (urljoin tells "" from absent).
struct Parts {
    scheme: Option<String>,
    netloc: Option<String>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

const SCHEME_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+-.";

fn invalid_ipv6() -> Error {
    Error::value("Invalid IPv6 URL")
}

/// `_urlsplit(url, None, True)`.
fn split_parts(url: &str) -> Result<Parts> {
    // Only the start is stripped (C0 controls and space); tabs and newlines go everywhere.
    let mut url: String = url.trim_start_matches(|c: char| c <= ' ').replace(['\t', '\r', '\n'], "");
    let mut scheme = None;
    let mut netloc = None;
    let (mut query, mut fragment) = (None, None);
    if let Some(i) = url.find(':') {
        let first = url.chars().next().unwrap_or(' ');
        if i > 0 && first.is_ascii_alphabetic() && url[..i].chars().all(|c| SCHEME_CHARS.contains(c)) {
            scheme = Some(url[..i].to_ascii_lowercase());
            url = url[i + 1..].to_string();
        }
    }
    if url.starts_with("//") {
        // `_splitnetloc(url, 2)`: up to the first of / ? #.
        let delim = url[2..].find(['/', '?', '#']).map_or(url.len(), |d| d + 2);
        let n = url[2..delim].to_string();
        url = url[delim..].to_string();
        let (open, close) = (n.contains('['), n.contains(']'));
        if open != close {
            return Err(invalid_ipv6());
        }
        if open && close {
            check_bracketed_netloc(&n)?;
        }
        netloc = Some(n);
    }
    if let Some((before, after)) = url.split_once('#') {
        fragment = Some(after.to_string());
        url = before.to_string();
    }
    if let Some((before, after)) = url.split_once('?') {
        query = Some(after.to_string());
        url = before.to_string();
    }
    check_netloc(netloc.as_deref().unwrap_or(""))?;
    Ok(Parts { scheme, netloc, path: url, query, fragment })
}

/// `_check_bracketed_netloc`.
fn check_bracketed_netloc(netloc: &str) -> Result<()> {
    let (_, _, host_and_port) = rpartition(netloc, '@');
    let (before, have_open_br, bracketed) = partition(host_and_port, '[');
    let hostname = if have_open_br {
        if !before.is_empty() {
            return Err(invalid_ipv6());
        }
        let (hostname, _, port) = partition(bracketed, ']');
        if !port.is_empty() && !port.starts_with(':') {
            return Err(invalid_ipv6());
        }
        hostname
    } else {
        partition(host_and_port, ':').0
    };
    check_bracketed_host(hostname)
}

/// `_check_bracketed_host`: an IPv6 address (with an optional zone) or an IPvFuture literal.
fn check_bracketed_host(hostname: &str) -> Result<()> {
    if hostname.starts_with(['v', 'V']) {
        // `\A[vV][a-fA-F0-9]+\..+\z`
        let rest = &hostname[1..];
        let hex_len = rest.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(rest.len());
        let ok = hex_len > 0 && rest[hex_len..].starts_with('.') && rest.len() > hex_len + 1;
        return if ok { Ok(()) } else { Err(Error::value("IPvFuture address is invalid")) };
    }
    // `ipaddress.ip_address(hostname)`: IPv4 is refused in brackets; IPv6 may carry `%zone`.
    let (addr, has_zone, zone) = partition(hostname, '%');
    if !has_zone && addr.parse::<std::net::Ipv4Addr>().is_ok() {
        return Err(Error::value("An IPv4 address cannot be in brackets"));
    }
    if addr.parse::<Ipv6Addr>().is_ok() && !(has_zone && (zone.is_empty() || zone.contains('%'))) {
        return Ok(());
    }
    Err(Error::Value(format!("{} does not appear to be an IPv4 or IPv6 address", crate::pyjson::py_str_repr(hostname))))
}

/// `_checknetloc`: refuses a host whose NFKC form has URL delimiters (`℀` becomes `a/c`).
fn check_netloc(netloc: &str) -> Result<()> {
    if netloc.is_empty() || netloc.is_ascii() {
        return Ok(());
    }
    let n: String = netloc.chars().filter(|c| !matches!(c, '@' | ':' | '#' | '?')).collect();
    let normalized: String = n.nfkc().collect();
    if n == normalized {
        return Ok(());
    }
    if normalized.contains(['/', '?', '#', '@', ':']) {
        return Err(Error::Value(format!("netloc '{netloc}' contains invalid characters under NFKC normalization")));
    }
    Ok(())
}

/// `urlsplit(url)`. Python raises `ValueError` for a few malformed inputs (an unbalanced or bad
/// bracketed host, a host that NFKC turns into delimiters); those are `Error::Value`.
pub fn urlsplit(url: &str) -> Result<SplitUrl> {
    let p = split_parts(url)?;
    Ok(SplitUrl {
        scheme: p.scheme.unwrap_or_default(),
        netloc: p.netloc.unwrap_or_default(),
        path: p.path,
        query: p.query.unwrap_or_default(),
        fragment: p.fragment.unwrap_or_default(),
    })
}

/// `urlparse(url).netloc` (the app only reads `.netloc` of `urlparse`, which is `urlsplit`'s).
/// An address Python refuses gives "" (its only caller, `detect_portal`, treats the error that way).
pub fn netloc(url: &str) -> String {
    urlsplit(url).map(|p| p.netloc).unwrap_or_default()
}

const USES_RELATIVE: [&str; 20] = [
    "", "ftp", "http", "gopher", "nntp", "imap", "wais", "file", "https", "shttp", "mms", "prospero", "rtsp", "rtsps",
    "rtspu", "sftp", "svn", "svn+ssh", "ws", "wss",
];
const USES_NETLOC: [&str; 27] = [
    "",
    "ftp",
    "http",
    "gopher",
    "nntp",
    "telnet",
    "imap",
    "wais",
    "file",
    "mms",
    "https",
    "shttp",
    "snews",
    "prospero",
    "rtsp",
    "rtsps",
    "rtspu",
    "rsync",
    "svn",
    "svn+ssh",
    "sftp",
    "nfs",
    "git",
    "git+ssh",
    "ws",
    "wss",
    "itms-services",
];

/// `_urlunsplit(scheme, netloc, url, query, fragment)`.
fn unsplit(scheme: &str, netloc: Option<&str>, path: &str, query: Option<&str>, fragment: Option<&str>) -> String {
    let mut url = path.to_string();
    if let Some(netloc) = netloc {
        if !url.is_empty() && !url.starts_with('/') {
            url = format!("/{url}");
        }
        url = format!("//{netloc}{url}");
    } else if url.starts_with("//") {
        url = format!("//{url}");
    }
    if !scheme.is_empty() {
        url = format!("{scheme}:{url}");
    }
    if let Some(q) = query {
        url = format!("{url}?{q}");
    }
    if let Some(f) = fragment {
        url = format!("{url}#{f}");
    }
    url
}

/// `urljoin(base, url)`, with Python's `ValueError` when either address cannot be split.
pub fn try_urljoin(base: &str, url: &str) -> Result<String> {
    if base.is_empty() {
        return Ok(url.to_string());
    }
    if url.is_empty() {
        return Ok(base.to_string());
    }
    let b = split_parts(base)?;
    let u = split_parts(url)?;
    let scheme = u.scheme.clone().or(b.scheme.clone());
    let s = scheme.as_deref().unwrap_or("");
    if scheme != b.scheme || (!s.is_empty() && !USES_RELATIVE.contains(&s)) {
        return Ok(url.to_string());
    }
    let mut netloc = u.netloc.clone();
    if s.is_empty() || USES_NETLOC.contains(&s) {
        if u.netloc.as_deref().is_some_and(|n| !n.is_empty()) {
            return Ok(unsplit(s, u.netloc.as_deref(), &u.path, u.query.as_deref(), u.fragment.as_deref()));
        }
        netloc = b.netloc.clone();
    }
    let (mut query, mut fragment) = (u.query.clone(), u.fragment.clone());
    if u.path.is_empty() {
        if query.is_none() {
            query = b.query.clone();
            if fragment.is_none() {
                fragment = b.fragment.clone();
            }
        }
        return Ok(unsplit(s, netloc.as_deref(), &b.path, query.as_deref(), fragment.as_deref()));
    }
    let mut base_parts: Vec<&str> = b.path.split('/').collect();
    if base_parts.last().is_some_and(|last| !last.is_empty()) {
        // The last item is not a directory, so it does not count when resolving the relative path.
        base_parts.pop();
    }
    let segments: Vec<&str> = if u.path.starts_with('/') {
        u.path.split('/').collect()
    } else {
        let mut segs = base_parts;
        segs.extend(u.path.split('/'));
        // Leave out empty inner segments, which would give redundant slashes.
        if segs.len() > 2 {
            let last = segs.len() - 1;
            let inner: Vec<&str> = segs[1..last].iter().copied().filter(|s| !s.is_empty()).collect();
            let mut out = vec![segs[0]];
            out.extend(inner);
            out.push(segs[last]);
            segs = out;
        }
        segs
    };
    let mut resolved: Vec<&str> = Vec::new();
    for seg in &segments {
        match *seg {
            ".." => {
                resolved.pop();
            }
            "." => {}
            other => resolved.push(other),
        }
    }
    if segments.last().is_some_and(|s| *s == "." || *s == "..") {
        resolved.push("");
    }
    let joined = resolved.join("/");
    let path = if joined.is_empty() { "/" } else { joined.as_str() };
    Ok(unsplit(s, netloc.as_deref(), path, query.as_deref(), fragment.as_deref()))
}

/// `urljoin(base, url)`. Where Python raises (a malformed bracketed host), this gives ""; use
/// [`try_urljoin`] where the error must refuse the address.
pub fn urljoin(base: &str, url: &str) -> String {
    try_urljoin(base, url).unwrap_or_default()
}

/// `quote_from_bytes(text.encode(), safe)`: letters, digits, `_.-~` and `safe` stay, the rest is `%XX`.
fn quote_with(text: &str, safe: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~".contains(&b) || (b.is_ascii() && safe.as_bytes().contains(&b)) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `quote(text)` with Python's default `safe="/"` (letters, digits, `_.-~` are never quoted).
pub fn quote(text: &str) -> String {
    quote_with(text, "/")
}

/// `quote_plus(text)`: like `quote` with `safe=""`, and spaces become `+`.
pub fn quote_plus(text: &str) -> String {
    quote_with(text, " ").replace(' ', "+")
}

/// `_unquote_impl` on an ASCII run: `%XX` becomes the byte, anything else stays.
fn unquote_bytes(run: &str) -> Vec<u8> {
    let bytes = run.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            let hex = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
            out.push(hex(bytes[i + 1]) * 16 + hex(bytes[i + 2]));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// `unquote(text)`: `%XX` escapes decoded as UTF-8 with replacement characters. Like Python, each
/// run of ASCII text is decoded on its own and other characters are kept as they are.
pub fn unquote(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let ascii_len = rest.find(|c: char| !c.is_ascii()).unwrap_or(rest.len());
        let (ascii, tail) = rest.split_at(ascii_len);
        out.push_str(&String::from_utf8_lossy(&unquote_bytes(ascii)));
        let other_len = tail.find(|c: char| c.is_ascii()).unwrap_or(tail.len());
        out.push_str(&tail[..other_len]);
        rest = &tail[other_len..];
    }
    out
}

/// `unquote_plus(text)`: `+` is a space, then [`unquote`].
pub fn unquote_plus(text: &str) -> String {
    unquote(&text.replace('+', " "))
}

/// `parse_qs(query)`: `keep_blank_values=False` (a key with an empty value is left out), `+` is a
/// space, percent escapes are decoded as UTF-8 with replacement characters.
pub fn parse_qs(query: &str) -> IndexMap<String, Vec<String>> {
    let mut out: IndexMap<String, Vec<String>> = IndexMap::new();
    for name_value in query.split('&') {
        if name_value.is_empty() {
            continue;
        }
        let (name, _, value) = partition(name_value, '=');
        if value.is_empty() {
            continue;
        }
        out.entry(unquote_plus(name)).or_default().push(unquote_plus(value));
    }
    out
}

/// `qs.get(key, [default])[0]`: the first value of a query parameter.
pub fn first<'a>(qs: &'a IndexMap<String, Vec<String>>, key: &str, default: &'a str) -> &'a str {
    qs.get(key).and_then(|v| v.first()).map(String::as_str).unwrap_or(default)
}
