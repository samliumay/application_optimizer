//! The PreToolUse hooks (`core/agy_guard.py`, plus the Claude Code one added after it).
//!
//! agy runs it before every tool call as `<giga binary> agy-guard browser` (only the Playwright MCP
//! browser tools may run) or `<giga binary> agy-guard none` (no tool may run: text-only calls). It reads
//! the hook payload on stdin and prints a decision on stdout. Anything unexpected is denied.
//!
//! Claude Code runs it as `<giga binary> agy-guard claude` before Playwright's `browser_navigate` and
//! `browser_tabs` (see `browser::claude_hook_settings`). Claude Code's own `--allowedTools` already
//! keeps it to the Playwright tools, so this hook only refuses the Google pages [`google_url_refused`]
//! names, and otherwise says nothing (the call goes on through Claude Code's normal checks).
//!
//! Both the `giga` CLI and the desktop binary dispatch `agy-guard` before doing anything else (no
//! config, no window, no single-instance check), so the hook is fast and has no side effects.

use std::io::{Read, Write};

use serde_json::{Value, json};

use giga_core::pyjson::py_str;

/// The first argument that selects the hook (`<binary> agy-guard <mode>`).
pub const SUBCOMMAND: &str = "agy-guard";
pub const PLAYWRIGHT_SERVER: &str = "playwright";
/// Runs arbitrary Node.js code inside the MCP server process: shell access in disguise.
pub const BLOCKED_PLAYWRIGHT_TOOLS: [&str; 1] = ["browser_run_code_unsafe"];

const BROWSER_REASON: &str =
    "Only the Playwright MCP browser tools (call_mcp_tool on the playwright server) are allowed in this session.";
const NONE_REASON: &str = "No tools are allowed in this session. Answer with text only.";
const BROKEN_REASON: &str = "The tool call could not be checked.";
const GOOGLE_REASON: &str = "Only Gmail's inbox and search may be opened, to read a code a site just emailed.";

/// Google sites the worker never opens: the account itself, its passwords, files and exports.
const GOOGLE_OFF_LIMITS: [&str; 8] = [
    "accounts.google.com",
    "myaccount.google.com",
    "passwords.google.com",
    "takeout.google.com",
    "drive.google.com",
    "contacts.google.com",
    "admin.google.com",
    "photos.google.com",
];

/// The Playwright tools that open an address, as Claude Code names them.
pub const CLAUDE_NAVIGATION_TOOLS: [&str; 2] = ["mcp__playwright__browser_navigate", "mcp__playwright__browser_tabs"];

/// The Claude Code hook's answer: a denial for a refused Google page, else `None` (no output: the
/// call continues through Claude Code's normal permission flow). Payload: `{"tool_name", "tool_input"}`.
pub fn decide_claude(payload: &Value) -> Option<Value> {
    let tool = payload.get("tool_name").and_then(Value::as_str)?;
    if !CLAUDE_NAVIGATION_TOOLS.contains(&tool) {
        return None;
    }
    let url = payload.get("tool_input").and_then(|i| i.get("url")).and_then(Value::as_str)?;
    google_url_refused(url).then(|| {
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": GOOGLE_REASON,
        }})
    })
}

/// The address a Playwright tool call opens (`browser_navigate` / `browser_tabs` `url`), if any.
/// agy may send `Arguments` as an object or as JSON text.
fn call_url(args: &serde_json::Map<String, Value>) -> Option<String> {
    let arguments = match args.get("Arguments") {
        Some(Value::String(text)) => serde_json::from_str::<Value>(text).ok()?,
        Some(v) => v.clone(),
        None => return None,
    };
    arguments.get("url").and_then(Value::as_str).map(str::to_string)
}

/// True for a Google address the worker must not open: an account page, or anything in Gmail other
/// than the inbox and search (and a message opened from them). The worker uses Gmail only to read a
/// verification code that a site has just emailed; settings, filters and forwarding stay out of reach.
pub fn google_url_refused(url: &str) -> bool {
    let url = url.trim();
    // Playwright opens "mail.google.com/..." as https: read it the same way.
    let full = if url.contains("://") { url.to_string() } else { format!("https://{url}") };
    let Ok(parts) = giga_core::pyurl::urlsplit(&full) else {
        // Cannot be read: refused when it may be a Google address at all.
        return url.to_lowercase().contains("google.");
    };
    let host = parts.hostname().unwrap_or_default();
    let host = host.trim_end_matches('.');
    if GOOGLE_OFF_LIMITS.contains(&host) {
        return true;
    }
    if host != "mail.google.com" {
        return false;
    }
    let path = parts.path.trim_end_matches('/');
    let mailbox = path == "/mail"
        || path.strip_prefix("/mail/u/").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let fragment = parts.fragment.as_str();
    let view =
        fragment.is_empty() || fragment == "inbox" || fragment.starts_with("inbox/") || fragment.starts_with("search/");
    !(mailbox && view && parts.query.is_empty())
}

/// `decide(payload, mode)`: allow only `call_mcp_tool` on the playwright server in browser mode (and
/// not a blocked tool, nor an address [`google_url_refused`] refuses); deny everything else.
pub fn decide(payload: &Value, mode: &str) -> Value {
    let empty = serde_json::Map::new();
    let call = payload.get("toolCall").and_then(Value::as_object).unwrap_or(&empty);
    let args = call.get("args").and_then(Value::as_object).unwrap_or(&empty);
    // str(args.get("ToolName") or "")
    let tool = match args.get("ToolName") {
        Some(v) if giga_core::pyjson::truthy(v) => py_str(v),
        _ => String::new(),
    };
    let browser = mode == "browser";
    if browser
        && call.get("name") == Some(&json!("call_mcp_tool"))
        && args.get("ServerName") == Some(&json!(PLAYWRIGHT_SERVER))
        && !tool.is_empty()
        // A plain tool name only ("browser_click"): anything with spaces, dots or other text in it is
        // not one of Playwright's tools, and must not slip past the blocked list.
        && tool.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !BLOCKED_PLAYWRIGHT_TOOLS.contains(&tool.as_str())
    {
        if call_url(args).is_some_and(|url| google_url_refused(&url)) {
            return json!({"decision": "deny", "reason": GOOGLE_REASON});
        }
        // "allow" passes the call on to Antigravity's own permission rules, which still apply.
        return json!({"decision": "allow"});
    }
    json!({"decision": "deny", "reason": if browser { BROWSER_REASON } else { NONE_REASON }})
}

/// The hook's whole run: read stdin, decide, write the answer. A broken payload is a deny.
/// `args` are the arguments after `agy-guard` (the mode; missing means "none"). Returns the exit code.
pub fn run(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> i32 {
    let mode = args.first().map(String::as_str).unwrap_or("none");
    let mut raw = String::new();
    if mode == "claude" {
        // Anything it cannot read is left to Claude Code's own checks, so a change in the payload can
        // never stop every page from opening.
        let answer = stdin.read_to_string(&mut raw).ok().and_then(|_| serde_json::from_str::<Value>(&raw).ok());
        if let Some(deny) = answer.as_ref().and_then(decide_claude) {
            let _ = stdout.write_all(deny.to_string().as_bytes());
            let _ = stdout.flush();
        }
        return 0;
    }
    let answer = match stdin.read_to_string(&mut raw) {
        Ok(_) => {
            let text = if raw.is_empty() { "{}" } else { raw.as_str() };
            match serde_json::from_str::<Value>(text) {
                Ok(payload) => decide(&payload, mode),
                Err(_) => json!({"decision": "deny", "reason": BROKEN_REASON}),
            }
        }
        Err(_) => json!({"decision": "deny", "reason": BROKEN_REASON}),
    };
    let text = giga_core::pyjson::to_string(&answer)
        .unwrap_or_else(|_| format!("{{\"decision\": \"deny\", \"reason\": \"{BROKEN_REASON}\"}}"));
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
    0
}

/// For a binary's `main`: if the arguments are `agy-guard <mode>`, run the hook on the process's
/// stdin/stdout and return its exit code; otherwise `None` (start normally).
pub fn dispatch_from_args(args: &[String]) -> Option<i32> {
    if args.get(1).map(String::as_str) != Some(SUBCOMMAND) {
        return None;
    }
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    Some(run(&args[2..], &mut stdin.lock(), &mut stdout.lock()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(mode: &str, raw: &str) -> Value {
        let mut out = Vec::new();
        assert_eq!(run(&[mode.to_string()], &mut raw.as_bytes(), &mut out), 0);
        serde_json::from_slice(&out).unwrap()
    }

    fn mcp(server: &str, tool: &str) -> String {
        json!({"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": server, "ToolName": tool, "Arguments": {}}}})
            .to_string()
    }

    /// tests/test_engine.py TestGuardHook.test_only_playwright_tools_pass
    #[test]
    fn only_playwright_tools_pass() {
        assert_eq!(hook("browser", &mcp("playwright", "browser_navigate"))["decision"], "allow");
        for payload in [
            mcp("playwright", "browser_run_code_unsafe"),
            mcp("planning", "get_today"),
            mcp("playwright", ""),
            mcp("playwright", "browser_run_code_unsafe x"),
            mcp("playwright", "browser_run_code_unsafe\n"),
            mcp("playwright", "Browser_Run_Code_Unsafe"),
            mcp("playwright", "browser_navigate https://x.test"),
            json!({"toolCall": {"name": "run_command", "args": {"CommandLine": "id"}}}).to_string(),
            json!({"toolCall": {"name": "write_file", "args": {"Path": "/tmp/x", "Content": "x"}}}).to_string(),
            json!({"toolCall": {"name": "search_web", "args": {"query": "x"}}}).to_string(),
            json!({"toolCall": {"name": "browser_subagent", "args": {}}}).to_string(),
            "{}".to_string(),
            "not json".to_string(),
            "[1, 2]".to_string(),
            String::new(),
        ] {
            assert_eq!(hook("browser", &payload)["decision"], "deny", "{payload}");
        }
    }

    /// tests/test_engine.py TestGuardHook.test_text_mode_denies_everything
    #[test]
    fn text_mode_denies_everything() {
        let answer = hook("none", &mcp("playwright", "browser_navigate"));
        assert_eq!(answer["decision"], "deny");
        assert_eq!(answer["reason"], NONE_REASON);
        assert_eq!(hook("anything-else", &mcp("playwright", "browser_navigate"))["decision"], "deny");
    }

    #[test]
    fn output_is_python_json() {
        let mut out = Vec::new();
        run(&["browser".into()], &mut mcp("playwright", "browser_click").as_bytes(), &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), r#"{"decision": "allow"}"#);
    }

    /// golden/agy.json "guard": core/agy_guard.decide on odd payloads.
    #[test]
    fn decisions_match_python() {
        let golden: Value = serde_json::from_str(include_str!("../../../testdata/golden/agy.json")).unwrap();
        for case in golden["guard"].as_array().unwrap() {
            let mode = case["mode"].as_str().unwrap();
            assert_eq!(decide(&case["payload"], mode), case["decision"], "{case}");
        }
    }

    fn navigate(url: &str, as_text: bool) -> Value {
        let arguments = json!({"url": url});
        let arguments = if as_text { json!(arguments.to_string()) } else { arguments };
        json!({"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": "playwright", "ToolName": "browser_navigate", "Arguments": arguments}}})
    }

    #[test]
    fn gmail_only_inbox_and_search() {
        for url in [
            "https://mail.google.com/mail/u/0/#search/newer_than%3A1h+greenhouse",
            "https://mail.google.com/mail/u/0/#search/newer_than%3A1h+greenhouse/FMfcgzQXJ",
            "https://mail.google.com/mail/u/1/#inbox",
            "https://mail.google.com/mail/u/0/",
            "https://mail.google.com/mail/",
            "https://boards.greenhouse.io/firm/jobs/1",
            "https://docs.google.com/forms/d/e/x/viewform",
            "https://www.google.com/about/careers/applications/jobs/results/1",
        ] {
            for as_text in [false, true] {
                assert_eq!(decide(&navigate(url, as_text), "browser")["decision"], "allow", "{url}");
            }
        }
        for url in [
            "https://mail.google.com/mail/u/0/#settings/fwdandpop",
            "https://mail.google.com/mail/u/0/#settings/filters",
            "https://mail.google.com/mail/u/0/?ui=2&ik=x&view=att",
            "https://mail.google.com/mail/u/0/#sent",
            "https://mail.google.com/mail/u/0/#drafts",
            "https://mail.google.com/mail/u/x/#inbox",
            "https://myaccount.google.com/security",
            "https://accounts.google.com/signin",
            "https://takeout.google.com/",
            "https://drive.google.com/drive/my-drive",
            "https://passwords.google.com.",
        ] {
            for as_text in [false, true] {
                let answer = decide(&navigate(url, as_text), "browser");
                assert_eq!(answer["decision"], "deny", "{url}");
                assert_eq!(answer["reason"], GOOGLE_REASON);
            }
        }
        let tab = json!({"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": "playwright",
            "ToolName": "browser_tabs", "Arguments": {"action": "new", "url": "https://mail.google.com/mail/u/0/#settings"}}}});
        assert_eq!(decide(&tab, "browser")["decision"], "deny");
    }

    fn claude_hook(raw: &str) -> String {
        let mut out = Vec::new();
        assert_eq!(run(&["claude".to_string()], &mut raw.as_bytes(), &mut out), 0);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn claude_hook_refuses_only_google_pages() {
        let call = |tool: &str, url: &str| json!({"tool_name": tool, "tool_input": {"url": url}}).to_string();
        let denied = claude_hook(&call(
            "mcp__playwright__browser_navigate",
            "https://mail.google.com/mail/u/0/#settings/fwdandpop",
        ));
        let answer: Value = serde_json::from_str(&denied).unwrap();
        assert_eq!(answer["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(answer["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert!(!claude_hook(&call("mcp__playwright__browser_tabs", "myaccount.google.com/security")).is_empty());
        // Everything else: no output, Claude Code decides as usual.
        for raw in [
            call("mcp__playwright__browser_navigate", "https://mail.google.com/mail/u/0/#search/newer_than%3A1h"),
            call("mcp__playwright__browser_navigate", "https://boards.greenhouse.io/x/jobs/1"),
            call("mcp__playwright__browser_click", "https://mail.google.com/mail/u/0/#settings"),
            json!({"tool_name": "mcp__playwright__browser_navigate", "tool_input": {}}).to_string(),
            "not json".to_string(),
            String::new(),
        ] {
            assert_eq!(claude_hook(&raw), "", "{raw}");
        }
    }

    #[test]
    fn google_urls_are_read_carefully() {
        assert!(google_url_refused("mail.google.com/mail/u/0/#settings/filters"), "no scheme");
        assert!(google_url_refused("  HTTPS://MyAccount.Google.com/  "));
        assert!(google_url_refused("http://[google.com"), "unreadable and maybe Google");
        assert!(!google_url_refused("http://[broken.example"));
        assert!(!google_url_refused("mail.google.com/mail/u/0/#inbox"));
    }

    #[test]
    fn dispatch_only_on_the_subcommand() {
        assert_eq!(dispatch_from_args(&["giga".into(), "serve".into()]), None);
        assert_eq!(dispatch_from_args(&["giga".into()]), None);
    }
}
