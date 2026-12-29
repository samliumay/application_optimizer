"""The AI command line that does the work: Claude Code (`claude`) or Antigravity (`agy`).

Both are run as local subprocesses with the prompt on stdin, never on the command line.

Antigravity has no flag that removes its built-in tools, so its sessions are locked down in three layers:
1. `--settings` (session only, never saved): default execution mode, and deny rules for the terminal, file
   access, web reading and every other MCP server. Only the Playwright MCP tools (and, for the browser
   worker, opening pages, which Playwright navigation is checked against) are allowed.
2. A PreToolUse hook (`core/agy_guard.py`) in the session's own `.agents/hooks.json` that denies every
   tool call except `call_mcp_tool` on the `playwright` server. The text helpers deny everything.
3. The app reads the event stream and kills the process group if a tool other than those ever completes.
Headless mode also soft-denies anything that would need an approval prompt.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timedelta
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from typing import Any, Callable
from zoneinfo import ZoneInfo

from core.jsonfile import atomic_write_json

CLAUDE = "claude"
ANTIGRAVITY = "antigravity"
ENGINES = (CLAUDE, ANTIGRAVITY)
LABELS = {CLAUDE: "Claude Code", ANTIGRAVITY: "Antigravity"}
SHORT_LABELS = {CLAUDE: "Claude", ANTIGRAVITY: "Antigravity"}
_ALIASES = {"agy": ANTIGRAVITY, "gemini": ANTIGRAVITY, "claude-code": CLAUDE, "claude_code": CLAUDE}

# Claude Code's model aliases, and what they mean on Antigravity. `agy_model` in the config wins.
AGY_DEFAULT_MODEL = "gemini-4-neon-medium"
CLAUDE_TO_AGY_MODEL = {
    "sonnet": "gemini-4-neon-medium",
    "opus": "gemini-4-neon-high",
    "haiku": "gemini-helium-medium",
}
AGY_MODEL_RE = re.compile(r"^[a-z0-9][a-z0-9.-]{2,80}$")

PLAYWRIGHT_SERVER = "playwright"
# Runs arbitrary Node.js code inside the MCP server process, so it is shell access in disguise.
BLOCKED_PLAYWRIGHT_TOOLS = ("browser_run_code_unsafe",)
GUARD_SCRIPT = Path(__file__).resolve().with_name("agy_guard.py")
AGENTS_DIR = ".agents"

# Told to the Antigravity browser worker before the shared playbooks, which name Claude Code's tool names.
AGY_BROWSER_PREAMBLE = """ANTIGRAVITY SESSION RULES (READ FIRST):
- Your only tools are the Playwright MCP browser tools of the MCP server named `playwright`. Call them with `call_mcp_tool`, ServerName `playwright` and ToolName set to the Playwright tool, for example `browser_navigate`, `browser_snapshot`, `browser_click`, `browser_type`, `browser_fill_form`, `browser_select_option`, `browser_file_upload`, `browser_take_screenshot`, `browser_wait_for`, `browser_evaluate`.
- Where the instructions below say `mcp__playwright__<name>` or just `<name>`, they mean that Playwright tool through `call_mcp_tool`.
- Antigravity's own browser_* tools, the terminal, file reading and writing, web search and URL reading, subagents and every other MCP server are switched off for this session. Do not try them: they are denied.
- If a `browser_snapshot` result is too large and saved to a file, do NOT try `read_file` (it is denied). Use a compact read-only `browser_evaluate` DOM query or `browser_take_screenshot` instead.

"""

_config_source: Callable[[], dict[str, Any]] | None = None


def set_config_source(source: Callable[[], dict[str, Any]] | None) -> None:
    """Where the text helpers read `ai_engine` and the models from (the app's automation config)."""
    global _config_source
    _config_source = source


def current_config() -> dict[str, Any]:
    """The automation settings from the source set with set_config_source, or {}."""
    if _config_source is None:
        return {}
    try:
        cfg = _config_source()
    except Exception:
        return {}
    return cfg if isinstance(cfg, dict) else {}


# ----------------------------------------------------------------------
# Finding the engine
# ----------------------------------------------------------------------
def normalize(name: Any) -> str:
    """`claude`, `antigravity`, or "" for automatic."""
    value = str(name or "").strip().lower()
    value = _ALIASES.get(value, value)
    return value if value in ENGINES else ""


def _executable(path: str | Path) -> bool:
    p = Path(path).expanduser()
    return p.is_file() and os.access(p, os.X_OK)


# Where the commands live when PATH does not have them (a desktop launcher may start the app with a short PATH).
CLAUDE_FALLBACKS: tuple[str, ...] = ("/usr/bin/claude",)
AGY_FALLBACKS: tuple[str, ...] = (
    "~/.local/bin/agy", "~/.agy/bin/agy", "/usr/local/bin/agy", "/usr/bin/agy", "/opt/homebrew/bin/agy",
)


def find_binary(engine: str) -> str | None:
    """The path of the engine command (claude or agy), also outside PATH, or None."""
    engine = normalize(engine)
    if engine not in ENGINES:
        return None
    found = shutil.which("claude" if engine == CLAUDE else "agy")
    if found:
        return found
    for cand in CLAUDE_FALLBACKS if engine == CLAUDE else AGY_FALLBACKS:
        if _executable(cand):
            return str(Path(cand).expanduser())
    return None


def choose(cfg: dict[str, Any] | None = None) -> str:
    """The engine to use: the one picked in the config if it is installed, otherwise one that is.

    With nothing picked, Claude Code comes first, so existing setups behave as before.
    """
    wanted = normalize((cfg or {}).get("ai_engine"))
    order = [wanted] if wanted else []
    order += [e for e in ENGINES if e != wanted]
    for engine in order:
        if find_binary(engine):
            return engine
    return wanted or CLAUDE


def agy_model(cfg: dict[str, Any] | None, claude_model: str = "sonnet", text: bool = False) -> str:
    """The Antigravity model for a call. Text helpers may use `agy_text_model`; both fall back to `agy_model`."""
    cfg = cfg or {}
    for key in (("agy_text_model", "agy_model") if text else ("agy_model",)):
        value = str(cfg.get(key) or "").strip()
        if value:
            return value
    name = str(claude_model or "").strip().lower()
    if name in CLAUDE_TO_AGY_MODEL:
        return CLAUDE_TO_AGY_MODEL[name]
    return name if name.startswith("gemini-") and AGY_MODEL_RE.match(name) else AGY_DEFAULT_MODEL


# ----------------------------------------------------------------------
# Antigravity session files
# ----------------------------------------------------------------------
def _global_mcp_servers() -> list[str]:
    """Names of the user's global Antigravity MCP servers (only the names are read)."""
    path = Path.home() / ".gemini" / "config" / "mcp_config.json"
    try:
        servers = json.loads(path.read_text(encoding="utf-8")).get("mcpServers") or {}
    except (OSError, ValueError, AttributeError):
        return []
    names = servers.keys() if isinstance(servers, dict) else []
    return sorted(n for n in names if isinstance(n, str) and re.fullmatch(r"[\w.-]+", n) and n != PLAYWRIGHT_SERVER)


def agy_settings(browser: bool) -> dict[str, Any]:
    """Session-only Antigravity settings (`--settings`). Deny rules win over every allow rule."""
    deny = ["command(*)", "read_file(*)", "write_file(*)", "read_url(*)"]
    if browser:
        # Playwright's browser_navigate is checked against execute_url, so pages may be opened.
        # Antigravity's own browser tools would pass that rule too; the guard hook blocks them.
        allow = [f"mcp({PLAYWRIGHT_SERVER}/*)", "execute_url(*)"]
        deny += [f"mcp({PLAYWRIGHT_SERVER}/{tool})" for tool in BLOCKED_PLAYWRIGHT_TOOLS]
        deny += [f"mcp({name}/*)" for name in _global_mcp_servers()]
    else:
        allow = []
        deny += ["execute_url(*)", "mcp(*)"]
    return {
        "agentMode": "",  # default mode: nothing is approved without a rule, and headless runs deny the rest
        "toolPermission": "request-review",
        "enableTerminalSandbox": True,
        "allowNonWorkspaceAccess": False,
        "permissions": {"allow": allow, "ask": [], "deny": deny},
    }


def guard_hooks(browser: bool) -> dict[str, Any]:
    """The .agents/hooks.json content that runs core/agy_guard.py before every tool call."""
    command = " ".join(shlex.quote(part) for part in (sys.executable, "-I", str(GUARD_SCRIPT), "browser" if browser else "none"))
    return {
        "application-optimizer-guard": {
            "PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": command, "timeout": 15}]}]
        }
    }


def write_agy_workspace(workspace: Path, browser_mcp: dict[str, Any] | None = None) -> Path:
    """Write the session's `.agents/` folder (guard hook, Playwright MCP server, settings). Returns the settings path."""
    agents = Path(workspace) / AGENTS_DIR
    agents.mkdir(parents=True, exist_ok=True)
    atomic_write_json(agents / "hooks.json", guard_hooks(browser=browser_mcp is not None))
    mcp_path = agents / "mcp_config.json"
    if browser_mcp is not None:
        atomic_write_json(mcp_path, {"mcpServers": {PLAYWRIGHT_SERVER: browser_mcp}})
    elif mcp_path.exists():
        mcp_path.unlink()
    settings_path = agents / "agy_settings.json"
    atomic_write_json(settings_path, agy_settings(browser=browser_mcp is not None))
    return settings_path


def remove_agy_workspace(workspace: Path) -> None:
    """Delete the session folder .agents/ after a run."""
    shutil.rmtree(Path(workspace) / AGENTS_DIR, ignore_errors=True)


def agy_command(agy_bin: str, model: str, settings_path: Path, timeout: int) -> list[str]:
    """Headless `agy` reading one stream-json prompt from stdin (so the prompt never shows up in `ps`)."""
    return [
        agy_bin,
        "--input-format", "stream-json",
        "--output-format", "stream-json",
        "--model", model,
        "--sandbox",
        "--disable-slash-commands",
        "--settings", str(settings_path),
        "--print-timeout", f"{max(1, int(timeout))}s",
    ]


def agy_stdin(prompt: str) -> str:
    """The prompt as the single stream-json message agy reads from stdin."""
    return json.dumps({"event": "user", "message": {"content": prompt}}, ensure_ascii=False) + "\n"


# ----------------------------------------------------------------------
# Antigravity output
# ----------------------------------------------------------------------
@dataclass
class AgyResult:
    """What one agy run reported: final text, status, error, conversation id and forbidden tools that ran."""
    text: str = ""
    status: str = ""
    error: str = ""
    conversation_id: str = ""
    violations: list[str] = field(default_factory=list)

    @property
    def ok(self) -> bool:
        return self.status == "SUCCESS"


def tool_allowed(name: str, params: Any, browser: bool) -> bool:
    """True only for call_mcp_tool on the playwright server (and not a blocked tool), and only in a browser session."""
    if not browser or name != "call_mcp_tool" or not isinstance(params, dict):
        return False
    tool = str(params.get("ToolName") or "")
    return params.get("ServerName") == PLAYWRIGHT_SERVER and bool(tool) and tool not in BLOCKED_PLAYWRIGHT_TOOLS


def tool_violation(event: dict[str, Any], browser: bool) -> str:
    """A tool step that finished although it is not allowed, as a short description, else ""."""
    step = event.get("step_update") if event.get("event") == "step_update" else None
    if not isinstance(step, dict) or step.get("step_type") != "tool" or step.get("state") != "DONE":
        return ""
    info = step.get("tool_info") if isinstance(step.get("tool_info"), dict) else {}
    name = str(step.get("tool_name") or info.get("name") or "")
    params = info.get("parameters")
    if tool_allowed(name, params, browser) or info.get("error"):
        return ""
    target = ""
    if isinstance(params, dict) and name == "call_mcp_tool":
        target = f" {params.get('ServerName')}/{params.get('ToolName')}"
    return f"{name}{target}"


def tripwire(violations: list[str], browser: bool) -> Callable[[str], bool]:
    """An `on_line` watcher for run_streaming: the third layer of the Antigravity lock-down.

    Each stdout line is one event. A tool step that finished although it is not allowed is added to
    `violations` and stops the process at once (the caller then reports a SECURITY STOP).
    """

    def watch(line: str) -> bool:
        try:
            event = json.loads(line)
        except ValueError:
            return False
        bad = tool_violation(event, browser=browser) if isinstance(event, dict) else ""
        if bad:
            violations.append(bad)
        return bool(bad)

    return watch


def parse_agy_output(stdout: str, browser: bool = False) -> AgyResult:
    """Read `agy`'s stream-json (or json) output: the final response, the status and any error."""
    res = AgyResult()
    deltas: list[str] = []
    for line in (stdout or "").splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if not isinstance(event, dict):
            continue
        if "event" not in event and "status" in event:  # --output-format json
            event = {"event": "result", "result": event}
        kind = event.get("event")
        if kind == "init":
            res.conversation_id = str(event.get("conversation_id") or res.conversation_id)
        elif kind == "step_update":
            step = event.get("step_update")
            if not isinstance(step, dict):
                continue
            if step.get("step_type") == "agent_response" and isinstance(step.get("text_delta"), str):
                deltas.append(step["text_delta"])
            bad = tool_violation(event, browser)
            if bad:
                res.violations.append(bad)
        elif kind == "result":
            result = event.get("result")
            if not isinstance(result, dict):
                continue
            res.status = str(result.get("status") or "")
            res.error = str(result.get("error") or "")
            res.conversation_id = str(result.get("conversation_id") or res.conversation_id)
            res.text = str(result.get("response") or "")
    if not res.text and deltas:
        res.text = "".join(deltas)
    return res


def run_streaming(
    cmd: list[str],
    stdin_text: str,
    cwd: str | Path,
    timeout: float,
    on_line: Callable[[str], bool] | None = None,
    on_start: Callable[[subprocess.Popen], None] | None = None,
) -> tuple[int, str, str, str]:
    """Run a command in its own process group. Returns (code, stdout, stderr, why_stopped).

    `on_line` sees each stdout line and returns True to stop the process at once.
    The whole process group is killed on a timeout or a stop.
    """
    proc = subprocess.Popen(
        cmd,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        cwd=str(cwd),
        start_new_session=True,
    )
    if on_start is not None:
        on_start(proc)
    out: list[str] = []
    err: list[str] = []
    stopped = {"why": ""}

    def read_out() -> None:
        for line in proc.stdout:  # type: ignore[union-attr]
            out.append(line)
            if on_line is not None and not stopped["why"] and on_line(line):
                stopped["why"] = "stopped"
                kill_group(proc)

    def read_err() -> None:
        for line in proc.stderr:  # type: ignore[union-attr]
            err.append(line)

    readers = [threading.Thread(target=read_out, daemon=True), threading.Thread(target=read_err, daemon=True)]
    for t in readers:
        t.start()
    try:
        proc.stdin.write(stdin_text)  # type: ignore[union-attr]
        proc.stdin.close()  # type: ignore[union-attr]
    except (BrokenPipeError, OSError):
        pass
    try:
        proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        stopped["why"] = stopped["why"] or "timeout"
        kill_group(proc)
    for t in readers:
        t.join(timeout=5)
    for pipe in (proc.stdout, proc.stderr):
        try:
            pipe.close()  # type: ignore[union-attr]
        except OSError:
            pass
    return proc.returncode if proc.returncode is not None else -9, "".join(out), "".join(err), stopped["why"]


def kill_group(proc: subprocess.Popen) -> None:
    """SIGTERM the process group, then SIGKILL it if it is still there after 5 seconds."""
    if proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, signal.SIGTERM)
    except (ProcessLookupError, PermissionError):
        return
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass


def forget_conversation(agy_bin: str, conversation_id: str, cfg: dict[str, Any] | None = None) -> None:
    """Delete the saved conversation, which holds the profile and the job (like Claude's --no-session-persistence)."""
    if not conversation_id or (cfg or {}).get("agy_keep_conversations"):
        return
    if not re.fullmatch(r"[0-9a-fA-F-]{8,64}", conversation_id):
        return
    try:
        subprocess.run(
            [agy_bin, "conversations", "clean", "--yes", conversation_id],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            timeout=60, check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        pass


def run_agy_text(prompt: str, model: str, timeout: int, cfg: dict[str, Any] | None = None) -> str:
    """One text-only Antigravity call: no tools at all, in an empty temporary workspace."""
    agy_bin = find_binary(ANTIGRAVITY)
    if not agy_bin:
        raise RuntimeError("`agy` CLI not found in PATH. Install Antigravity or check PATH.")
    workspace = Path(tempfile.mkdtemp(prefix="ao-agy-"))
    try:
        settings_path = write_agy_workspace(workspace, browser_mcp=None)
        cmd = agy_command(agy_bin, model, settings_path, timeout)
        violations: list[str] = []
        rc, stdout, stderr, why = run_streaming(
            cmd, agy_stdin(prompt), workspace, timeout + 30, on_line=tripwire(violations, browser=False)
        )
        res = parse_agy_output(stdout)
        forget_conversation(agy_bin, res.conversation_id, cfg)
    finally:
        shutil.rmtree(workspace, ignore_errors=True)
    if violations:
        raise RuntimeError(f"Antigravity used a tool it is not allowed to use ({', '.join(violations)}); stopped.")
    if why == "timeout":
        raise RuntimeError(f"Antigravity timed out after {timeout}s.")
    if rc != 0 or not res.ok:
        err = (res.error or stderr or res.text or "Unknown agy error").strip()
        raise RuntimeError(f"Antigravity failed (code {rc}, {res.status or 'no result'}): {err[:400]}")
    return res.text.strip()


# ----------------------------------------------------------------------
# Usage limits
# ----------------------------------------------------------------------
LIMIT_RE = re.compile(r"hit your [^\n]{0,30}\blimit|usage limit reached", re.I)
LIMIT_RESET_RE = re.compile(
    r"resets?\s+(?:at\s+)?(?:(?P<month>[A-Z][a-z]{2})[a-z]*\s+(?P<day>\d{1,2}),?\s+(?:at\s+)?)?"
    r"(?P<hour>\d{1,2})(?::(?P<minute>\d{2}))?\s*(?P<half>[ap]m)?(?:\s*\((?P<zone>[\w/+-]+)\))?",
    re.I,
)
LIMIT_JUST_RESET = timedelta(minutes=10)
LIMIT_RETRY_SECONDS = 1800.0  # when the message gives no usable time


def claude_limit_reset(text: str, now: datetime | None = None) -> float | None:
    """When a used-up Claude limit resets, as a timestamp. None if the text is not about a limit."""
    if not LIMIT_RE.search(text):
        return None
    now = now or datetime.now().astimezone()
    fallback = now.timestamp() + LIMIT_RETRY_SECONDS
    match = LIMIT_RESET_RE.search(text)
    if not match:
        return fallback
    return _clock_reset(match, now) or fallback


def _clock_reset(match: re.Match[str], now: datetime) -> float | None:
    try:
        local = now.astimezone(ZoneInfo(match["zone"])) if match["zone"] else now
        hour = int(match["hour"])
        if match["half"]:
            hour = hour % 12 + (12 if match["half"].lower() == "pm" else 0)
        reset = local.replace(hour=hour, minute=int(match["minute"] or 0), second=0, microsecond=0)
        if match["month"]:
            month = datetime.strptime(match["month"].title(), "%b").month
            reset = reset.replace(month=month, day=int(match["day"]))
            if reset < local - timedelta(days=1):
                reset = reset.replace(year=reset.year + 1)
        elif reset <= local:
            if local - reset < LIMIT_JUST_RESET:
                return now.timestamp() + 60  # the worker finished just after the reset
            reset += timedelta(days=1)
    except (ValueError, KeyError, OSError):
        return None
    seconds = (reset - local).total_seconds()
    return reset.timestamp() + 60 if 0 < seconds < 8 * 86400 else None


# Antigravity's own wording (agy 1.6): "You've reached your quota limit. Resets <when>.",
# "You've reached your <model> quota limit.", "5-hour usage limit reached", "Model quota exhausted",
# "You have exhausted your quota on this model.", "model X is out of quota until <when>", RESOURCE_EXHAUSTED.
AGY_LIMIT_RE = re.compile(
    r"reached your [^\n]{0,60}?quota limit|quota limit reached|model quota (?:reached|exhausted)"
    r"|(?:5-hour|five[- ]hour|weekly|daily)(?: third-party)? usage limit reached|usage limit reached"
    r"|exhausted your quota|individual quota reached|third-party quota reached|out of quota until"
    r"|RESOURCE_EXHAUSTED",
    re.I,
)
_ISO = r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2})?(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?"
AGY_RESET_ISO_RE = re.compile(rf"(?:resets?|until|after)\s+(?:at\s+|on\s+)?(?P<iso>{_ISO})", re.I)
AGY_RESET_IN_RE = re.compile(
    r"(?:resets?|try again)\s+in\s+(?=\d)(?:(?P<d>\d+)\s*d(?:ays?)?[\s,]*)?(?:(?P<h>\d+)\s*h(?:ours?|rs?)?[\s,]*)?"
    r"(?:(?P<m>\d+)\s*m(?:in(?:ute)?s?)?)?",
    re.I,
)


def _parse_iso(value: str) -> float | None:
    try:
        stamp = datetime.fromisoformat(value.replace("Z", "+00:00").replace(" ", "T", 1))
    except ValueError:
        return None
    if stamp.tzinfo is None:
        stamp = stamp.astimezone()
    return stamp.timestamp()


def parse_agy_usage(text: str) -> list[dict[str, Any]]:
    """Rows of `agy usage`: group, window, percent remaining, reset time (timestamp or None)."""
    rows: list[dict[str, Any]] = []
    for line in (text or "").splitlines():
        parts = [p.strip() for p in line.split("\t")]
        if len(parts) < 3:
            continue
        pct = re.fullmatch(r"(\d{1,3})%", parts[2])
        if not pct:
            continue
        rows.append({
            "group": parts[0],
            "window": parts[1],
            "remaining": int(pct.group(1)),
            "reset": _parse_iso(parts[3]) if len(parts) > 3 and parts[3] else None,
        })
    return rows


def _usage_group(model: str) -> str:
    return "claude and gpt" if model.startswith(("claude-", "gpt-")) else "gemini"


def agy_limit_reset(
    text: str,
    now: datetime | None = None,
    usage: Callable[[], str] | None = None,
    model: str = "",
) -> float | None:
    """When a used-up Antigravity quota resets, as a timestamp. None if the text is not about a quota.

    The time comes from the message itself, else from `agy usage` (the latest reset among used-up
    windows of the model's quota group), else 30 minutes from now.
    """
    if not AGY_LIMIT_RE.search(text or ""):
        return None
    now = now or datetime.now().astimezone()
    found: float | None = None
    iso = AGY_RESET_ISO_RE.search(text)
    if iso:
        found = _parse_iso(iso["iso"])
    if found is None:
        rel = AGY_RESET_IN_RE.search(text)
        if rel and any(rel.group(k) for k in ("d", "h", "m")):
            found = now.timestamp() + 86400 * int(rel["d"] or 0) + 3600 * int(rel["h"] or 0) + 60 * int(rel["m"] or 0)
    if found is None:
        clock = LIMIT_RESET_RE.search(text)
        if clock:
            at = _clock_reset(clock, now)
            if at is not None:
                return at
    if found is None and usage is not None:
        try:
            rows = parse_agy_usage(usage())
        except Exception:
            rows = []
        group = _usage_group(model) if model else ""
        spent = [r["reset"] for r in rows if r["remaining"] <= 0 and r["reset"] and (not group or group in r["group"].lower())]
        if spent:
            found = max(spent)
    if found is None or not 0 < found - now.timestamp() < 8 * 86400:
        return now.timestamp() + LIMIT_RETRY_SECONDS
    return found + 60


def agy_usage_text(agy_bin: str | None = None, timeout: float = 20) -> str:
    """The output of `agy usage`, or an empty string if it cannot be read."""
    agy_bin = agy_bin or find_binary(ANTIGRAVITY)
    if not agy_bin:
        return ""
    try:
        done = subprocess.run([agy_bin, "usage"], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout, check=False)
    except (OSError, subprocess.TimeoutExpired):
        return ""
    return done.stdout if done.returncode == 0 else ""


def limit_reset(text: str, engine: str, model: str = "", now: datetime | None = None) -> float | None:
    """Either engine's used-up limit in `text`, as the reset timestamp."""
    if normalize(engine) == ANTIGRAVITY:
        reset = agy_limit_reset(text, now, usage=agy_usage_text, model=model)
        if reset is not None:
            return reset
    return claude_limit_reset(text, now)


# ----------------------------------------------------------------------
# Choosing the engine
# ----------------------------------------------------------------------
def save_engine_choice(config_dir: Path, ai_engine: Any, agy_model_name: Any = None) -> dict[str, Any]:
    """Store the engine (and optionally the Antigravity model) in `config/automation.json`.

    `ai_engine` is "claude", "antigravity" or "" (automatic); an empty model goes back to the default.
    Raises ValueError on anything else. Other keys in the file are kept.
    """
    raw = str(ai_engine or "").strip().lower()
    engine = normalize(raw)
    if raw not in ("", "auto") and not engine:
        raise ValueError("ai_engine must be claude, antigravity or empty.")
    path = Path(config_dir) / "automation.json"
    try:
        current = json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {}
    except (OSError, ValueError):
        raise ValueError(f"{path.name} is not valid JSON; fix or remove it first.") from None
    if not isinstance(current, dict):
        raise ValueError(f"{path.name} must hold a JSON object.")
    current["ai_engine"] = engine
    if agy_model_name is not None:
        model = str(agy_model_name).strip()
        if model and not AGY_MODEL_RE.match(model):
            raise ValueError("The Antigravity model must be a model name from `agy models`, such as gemini-4-neon-medium.")
        if model:
            current["agy_model"] = model
        else:
            current.pop("agy_model", None)
    atomic_write_json(path, current)
    return current


# ----------------------------------------------------------------------
# Readiness
# ----------------------------------------------------------------------
_login_cache: dict[str, tuple[float, bool | None, str, list[dict[str, Any]]]] = {}
_login_lock = threading.Lock()
LOGIN_OK_TTL = 300.0
LOGIN_BAD_TTL = 30.0


def agy_signed_in(agy_bin: str, refresh: bool = False) -> tuple[bool | None, str, list[dict[str, Any]]]:
    """Whether `agy` is signed in, checked with `agy usage` (cached). None when it cannot tell."""
    with _login_lock:
        cached = _login_cache.get(agy_bin)
        if cached and not refresh:
            at, ok, detail, rows = cached
            if time.time() - at < (LOGIN_OK_TTL if ok else LOGIN_BAD_TTL):
                return ok, detail, rows
    try:
        done = subprocess.run([agy_bin, "usage"], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20, check=False)
        output = f"{done.stdout}\n{done.stderr}"
        rows = parse_agy_usage(done.stdout) if done.returncode == 0 else []
        if done.returncode == 0 and rows:
            ok, detail = True, ""
        elif re.search(r"sign in|signed in|log ?in|authenticat", output, re.I):
            ok, detail = False, "Antigravity is not signed in. Run `agy` in a terminal once and sign in."
        else:
            ok, detail = None, f"Could not check the Antigravity sign-in: {output.strip()[:200]}"
    except (OSError, subprocess.TimeoutExpired) as exc:
        ok, detail, rows = None, f"Could not check the Antigravity sign-in: {exc}", []
    with _login_lock:
        _login_cache[agy_bin] = (time.time(), ok, detail, rows)
    return ok, detail, rows


def engine_status(cfg: dict[str, Any] | None = None, check_login: bool = True) -> dict[str, Any]:
    """The engine the app will use and whether it can run, for the readiness check and the UI."""
    cfg = cfg or {}
    chosen = normalize(cfg.get("ai_engine"))
    engine = choose(cfg)
    path = find_binary(engine)
    installed = {e: bool(find_binary(e)) for e in ENGINES}
    signed_in: bool | None = None
    detail = ""
    quota: list[dict[str, Any]] = []
    warnings: list[str] = []
    if chosen and chosen != engine and path:
        warnings.append(f"{LABELS[chosen]} is chosen in the settings, but its command was not found. Using {LABELS[engine]}.")
    if not path:
        cmd = "agy" if engine == ANTIGRAVITY else "claude"
        warnings.append(f"`{cmd}` CLI not found in PATH (needed for {LABELS[engine]}).")
    elif engine == ANTIGRAVITY and check_login:
        signed_in, detail, quota = agy_signed_in(path)
        if detail:
            warnings.append(detail)
    if engine == ANTIGRAVITY:
        model = agy_model(cfg, str(cfg.get("model") or "sonnet"))
    else:
        model = str(cfg.get("model") or "sonnet")
    return {
        "name": engine,
        "label": LABELS[engine],
        "chosen": chosen,
        "ok": bool(path) and signed_in is not False,
        "path": path or "",
        "signed_in": signed_in,
        "model": model,
        "agy_model": agy_model(cfg, str(cfg.get("model") or "sonnet")),
        "agy_model_set": str(cfg.get("agy_model") or ""),
        "installed": installed,
        "quota": [{**r, "reset": r["reset"]} for r in quota],
        "chrome_engine": engine == CLAUDE,
        "warnings": warnings,
    }
