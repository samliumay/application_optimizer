//! A local copy of the `urllib.parse` functions this crate needs (Python 3.14's code, ported line by
//! line): `urlsplit` with `.hostname` / `.username`, `urljoin`, `quote` and `quote_plus`.
//!
//! These belong to `giga_core::pyurl` (WP1), which is still `todo!()` on the scaffold. They live here
//! so the golden files of this crate can pass on their own; once WP1 is merged, the callers should
//! switch to `giga_core::pyurl` and this file should go. The tests below check this copy against the
//! same golden files WP1 uses (urlsplit.json, urljoin.json, quote.json).

use std::net::IpAddr;

use unicode_normalization::UnicodeNormalization;

/// `_WHATWG_C0_CONTROL_OR_SPACE`: stripped from the start of every address.
fn is_c0_or_space(c: char) -> bool {
    c <= ' '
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

/// The parts of `urlsplit(url)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Split {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

/// `_urlsplit`'s answer: `None` where Python's internal function has `None` (no `//`, no `?`, no `#`).
#[derive(Debug, Clone, Default)]
struct RawSplit {
    scheme: Option<String>,
    netloc: Option<String>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

/// `str.partition(sep)`.
fn partition<'a>(s: &'a str, sep: char) -> (&'a str, bool, &'a str) {
    match s.find(sep) {
        Some(i) => (&s[..i], true, &s[i + sep.len_utf8()..]),
        None => (s, false, ""),
    }
}

/// `str.rpartition(sep)`.
fn rpartition<'a>(s: &'a str, sep: char) -> (&'a str, bool, &'a str) {
    match s.rfind(sep) {
        Some(i) => (&s[..i], true, &s[i + sep.len_utf8()..]),
        None => ("", false, s),
    }
}

/// `ipaddress.ip_address(text)` succeeds (IPv6 may carry a `%zone`).
fn is_ip_address(text: &str) -> Option<IpAddr> {
    if let Ok(ip) = text.parse::<IpAddr>() {
        return Some(ip);
    }
    let (addr, has_zone, zone) = partition(text, '%');
    if has_zone && !zone.is_empty() && !zone.contains('%') {
        return addr.parse::<std::net::Ipv6Addr>().ok().map(IpAddr::V6);
    }
    None
}

/// `_check_bracketed_host`.
fn check_bracketed_host(hostname: &str) -> Result<(), String> {
    if hostname.starts_with(['v', 'V']) {
        // \A[vV][a-fA-F0-9]+\..+\z
        let rest = &hostname[1..];
        let hex_len = rest.chars().take_while(char::is_ascii_hexdigit).count();
        let after = &rest[hex_len..];
        if hex_len == 0 || !after.starts_with('.') || after.len() < 2 || after[1..].contains('\n') {
            return Err("IPvFuture address is invalid".into());
        }
        return Ok(());
    }
    match is_ip_address(hostname) {
        Some(IpAddr::V4(_)) => Err("An IPv4 address cannot be in brackets".into()),
        Some(IpAddr::V6(_)) => Ok(()),
        None => Err(format!("'{hostname}' does not appear to be an IPv4 or IPv6 address")),
    }
}

/// `_check_bracketed_netloc`.
fn check_bracketed_netloc(netloc: &str) -> Result<(), String> {
    let (_, _, host_and_port) = rpartition(netloc, '@');
    let (before, open, bracketed) = partition(host_and_port, '[');
    let hostname = if open {
        if !before.is_empty() {
            return Err("Invalid IPv6 URL".into());
        }
        let (hostname, _, port) = partition(bracketed, ']');
        if !port.is_empty() && !port.starts_with(':') {
            return Err("Invalid IPv6 URL".into());
        }
        hostname
    } else {
        partition(host_and_port, ':').0
    };
    check_bracketed_host(hostname)
}

/// `_checknetloc`.
fn check_netloc(netloc: &str) -> Result<(), String> {
    if netloc.is_empty() || netloc.is_ascii() {
        return Ok(());
    }
    let n: String = netloc.chars().filter(|c| !matches!(c, '@' | ':' | '#' | '?')).collect();
    let normalized: String = n.nfkc().collect();
    if n == normalized {
        return Ok(());
    }
    if normalized.contains(['/', '?', '#', '@', ':']) {
        return Err(format!("netloc '{netloc}' contains invalid characters under NFKC normalization"));
    }
    Ok(())
}

/// `_urlsplit(url, None, True)`.
fn raw_split(url: &str) -> Result<RawSplit, String> {
    let mut url: String =
        url.trim_start_matches(is_c0_or_space).chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut out = RawSplit::default();
    if let Some(i) = url.find(':') {
        let first = url.chars().next().unwrap_or(' ');
        if i > 0
            && first.is_ascii_alphabetic()
            && url[..i].chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            out.scheme = Some(url[..i].to_lowercase());
            url = url[i + 1..].to_string();
        }
    }
    if url.starts_with("//") {
        let delim = ['/', '?', '#'].iter().filter_map(|c| url[2..].find(*c).map(|i| i + 2)).min().unwrap_or(url.len());
        let netloc = url[2..delim].to_string();
        url = url[delim..].to_string();
        let open = netloc.contains('[');
        let close = netloc.contains(']');
        if open != close {
            return Err("Invalid IPv6 URL".into());
        }
        if open && close {
            check_bracketed_netloc(&netloc)?;
        }
        out.netloc = Some(netloc);
    }
    if let Some((before, frag)) = url.split_once('#') {
        out.fragment = Some(frag.to_string());
        url = before.to_string();
    }
    if let Some((before, query)) = url.split_once('?') {
        out.query = Some(query.to_string());
        url = before.to_string();
    }
    check_netloc(out.netloc.as_deref().unwrap_or(""))?;
    out.path = url;
    Ok(out)
}

/// `urlsplit(url)`. The error is Python's `ValueError` message.
pub(crate) fn urlsplit(url: &str) -> Result<Split, String> {
    let raw = raw_split(url)?;
    Ok(Split {
        scheme: raw.scheme.unwrap_or_default(),
        netloc: raw.netloc.unwrap_or_default(),
        path: raw.path,
        query: raw.query.unwrap_or_default(),
        fragment: raw.fragment.unwrap_or_default(),
    })
}

impl Split {
    /// `.hostname`.
    pub(crate) fn hostname(&self) -> Option<String> {
        let (_, _, hostinfo) = rpartition(&self.netloc, '@');
        let (_, open, bracketed) = partition(hostinfo, '[');
        let hostname = if open { partition(bracketed, ']').0 } else { partition(hostinfo, ':').0 };
        if hostname.is_empty() {
            return None;
        }
        let (host, percent, zone) = partition(hostname, '%');
        Some(format!("{}{}{}", host.to_lowercase(), if percent { "%" } else { "" }, zone))
    }

    /// `.username`.
    pub(crate) fn username(&self) -> Option<String> {
        let (userinfo, have_info, _) = rpartition(&self.netloc, '@');
        have_info.then(|| partition(userinfo, ':').0.to_string())
    }
}

/// `_urlunsplit(scheme, netloc, url, query, fragment)`.
fn unsplit(
    scheme: Option<&str>,
    netloc: Option<&str>,
    url: &str,
    query: Option<&str>,
    fragment: Option<&str>,
) -> String {
    let mut url = url.to_string();
    if let Some(netloc) = netloc {
        if !url.is_empty() && !url.starts_with('/') {
            url = format!("/{url}");
        }
        url = format!("//{netloc}{url}");
    } else if url.starts_with("//") {
        url = format!("//{url}");
    }
    if let Some(scheme) = scheme.filter(|s| !s.is_empty()) {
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

/// `urljoin(base, url)`. Python raises `ValueError` where `urlsplit` does; that is the error here.
pub(crate) fn urljoin(base: &str, url: &str) -> Result<String, String> {
    if base.is_empty() {
        return Ok(url.to_string());
    }
    if url.is_empty() {
        return Ok(base.to_string());
    }
    let b = raw_split(base)?;
    let u = raw_split(url)?;
    let scheme = u.scheme.clone().or(b.scheme.clone());
    let s = scheme.as_deref().unwrap_or("");
    if scheme != b.scheme || (!s.is_empty() && !USES_RELATIVE.contains(&s)) {
        return Ok(url.to_string());
    }
    let mut netloc = u.netloc.clone();
    if s.is_empty() || USES_NETLOC.contains(&s) {
        if netloc.as_deref().is_some_and(|n| !n.is_empty()) {
            return Ok(unsplit(
                scheme.as_deref(),
                netloc.as_deref(),
                &u.path,
                u.query.as_deref(),
                u.fragment.as_deref(),
            ));
        }
        netloc = b.netloc.clone();
    }
    if u.path.is_empty() {
        let mut query = u.query.clone();
        let mut fragment = u.fragment.clone();
        if query.is_none() {
            query = b.query.clone();
            if fragment.is_none() {
                fragment = b.fragment.clone();
            }
        }
        return Ok(unsplit(scheme.as_deref(), netloc.as_deref(), &b.path, query.as_deref(), fragment.as_deref()));
    }
    let mut base_parts: Vec<&str> = b.path.split('/').collect();
    if base_parts.last().is_some_and(|p| !p.is_empty()) {
        base_parts.pop();
    }
    let segments: Vec<&str> = if u.path.starts_with('/') {
        u.path.split('/').collect()
    } else {
        let mut all: Vec<&str> = base_parts;
        all.extend(u.path.split('/'));
        if all.len() > 2 {
            let last = all.len() - 1;
            let middle: Vec<&str> = all[1..last].iter().copied().filter(|s| !s.is_empty()).collect();
            let mut out = vec![all[0]];
            out.extend(middle);
            out.push(all[last]);
            out
        } else {
            all
        }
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
    let path = if joined.is_empty() { "/".to_string() } else { joined };
    Ok(unsplit(scheme.as_deref(), netloc.as_deref(), &path, u.query.as_deref(), u.fragment.as_deref()))
}

/// `quote(text, safe)`: UTF-8 bytes, letters, digits and `_.-~` never quoted.
fn quote_with(text: &str, safe: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for &b in text.as_bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~".contains(&b) || (b.is_ascii() && safe.as_bytes().contains(&b)) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `quote(text)` (`safe="/"`).
pub(crate) fn quote(text: &str) -> String {
    quote_with(text, "/")
}

/// `quote_plus(text)`.
pub(crate) fn quote_plus(text: &str) -> String {
    if text.contains(' ') { quote_with(text, " ").replace(' ', "+") } else { quote_with(text, "") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn golden(name: &str) -> Value {
        let path = format!("{}/../../parity/golden/{name}", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn urlsplit_golden() {
        for case in golden("urlsplit.json").as_array().unwrap() {
            let s = urlsplit(case["url"].as_str().unwrap()).unwrap();
            assert_eq!(s.scheme, case["scheme"].as_str().unwrap(), "{case}");
            assert_eq!(s.netloc, case["netloc"].as_str().unwrap(), "{case}");
            assert_eq!(s.path, case["path"].as_str().unwrap(), "{case}");
            assert_eq!(s.query, case["query"].as_str().unwrap(), "{case}");
            assert_eq!(s.fragment, case["fragment"].as_str().unwrap(), "{case}");
            assert_eq!(s.hostname().as_deref(), case["hostname"].as_str(), "{case}");
            assert_eq!(s.username().as_deref(), case["username"].as_str(), "{case}");
        }
    }

    #[test]
    fn urljoin_golden() {
        for case in golden("urljoin.json").as_array().unwrap() {
            let joined = urljoin(case["base"].as_str().unwrap(), case["url"].as_str().unwrap()).unwrap();
            assert_eq!(joined, case["joined"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn quote_golden() {
        for case in golden("quote.json").as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            assert_eq!(quote(text), case["quote"].as_str().unwrap());
            assert_eq!(quote_plus(text), case["quote_plus"].as_str().unwrap());
        }
    }

    #[test]
    fn malformed_hosts_are_errors() {
        assert_eq!(urlsplit("https://[bad/").unwrap_err(), "Invalid IPv6 URL");
        assert!(urlsplit("https://[10.0.0.1]/").is_err());
        assert!(urlsplit("https://[::1]/").is_ok());
    }
}
