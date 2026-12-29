"""Tests for the bugs fixed in the code review. Each class names the bug it guards against.

    python3 -m unittest tests.test_fixes
"""

from __future__ import annotations

import json
from pathlib import Path
import signal
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from core import playbooks
from core.auto_applier import AutoApplyManager
from core.db import JobDB
from core.playbooks import APPLY_RESULT_END, APPLY_RESULT_START


def applied() -> str:
    return f"{APPLY_RESULT_START}\n{json.dumps({'status': 'applied', 'steps': ['x']})}\n{APPLY_RESULT_END}"


class FakeProc:
    """A worker process that runs until it is killed or asked for its output."""

    def __init__(self, stdout: str = "") -> None:
        self.pid = 999991
        self.returncode: int | None = None
        self.stdout = stdout

    def poll(self):
        return self.returncode

    def wait(self, timeout=None):
        return self.returncode

    def communicate(self, input=None, timeout=None):
        self.returncode = -15 if self.returncode is None and self.stdout == "" else 0
        return self.stdout, ""


class ManagerCase(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "data").mkdir()
        self.cv = self.root / "CV.pdf"
        self.cv.write_bytes(b"%PDF-1.4")
        self.db = JobDB(self.root / "data" / "applications.db")
        self.cfg: dict = {"max_per_day": 10}
        self.mgr = AutoApplyManager(self.root, self.db, {"master_cv": str(self.cv)}, {}, lambda: self.cfg, self.root / "qa.json")
        self.addCleanup(self.mgr.shutdown)
        for patcher in (
            mock.patch.object(AutoApplyManager, "_notify_desktop"),
            mock.patch.object(AutoApplyManager, "_browser_problem", return_value=""),
            mock.patch("core.auto_applier.detect_cdp_endpoint", return_value=None),
            mock.patch("core.auto_applier.is_profile_locked", return_value=(False, "")),
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
            mock.patch("core.auto_applier.random.uniform", return_value=0.01),
            # No test may start a real program (claude, agy, a browser); tests that need one patch this again.
            mock.patch("core.auto_applier.subprocess.Popen", side_effect=AssertionError("a test tried to start a real process")),
            mock.patch("core.auto_applier.subprocess.run", side_effect=AssertionError("a test tried to run a real program")),
        ):
            patcher.start()
            self.addCleanup(patcher.stop)

    def job(self, company: str = "Firm", url: str = "https://firm.com/jobs/1") -> int:
        self.db.upsert_jobs([{"external_id": f"x:{company}", "company": company, "title": "Engineer", "ats": "lever",
                              "url": url, "score": 90, "cv_path": str(self.cv)}])
        return next(j["id"] for j in self.db.list_jobs(status="all") if j["company"] == company)

    def idle(self) -> None:
        end = time.monotonic() + 8
        while time.monotonic() < end and self.mgr.get_status()["running"]:
            time.sleep(0.01)
        self.assertFalse(self.mgr.get_status()["running"])


class TestStopBeforeTheWorkerStarts(ManagerCase):
    """Bug: Stop pressed while a run was being prepared did not stop it, so an auto-submit could still go out."""

    def stop_while_preparing(self):
        real = playbooks.build_apply_prompt

        def build(**kw):
            self.mgr.stop_queue(force=True)
            return real(**kw)

        return mock.patch("core.auto_applier.build_apply_prompt", side_effect=build)

    def test_a_new_run_is_cancelled_and_nothing_starts(self) -> None:
        job = self.job()
        with self.stop_while_preparing(), mock.patch("core.auto_applier.subprocess.Popen") as popen:
            self.assertTrue(self.mgr.apply_single_async(job, mode="auto_submit")["ok"])
            self.idle()
        popen.assert_not_called()
        (run,) = self.db.list_runs()
        self.assertEqual((run["status"], run["error_message"]), ("cancelled", "Stopped before the browser worker started."))
        self.assertEqual(self.db.get_job(job)["status"], "new")

    def test_a_run_waiting_for_the_user_stays_waiting(self) -> None:
        job = self.job()
        run = self.db.create_run(job, "lever", "draft_and_pause", cv_used=str(self.cv))["id"]
        self.db.update_run(run, status="paused_question", question_needed="Q")
        with self.stop_while_preparing(), mock.patch("core.auto_applier.subprocess.Popen") as popen:
            self.assertTrue(self.mgr.resume_run(run, "42", save_to_qa=False)["ok"])
            self.idle()
        popen.assert_not_called()
        self.assertEqual(self.db.get_run(run)["status"], "paused_question")

    def test_a_stop_that_lands_while_the_process_starts_ends_it(self) -> None:
        job = self.job()
        procs: list[FakeProc] = []

        def popen(cmd, **kw):
            self.mgr.stop_queue(force=True)  # nothing to kill yet: the process is not registered
            procs.append(FakeProc())
            return procs[-1]

        with mock.patch("core.auto_applier.subprocess.Popen", side_effect=popen), \
                mock.patch("core.browser_worker.os.killpg") as killpg:
            self.assertTrue(self.mgr.apply_single_async(job, mode="auto_submit")["ok"])
            self.idle()
        killpg.assert_any_call(999991, signal.SIGTERM)
        self.assertEqual(self.db.get_job(job)["status"], "new")

    def test_a_graceful_stop_lets_a_running_worker_finish(self) -> None:
        job = self.job()
        started, release = threading.Event(), threading.Event()

        class Slow(FakeProc):
            def communicate(self, input=None, timeout=None):
                started.set()
                release.wait(5)
                self.returncode = 0
                return applied(), ""

        with mock.patch("core.auto_applier.subprocess.Popen", side_effect=lambda cmd, **kw: Slow()), \
                mock.patch("core.browser_worker.os.killpg") as killpg:
            self.assertTrue(self.mgr.apply_single_async(job, mode="auto_submit")["ok"])
            self.assertTrue(started.wait(5))
            self.mgr.stop_queue(force=False)
            release.set()
            self.idle()
        killpg.assert_not_called()
        self.assertEqual(self.db.list_runs()[0]["status"], "applied")


class TestNoSecondApplicationFromTheQueue(ManagerCase):
    """Bug: asking for a job while autopilot was applying to that same job queued a second run, which then ran."""

    def test_a_run_queued_during_the_same_job_is_cancelled(self) -> None:
        job = self.job("Firm")
        inside, release = threading.Event(), threading.Event()
        calls: list[str] = []

        def worker(prompt, screenshot_dir, engine="", timeout=None):
            calls.append(prompt)
            inside.set()
            release.wait(5)
            return 0, applied(), ""

        self.mgr._run_claude_browser = worker
        self.mgr.start_autopilot()
        self.assertTrue(inside.wait(5))
        queued = self.mgr.apply_single_async(job, mode="auto_submit")
        self.assertTrue(queued.get("queued"), queued)
        release.set()
        end = time.monotonic() + 8
        while time.monotonic() < end and self.db.get_run(queued["run_id"])["status"] == "queued":
            time.sleep(0.01)
        self.mgr.stop_queue()
        self.assertEqual(len(calls), 1)
        run = self.db.get_run(queued["run_id"])
        self.assertEqual(run["status"], "cancelled")
        self.assertIn("another run of this job", run["error_message"])

    def test_a_run_for_a_job_applied_long_before_still_runs(self) -> None:
        job = self.job("Firm")
        old = self.db.create_run(job, "lever", "auto_submit")["id"]
        self.db.update_run(old, status="applied", mark_finished=True)
        time.sleep(1.1)  # timestamps have whole seconds
        again = self.db.create_run(job, "lever", "draft_and_pause", cv_used=str(self.cv))
        self.assertFalse(self.db.handled_by_another_run(again))
        self.db.update_run(old, status="applied", mark_finished=True)
        self.assertTrue(self.db.handled_by_another_run(again))


class TestTextCallsHaveNoTools(unittest.TestCase):
    """Bug: Claude Code text calls loaded the user's own MCP servers (and any tool rules they allow)."""

    def run_text_call(self, which):
        from core import claude_helper
        from core import engine as ai

        done = mock.Mock(returncode=0, stdout=" ok ", stderr="")
        with mock.patch.object(ai, "current_config", return_value={"ai_engine": "claude"}), \
                mock.patch("shutil.which", side_effect=which), \
                mock.patch.object(claude_helper.subprocess, "run", return_value=done) as run:
            self.assertEqual(claude_helper._run_claude("JOB TEXT"), "ok")
        return run.call_args.args[0]

    def test_no_mcp_servers_no_tools_nothing_saved(self) -> None:
        cmd = self.run_text_call(lambda name: f"/bin/{name}")
        self.assertEqual(cmd[cmd.index("--tools") + 1], "")
        self.assertIn("--strict-mcp-config", cmd)
        self.assertNotIn("--mcp-config", cmd)
        self.assertEqual(cmd[cmd.index("--permission-mode") + 1], "dontAsk")
        self.assertIn("--no-session-persistence", cmd)
        self.assertNotIn("--allowedTools", cmd)

    def test_claude_outside_path_is_found_like_the_browser_worker_finds_it(self) -> None:
        from core import engine as ai

        with tempfile.TemporaryDirectory() as tmp:
            fallback = Path(tmp) / "claude"
            fallback.write_text("#!/bin/sh\n")
            fallback.chmod(0o755)
            with mock.patch.object(ai, "CLAUDE_FALLBACKS", (str(fallback),)):
                cmd = self.run_text_call(lambda name: None)
        self.assertEqual(cmd[0], str(fallback))


class TestChromeWorkerHasNoOtherMcpServers(ManagerCase):
    """Bug: the Chrome extension worker loaded the user's own MCP servers; only Claude in Chrome is meant to be there."""

    def test_strict_mcp_config(self) -> None:
        with mock.patch("core.auto_applier.subprocess.Popen") as popen:
            popen.return_value.communicate.return_value = ("", "")
            self.mgr._run_claude_browser("PROMPT", self.root / "data" / "screenshots" / "run_1", "chrome")
        cmd = popen.call_args.args[0]
        self.assertIn("--strict-mcp-config", cmd)
        self.assertNotIn("--mcp-config", cmd)
        self.assertEqual(cmd[cmd.index("--allowedTools") + 1], "mcp__claude-in-chrome__*")
        self.assertEqual(cmd[cmd.index("--permission-mode") + 1], "dontAsk")


class TestOnlyThisComputerMayUseTheServer(unittest.TestCase):
    """Bug: started with --host 0.0.0.0, any computer on the network could send Host: 127.0.0.1 and use the API."""

    def handler(self, client: str, host: str = "127.0.0.1:8787", origin: str | None = None):
        import app as web_app

        handler = web_app.OptimizerHandler.__new__(web_app.OptimizerHandler)
        handler.client_address = (client, 50000)
        handler.headers = {"Host": host, **({"Origin": origin} if origin else {})}
        handler.server = mock.Mock(server_address=("0.0.0.0", 8787))
        return handler._is_local_request()

    def test_other_computers_are_refused(self) -> None:
        for client in ("192.168.1.20", "10.0.0.2", "fe80::1", "::ffff:192.168.1.20", "", "junk"):
            with self.subTest(client):
                self.assertFalse(self.handler(client))

    def test_this_computer_still_works(self) -> None:
        for client in ("127.0.0.1", "127.0.1.1", "::1", "::ffff:127.0.0.1"):
            with self.subTest(client):
                self.assertTrue(self.handler(client))
        self.assertTrue(self.handler("127.0.0.1", origin="http://127.0.0.1:8787"))
        self.assertFalse(self.handler("127.0.0.1", origin="https://evil.test"))
        self.assertFalse(self.handler("127.0.0.1", host="evil.test"))


class TestRequestBodyMustBeAnObject(unittest.TestCase):
    """Bug: a JSON body that was not an object (a list, a number) crashed the handler with a 500."""

    def test_400(self) -> None:
        from http.server import ThreadingHTTPServer
        from urllib.error import HTTPError
        from urllib.request import Request, urlopen

        import app as web_app

        server = ThreadingHTTPServer(("127.0.0.1", 0), web_app.OptimizerHandler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        for body in (b"[]", b"3", b'"x"', b"null"):
            with self.subTest(body):
                request = Request(f"http://127.0.0.1:{server.server_address[1]}/api/auto/stop-queue", data=body)
                with self.assertRaises(HTTPError) as caught:
                    urlopen(request, timeout=10)
                with caught.exception as err:
                    self.assertEqual((err.code, json.loads(err.read())["error"]), (400, "The request body must be a JSON object."))


class TestLoginBrowserTakesOnlyWebAddresses(unittest.TestCase):
    """Bug: the login browser passed any "URL" it was given straight to the browser, so "--switch=..." became a switch."""

    def test_switches_and_other_schemes_are_dropped(self) -> None:
        from core import mcp_config

        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(mcp_config, "find_browser_executable", return_value="/usr/bin/brave"), \
                mock.patch.object(mcp_config.subprocess, "Popen") as popen:
            popen.return_value.pid = 4242
            res = mcp_config.launch_login_browser(
                Path(tmp), urls=["--gpu-launcher=/bin/sh", " https://www.linkedin.com/login ", "file:///etc/passwd", 7,
                                 "javascript:alert(1)", "HTTP://x.com"])
            self.assertEqual(res["urls"], ["https://www.linkedin.com/login", "HTTP://x.com"])
            cmd = popen.call_args.args[0]
            self.assertFalse([part for part in cmd if "gpu-launcher" in part or part.startswith(("file:", "javascript:"))])
            res = mcp_config.launch_login_browser(Path(tmp), urls=["--only-a-switch"])
            self.assertEqual(res["urls"], list(mcp_config.DEFAULT_LOGIN_URLS))


class TestDiscoveredAddressesAreChecked(ManagerCase):
    """Bug: LinkedIn and Kariyer.net search results kept any address the worker read off the page, such as
    javascript:, file: or this computer's own network, and the apply worker would open it later."""

    def test_only_public_web_addresses_are_kept(self) -> None:
        from core.playbooks import DISCOVER_RESULT_END, DISCOVER_RESULT_START

        jobs = [{"title": "Security Engineer", "company": c, "url": u} for c, u in (
            ("Good", "/jobs/view/4000000001/"), ("Abs", "https://www.linkedin.com/jobs/view/4000000002/"),
            ("Local", "http://127.0.0.1:8787/api/auto/autopilot"), ("Lan", "http://192.168.1.1/"),
            ("Script", "javascript:alert(1)"), ("File", "file:///etc/passwd"), ("Empty", ""))]
        body = json.dumps({"status": "ok", "jobs": jobs})
        self.mgr._run_claude_browser = lambda *a, **k: (0, f"{DISCOVER_RESULT_START}\n{body}\n{DISCOVER_RESULT_END}", "")
        res = self.mgr.discover_portal_sync("linkedin")
        self.assertEqual({j["company"]: j["url"] for j in res["jobs"]}, {
            "Good": "https://www.linkedin.com/jobs/view/4000000001/",
            "Abs": "https://www.linkedin.com/jobs/view/4000000002/",
            "Empty": "",
        })


class TestBrokenStateFilesDoNotCrash(ManagerCase):
    """Bug: data/career_pages.json or data/site_profiles.json holding valid JSON that is not an object crashed
    every page load and every autopilot round (AttributeError on .get)."""

    def test_career_pages(self) -> None:
        for content in ("[1, 2]", '{"pages": {"url": "x"}}', '"text"', "{broken"):
            with self.subTest(content):
                (self.root / "data" / "career_pages.json").write_text(content)
                self.assertEqual(self.mgr.career_pages(), [])
        self.mgr._run_claude_browser = lambda *a, **k: (1, "", "")
        self.assertTrue(self.mgr.add_career_page("https://firm.com/jobs")["ok"])
        self.idle()
        self.assertEqual([p["url"] for p in self.mgr.career_pages()], ["https://firm.com/jobs"])

    def test_site_profiles(self) -> None:
        for content in ("[1]", '{"linkedin": "x", "kariyer": null}'):
            with self.subTest(content):
                (self.root / "data" / "site_profiles.json").write_text(content)
                self.assertEqual(self.mgr.site_profiles()["linkedin"]["changes"], [])


class TestOddAgyEventsDoNotCrash(unittest.TestCase):
    """Bug: an `agy` event whose step_update or result was not an object raised AttributeError, so a finished
    run was reported as a crash instead of being read."""

    def test_skipped(self) -> None:
        from core import engine as ai

        out = "\n".join(json.dumps(e) for e in (
            {"event": "step_update", "step_update": "x"},
            {"event": "step_update", "step_update": None},
            {"event": "result", "result": ["no"]},
            {"event": "result", "result": {"status": "SUCCESS", "response": "done"}},
        ))
        res = ai.parse_agy_output(out, browser=True)
        self.assertEqual((res.status, res.text, res.violations), ("SUCCESS", "done", []))


class TestPreflightShowsTheRealDailyLimit(ManagerCase):
    """Bug: `cli.py preflight` showed max_per_day or 25, while auto-apply uses the autopilot limit, else
    max_per_day, else 50."""

    def test_same_number_as_auto_apply(self) -> None:
        import contextlib
        import io

        import cli

        self.cfg = {}
        self.mgr._save_autopilot(max_per_day=3)
        preflight = {"engine": {"ok": True, "signed_in": None, "label": "Claude Code", "path": "/x", "model": "sonnet"},
                     "npx": {"ok": True, "path": "/x"}, "browser": {"ok": True, "path": "/x"},
                     "browser_profile": {"has_cookies": True, "locked": False, "lock_reason": "", "path": "/x"},
                     "cvs": {"ok": True, "existing": 1, "total": 1, "missing": []}, "warnings": [], "ready": True}
        out = io.StringIO()
        with mock.patch.object(cli, "load_json", return_value={}), mock.patch.object(cli, "get_automation_cfg", return_value={}), \
                mock.patch.object(cli, "preflight_check", return_value=preflight), \
                mock.patch.object(cli, "build_auto_manager", return_value=self.mgr), contextlib.redirect_stdout(out):
            cli.cmd_preflight(self.db)
        self.assertIn("0 / 3 applied today", out.getvalue())


if __name__ == "__main__":
    unittest.main()
