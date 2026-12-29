//! The request and the answer as the routes see them, independent of the HTTP library.

use std::net::IpAddr;

use serde::Serialize;
use serde_json::Value;

/// `MAX_BODY_BYTES`: a larger body is refused with 400 "The file is too large." and the connection
/// is closed without reading it.
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// One request.
#[derive(Debug, Clone)]
pub struct HttpRequest {
    /// "GET", "POST", ... as sent.
    pub method: String,
    /// The request target as sent (path and query, not percent-decoded), like `self.path`.
    pub target: String,
    /// Header names as sent; look them up with [`HttpRequest::header`] (case-insensitive).
    pub headers: Vec<(String, String)>,
    /// The client's address.
    pub peer: IpAddr,
    /// The body (at most `Content-Length` bytes; empty without that header).
    pub body: Vec<u8>,
    /// The declared `Content-Length`, if any (the size check happens before the body is read).
    pub content_length: Option<String>,
}

impl HttpRequest {
    /// The first header with this name (case-insensitive), like `self.headers.get(name)`.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// `urlparse(self.path).path`.
    pub fn path(&self) -> &str {
        let end = self.target.find(['?', '#']).unwrap_or(self.target.len());
        &self.target[..end]
    }

    /// `urlparse(self.path).query`.
    pub fn query(&self) -> &str {
        match self.target.find('?') {
            Some(i) => {
                let rest = &self.target[i + 1..];
                &rest[..rest.find('#').unwrap_or(rest.len())]
            }
            None => "",
        }
    }
}

/// One answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Close the connection after the answer (a body that was too large was not read).
    pub close: bool,
}

impl HttpResponse {
    /// `_send_json(payload, status)`: `application/json; charset=utf-8`, Python's `json.dumps(...,
    /// ensure_ascii=False)` formatting.
    pub fn json<T: Serialize + ?Sized>(payload: &T, status: u16) -> Self {
        let body = giga_core::pyjson::to_string(payload).unwrap_or_else(|e| format!("{{\"error\": \"{e}\"}}"));
        Self {
            status,
            headers: vec![("Content-Type".into(), "application/json; charset=utf-8".into())],
            body: body.into_bytes(),
            close: false,
        }
    }

    /// `{"error": message}` with this status.
    pub fn error(message: &str, status: u16) -> Self {
        Self::json(&serde_json::json!({"error": message}), status)
    }

    /// `_send_bytes(data, content_type, status, extra_headers)`: adds `X-Content-Type-Options: nosniff`.
    pub fn bytes(data: Vec<u8>, content_type: &str, status: u16, extra: &[(&str, &str)]) -> Self {
        let mut headers = vec![
            ("Content-Type".to_string(), content_type.to_string()),
            ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
        ];
        headers.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        Self { status, headers, body: data, close: false }
    }

    /// `_send_result(res)`: 200 if `ok`, else 409 (busy or locked) or 400.
    pub fn result(res: &serde_json::Map<String, Value>) -> Self {
        let ok = res.get("ok").is_some_and(giga_core::pyjson::truthy);
        Self::json(res, if ok { 200 } else { conflict_or_bad(res) })
    }

    /// Python's `BaseHTTPRequestHandler.send_error(501)` for a method the server does not have.
    pub fn not_implemented(method: &str) -> Self {
        let body = format!(
            "<!DOCTYPE HTML>\n<html lang=\"en\">\n    <head>\n        <meta charset=\"utf-8\">\n        <title>Error response</title>\n    </head>\n    <body>\n        <h1>Error response</h1>\n        <p>Error code: 501</p>\n        <p>Message: Unsupported method ('{method}').</p>\n        <p>Error code explanation: 501 - Server does not support this operation.</p>\n    </body>\n</html>\n"
        );
        let body = if method == "HEAD" { Vec::new() } else { body.into_bytes() };
        Self {
            status: 501,
            headers: vec![
                ("Content-Type".into(), "text/html;charset=utf-8".into()),
                ("Connection".into(), "close".into()),
            ],
            body,
            close: true,
        }
    }
}

/// `_conflict_or_bad(res)`: 409 when the browser is busy or locked, else 400.
pub fn conflict_or_bad(res: &serde_json::Map<String, Value>) -> u16 {
    let err = giga_core::pyjson::str_or_empty(res.get("error")).to_lowercase();
    if err.contains("already running") || err.contains("lock") || err.contains("held by") { 409 } else { 400 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn busy_and_locked_are_409() {
        let m = |e: &str| json!({"ok": false, "error": e}).as_object().unwrap().clone();
        assert_eq!(conflict_or_bad(&m("Another browser automation task is already running.")), 409);
        assert_eq!(conflict_or_bad(&m("Browser profile is held by PID 3")), 409);
        assert_eq!(conflict_or_bad(&m("Browser profile lockfile exists")), 409);
        assert_eq!(conflict_or_bad(&m("Job 4 not found")), 400);
    }

    #[test]
    fn path_and_query_like_urlparse() {
        let r = HttpRequest {
            method: "GET".into(),
            target: "/api/jobs?status=new&limit=5#x".into(),
            headers: vec![("host".into(), "127.0.0.1".into())],
            peer: "127.0.0.1".parse().unwrap(),
            body: Vec::new(),
            content_length: None,
        };
        assert_eq!((r.path(), r.query(), r.header("Host")), ("/api/jobs", "status=new&limit=5", Some("127.0.0.1")));
    }
}
