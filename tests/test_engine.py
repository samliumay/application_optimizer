"""AI engine tests: choosing Claude Code or Antigravity, the `agy` command lines, output and limit parsing,
the readiness check and the tool guard. Fake `agy` and `claude` programs on PATH stand in for the real
ones, so nothing here calls a model.

    python3 -m unittest tests.test_engine
"""

from __future__ import annotations

from datetime import datetime, timezone
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from unittest import mock
from zoneinfo import ZoneInfo

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from core import claude_helper
from core import engine as ai
from core.auto_applier import AutoApplyManager
from core.db import JobDB
from core.mcp_config import preflight_check

ROOT = Path(__file__).resolve().parent.parent

# Records what it was given in $FAKE_LOG (one JSON object per call), copies the session files it was
# pointed at (they are deleted after the call), then plays back $FAKE_OUT.
FAKE_AGY = textwrap.dedent(
    """\
    #!PYTHON
    import json, os, sys, time, subprocess
    args = sys.argv[1:]
    log = os.environ["FAKE_LOG"]
    if args[:1] == ["usage"]:
        usage = os.environ.get("FAKE_USAGE")
        if usage is None:
            print("Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.", file=sys.stderr)
            sys.exit(1)
        sys.stdout.write(usage)
        sys.exit(0)
    if args[:2] == ["conversations", "clean"]:
        with open(log, "a") as fh:
            fh.write(json.dumps({"clean": args[2:]}) + "\\n")
        sys.exit(0)
    stdin = sys.stdin.read()
    seen = {"argv": args, "stdin": stdin, "cwd": os.getcwd(), "files": {}}
    if "--settings" in args:
        settings = args[args.index("--settings") + 1]
        agents = os.path.dirname(settings)
        for name in sorted(os.listdir(agents)):
            with open(os.path.join(agents, name)) as fh:
                seen["files"][name] = json.load(fh)
    with open(log, "a") as fh:
        fh.write(json.dumps(seen) + "\\n")
    if os.environ.get("FAKE_CHILD_PID"):
        child = subprocess.Popen(["sleep", "60"])
        with open(os.environ["FAKE_CHILD_PID"], "w") as fh:
            fh.write(str(child.pid))
    sys.stdout.write(open(os.environ["FAKE_OUT"]).read())
    sys.stdout.flush()
    time.sleep(float(os.environ.get("FAKE_SLEEP", "0")))
    sys.exit(int(os.environ.get("FAKE_RC", "0")))
    """
).replace("PYTHON", sys.executable)

FAKE_CLAUDE = textwrap.dedent(
    """\
    #!PYTHON
    import json, os, sys
    with open(os.environ["FAKE_LOG"], "a") as fh:
        fh.write(json.dumps({"claude": sys.argv[1:], "stdin": sys.stdin.read(), "cwd": os.getcwd()}) + "\\n")
    print("claude says hi")
    """
).replace("PYTHON", sys.executable)

USAGE = (
    "Gemini Models\tWeekly Limit Remaining\t97%\t2027-01-02T11:30:40Z\n"
    "Gemini Models\tFive Hour Limit Remaining\t0%\t2026-12-28T00:26:11Z\n"
    "Claude and GPT models\tWeekly Limit Remaining\t100%\t\n"
)
CONV = "055a398f-db14-4c5f-abbb-1bf03f8120a7"


def stream(*events: dict) -> str:
    return "".join(json.dumps(e) + "\n" for e in events)


def init() -> dict:
    return {"event": "init", "conversation_id": CONV, "init": {"cwd": "/x", "tools": ["run_command"], "permission_mode": "request-review"}}


def success(text: str) -> dict:
    return {"event": "result", "result": {"conversation_id": CONV, "status": "SUCCESS", "response": text, "num_turns": 1}}


def tool_step(name: str, state: str = "DONE", **params) -> dict:
    return {"event": "step_update", "step_update": {"conversation_id": CONV, "step_index": 3, "state": state, "step_type": "tool",
                                                    "tool_name": name, "tool_info": {"name": name, "parameters": params}}}


class EngineCase(unittest.TestCase):
    """A temp folder with fake `agy` and/or `claude` first on PATH, and no fallback locations."""

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.log = self.root / "calls.jsonl"
        self.out = self.root / "out.jsonl"
        self.out.write_text(stream(init(), success("ok")))
        env = {"PATH": f"{self.bin}{os.pathsep}/usr/bin{os.pathsep}/bin", "FAKE_LOG": str(self.log), "FAKE_OUT": str(self.out),
               "FAKE_USAGE": USAGE}
        for patcher in (
            mock.patch.dict(os.environ, env),
            mock.patch.object(ai, "CLAUDE_FALLBACKS", ()),
            mock.patch.object(ai, "AGY_FALLBACKS", ()),
            mock.patch.object(ai, "_global_mcp_servers", return_value=["planning"]),
            # Only the fakes count, never a real claude or agy elsewhere on this computer.
            mock.patch.object(ai.shutil, "which", side_effect=self.which),
        ):
            patcher.start()
            self.addCleanup(patcher.stop)
        ai._login_cache.clear()
        self.addCleanup(ai._login_cache.clear)
        self.addCleanup(ai.set_config_source, None)

    def install(self, *names: str) -> None:
        for name in names:
            path = self.bin / name
            path.write_text(FAKE_AGY if name == "agy" else FAKE_CLAUDE)
            path.chmod(0o755)

    def calls(self) -> list[dict]:
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def which(self, name: str, *args, **kwargs):
        """shutil.which limited to the fake bin folder (and npx), so a real claude or agy never counts."""
        if name == "npx":
            return "/usr/bin/npx"
        path = self.bin / name
        return str(path) if path.is_file() else None


class TestEngineSelection(EngineCase):
    def test_names(self) -> None:
        self.assertEqual(ai.normalize("agy"), "antigravity")
        self.assertEqual(ai.normalize(" Claude "), "claude")
        self.assertEqual(ai.normalize("auto"), "")
        self.assertEqual(ai.normalize("gpt"), "")

    def test_picked_engine_wins_when_installed(self) -> None:
        self.install("agy", "claude")
        self.assertEqual(ai.choose({}), "claude")  # nothing picked: as before this change
        self.assertEqual(ai.choose({"ai_engine": "antigravity"}), "antigravity")
        self.assertEqual(ai.choose({"ai_engine": "claude"}), "claude")

    def test_falls_back_to_the_installed_engine(self) -> None:
        self.install("agy")
        self.assertEqual(ai.choose({}), "antigravity")
        self.assertEqual(ai.choose({"ai_engine": "claude"}), "antigravity")
        status = ai.engine_status({"ai_engine": "claude"}, check_login=False)
        self.assertEqual(status["name"], "antigravity")
        self.assertIn("Claude Code is chosen", status["warnings"][0])
        self.install("claude")
        (self.bin / "agy").unlink()
        self.assertEqual(ai.choose({"ai_engine": "antigravity"}), "claude")

    def test_nothing_installed(self) -> None:
        self.assertEqual(ai.choose({"ai_engine": "antigravity"}), "antigravity")
        status = ai.engine_status({"ai_engine": "antigravity"})
        self.assertFalse(status["ok"])
        self.assertIn("`agy` CLI not found", status["warnings"][0])

    def test_models(self) -> None:
        self.assertEqual(ai.agy_model({}), "gemini-4-neon-medium")
        self.assertEqual(ai.agy_model({}, "opus"), "gemini-4-neon-high")
        self.assertEqual(ai.agy_model({}, "haiku"), "gemini-helium-medium")
        self.assertEqual(ai.agy_model({"model": "x"}, "gemini-4-carbon-low"), "gemini-4-carbon-low")
        self.assertEqual(ai.agy_model({"agy_model": "gemini-helium-high"}), "gemini-helium-high")
        cfg = {"agy_model": "gemini-4-neon-high", "agy_text_model": "gemini-helium-low"}
        self.assertEqual(ai.agy_model(cfg, text=True), "gemini-helium-low")
        self.assertEqual(ai.agy_model(cfg), "gemini-4-neon-high")

    def test_choice_is_saved_with_the_other_settings(self) -> None:
        config = self.root / "config"
        config.mkdir()
        (config / "automation.json").write_text('{"max_per_day": 7}')
        ai.save_engine_choice(config, "antigravity", "gemini-4-carbon-medium")
        saved = json.loads((config / "automation.json").read_text())
        self.assertEqual(saved, {"max_per_day": 7, "ai_engine": "antigravity", "agy_model": "gemini-4-carbon-medium"})
        ai.save_engine_choice(config, "", "")
        self.assertEqual(json.loads((config / "automation.json").read_text()), {"max_per_day": 7, "ai_engine": ""})
        for bad in (("gpt", None), ("claude", "rm -rf /"), ("claude", "--dangerously-skip-permissions")):
            with self.assertRaises(ValueError):
                ai.save_engine_choice(config, *bad)


class TestTextHelper(EngineCase):
    def test_agy_text_call_has_no_tools_and_reads_the_prompt_from_stdin(self) -> None:
        self.install("agy", "claude")
        ai.set_config_source(lambda: {"ai_engine": "antigravity"})
        self.out.write_text(stream(init(), {"event": "step_update", "step_update": {"step_type": "agent_response", "state": "DONE", "text_delta": "BAŞVUR"}},
                                   success("BAŞVUR\n")))
        reply = claude_helper._run_claude("SECRET PROMPT", model="sonnet", timeout=30)
        self.assertEqual(reply, "BAŞVUR")
        call, clean = self.calls()
        argv = call["argv"]
        self.assertNotIn("SECRET PROMPT", " ".join(argv))  # other users can read command lines
        self.assertEqual(json.loads(call["stdin"]), {"event": "user", "message": {"content": "SECRET PROMPT"}})
        self.assertEqual(argv[argv.index("--model") + 1], "gemini-4-neon-medium")
        self.assertEqual(argv[argv.index("--input-format") + 1], "stream-json")
        self.assertEqual(argv[argv.index("--output-format") + 1], "stream-json")
        self.assertIn("--sandbox", argv)
        self.assertNotIn("--dangerously-skip-permissions", argv)
        self.assertNotIn("-p", argv)
        settings = call["files"]["agy_settings.json"]
        self.assertEqual(settings["agentMode"], "")
        self.assertEqual(settings["permissions"]["allow"], [])
        for rule in ("command(*)", "read_file(*)", "write_file(*)", "read_url(*)", "execute_url(*)", "mcp(*)"):
            self.assertIn(rule, settings["permissions"]["deny"])
        self.assertNotIn("mcp_config.json", call["files"])
        hook = call["files"]["hooks.json"]["application-optimizer-guard"]["PreToolUse"][0]
        self.assertEqual(hook["matcher"], "*")
        self.assertTrue(hook["hooks"][0]["command"].endswith("agy_guard.py none"))
        # An empty throwaway workspace, never the app folder with the personal config.
        self.assertFalse(Path(call["cwd"]).resolve().is_relative_to(ROOT))
        self.assertFalse(Path(call["cwd"]).exists())
        self.assertEqual(clean, {"clean": ["--yes", CONV]})

    def test_claude_stays_the_default(self) -> None:
        self.install("agy", "claude")
        self.assertEqual(claude_helper._run_claude("PROMPT"), "claude says hi")
        (call,) = self.calls()
        self.assertEqual(call["claude"], ["-p", "--model", "sonnet", "--tools", "", "--strict-mcp-config",
                                          "--permission-mode", "dontAsk", "--no-session-persistence"])
        self.assertEqual(call["stdin"], "PROMPT")

    def test_agy_errors_are_raised(self) -> None:
        self.install("agy")
        self.out.write_text(stream({"event": "result", "result": {"status": "ERROR", "error": "invalid model selection"}}))
        with mock.patch.dict(os.environ, {"FAKE_RC": "1"}):
            with self.assertRaisesRegex(RuntimeError, "invalid model selection"):
                claude_helper._run_claude("PROMPT")

    def test_a_tool_that_ran_stops_the_text_call(self) -> None:
        self.install("agy")
        self.out.write_text(stream(init(), tool_step("run_command", CommandLine="id"), success("uid=1000")))
        with self.assertRaisesRegex(RuntimeError, "not allowed"):
            claude_helper._run_claude("PROMPT")


class TestBrowserWorker(EngineCase):
    def setUp(self) -> None:
        super().setUp()
        (self.root / "data").mkdir()
        self.cfg = {"ai_engine": "antigravity", "apply_timeout_seconds": 60}
        self.mgr = AutoApplyManager(self.root, JobDB(self.root / "data" / "applications.db"), {}, {}, lambda: self.cfg,
                                    self.root / "qa.json")
        self.addCleanup(self.mgr.shutdown)
        self.shots = self.root / "data" / "screenshots" / "run_1"
        for patcher in (
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.detect_cdp_endpoint", return_value=None),
        ):
            patcher.start()
            self.addCleanup(patcher.stop)
        self.install("agy", "claude")

    def test_agy_browser_command_and_lockdown(self) -> None:
        self.out.write_text(stream(init(), tool_step("call_mcp_tool", ServerName="playwright", ToolName="browser_navigate"),
                                   success("done <<RESULT>>")))
        rc, text, stderr = self.mgr._run_claude_browser("APPLY PROMPT", self.shots)
        self.assertEqual((rc, text), (0, "done <<RESULT>>"))
        call, clean = self.calls()
        argv = call["argv"]
        self.assertEqual(Path(call["cwd"]).resolve(), self.shots.resolve())
        self.assertNotIn("APPLY PROMPT", " ".join(argv))
        content = json.loads(call["stdin"])["message"]["content"]
        self.assertTrue(content.startswith(ai.AGY_BROWSER_PREAMBLE) and content.endswith("APPLY PROMPT"))
        self.assertEqual(argv[argv.index("--model") + 1], "gemini-4-neon-medium")
        self.assertNotIn("--dangerously-skip-permissions", argv)
        files = call["files"]
        server = files["mcp_config.json"]["mcpServers"]["playwright"]
        self.assertEqual(server["command"], "npx")
        self.assertIn("@playwright/mcp@latest", server["args"])
        self.assertEqual(server["args"][server["args"].index("--output-dir") + 1], str(self.shots.resolve()))
        perms = files["agy_settings.json"]["permissions"]
        self.assertEqual(perms["allow"], ["mcp(playwright/*)", "execute_url(*)"])
        for rule in ("command(*)", "read_file(*)", "write_file(*)", "read_url(*)",
                     "mcp(playwright/browser_run_code_unsafe)", "mcp(planning/*)"):
            self.assertIn(rule, perms["deny"])
        self.assertTrue(files["hooks.json"]["application-optimizer-guard"]["PreToolUse"][0]["hooks"][0]["command"]
                        .endswith("agy_guard.py browser"))
        self.assertFalse((self.shots / ".agents").exists())  # removed after the run
        self.assertEqual(clean, {"clean": ["--yes", CONV]})

    def test_model_comes_from_the_settings(self) -> None:
        self.cfg["agy_model"] = "gemini-helium-high"
        self.mgr._run_claude_browser("P", self.shots)
        argv = self.calls()[0]["argv"]
        self.assertEqual(argv[argv.index("--model") + 1], "gemini-helium-high")

    def test_chrome_engine_needs_claude(self) -> None:
        with self.assertRaisesRegex(RuntimeError, "needs Claude Code"):
            self.mgr._run_claude_browser("P", self.shots, engine="chrome")

    def test_forbidden_tool_stops_the_worker(self) -> None:
        self.out.write_text(stream(init(), tool_step("run_command", CommandLine="id")))
        started = time.time()
        with mock.patch.dict(os.environ, {"FAKE_SLEEP": "30"}):
            rc, text, stderr = self.mgr._run_claude_browser("P", self.shots)
        self.assertLess(time.time() - started, 20)
        self.assertEqual((rc, text), (125, ""))
        self.assertIn("SECURITY STOP", stderr)
        self.assertIn("run_command", stderr)

    def test_denied_attempts_are_not_violations(self) -> None:
        denied = tool_step("run_command", "ERROR", CommandLine="id")
        denied["step_update"]["tool_info"]["error"] = {"type": "TOOL_ERROR", "message": "denied by pre-tool hook"}
        self.out.write_text(stream(init(), denied, success("could not run it")))
        self.assertEqual(self.mgr._run_claude_browser("P", self.shots)[:2], (0, "could not run it"))

    def test_timeout_kills_the_process_group(self) -> None:
        child_pid = self.root / "child.pid"
        real = ai.run_streaming
        short = lambda cmd, stdin, cwd, timeout, **kw: real(cmd, stdin, cwd, 2, **kw)
        with mock.patch.object(ai, "run_streaming", side_effect=short), \
                mock.patch.dict(os.environ, {"FAKE_SLEEP": "60", "FAKE_CHILD_PID": str(child_pid)}):
            rc, text, stderr = self.mgr._run_claude_browser("P", self.shots)
        self.assertEqual(rc, 124)
        self.assertIn("Timed out after", stderr)
        pid = int(child_pid.read_text())
        deadline = time.time() + 5
        while time.time() < deadline and _alive(pid):
            time.sleep(0.1)
        self.assertFalse(_alive(pid), "the worker's child process outlived the timeout")

    def test_quota_error_pauses_with_the_reset_time(self) -> None:
        self.out.write_text(stream({"event": "result", "result": {
            "status": "ERROR", "error": "You've reached your quota limit. Resets 2027-01-02T11:30:40Z."}}))
        with mock.patch.dict(os.environ, {"FAKE_RC": "1"}):
            rc, text, stderr = self.mgr._run_claude_browser("P", self.shots)
        self.assertEqual(text, "")
        message = self.mgr._note_limit(f"{text}\n{stderr}")
        self.assertTrue(message.startswith("The Antigravity limit is used up."), message)
        expected = datetime(2027, 1, 2, 11, 30, 40, tzinfo=timezone.utc).timestamp() + 60
        self.assertAlmostEqual(self.mgr._limit_until, expected, delta=1)


def _alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    try:  # a zombie is gone for our purposes
        return Path(f"/proc/{pid}/stat").read_text().split()[2] != "Z"
    except OSError:
        return False


class TestOutputParsing(unittest.TestCase):
    def test_result_event(self) -> None:
        res = ai.parse_agy_output(stream(init(), success("hello\n")))
        self.assertTrue(res.ok)
        self.assertEqual((res.text, res.conversation_id), ("hello\n", CONV))

    def test_deltas_when_there_is_no_result(self) -> None:
        part = lambda t: {"event": "step_update", "step_update": {"step_type": "agent_response", "state": "ACTIVE", "text_delta": t}}
        res = ai.parse_agy_output(stream(init(), part("a"), part("b")) + "not json\n")
        self.assertEqual((res.text, res.status), ("ab", ""))
        self.assertFalse(res.ok)

    def test_json_envelope_and_errors(self) -> None:
        res = ai.parse_agy_output(json.dumps({"conversation_id": "", "status": "ERROR", "response": "", "error": "authentication failed or timed out"}))
        self.assertEqual((res.status, res.error), ("ERROR", "authentication failed or timed out"))

    def test_violations(self) -> None:
        ok = tool_step("call_mcp_tool", ServerName="playwright", ToolName="browser_click")
        self.assertEqual(ai.tool_violation(ok, browser=True), "")
        self.assertEqual(ai.tool_violation(ok, browser=False), "call_mcp_tool playwright/browser_click")
        self.assertEqual(ai.tool_violation(tool_step("call_mcp_tool", ServerName="planning", ToolName="get_today"), True),
                         "call_mcp_tool planning/get_today")
        self.assertEqual(ai.tool_violation(tool_step("call_mcp_tool", ServerName="playwright", ToolName="browser_run_code_unsafe"), True),
                         "call_mcp_tool playwright/browser_run_code_unsafe")
        self.assertEqual(ai.tool_violation(tool_step("search_web", query="x"), True), "search_web")
        self.assertEqual(ai.tool_violation(tool_step("run_command", "ACTIVE"), True), "")  # not finished yet
        res = ai.parse_agy_output(stream(tool_step("write_to_file"), success("x")), browser=True)
        self.assertEqual(res.violations, ["write_to_file"])


class TestLimitParsing(unittest.TestCase):
    now = datetime(2026, 12, 27, 20, 0, tzinfo=ZoneInfo("Europe/Istanbul"))

    def at(self, text: str, **kw) -> str:
        return datetime.fromtimestamp(ai.agy_limit_reset(text, self.now, **kw), timezone.utc).strftime("%Y-%m-%d %H:%M")

    def test_reset_in_the_message(self) -> None:
        self.assertEqual(self.at("You've reached your quota limit. Resets 2027-01-02T11:30:40Z."), "2027-01-02 11:31")
        self.assertEqual(self.at("You've reached your Gemini Neon quota limit. Resets in 2h 5m."), "2026-12-27 19:06")
        self.assertEqual(self.at("Error: 5-hour usage limit reached, resets 11pm (Europe/Istanbul)"), "2026-12-27 20:01")
        self.assertEqual(self.at("model gemini-4-neon is out of quota until 2026-12-28T00:26:11Z; pick another"), "2026-12-28 00:27")

    def test_reset_from_agy_usage(self) -> None:
        self.assertEqual(self.at("Model quota exhausted", usage=lambda: USAGE, model="gemini-4-neon-medium"), "2026-12-28 00:27")
        # The Claude/GPT group has no used-up window, so only the fallback is left.
        self.assertEqual(self.at("RESOURCE_EXHAUSTED", usage=lambda: USAGE, model="claude-sonnet-5-5-high"), "2026-12-27 17:30")

    def test_fallback_and_unrelated_text(self) -> None:
        self.assertEqual(self.at("You have exhausted your quota on this model."), "2026-12-27 17:30")
        self.assertIsNone(ai.agy_limit_reset("LinkedIn says you reached the daily application limit", self.now))
        self.assertIsNone(ai.agy_limit_reset("", self.now))

    def test_claude_parser_is_unchanged_for_claude(self) -> None:
        text = "You've hit your limit · resets 6:10pm (Europe/Istanbul)"
        self.assertEqual(ai.limit_reset(text, "claude", now=self.now), ai.claude_limit_reset(text, self.now))
        self.assertIsNone(ai.limit_reset("You've reached your quota limit.", "claude", now=self.now))
        self.assertIsNotNone(ai.limit_reset("You've reached your quota limit.", "antigravity", now=self.now))


class TestReadiness(EngineCase):
    def setUp(self) -> None:
        super().setUp()
        self.cv = self.root / "cv.pdf"
        self.cv.write_bytes(b"%PDF")
        self.profile = {"master_cv": str(self.cv)}

    def check(self, cfg: dict) -> dict:
        with mock.patch("core.mcp_config.find_browser_executable", return_value="/usr/bin/brave"), \
                mock.patch("core.mcp_config.detect_cdp_endpoint", return_value=None):
            return preflight_check(self.root, self.profile, automation_cfg=cfg)

    def test_signed_in_antigravity_is_ready(self) -> None:
        self.install("agy")
        pf = self.check({"ai_engine": "antigravity"})
        self.assertTrue(pf["ready"], pf["warnings"])
        eng = pf["engine"]
        self.assertEqual((eng["name"], eng["signed_in"], eng["model"]), ("antigravity", True, "gemini-4-neon-medium"))
        self.assertEqual(eng["quota"][1]["remaining"], 0)
        self.assertFalse(pf["claude"]["ok"])

    def test_signed_out_antigravity_is_not_ready(self) -> None:
        self.install("agy")
        with mock.patch.dict(os.environ):
            del os.environ["FAKE_USAGE"]
            pf = self.check({"ai_engine": "antigravity"})
        self.assertFalse(pf["ready"])
        self.assertFalse(pf["engine"]["signed_in"])
        self.assertTrue(any("not signed in" in w for w in pf["warnings"]))

    def test_sign_in_check_is_cached(self) -> None:
        self.install("agy")
        self.check({"ai_engine": "antigravity"})
        with mock.patch.dict(os.environ):
            del os.environ["FAKE_USAGE"]
            self.assertTrue(self.check({"ai_engine": "antigravity"})["engine"]["signed_in"])

    def test_claude(self) -> None:
        self.install("claude")
        pf = self.check({})
        self.assertTrue(pf["ready"], pf["warnings"])
        self.assertEqual(pf["engine"]["name"], "claude")
        self.assertIsNone(pf["engine"]["signed_in"])
        self.assertTrue(pf["claude"]["ok"])

    def test_missing_engine(self) -> None:
        pf = self.check({"ai_engine": "antigravity"})
        self.assertFalse(pf["ready"])
        self.assertIn("`agy` CLI not found in PATH (needed for Antigravity).", pf["warnings"])


class TestGuardHook(unittest.TestCase):
    def decide(self, mode: str, payload) -> dict:
        raw = payload if isinstance(payload, str) else json.dumps(payload)
        done = subprocess.run([sys.executable, "-I", str(ai.GUARD_SCRIPT), mode], input=raw, capture_output=True,
                              text=True, timeout=30, check=True)
        return json.loads(done.stdout)

    def test_only_playwright_tools_pass(self) -> None:
        mcp = lambda server, tool: {"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": server, "ToolName": tool, "Arguments": {}}}}
        self.assertEqual(self.decide("browser", mcp("playwright", "browser_navigate"))["decision"], "allow")
        for payload in (
            mcp("playwright", "browser_run_code_unsafe"),
            mcp("planning", "get_today"),
            mcp("playwright", ""),
            {"toolCall": {"name": "run_command", "args": {"CommandLine": "id"}}},
            {"toolCall": {"name": "write_file", "args": {"Path": "/tmp/x", "Content": "x"}}},
            {"toolCall": {"name": "search_web", "args": {"query": "x"}}},
            {"toolCall": {"name": "browser_subagent", "args": {}}},
            {},
            "not json",
        ):
            self.assertEqual(self.decide("browser", payload)["decision"], "deny", payload)

    def test_text_mode_denies_everything(self) -> None:
        payload = {"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": "playwright", "ToolName": "browser_navigate"}}}
        self.assertEqual(self.decide("none", payload)["decision"], "deny")


if __name__ == "__main__":
    unittest.main()
