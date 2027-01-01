//! Antigravity sessions: the session files, the command, the output and the tripwire
//! (`engine.agy_settings`, `guard_hooks`, `write_agy_workspace`, `agy_command`, `agy_stdin`,
//! `parse_agy_output`, `tool_allowed`, `tool_violation`, `tripwire`, `forget_conversation`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value, json};

use giga_core::Result;
use giga_core::jsonfile::atomic_write_json;
use giga_core::pyjson::{py_str, str_or_empty, truthy};

use crate::process::{CommandSpec, run_capture};
use crate::toolbox::Toolbox;

pub use crate::guard::{BLOCKED_PLAYWRIGHT_TOOLS, PLAYWRIGHT_SERVER};

/// The session folder inside the run folder; removed when the run ends.
pub const AGENTS_DIR: &str = ".agents";
/// The hook's name in `.agents/hooks.json`.
pub const HOOK_NAME: &str = "application-optimizer-guard";

/// `AGY_BROWSER_PREAMBLE`: told to the Antigravity browser worker before the shared playbooks, which
/// name Claude Code's tool names. Includes exact Playwright MCP argument schemas because `read_file`
/// is denied in Antigravity browser sessions (so lazy MCP schema files cannot be read from disk).
pub const AGY_BROWSER_PREAMBLE: &str = "ANTIGRAVITY SESSION RULES (READ FIRST):
- Your only tools are the Playwright MCP browser tools of the MCP server named `playwright`. Call them with `call_mcp_tool`, ServerName `playwright` and ToolName set to the Playwright tool.
- Where the instructions below say `mcp__playwright__<name>` or just `<name>`, they mean that Playwright tool through `call_mcp_tool`.
- Exact `Arguments` schemas (do NOT try `read_file` to inspect MCP schemas — it is denied):
  - `browser_navigate`: `{\"url\": \"https://...\"}`
  - `browser_snapshot`: `{}`
  - `browser_click`: `{\"element\": \"short label\", \"ref\": \"e12\"}`
  - `browser_type`: `{\"element\": \"short label\", \"ref\": \"e12\", \"text\": \"...\", \"submit\": false}`
  - `browser_fill_form`: `{\"fields\": [{\"name\": \"label\", \"type\": \"textbox|checkbox|radio|combobox|slider\", \"ref\": \"e12\", \"value\": \"...\"}]}`
  - `browser_select_option`: `{\"element\": \"short label\", \"ref\": \"e12\", \"values\": [\"option\"]}`
  - `browser_file_upload`: `{\"paths\": [\"/abs/path/to/file.pdf\"]}`
  - `browser_take_screenshot`: `{\"filename\": \"/abs/path/to/name.png\"}`
  - `browser_wait_for`: `{\"time\": 3}` or `{\"text\": \"...\"}`
  - `browser_tabs`: `{\"action\": \"list|new|close|select\", \"index\": 0}`
  - `browser_press_key`: `{\"key\": \"Enter\"}`
  - `browser_hover`: `{\"element\": \"short label\", \"ref\": \"e12\"}`
  - `browser_evaluate`: `{\"function\": \"() => { ... }\"}`
  - `browser_mouse_click_xy`: `{\"element\": \"short label\", \"x\": 100, \"y\": 200}`
- Antigravity's own browser_* tools, the terminal, file reading and writing, web search and URL reading, subagents and every other MCP server are switched off for this session. Do not try them: they are denied.
- If a `browser_snapshot` result is too large and saved to a file, do NOT try `read_file` (it is denied). Immediately call a compact read-only `browser_evaluate` DOM query (e.g. listing visible buttons, links, form fields, or job cards) or `browser_take_screenshot` instead.

";

/// How agy starts the guard hook: this binary with `agy-guard <mode>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardCommand {
    pub program: PathBuf,
    /// Arguments before the mode (normally just `agy-guard`).
    pub args: Vec<String>,
}

impl GuardCommand {
    /// The running binary with `agy-guard`. The `giga` CLI and the desktop app both answer `agy-guard`
    /// before anything else.
    ///
    /// Inside an AppImage the running binary sits in the AppImage's temporary mount and needs the
    /// environment `AppRun` sets up (its library path), which the cleaned child environment does not
    /// pass on: started directly by agy it might not even load, and the hook would be gone. So when
    /// this process really runs from an AppImage ([`appimage_of`]), the hook is the AppImage file
    /// itself: `"$APPIMAGE" agy-guard <mode>`.
    pub fn current_exe() -> std::io::Result<Self> {
        let exe = std::env::current_exe()?;
        let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
        let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
        let program = appimage_of(&exe, appimage.as_deref(), appdir.as_deref()).unwrap_or(exe);
        Ok(Self { program, args: vec![crate::guard::SUBCOMMAND.to_string()] })
    }

    /// The shell command line for hooks.json: each part quoted like Python's `shlex.quote`.
    pub fn command_line(&self, browser: bool) -> String {
        self.command_line_for(if browser { "browser" } else { "none" })
    }

    /// The shell command line for the hook in `mode` ("browser", "none" or "claude").
    pub fn command_line_for(&self, mode: &str) -> String {
        let program = self.program.to_string_lossy();
        std::iter::once(program.as_ref())
            .chain(self.args.iter().map(String::as_str))
            .chain(std::iter::once(mode))
            .map(shlex_quote)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The AppImage file this process runs from, if it really does: `$APPIMAGE` is set, `$APPDIR` is set
/// and contains the running binary `exe` (so the variables were not just inherited from an
/// AppImage that started us), and `$APPIMAGE` is an absolute path to a regular file that belongs to
/// this process's user (or root) and that no other account can write to (it becomes the hook that
/// guards every tool call).
pub fn appimage_of(exe: &Path, appimage: Option<&Path>, appdir: Option<&Path>) -> Option<PathBuf> {
    let (appimage, appdir) = (appimage?, appdir?);
    if !appimage.is_absolute() || appdir.as_os_str().is_empty() || !exe.starts_with(appdir) {
        return None;
    }
    let meta = std::fs::metadata(appimage).ok()?;
    if !meta.is_file() || !trusted_owner(&meta) {
        return None;
    }
    Some(appimage.to_path_buf())
}

/// Owned by this process's user (the owner of `/proc/self`) or root, and not writable by others.
#[cfg(unix)]
fn trusted_owner(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Ok(me) = std::fs::metadata("/proc/self").map(|m| m.uid()) else {
        return false;
    };
    (meta.uid() == me || meta.uid() == 0) && meta.permissions().mode() & 0o022 == 0
}

#[cfg(not(unix))]
fn trusted_owner(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Python's `shlex.quote`: as it is when only `[A-Za-z0-9_@%+=:,./-]` (ASCII), else in single
/// quotes with each `'` written as `'"'"'`; `''` for the empty string.
pub fn shlex_quote(part: &str) -> String {
    if part.is_empty() {
        return "''".to_string();
    }
    let safe = part.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if safe { part.to_string() } else { format!("'{}'", part.replace('\'', "'\"'\"'")) }
}

/// `[\w.-]+` as a whole string (Python's `re.fullmatch`, Unicode `\w`).
fn is_server_name(name: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\w.-]+$").unwrap_or_else(|_| unreachable!("a valid pattern"))).is_match(name)
}

/// Names of the user's global Antigravity MCP servers (`~/.gemini/config/mcp_config.json`; only the
/// names are read), sorted, without `playwright` and without names outside `[\w.-]+`.
pub fn global_mcp_servers(home: &Path) -> Vec<String> {
    let path = home.join(".gemini").join("config").join("mcp_config.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(Value::Object(top)) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let Some(Value::Object(servers)) = top.get("mcpServers") else {
        return Vec::new();
    };
    let mut names: Vec<String> =
        servers.keys().filter(|n| is_server_name(n) && n.as_str() != PLAYWRIGHT_SERVER).cloned().collect();
    names.sort();
    names
}

/// `agy_settings(browser)`: session-only settings (`--settings`); deny rules win over every allow rule.
pub fn agy_settings(home: &Path, browser: bool) -> Value {
    let mut deny: Vec<String> =
        ["command(*)", "read_file(*)", "write_file(*)", "read_url(*)"].iter().map(|s| s.to_string()).collect();
    let allow: Vec<String> = if browser {
        // Playwright's browser_navigate is checked against execute_url, so pages may be opened.
        // Antigravity's own browser tools would pass that rule too; the guard hook blocks them.
        deny.extend(BLOCKED_PLAYWRIGHT_TOOLS.iter().map(|tool| format!("mcp({PLAYWRIGHT_SERVER}/{tool})")));
        deny.extend(global_mcp_servers(home).iter().map(|name| format!("mcp({name}/*)")));
        vec![format!("mcp({PLAYWRIGHT_SERVER}/*)"), "execute_url(*)".to_string()]
    } else {
        deny.extend(["execute_url(*)".to_string(), "mcp(*)".to_string()]);
        Vec::new()
    };
    json!({
        // Default mode: nothing is approved without a rule, and headless runs deny the rest.
        "agentMode": "",
        "toolPermission": "request-review",
        "enableTerminalSandbox": true,
        "allowNonWorkspaceAccess": false,
        "permissions": {"allow": allow, "ask": [], "deny": deny},
    })
}

/// `guard_hooks(browser)`: the `.agents/hooks.json` content that runs the guard before every tool call.
pub fn guard_hooks(guard: &GuardCommand, browser: bool) -> Value {
    json!({
        HOOK_NAME: {
            "PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": guard.command_line(browser), "timeout": 15}]}]
        }
    })
}

/// `write_agy_workspace(workspace, browser_mcp)`: write `.agents/` (hooks.json, mcp_config.json when
/// `browser_mcp` is given, else remove it, agy_settings.json). Returns the settings path.
pub fn write_agy_workspace(
    workspace: &Path,
    browser_mcp: Option<&Value>,
    guard: &GuardCommand,
    home: &Path,
) -> Result<PathBuf> {
    let agents = workspace.join(AGENTS_DIR);
    std::fs::create_dir_all(&agents)?;
    let browser = browser_mcp.is_some();
    atomic_write_json(&agents.join("hooks.json"), &guard_hooks(guard, browser))?;
    let mcp_path = agents.join("mcp_config.json");
    match browser_mcp {
        Some(server) => atomic_write_json(&mcp_path, &json!({"mcpServers": {PLAYWRIGHT_SERVER: server}}))?,
        None => {
            if mcp_path.exists() {
                std::fs::remove_file(&mcp_path)?;
            }
        }
    }
    let settings_path = agents.join("agy_settings.json");
    atomic_write_json(&settings_path, &agy_settings(home, browser))?;
    Ok(settings_path)
}

/// `remove_agy_workspace(workspace)`: delete `.agents/` (errors ignored).
pub fn remove_agy_workspace(workspace: &Path) {
    let _ = std::fs::remove_dir_all(workspace.join(AGENTS_DIR));
}

/// `agy_command(agy_bin, model, settings_path, timeout)`: headless agy reading one stream-json prompt
/// from stdin: `--input-format stream-json --output-format stream-json --model M --sandbox
/// --disable-slash-commands --settings S --print-timeout <max(1, timeout)>s`.
pub fn agy_command(agy_bin: &Path, model: &str, settings_path: &Path, timeout_secs: i64) -> Vec<OsString> {
    let mut cmd: Vec<OsString> = vec![agy_bin.into()];
    for arg in ["--input-format", "stream-json", "--output-format", "stream-json", "--model", model, "--sandbox"] {
        cmd.push(arg.into());
    }
    cmd.push("--disable-slash-commands".into());
    cmd.push("--settings".into());
    cmd.push(settings_path.into());
    cmd.push("--print-timeout".into());
    cmd.push(format!("{}s", timeout_secs.max(1)).into());
    cmd
}

/// `agy_stdin(prompt)`: `{"event": "user", "message": {"content": prompt}}` + newline (Python JSON).
pub fn agy_stdin(prompt: &str) -> String {
    let event = json!({"event": "user", "message": {"content": prompt}});
    // Serialising a tree of strings cannot fail.
    giga_core::pyjson::to_string(&event).unwrap_or_default() + "\n"
}

/// What one agy run reported (`AgyResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgyResult {
    pub text: String,
    pub status: String,
    pub error: String,
    pub conversation_id: String,
    /// Forbidden tools that completed.
    pub violations: Vec<String>,
}

impl AgyResult {
    pub fn ok(&self) -> bool {
        self.status == "SUCCESS"
    }
}

/// `tool_allowed(name, params, browser)`: only `call_mcp_tool` on the playwright server, not a blocked
/// tool, and only in a browser session.
pub fn tool_allowed(name: &str, params: Option<&Value>, browser: bool) -> bool {
    let Some(Value::Object(params)) = params else {
        return false;
    };
    if !browser || name != "call_mcp_tool" {
        return false;
    }
    let tool = str_or_empty(params.get("ToolName"));
    params.get("ServerName") == Some(&json!(PLAYWRIGHT_SERVER))
        && !tool.is_empty()
        && !BLOCKED_PLAYWRIGHT_TOOLS.contains(&tool.as_str())
}

/// `tool_violation(event, browser)`: a tool step that finished although it is not allowed, as a short
/// description (`"run_command"`, `"call_mcp_tool planning/get_today"`), else "". Steps with an
/// `error` in their tool info were denied, so they are not violations.
pub fn tool_violation(event: &Value, browser: bool) -> String {
    let step = if event.get("event") == Some(&json!("step_update")) { event.get("step_update") } else { None };
    let Some(Value::Object(step)) = step else {
        return String::new();
    };
    if step.get("step_type") != Some(&json!("tool")) || step.get("state") != Some(&json!("DONE")) {
        return String::new();
    }
    let empty = Map::new();
    let info = match step.get("tool_info") {
        Some(Value::Object(info)) => info,
        _ => &empty,
    };
    let name = match step.get("tool_name") {
        Some(v) if truthy(v) => py_str(v),
        _ => str_or_empty(info.get("name")),
    };
    let params = info.get("parameters");
    if tool_allowed(&name, params, browser) || info.get("error").is_some_and(truthy) {
        return String::new();
    }
    let mut target = String::new();
    if let Some(Value::Object(p)) = params
        && name == "call_mcp_tool"
    {
        let part = |key: &str| p.get(key).map(py_str).unwrap_or_else(|| "None".to_string());
        target = format!(" {}/{}", part("ServerName"), part("ToolName"));
    }
    format!("{name}{target}")
}

/// Python's `str.splitlines()` (every line boundary Python knows, `\r\n` as one).
pub(crate) fn py_splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let boundary =
            matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}');
        if boundary {
            lines.push(&text[start..i]);
            let mut next = i + c.len_utf8();
            if c == '\r'
                && let Some(&(j, '\n')) = chars.peek()
            {
                chars.next();
                next = j + 1;
            }
            start = next;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// `parse_agy_output(stdout, browser)`: the final response (or the joined text deltas), status, error,
/// conversation id and violations. Accepts `--output-format json` too.
pub fn parse_agy_output(stdout: &str, browser: bool) -> AgyResult {
    let mut res = AgyResult::default();
    let mut deltas: Vec<String> = Vec::new();
    for line in py_splitlines(stdout) {
        let line = giga_core::text::py_strip(line);
        if !line.starts_with('{') {
            continue;
        }
        let Some(Value::Object(mut event)) = py_json_loads(line) else {
            continue;
        };
        if !event.contains_key("event") && event.contains_key("status") {
            // --output-format json
            let mut wrapped = Map::new();
            wrapped.insert("event".into(), json!("result"));
            wrapped.insert("result".into(), Value::Object(event));
            event = wrapped;
        }
        let kind = event.get("event").and_then(Value::as_str).unwrap_or_default().to_string();
        if event.get("event").is_some_and(|v| !v.is_string()) {
            continue;
        }
        match kind.as_str() {
            "init" => {
                if let Some(id) = event.get("conversation_id").filter(|v| truthy(v)) {
                    res.conversation_id = py_str(id);
                }
            }
            "step_update" => {
                let Some(Value::Object(step)) = event.get("step_update") else {
                    continue;
                };
                if step.get("step_type") == Some(&json!("agent_response"))
                    && let Some(Value::String(delta)) = step.get("text_delta")
                {
                    deltas.push(delta.clone());
                }
                let bad = tool_violation(&Value::Object(event.clone()), browser);
                if !bad.is_empty() {
                    res.violations.push(bad);
                }
            }
            "result" => {
                let Some(Value::Object(result)) = event.get("result") else {
                    continue;
                };
                res.status = str_or_empty(result.get("status"));
                res.error = str_or_empty(result.get("error"));
                if let Some(id) = result.get("conversation_id").filter(|v| truthy(v)) {
                    res.conversation_id = py_str(id);
                }
                res.text = str_or_empty(result.get("response"));
            }
            _ => {}
        }
    }
    if res.text.is_empty() && !deltas.is_empty() {
        res.text = deltas.concat();
    }
    res
}

/// Python's `json.loads(line)`: like serde_json, but also accepts what Python's reader accepts and
/// serde_json does not: the bare `NaN`, `Infinity` and `-Infinity`, numbers too large for a float
/// (Python reads them as infinity), both read as `null` here, which no check looks at; and lone UTF-16
/// surrogates in strings (`"\ud800"`), read as U+FFFD. Without this an event carrying such a value
/// would be skipped by the tripwire, while the Python app would read it.
pub(crate) fn py_json_loads(line: &str) -> Option<Value> {
    if let Ok(value) = serde_json::from_str::<Value>(line) {
        return Some(value);
    }
    serde_json::from_str::<Value>(&python_json_to_strict(line)?).ok()
}

/// The 4 hex digits after `\u` at the start of `s`, as a number.
fn hex4(s: &str) -> Option<u32> {
    let digits = s.get(..4)?;
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// Rewrites what only Python's JSON reader accepts (see [`py_json_loads`]) into strict JSON; `None`
/// when there is nothing to rewrite.
fn python_json_to_strict(line: &str) -> Option<String> {
    let mut out = String::with_capacity(line.len());
    let mut changed = false;
    let mut rest = line;
    let mut in_string = false;
    while let Some(c) = rest.chars().next() {
        if in_string {
            if c == '"' {
                in_string = false;
            } else if c == '\\' {
                let after = &rest[1..];
                if let Some(unit) = after.strip_prefix('u').and_then(hex4) {
                    let len = 6;
                    let is_high = (0xD800..0xDC00).contains(&unit);
                    let is_low = (0xDC00..0xE000).contains(&unit);
                    let pair_low =
                        rest[len..].strip_prefix("\\u").and_then(hex4).filter(|u| (0xDC00..0xE000).contains(u));
                    if is_high && pair_low.is_some() {
                        out.push_str(&rest[..2 * len]);
                        rest = &rest[2 * len..];
                    } else if is_high || is_low {
                        out.push_str("\\ufffd");
                        changed = true;
                        rest = &rest[len..];
                    } else {
                        out.push_str(&rest[..len]);
                        rest = &rest[len..];
                    }
                    continue;
                }
                // Any other escape: copy the backslash and the character after it.
                let next = after.chars().next().map_or(0, char::len_utf8);
                out.push_str(&rest[..1 + next]);
                rest = &rest[1 + next..];
                continue;
            }
            out.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            rest = &rest[1..];
            continue;
        }
        if let Some(t) = ["-Infinity", "Infinity", "NaN"].into_iter().find(|t| rest.starts_with(t)) {
            out.push_str("null");
            changed = true;
            rest = &rest[t.len()..];
            continue;
        }
        if c == '-' || c.is_ascii_digit() {
            let len = rest.find(|ch: char| !(ch.is_ascii_digit() || "+-.eE".contains(ch))).unwrap_or(rest.len());
            let number = &rest[..len];
            if number.parse::<f64>().is_ok_and(|n| n.is_infinite()) {
                out.push_str("null");
                changed = true;
            } else {
                out.push_str(number);
            }
            rest = &rest[len..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    changed.then_some(out)
}

/// A line that could not be read but carries a step of the event stream: it may be a forbidden tool
/// that completed (nested deeper than the reader allows, say), so the tripwire stops the run.
fn unreadable_step(line: &str) -> bool {
    line.contains("\"step_update\"")
}

/// What the tripwire records for such a line.
pub const UNREADABLE_EVENT: &str = "an event the app could not read";

/// `tripwire(violations, browser)`: the third layer. Fed every stdout line; returns true (stop now)
/// when a forbidden tool completed, and records it.
#[derive(Debug, Default)]
pub struct Tripwire {
    pub browser: bool,
    pub violations: Vec<String>,
}

impl Tripwire {
    pub fn new(browser: bool) -> Self {
        Self { browser, violations: Vec::new() }
    }

    /// One stdout line. True: kill the process group now.
    pub fn watch(&mut self, line: &str) -> bool {
        let Some(event) = py_json_loads(line) else {
            // Fail closed: Python reads some events serde_json cannot (nesting deeper than 128).
            if unreadable_step(line) {
                self.violations.push(UNREADABLE_EVENT.to_string());
                return true;
            }
            return false;
        };
        if !event.is_object() {
            return false;
        }
        let bad = tool_violation(&event, self.browser);
        if bad.is_empty() {
            return false;
        }
        self.violations.push(bad);
        true
    }
}

/// `[0-9a-fA-F-]{8,64}` as a whole string.
fn is_conversation_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// `forget_conversation(agy_bin, conversation_id, cfg)`: `agy conversations clean --yes <id>` (60 s,
/// stdin/out/err null) unless `agy_keep_conversations` is set or the id is not `[0-9a-fA-F-]{8,64}`.
pub fn forget_conversation(tools: &Toolbox, agy_bin: &Path, conversation_id: &str, keep: bool) {
    if conversation_id.is_empty() || keep || !is_conversation_id(conversation_id) {
        return;
    }
    let spec = CommandSpec::from_argv(
        vec![agy_bin.into(), "conversations".into(), "clean".into(), "--yes".into(), conversation_id.into()],
        tools.env.clone(),
    );
    let _ = run_capture(&spec, Duration::from_secs(60));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inside an AppImage the hook is `"$APPIMAGE" agy-guard <mode>`, only if this process really runs
    /// from it and the file is ours; otherwise the running binary.
    #[cfg(unix)]
    #[test]
    fn the_hook_is_the_appimage_file_when_running_from_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("Unemployment-Solver-Giga-0.1.2-x86_64.AppImage");
        std::fs::write(&image, b"").unwrap();
        std::fs::set_permissions(&image, std::fs::Permissions::from_mode(0o755)).unwrap();
        let appdir = Path::new("/tmp/.mount_UnempAbc123");
        let exe = appdir.join("usr/bin/unemployment-solver-giga");

        assert_eq!(appimage_of(&exe, Some(&image), Some(appdir)), Some(image.clone()));
        let guard = GuardCommand { program: image.clone(), args: vec!["agy-guard".into()] };
        assert_eq!(guard.command_line(true), format!("{} agy-guard browser", image.display()));

        // Variables inherited from an AppImage that started this program: the binary is elsewhere.
        assert_eq!(appimage_of(Path::new("/usr/bin/giga"), Some(&image), Some(appdir)), None);
        // Only one of the two set, a relative path, a missing file, a folder.
        assert_eq!(appimage_of(&exe, Some(&image), None), None);
        assert_eq!(appimage_of(&exe, None, Some(appdir)), None);
        assert_eq!(appimage_of(&exe, Some(Path::new("x.AppImage")), Some(appdir)), None);
        assert_eq!(appimage_of(&exe, Some(&dir.path().join("gone")), Some(appdir)), None);
        assert_eq!(appimage_of(&exe, Some(dir.path()), Some(appdir)), None);
        // A file others may write to would let them replace the hook.
        for mode in [0o777, 0o775, 0o757] {
            std::fs::set_permissions(&image, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(appimage_of(&exe, Some(&image), Some(appdir)), None, "{mode:o}");
        }
    }

    /// A forbidden tool in an event that only Python's JSON reader accepts still trips the wire.
    #[test]
    fn python_json_numbers_do_not_hide_a_tool() {
        let line = r#"{"event": "step_update", "step_update": {"step_type": "tool", "state": "DONE", "tool_name": "run_command", "tool_info": {"parameters": {"x": NaN, "y": -Infinity, "s": "NaN \" Infinity"}}}}"#;
        let mut wire = Tripwire::new(true);
        assert!(wire.watch(line));
        assert_eq!(wire.violations, ["run_command"]);
        assert_eq!(parse_agy_output(line, true).violations, ["run_command"]);
        assert_eq!(py_json_loads(r#"{"s": "NaN"}"#), Some(json!({"s": "NaN"})));
        assert_eq!(py_json_loads("NaNx"), None);
    }

    fn done_tool(params: &str) -> String {
        format!(
            r#"{{"event": "step_update", "step_update": {{"step_type": "tool", "state": "DONE", "tool_name": "run_command", "tool_info": {{"parameters": {params}}}}}}}"#
        )
    }

    /// Values Python's JSON reader takes and serde_json does not (a lone surrogate, a number too
    /// large for a float) cannot hide a forbidden tool from the tripwire.
    #[test]
    fn python_only_json_values_do_not_hide_a_tool() {
        for params in [r#"{"x": "\ud800"}"#, r#"{"x": "a\udc00b"}"#, r#"{"x": 1e400}"#, r#"{"x": -1E+999}"#] {
            let line = done_tool(params);
            let mut wire = Tripwire::new(true);
            assert!(wire.watch(&line), "{line}");
            assert_eq!(wire.violations, ["run_command"], "{line}");
        }
        // Valid pairs, escaped backslashes and ordinary numbers are left alone.
        assert_eq!(py_json_loads(r#"{"s": "\ud83d\ude00", "n": 1.5e3}"#), Some(json!({"s": "😀", "n": 1500.0})));
        assert_eq!(py_json_loads(r#"{"s": "\\ud800", "x": NaN}"#), Some(json!({"s": "\\ud800", "x": null})));
        assert_eq!(py_json_loads(r#"{"s": "\ud800"}"#), Some(json!({"s": "\u{fffd}"})));
    }

    /// An event that cannot be read at all (deeper than serde_json's 128 levels, which Python reads)
    /// stops the run instead of passing unseen; other unreadable lines do not.
    #[test]
    fn an_unreadable_step_stops_the_run() {
        let deep = format!("{}1{}", "[".repeat(200), "]".repeat(200));
        let mut wire = Tripwire::new(true);
        assert!(wire.watch(&done_tool(&format!(r#"{{"x": {deep}}}"#))));
        assert_eq!(wire.violations, [UNREADABLE_EVENT]);
        let mut wire = Tripwire::new(true);
        assert!(!wire.watch("not json"));
        assert!(!wire.watch(r#"{"event": "init", "x": [}"#));
        assert!(wire.violations.is_empty());
    }

    /// Antigravity browser preamble stays locked down and documents exact Playwright MCP arguments
    /// inline so the worker never wastes turns trying denied `read_file` on MCP schema files.
    #[test]
    fn preamble_documents_playwright_schemas_and_lockdown() {
        for needle in [
            "ServerName `playwright`",
            "`browser_navigate`: `{\"url\":",
            "`browser_click`: `{\"element\":",
            "`browser_file_upload`: `{\"paths\":",
            "`browser_take_screenshot`: `{\"filename\":",
            "`browser_evaluate`: `{\"function\":",
            "do NOT try `read_file`",
        ] {
            assert!(AGY_BROWSER_PREAMBLE.contains(needle), "missing {needle:?} in AGY_BROWSER_PREAMBLE");
        }
    }
}
