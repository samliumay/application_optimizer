"""The browser worker: one headless AI session that fills in a form (or reads a page) in a real browser.

Two engines can run it, Claude Code (`claude`) and Antigravity (`agy`). Each has a runner class with the
same `run` method (the `BrowserRunner` protocol), so the manager picks one from a dict instead of an
`if` chain, and a third engine would be one more class.

THE LOCK-DOWN (do not weaken it; tests in tests/test_engine.py, test_autopilot.py and test_fixes.py pin it)
The worker may use the Playwright MCP browser tools and nothing else.
- Claude Code: `--strict-mcp-config` with only the Playwright server, `--tools ""` (no built-in tools),
  `--allowedTools mcp__playwright__*` and `--permission-mode dontAsk` (everything else is denied without
  asking; `bypassPermissions` would ignore the allow list), `--no-session-persistence`.
- Antigravity has no switch that removes its built-in tools, so it gets three layers, all per session:
  deny rules in `--settings`, the PreToolUse guard hook (core/agy_guard.py), and a tripwire that kills the
  process group if a tool other than Playwright's ever completes ("SECURITY STOP"). See core/engine.py.
Both engines get the prompt on stdin (command lines are visible to every user of the computer) and run
in the run's own folder, because Playwright only reads and uploads files below its working directory.
"""

from __future__ import annotations

import os
from pathlib import Path
import signal
import subprocess
import threading
from typing import Any, Callable, Protocol

from core import engine as ai
from core.mcp_config import playwright_mcp_server, write_playwright_mcp_config

# (exit code, the worker's final text, stderr plus any notes from the app)
WorkerResult = tuple[int, str, str]
TIMEOUT_EXIT = 124
SECURITY_STOP_EXIT = 125
DEFAULT_TIMEOUT = 420

# Where to point Playwright: (browser executable, address of an open login browser to attach to).
PlaywrightTarget = Callable[[dict[str, Any]], tuple[str | None, str | None]]


class ProcessSlot:
    """The one worker process that may be running, so Stop (from another thread) can end it.

    A Stop can land between "the run checked that nobody pressed Stop" and "the process is registered
    here". `started` closes that gap: if Stop was pressed by the time the process is registered, it is
    ended at once.
    """

    def __init__(self, stop_event: threading.Event) -> None:
        self._stop_event = stop_event
        self._lock = threading.Lock()
        self._proc: subprocess.Popen | None = None

    def started(self, proc: subprocess.Popen) -> None:
        """Remember a worker that has just started. If Stop was pressed meanwhile, end it now."""
        with self._lock:
            self._proc = proc
            stopped = self._stop_event.is_set()
        if stopped:
            self.terminate()

    def finished(self, proc: subprocess.Popen | None = None) -> None:
        """Forget the process (only if it is still `proc`, when one is given)."""
        with self._lock:
            if proc is None or self._proc is proc:
                self._proc = None

    def terminate(self) -> bool:
        """SIGTERM the worker's whole process group, then SIGKILL it after 5 seconds. False if nothing ran."""
        with self._lock:
            proc = self._proc
        if proc is None or proc.poll() is not None:
            return False
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except ProcessLookupError:
            return False
        except Exception:
            try:
                proc.terminate()
            except Exception:
                return False
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except Exception:
                try:
                    proc.kill()
                except Exception:
                    pass
        return True


class BrowserRunner(Protocol):
    """Runs one browser task on one AI engine."""

    def run(self, prompt: str, screenshot_dir: Path, engine: str, timeout: int | None, cfg: dict[str, Any]) -> WorkerResult:
        """Run the task and return (exit code, final text, stderr). Raises RuntimeError if it cannot start.

        `engine` is the browser engine ("playwright_mcp" or "chrome"), not the AI engine.
        """
        ...


def _browser_engine(engine: str) -> str:
    return (engine or "playwright_mcp").strip().lower()


def _timeout(timeout: int | None, cfg: dict[str, Any]) -> int:
    return int(timeout or cfg.get("apply_timeout_seconds") or DEFAULT_TIMEOUT)


def claude_browser_command(claude_bin: str, model: str, mcp_config: Path | None) -> list[str]:
    """The `claude -p` command for the worker: Playwright MCP from `mcp_config`, or Claude in Chrome if None."""
    if mcp_config is None:
        # --strict-mcp-config keeps the built-in Claude in Chrome server and drops the user's own ones.
        servers = ["--chrome", "--strict-mcp-config"]
        allowed = "mcp__claude-in-chrome__*"
    else:
        servers = ["--mcp-config", str(mcp_config), "--strict-mcp-config"]
        allowed = "mcp__playwright__*"
    return [
        claude_bin, "-p", "--model", model, *servers,
        "--tools", "",  # no built-in tools at all: no shell, no files, no web fetch
        "--allowedTools", allowed,
        "--permission-mode", "dontAsk",  # deny everything not allowed above, without asking
        "--no-session-persistence",
    ]


class ClaudeCodeRunner:
    """The worker on Claude Code: `claude -p`, locked to Playwright MCP (or to Claude in Chrome)."""

    def __init__(self, root_dir: Path, slot: ProcessSlot, playwright_target: PlaywrightTarget) -> None:
        self.root_dir = root_dir
        self.slot = slot
        self.playwright_target = playwright_target

    def run(self, prompt: str, screenshot_dir: Path, engine: str, timeout: int | None, cfg: dict[str, Any]) -> WorkerResult:
        claude_bin = ai.find_binary(ai.CLAUDE)
        if not claude_bin:
            raise RuntimeError("`claude` CLI not found in PATH.")
        effective_timeout = _timeout(timeout, cfg)
        mcp_config = None
        if _browser_engine(engine) != "chrome":
            browser_exe, cdp_endpoint = self.playwright_target(cfg)
            mcp_config = write_playwright_mcp_config(
                root_dir=self.root_dir,
                browser_exe=browser_exe,
                screenshot_dir=screenshot_dir,
                headless=bool(cfg.get("headless", False)),
                cdp_endpoint=cdp_endpoint,
            )
        cmd = claude_browser_command(claude_bin, str(cfg.get("model") or "sonnet"), mcp_config)

        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            cwd=str(screenshot_dir),
            start_new_session=True,  # its own process group, so Stop and timeouts end the browser too
        )
        self.slot.started(proc)
        try:
            stdout, stderr = proc.communicate(input=prompt, timeout=effective_timeout)
            return proc.returncode, stdout or "", stderr or ""
        except subprocess.TimeoutExpired:
            self.slot.terminate()
            try:
                stdout, stderr = proc.communicate(timeout=3)
            except Exception:
                stdout, stderr = "", ""
            note = f"\nTimed out after {effective_timeout}s waiting for Claude browser worker."
            return TIMEOUT_EXIT, stdout or "", (stderr or "") + note
        finally:
            self.slot.finished(proc)


class AntigravityRunner:
    """The worker on Antigravity: headless `agy`, locked down in three layers (see core/engine.py)."""

    def __init__(self, root_dir: Path, slot: ProcessSlot, playwright_target: PlaywrightTarget) -> None:
        self.root_dir = root_dir
        self.slot = slot
        self.playwright_target = playwright_target

    def run(self, prompt: str, screenshot_dir: Path, engine: str, timeout: int | None, cfg: dict[str, Any]) -> WorkerResult:
        if _browser_engine(engine) == "chrome":
            raise RuntimeError("The Chrome extension engine needs Claude Code. With Antigravity, use the Playwright browser.")
        agy_bin = ai.find_binary(ai.ANTIGRAVITY)
        if not agy_bin:
            raise RuntimeError("`agy` CLI not found in PATH.")
        model = ai.agy_model(cfg, str(cfg.get("model") or "sonnet"))
        effective_timeout = _timeout(timeout, cfg)

        browser_exe, cdp_endpoint = self.playwright_target(cfg)
        # No element boxes in Antigravity's page snapshots. They make every snapshot bigger, and agy puts
        # a result that is too big into a file, which this worker may not read (see AGY_BROWSER_PREAMBLE).
        server = playwright_mcp_server(
            self.root_dir, browser_exe, screenshot_dir,
            headless=bool(cfg.get("headless", False)), cdp_endpoint=cdp_endpoint,
            snapshot_boxes=False,
        )
        # Layers 1 and 2: deny rules and the guard hook, in the run folder's own .agents/.
        settings_path = ai.write_agy_workspace(screenshot_dir, browser_mcp=server)
        cmd = ai.agy_command(agy_bin, model, settings_path, effective_timeout)
        violations: list[str] = []
        try:
            # Layer 3: the tripwire reads every event as it arrives and stops the run on a forbidden tool.
            rc, stdout, stderr, why = ai.run_streaming(
                cmd, ai.agy_stdin(ai.AGY_BROWSER_PREAMBLE + prompt), screenshot_dir,
                effective_timeout + 30, on_line=ai.tripwire(violations, browser=True), on_start=self.slot.started,
            )
        finally:
            self.slot.finished()
            ai.remove_agy_workspace(screenshot_dir)
        res = ai.parse_agy_output(stdout, browser=True)
        ai.forget_conversation(agy_bin, res.conversation_id, cfg)

        notes = []
        if res.error:
            notes.append(f"[Antigravity {res.status or 'ERROR'}] {res.error}")
        if violations:
            notes.append(f"SECURITY STOP: the worker used a tool it is not allowed to use ({', '.join(violations)}).")
            return SECURITY_STOP_EXIT, "", "\n".join([stderr, *notes]).strip()
        if why == "timeout":
            notes.append(f"Timed out after {effective_timeout}s waiting for the Antigravity browser worker.")
            rc = TIMEOUT_EXIT
        elif why == "stopped" or (rc != 0 and not res.text):
            notes.append(f"agy exited with code {rc}.")
        return rc, res.text, "\n".join([stderr, *notes]).strip()


def make_runners(root_dir: Path, slot: ProcessSlot, playwright_target: PlaywrightTarget) -> dict[str, BrowserRunner]:
    """One runner per AI engine name (core.engine.CLAUDE, core.engine.ANTIGRAVITY)."""
    return {
        ai.CLAUDE: ClaudeCodeRunner(root_dir, slot, playwright_target),
        ai.ANTIGRAVITY: AntigravityRunner(root_dir, slot, playwright_target),
    }
