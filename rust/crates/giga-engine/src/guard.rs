//! The PreToolUse hook for Antigravity sessions (`core/agy_guard.py`).
//!
//! agy runs it before every tool call as `<giga binary> agy-guard browser` (only the Playwright MCP
//! browser tools may run) or `<giga binary> agy-guard none` (no tool may run: text-only calls). It reads
//! the hook payload on stdin and prints a decision on stdout. Anything unexpected is denied.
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

/// `decide(payload, mode)`: allow only `call_mcp_tool` on the playwright server in browser mode (and
/// not a blocked tool); deny everything else.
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
        && !BLOCKED_PLAYWRIGHT_TOOLS.contains(&tool.as_str())
    {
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
        let golden: Value = serde_json::from_str(include_str!("../../../parity/golden/agy.json")).unwrap();
        for case in golden["guard"].as_array().unwrap() {
            let mode = case["mode"].as_str().unwrap();
            assert_eq!(decide(&case["payload"], mode), case["decision"], "{case}");
        }
    }

    #[test]
    fn dispatch_only_on_the_subcommand() {
        assert_eq!(dispatch_from_args(&["giga".into(), "serve".into()]), None);
        assert_eq!(dispatch_from_args(&["giga".into()]), None);
    }
}
