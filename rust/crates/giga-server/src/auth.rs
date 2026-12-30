//! Who may use the server: this computer, the app's own page, and with the desktop app only the
//! requests that carry its per-launch secret (`app._is_local_request`, `desktop_auth.py`).

use std::net::IpAddr;

/// `desktop_auth.COOKIE`.
pub const COOKIE: &str = "ao_desktop";
/// `desktop_auth.HEADER`.
pub const HEADER: &str = "X-Desktop-Token";
/// `desktop_auth.SESSION_PATH`: the window opens `/desktop/session?token=<secret>` once.
pub const SESSION_PATH: &str = "/desktop/session";
/// The desktop app sends 64 hex characters.
pub const MIN_LENGTH: usize = 32;

/// `_is_loopback(address)`: 127.0.0.0/8 and ::1 (also written as ::ffff:127.0.0.1).
pub fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
    }
}

/// `urlparse(f"//{host}").hostname or ""` for a Host header value (already stripped and lowercased).
pub fn host_header_hostname(host: &str) -> String {
    let netloc = host.split(['/', '?', '#']).next().unwrap_or("");
    let hostinfo = netloc.rsplit_once('@').map(|(_, h)| h).unwrap_or(netloc);
    let name = if let Some(rest) = hostinfo.split_once('[').map(|(_, r)| r) {
        rest.split_once(']').map(|(h, _)| h).unwrap_or(rest)
    } else {
        hostinfo.split_once(':').map(|(h, _)| h).unwrap_or(hostinfo)
    };
    name.to_lowercase()
}

/// `_is_local_request()`: the client is this computer, the Host header names this computer (a
/// DNS-rebinding page would send its own name), and an Origin header, if any, is this server.
/// `server_host` is the address the server was bound to (`server_address[0]`).
pub fn is_local_request(peer: IpAddr, host: Option<&str>, origin: Option<&str>, server_host: &str) -> bool {
    if !is_loopback(peer) {
        return false; // with --host 0.0.0.0 another computer could send any Host header it likes
    }
    let host = giga_core::text::py_strip(host.unwrap_or("")).to_lowercase();
    let hostname = host_header_hostname(&host);
    if !["127.0.0.1", "localhost", "::1", server_host].contains(&hostname.as_str()) {
        return false;
    }
    match origin {
        None => true,
        Some(o) => o.to_lowercase() == format!("http://{host}"),
    }
}

/// Compares two secrets in time that does not depend on where they differ (`hmac.compare_digest`).
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The value of cookie `name` in a `Cookie` header (the last one wins, like `SimpleCookie`); quotes
/// around the value are removed.
pub fn cookie_value(header: &str, name: &str) -> Option<String> {
    let mut found = None;
    for part in header.split(';') {
        if let Some((k, v)) = part.trim().split_once('=')
            && k.trim() == name
        {
            let v = v.trim();
            let v = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(v);
            found = Some(v.to_string());
        }
    }
    found
}

/// Checks requests against the secret the desktop app chose for this launch (`DesktopAuth`).
#[derive(Clone)]
pub struct DesktopAuth {
    token: String,
}

impl std::fmt::Debug for DesktopAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DesktopAuth(..)") // never print the secret
    }
}

impl DesktopAuth {
    /// `Error::Value` if the secret is shorter than [`MIN_LENGTH`].
    pub fn new(token: &str) -> giga_core::Result<Self> {
        if token.len() < MIN_LENGTH {
            return Err(giga_core::Error::value(format!(
                "{} must be at least {MIN_LENGTH} characters long.",
                giga_core::childenv::TOKEN_ENV
            )));
        }
        Ok(Self { token: token.to_string() })
    }

    fn matches(&self, sent: Option<&str>) -> bool {
        sent.is_some_and(|s| !s.is_empty() && same_secret(s.as_bytes(), self.token.as_bytes()))
    }

    /// `allows(headers)`: the secret is in the `X-Desktop-Token` header or the session cookie.
    pub fn allows(&self, header: Option<&str>, cookie_header: Option<&str>) -> bool {
        if self.matches(header) {
            return true;
        }
        let cookie = cookie_header.and_then(|c| cookie_value(c, COOKIE));
        self.matches(cookie.as_deref())
    }

    /// `open_session(path)`: the answer to `/desktop/session?token=...`: 303 to `/` with the
    /// `HttpOnly; SameSite=Strict` cookie, or 403. Both carry `Cache-Control: no-store` and
    /// `Referrer-Policy: no-referrer`. `token` is `parse_qs(query).get("token", [""])[0]`.
    pub fn open_session(&self, token: &str) -> (u16, Vec<(String, String)>) {
        let mut headers = vec![
            ("Cache-Control".to_string(), "no-store".to_string()),
            ("Referrer-Policy".to_string(), "no-referrer".to_string()),
        ];
        if !self.matches(Some(token)) {
            return (403, headers);
        }
        headers.push(("Set-Cookie".into(), format!("{COOKIE}={}; Path=/; HttpOnly; SameSite=Strict", self.token)));
        headers.push(("Location".into(), "/".into()));
        (303, headers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lo() -> IpAddr {
        "127.0.0.1".parse().unwrap()
    }

    /// tests/test_fixes.py TestOnlyThisComputerMayUseTheServer, tests/test_autopilot.py
    /// TestServerSecurity.test_other_websites_are_refused
    #[test]
    fn only_this_computer_and_its_own_page() {
        assert!(is_local_request(lo(), Some("127.0.0.1:8787"), None, "127.0.0.1"));
        assert!(is_local_request(lo(), Some("localhost:8787"), Some("http://localhost:8787"), "127.0.0.1"));
        assert!(is_local_request("::ffff:127.0.0.1".parse().unwrap(), Some("[::1]:8787"), None, "127.0.0.1"));
        assert!(!is_local_request("192.168.1.5".parse().unwrap(), Some("127.0.0.1"), None, "0.0.0.0"));
        assert!(!is_local_request(lo(), Some("evil.test"), None, "127.0.0.1"));
        assert!(!is_local_request(lo(), None, None, "127.0.0.1"));
        assert!(!is_local_request(lo(), Some("127.0.0.1:8787"), Some("https://evil.test"), "127.0.0.1"));
        assert!(!is_local_request(lo(), Some("127.0.0.1:8787"), Some("null"), "127.0.0.1"));
    }

    /// tests/test_desktop_auth.py
    #[test]
    fn secret_in_header_or_cookie() {
        let token = "a".repeat(64);
        assert!(DesktopAuth::new("short").is_err());
        let auth = DesktopAuth::new(&token).unwrap();
        assert!(auth.allows(Some(&token), None));
        assert!(auth.allows(None, Some(&format!("x=1; {COOKIE}={token}"))));
        assert!(!auth.allows(Some("b"), Some("ao_desktop=wrong")));
        assert!(!auth.allows(None, None));
        let (status, headers) = auth.open_session(&token);
        assert_eq!(status, 303);
        assert!(headers.iter().any(|(k, v)| k == "Set-Cookie" && v.ends_with("; Path=/; HttpOnly; SameSite=Strict")));
        assert_eq!(auth.open_session("nope").0, 403);
        assert_eq!(format!("{auth:?}"), "DesktopAuth(..)");
    }
}
