//! Fake `claude`, `agy`, `notify-send` and browser programs for this crate's tests.
//!
//! Each test gets a temporary folder whose `bin/` is the whole `PATH` of the child environment (the
//! scripts set their own `PATH=/usr/bin:/bin` for `cat` and `sleep`), `HOME` inside it, and no
//! fallback locations, so a real `claude`, `agy` or `npx` can never be found; the process module
//! also refuses to start any program outside the temporary folder in test builds.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use giga_core::childenv::ChildEnv;

use crate::agy::GuardCommand;
use crate::toolbox::Toolbox;

/// Records each call in `$FAKE_LOG/<n>/` (argv one per line, cwd, stdin, a copy of the `.agents`
/// session files), then prints `$FAKE_OUT`, optionally starts a grandchild `sleep` (pid in
/// `$FAKE_CHILD_PID`), sleeps `$FAKE_SLEEP` and exits with `$FAKE_RC`. `agy usage` prints
/// `$FAKE_USAGE` or, when it is unset, the signed-out message.
const FAKE_AGY: &str = r#"#!/bin/sh
PATH=/usr/bin:/bin; export PATH
if [ "$1" = "usage" ]; then
  if [ -z "${FAKE_USAGE+x}" ]; then
    echo "Error: Please sign in to view account usage. Launch the CLI without arguments to sign in." >&2
    exit 1
  fi
  printf '%s' "$FAKE_USAGE"
  exit 0
fi
n=$(ls "$FAKE_LOG" | wc -l); d="$FAKE_LOG/$n"; mkdir -p "$d"
if [ "$1" = "conversations" ]; then printf '%s\n' "$@" > "$d/clean"; exit 0; fi
printf '%s\n' "$@" > "$d/argv"
pwd -P > "$d/cwd"
cat > "$d/stdin"
settings=""; prev=""
for a in "$@"; do [ "$prev" = "--settings" ] && settings="$a"; prev="$a"; done
if [ -n "$settings" ]; then mkdir -p "$d/files"; cp "$(dirname "$settings")"/* "$d/files/"; fi
if [ -n "$FAKE_CHILD_PID" ]; then sleep 60 & echo $! > "$FAKE_CHILD_PID"; fi
cat "$FAKE_OUT"
sleep "${FAKE_SLEEP:-0}"
exit "${FAKE_RC:-0}"
"#;

/// Like [`FAKE_AGY`] for `claude`: prints `$FAKE_CLAUDE_OUT` or "claude says hi".
const FAKE_CLAUDE: &str = r#"#!/bin/sh
PATH=/usr/bin:/bin; export PATH
n=$(ls "$FAKE_LOG" | wc -l); d="$FAKE_LOG/$n"; mkdir -p "$d"
printf '%s\n' "$@" > "$d/argv"
pwd -P > "$d/cwd"
cat > "$d/stdin"
if [ -n "$FAKE_CHILD_PID" ]; then sleep 60 & echo $! > "$FAKE_CHILD_PID"; fi
if [ -n "$FAKE_CLAUDE_OUT" ]; then printf '%s' "$FAKE_CLAUDE_OUT"; else echo "claude says hi"; fi
if [ -n "$FAKE_CLAUDE_ERR" ]; then printf '%s' "$FAKE_CLAUDE_ERR" >&2; fi
sleep "${FAKE_SLEEP:-0}"
exit "${FAKE_RC:-0}"
"#;

/// Records its argv (notify-send, the login browser) and exits.
const FAKE_RECORDER: &str = r#"#!/bin/sh
PATH=/usr/bin:/bin; export PATH
n=$(ls "$FAKE_LOG" | wc -l); d="$FAKE_LOG/$n"; mkdir -p "$d"
printf '%s\n' "$@" > "$d/argv.tmp"; mv "$d/argv.tmp" "$d/argv"
"#;

pub const USAGE: &str = "Gemini Models\tWeekly Limit Remaining\t97%\t2027-01-02T11:30:40Z\n\
                         Gemini Models\tFive Hour Limit Remaining\t0%\t2026-12-28T00:26:11Z\n\
                         Claude and GPT models\tWeekly Limit Remaining\t100%\t\n";
pub const CONV: &str = "055a398f-db14-4c5f-abbb-1bf03f8120a7";

/// The events as agy prints them: one JSON object per line.
pub fn stream(events: &[Value]) -> String {
    events.iter().map(|e| format!("{e}\n")).collect()
}

pub fn init() -> Value {
    json!({"event": "init", "conversation_id": CONV, "init": {"cwd": "/x", "tools": ["run_command"], "permission_mode": "request-review"}})
}

pub fn success(text: &str) -> Value {
    json!({"event": "result", "result": {"conversation_id": CONV, "status": "SUCCESS", "response": text, "num_turns": 1}})
}

pub fn tool_step(name: &str, state: &str, params: Value) -> Value {
    json!({"event": "step_update", "step_update": {"conversation_id": CONV, "step_index": 3, "state": state, "step_type": "tool",
           "tool_name": name, "tool_info": {"name": name, "parameters": params}}})
}

/// A guard command that is only written into hooks.json, never run by the fake agy.
pub fn guard() -> GuardCommand {
    GuardCommand { program: "/opt/giga/giga".into(), args: vec!["agy-guard".into()] }
}

/// One recorded call of a fake program.
#[derive(Debug, Default)]
pub struct Call {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub stdin: String,
    /// The `.agents` files the run was pointed at, parsed.
    pub files: Map<String, Value>,
    /// `agy conversations clean ...`: its arguments.
    pub clean: Option<Vec<String>>,
}

fn lines(text: &str) -> Vec<String> {
    let mut parts: Vec<String> = text.split('\n').map(str::to_string).collect();
    if parts.last().is_some_and(String::is_empty) {
        parts.pop();
    }
    parts
}

/// The temporary folder of one test.
pub struct Kit {
    pub tmp: tempfile::TempDir,
    pub bin: PathBuf,
    pub log: PathBuf,
    pub out: PathBuf,
    pub home: PathBuf,
}

impl Kit {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().expect("temp dir");
        let base = tmp.path().to_path_buf();
        let (bin, log, home) = (base.join("bin"), base.join("calls"), base.join("home"));
        for dir in [&bin, &log, &home] {
            std::fs::create_dir_all(dir).expect("folder");
        }
        let out = base.join("out.jsonl");
        std::fs::write(&out, stream(&[init(), success("ok")])).expect("out");
        Self { tmp, bin, log, out, home }
    }

    pub fn root(&self) -> &Path {
        self.tmp.path()
    }

    /// Puts a fake program into `bin/`: "agy", "claude", or a recorder under any other name.
    pub fn install(&self, name: &str) -> PathBuf {
        let script = match name {
            "agy" => FAKE_AGY,
            "claude" => FAKE_CLAUDE,
            _ => FAKE_RECORDER,
        };
        self.install_at(&self.bin.join(name), script)
    }

    pub fn install_at(&self, path: &Path, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).expect("folder");
        }
        // No fork while the file is open for writing (see process::SPAWN_LOCK).
        let _guard = giga_core::sync::lock_or_recover_write(&crate::process::SPAWN_LOCK);
        std::fs::write(path, script).expect("script");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path.to_path_buf()
    }

    pub fn write_out(&self, events: &[Value]) {
        std::fs::write(&self.out, stream(events)).expect("out");
    }

    /// The toolbox of the fakes, with extra variables; `drop` removes default ones (`FAKE_USAGE`).
    pub fn tools_with(&self, extra: &[(&str, &str)], drop: &[&str]) -> Toolbox {
        let mut vars: Vec<(OsString, OsString)> = vec![
            ("PATH".into(), self.bin.clone().into()),
            ("HOME".into(), self.home.clone().into()),
            ("FAKE_LOG".into(), self.log.clone().into()),
            ("FAKE_OUT".into(), self.out.clone().into()),
            ("FAKE_USAGE".into(), USAGE.into()),
        ];
        vars.retain(|(k, _)| !drop.iter().any(|d| k == d));
        vars.extend(extra.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))));
        let mut tools = Toolbox::new(ChildEnv::from_vars(vars));
        tools.claude_fallbacks.clear();
        tools.agy_fallbacks.clear();
        tools
    }

    pub fn tools(&self) -> Toolbox {
        self.tools_with(&[], &[])
    }

    /// Every recorded call, in order.
    pub fn calls(&self) -> Vec<Call> {
        let mut dirs: Vec<(usize, PathBuf)> = std::fs::read_dir(&self.log)
            .map(|it| {
                it.flatten()
                    .filter_map(|e| e.file_name().to_string_lossy().parse::<usize>().ok().map(|n| (n, e.path())))
                    .collect()
            })
            .unwrap_or_default();
        dirs.sort();
        dirs.into_iter()
            .map(|(_, d)| {
                let read = |name: &str| std::fs::read_to_string(d.join(name)).ok();
                let mut files = Map::new();
                if let Ok(entries) = std::fs::read_dir(d.join("files")) {
                    for e in entries.flatten() {
                        let text = std::fs::read_to_string(e.path()).unwrap_or_default();
                        let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
                        files.insert(e.file_name().to_string_lossy().into_owned(), value);
                    }
                }
                Call {
                    argv: read("argv").map(|t| lines(&t)).unwrap_or_default(),
                    cwd: PathBuf::from(read("cwd").unwrap_or_default().trim_end()),
                    stdin: read("stdin").unwrap_or_default(),
                    files,
                    clean: read("clean").map(|t| lines(&t)),
                }
            })
            .collect()
    }

    /// Waits up to 5 s for `n` recorded calls (for programs that are not waited for).
    pub fn wait_for_calls(&self, n: usize) -> Vec<Call> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let calls = self.calls();
            if calls.len() >= n && calls.iter().all(|c| !c.argv.is_empty()) || Instant::now() > deadline {
                return calls;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// `argv[argv.index(flag) + 1]`.
pub fn after<'a>(argv: &'a [String], flag: &str) -> &'a str {
    let i = argv.iter().position(|a| a == flag).unwrap_or_else(|| panic!("{flag} missing in {argv:?}"));
    &argv[i + 1]
}

/// Whether a pid is a live process (a zombie counts as gone).
pub fn alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().next()) != Some("Z"),
        Err(_) => false,
    }
}

/// Waits up to 5 s for a process to be gone.
pub fn gone_within_5s(pid: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && alive(pid) {
        std::thread::sleep(Duration::from_millis(100));
    }
    !alive(pid)
}

/// `Path.resolve()` for comparisons.
pub fn real(p: &Path) -> PathBuf {
    crate::mcp::resolve(p)
}
