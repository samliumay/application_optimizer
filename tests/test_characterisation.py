"""Characterisation tests: they pin down what the code does today, so it can be moved around safely.

They cover the gate tracker, the career-page address check, the autopilot settings check, how discovered
jobs are turned into database rows, the exact browser-worker command lines, the shape of the status JSON
and how the web server routes requests. Everything runs on fakes in temp folders.

    python3 -m unittest tests.test_characterisation
"""

from __future__ import annotations

from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest import mock
from urllib.error import HTTPError
from urllib.request import Request, urlopen

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import app as web_app
import cli
from core import auto_applier
from core.auto_applier import AutoApplyManager, _GateTracker, clean_page_url
from core.db import JobDB
from core.playbooks import DISCOVER_RESULT_END, DISCOVER_RESULT_START


def discover_reply(jobs: list, status: str = "ok") -> str:
    return f"{DISCOVER_RESULT_START}\n{json.dumps({'status': status, 'jobs': jobs})}\n{DISCOVER_RESULT_END}"


class TempManagerCase(unittest.TestCase):
    """An AutoApplyManager on a temp folder, with no real browser, engine or desktop popups."""

    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "data").mkdir()
        self.cv = self.root / "CV.pdf"
        self.cv.write_bytes(b"%PDF-1.4")
        self.db = JobDB(self.root / "data" / "applications.db")
        self.cfg: dict = {"max_per_day": 10}
        self.profile: dict = {"master_cv": str(self.cv)}
        self.mgr = AutoApplyManager(self.root, self.db, lambda: self.profile, {}, lambda: self.cfg, self.root / "qa.json")
        self.addCleanup(self.mgr.shutdown)
        for patcher in (
            mock.patch.object(AutoApplyManager, "_notify_desktop"),
            mock.patch("core.auto_applier.detect_cdp_endpoint", return_value=None),
            mock.patch("core.auto_applier.is_profile_locked", return_value=(False, "")),
            # No test may start a real program (claude, agy, a browser); tests that need one patch this again.
            mock.patch("core.auto_applier.subprocess.Popen", side_effect=AssertionError("a test tried to start a real process")),
            mock.patch("core.auto_applier.subprocess.run", side_effect=AssertionError("a test tried to run a real program")),
        ):
            patcher.start()
            self.addCleanup(patcher.stop)


class TestGateTrackerToday(unittest.TestCase):
    def test_a_login_wall_on_a_shared_session_portal_blocks_it_at_once(self) -> None:
        t = _GateTracker()
        t.record("linkedin", {"status": "paused_login"})
        self.assertEqual(t.blocked, {"linkedin": "paused_login"})

    def test_a_login_on_an_employer_site_reached_from_linkedin_does_not_count(self) -> None:
        t = _GateTracker()
        t.record("linkedin", {"status": "skipped", "gate": "paused_login", "gate_site": "jobs.firm.com"})
        self.assertEqual(t.gates, {})
        self.assertNotIn("linkedin", t.blocked)

    def test_other_sites_need_two_gates(self) -> None:
        t = _GateTracker()
        t.record("firm.com", {"status": "paused_captcha"})
        self.assertEqual(t.blocked, {})
        t.record("firm.com", {"status": "paused_captcha"})
        self.assertEqual(t.blocked, {"firm.com": "paused_captcha"})

    def test_dead_ends_and_unsent_jobs_block_with_no_progress(self) -> None:
        t = _GateTracker()
        for _ in range(3):
            t.record("lever", {"status": "already_applied", "steps": []})
        self.assertEqual(t.blocked, {"lever": "no_progress"})
        t = _GateTracker()
        for _ in range(4):
            t.record("ashby", {"status": "skipped", "gate": "paused_question", "steps": []})
        self.assertEqual(t.blocked, {})
        t.record("ashby", {"status": "skipped", "gate": "paused_question"})
        self.assertEqual(t.blocked, {"ashby": "no_progress"})

    def test_an_applied_job_resets_the_unsent_count(self) -> None:
        t = _GateTracker()
        for status in ("skipped", "skipped", "skipped", "skipped", "applied", "skipped"):
            t.record("lever", {"status": status, "steps": []})
        self.assertEqual(t.unsent["lever"], 1)

    def test_not_wanted_says_nothing_about_the_portal(self) -> None:
        t = _GateTracker()
        t.record("lever", {"status": "skipped", "gate": "not_wanted"})
        self.assertEqual((t.dead_ends, t.unsent, t.failures), ({}, {}, 0))

    def test_only_workers_that_died_without_an_answer_count_as_failures(self) -> None:
        t = _GateTracker()
        t.record("lever", {"status": "failed", "steps": ["x"]})
        self.assertEqual(t.failures, 0)
        t.record("lever", {"status": "failed", "error_message": "boom"})
        t.record("lever", {"status": "paused_unverified", "error_message": "lost"})
        self.assertEqual((t.failures, t.last_error, t.broken), (2, "lost", False))
        t.record("lever", {"status": "failed"})
        self.assertTrue(t.broken)
        t.record("lever", {"status": "applied"})
        self.assertEqual(t.failures, 0)

    def test_a_used_up_limit_breaks_the_round(self) -> None:
        t = _GateTracker()
        t.record("lever", {"status": "cancelled", "limit": "The Claude limit is used up."})
        self.assertTrue(t.broken)
        self.assertEqual((t.limit, t.last_error), ("The Claude limit is used up.",) * 2)


class TestCareerPageAddress(unittest.TestCase):
    def test_accepted(self) -> None:
        self.assertEqual(clean_page_url("firm.com/careers"), "https://firm.com/careers")
        self.assertEqual(clean_page_url("  http://jobs.firm.com.tr/#/open  "), "http://jobs.firm.com.tr/#/open")
        self.assertEqual(clean_page_url("https://firm.com:8443/x"), "https://firm.com:8443/x")

    def test_refused(self) -> None:
        for bad in (None, "", "localhost", "http://localhost/", "https://127.0.0.1/", "http://[::1]/", "http://10.0.0.1/",
                    "http://box.local/", "http://db.internal/", "http://my.localhost/", "ftp://firm.com/", "https://u@firm.com/",
                    "https://firm.com/a b", "https://firm", "https://firm.com/" + "a" * 1000, "http://[fe80::1]/",
                    "https://firm.123/"):
            with self.subTest(bad):
                with self.assertRaises(ValueError):
                    clean_page_url(bad)


class TestAutopilotSettingsCheck(unittest.TestCase):
    clean = staticmethod(AutoApplyManager._clean_autopilot_settings)

    def test_good_settings(self) -> None:
        self.assertEqual(
            self.clean({"min_score": "70", "interval_hours": 2, "discover": False, "region": "turkey",
                        "sources": [" LinkedIn ", ""], "unknown": 1}),
            {"min_score": 70, "interval_hours": 2, "discover": False, "region": "turkey", "sources": ["linkedin"]},
        )

    def test_bad_settings(self) -> None:
        for bad in ({"min_score": 101}, {"min_score": "x"}, {"interval_hours": 0}, {"max_per_company": 51},
                    {"discover": "yes"}, {"region": "eu"}, {"sources": "linkedin"}, {"sources": [1]}):
            with self.subTest(bad):
                with self.assertRaises(ValueError):
                    self.clean(bad)


class TestDiscoveredJobsToday(TempManagerCase):
    def discover(self, portal: str, jobs: list, url: str = "", **kw) -> dict:
        self.mgr._run_claude_browser = lambda prompt, screenshot_dir, engine="", timeout=None: (0, discover_reply(jobs), "")
        return self.mgr.discover_portal_sync(portal=portal, query_url=url, query_name="Q", **kw)

    def test_external_ids(self) -> None:
        make = auto_applier._make_discover_external_id
        self.assertEqual(make("linkedin", "https://www.linkedin.com/jobs/view/4012345678/", "A", "B"), "linkedin:4012345678")
        self.assertEqual(make("kariyer", "https://www.kariyer.net/is-ilani/x-1234567", "A", "B"), "kariyer:1234567")
        self.assertRegex(make("Career_Page", "https://Firm.com/J", "A", "B"), r"^career_page:[0-9a-f]{16}$")
        self.assertEqual(make("career_page", "https://Firm.com/J", "A", "B"), make("career_page", "https://firm.com/j", "X", "Y"))
        self.assertNotEqual(make("", "", "A", "B"), make("", "", "A", "C"))

    def test_linkedin_rows(self) -> None:
        res = self.discover("linkedin", [
            {"title": "Security Engineer", "company": "Firm", "location": "Berlin, Germany", "url": "/jobs/view/4012345678/",
             "description_snippet": "SIEM", "easy_apply": True},
            {"title": "Sales Manager", "company": "Firm", "url": "/jobs/view/4012345679/"},
            {"title": "Software Engineer", "location": "EMEA Remote", "url": "https://www.linkedin.com/jobs/view/4012345680/"},
            {"title": "Software Engineer", "location": "EMEA Remote", "url": "https://www.linkedin.com/jobs/view/4012345680/"},
            "junk",
            {"title": "", "url": "/jobs/view/1"},
        ])
        self.assertTrue(res["ok"], res)
        self.assertEqual((res["inserted"], res["updated"], res["portal"], res["query_name"]), (2, 0, "linkedin", "Q"))
        first, second = res["jobs"]
        self.assertEqual(
            {k: first[k] for k in ("external_id", "company", "ats", "title", "location", "region", "url", "description", "easy_apply")},
            {"external_id": "linkedin:4012345678", "company": "Firm", "ats": "linkedin", "title": "Security Engineer",
             "location": "Berlin, Germany", "region": "Global", "url": "https://www.linkedin.com/jobs/view/4012345678/",
             "description": "[Easy Apply] SIEM", "easy_apply": True},
        )
        self.assertTrue({"score", "track", "tier", "cv_path", "reasons"} <= set(first))
        self.assertEqual((second["company"], second["region"], second["description"]),
                         ("Linkedin Employer", "EU", "Discovered via Q (linkedin)."))
        self.assertEqual(self.mgr.get_status()["last_discover_result"]["count"], 2)

    def test_kariyer_rows_are_in_turkey(self) -> None:
        res = self.discover("kariyer", [{"title": "Yazılım Mühendisi", "company": "Firm", "url": "/is-ilani/firm-yazilim-1234567"}])
        (job,) = res["jobs"]
        self.assertEqual((job["location"], job["region"], job["tier"], job["url"]),
                         ("Turkey", "TR", "general", "https://www.kariyer.net/is-ilani/firm-yazilim-1234567"))

    def test_career_page_rows(self) -> None:
        url = "https://www.firm.com.tr/kariyer"
        res = self.discover("career_page", [
            {"title": "Destek Uzmanı", "location": "İstanbul", "url": "/kariyer/1", "easy_apply": True},
            {"title": "A", "url": url}, {"title": "B", "url": ""},
            {"title": "Trap", "url": "http://127.0.0.1/x"},
        ], url=url, max_jobs=40)
        jobs = res["jobs"]
        self.assertEqual([j["title"] for j in jobs], ["Destek Uzmanı", "A", "B"])
        self.assertEqual({j["company"] for j in jobs}, {"www.firm.com.tr"})
        self.assertEqual({j["easy_apply"] for j in jobs}, {False})
        self.assertEqual(jobs[0]["url"], "https://www.firm.com.tr/kariyer/1")
        self.assertEqual(jobs[0]["region"], "TR")
        self.assertEqual(len({j["external_id"] for j in jobs}), 3)

    def test_failures(self) -> None:
        self.mgr._run_claude_browser = lambda *a, **k: (1, "nothing", "")
        res = self.mgr.discover_portal_sync("linkedin")
        self.assertEqual((res["ok"], res["status"], res["inserted"], res["jobs"], res["limit"]), (False, "failed", 0, [], ""))
        self.mgr._run_claude_browser = lambda *a, **k: (0, discover_reply([], "paused_captcha"), "")
        self.assertEqual(self.mgr.discover_portal_sync("linkedin")["status"], "paused_captcha")
        self.mgr._run_claude_browser = lambda *a, **k: (_ for _ in ()).throw(RuntimeError("no browser"))
        self.assertEqual(self.mgr.discover_portal_sync("linkedin")["error"], "no browser")


class TestWorkerCommandsToday(TempManagerCase):
    def run_worker(self, engine: str) -> list[str]:
        shots = self.root / "data" / "screenshots" / "run_1"
        with (
            mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.subprocess.Popen") as popen,
        ):
            popen.return_value.communicate.return_value = ("out", "err")
            popen.return_value.returncode = 0
            self.assertEqual(self.mgr._run_claude_browser("PROMPT", shots, engine), (0, "out", "err"))
        self.assertEqual(popen.call_args.kwargs["cwd"], str(shots))
        self.assertTrue(popen.call_args.kwargs["start_new_session"])
        return popen.call_args.args[0]

    def test_playwright_worker(self) -> None:
        cmd = self.run_worker("playwright_mcp")
        self.assertEqual(cmd, [
            "/usr/bin/claude", "-p", "--model", "sonnet", "--mcp-config", str(self.root / "data" / "playwright_mcp_config.json"),
            "--strict-mcp-config", "--tools", "", "--allowedTools", "mcp__playwright__*", "--permission-mode", "dontAsk",
            "--no-session-persistence",
        ])

    def test_chrome_worker_keeps_dont_ask_and_no_built_in_tools(self) -> None:
        cmd = self.run_worker("chrome")
        for flag, value in (("--tools", ""), ("--allowedTools", "mcp__claude-in-chrome__*"), ("--permission-mode", "dontAsk")):
            self.assertEqual(cmd[cmd.index(flag) + 1], value)
        self.assertIn("--chrome", cmd)
        self.assertIn("--no-session-persistence", cmd)

    def test_timeout(self) -> None:
        import subprocess
        shots = self.root / "data" / "screenshots" / "run_1"
        with (
            mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.subprocess.Popen") as popen,
        ):
            popen.return_value.communicate.side_effect = [subprocess.TimeoutExpired("claude", 1), ("late", "")]
            popen.return_value.poll.return_value = 0
            rc, text, err = self.mgr._run_claude_browser("PROMPT", shots, timeout=7)
        self.assertEqual((rc, text), (124, "late"))
        self.assertIn("Timed out after 7s", err)


class TestStatusShapes(TempManagerCase):
    def test_status_keys(self) -> None:
        with mock.patch("core.auto_applier.preflight_check", return_value={"ready": True}):
            status = self.mgr.get_status()
        self.assertEqual(set(status), {
            "running", "apply_running", "discover_running", "stop_requested", "mode", "engine", "current_job",
            "current_run_id", "processed_in_batch", "max_in_batch", "last_event", "profile_task", "reading_page",
            "last_discover_result", "applied_today", "max_per_day", "preflight", "paused_runs", "autopilot",
        })
        self.assertEqual(set(status["autopilot"]), {
            "enabled", "min_score", "kariyer_min_score", "sources", "only_shortlisted", "easy_apply_first", "region",
            "interval_hours", "max_per_day", "max_per_company", "discover", "prepare_nato", "phase", "next_cycle_at",
            "blocked_portals",
        })
        self.assertEqual((status["mode"], status["engine"], status["last_event"]), ("draft_and_pause", "playwright_mcp", "Idle"))

    def test_daily_cap(self) -> None:
        self.assertEqual(self.mgr.daily_cap(), 10)
        self.mgr._save_autopilot(max_per_day=3)
        self.assertEqual(self.mgr.daily_cap(), 3)
        self.cfg = {}
        self.mgr._save_autopilot(max_per_day=0)
        self.assertEqual(self.mgr.daily_cap(), 50)

    def test_automation_defaults_fill_in_missing_keys(self) -> None:
        self.cfg = {"model": "opus"}
        cfg = self.mgr._get_automation_cfg()
        self.assertEqual((cfg["model"], cfg["apply_timeout_seconds"], cfg["default_mode"]), ("opus", 420, "draft_and_pause"))


class TestAutomationConfigFiles(unittest.TestCase):
    """app.py and cli.py read the same settings: the profile's `automation` block, then config/automation.json."""

    PROFILE = {"automation": {"browser_executable": "/opt/brave", "cooldown_min_sec": 1, "cooldown_max_sec": 2,
                              "claude_timeout_sec": 3, "model": "haiku"}}

    def test_both_entry_points_merge_the_same_way(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "automation.json").write_text(json.dumps({"model": "opus", "ai_engine": "claude"}))
            expected = {"browser_executable": "/opt/brave", "cooldown_min_sec": 1, "cooldown_max_sec": 2, "claude_timeout_sec": 3,
                        "model": "opus", "preferred_browser": "/opt/brave", "cooldown_min": 1, "cooldown_max": 2,
                        "apply_timeout_seconds": 3, "ai_engine": "claude"}
            with mock.patch.object(cli, "CONFIG_DIR", Path(tmp)):
                self.assertEqual(cli.get_automation_cfg(self.PROFILE), expected)
            with mock.patch.object(web_app, "CONFIG_DIR", Path(tmp)), mock.patch.object(web_app.STATE, "profile", self.PROFILE):
                self.assertEqual(web_app.STATE.get_automation_cfg(), expected)
            (Path(tmp) / "automation.json").write_text("not json")
            with mock.patch.object(cli, "CONFIG_DIR", Path(tmp)):
                self.assertEqual(cli.get_automation_cfg({"automation": "x"}), {})


class TestRoutesToday(unittest.TestCase):
    """The web server's routes, with the manager replaced by a mock so nothing real starts."""

    @classmethod
    def setUpClass(cls) -> None:
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), web_app.OptimizerHandler)
        cls.port = cls.server.server_address[1]
        threading.Thread(target=cls.server.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()

    def setUp(self) -> None:
        patcher = mock.patch.object(web_app.STATE, "auto")
        self.auto = patcher.start()
        self.addCleanup(patcher.stop)
        ready = mock.patch.object(web_app, "setup_problem", return_value="")
        ready.start()
        self.addCleanup(ready.stop)

    def call(self, path: str, body: dict | None = None) -> tuple[int, dict]:
        data = None if body is None else json.dumps(body).encode()
        try:
            with urlopen(Request(f"http://127.0.0.1:{self.port}{path}", data=data), timeout=10) as r:
                return r.status, json.loads(r.read())
        except HTTPError as err:
            with err:
                return err.code, json.loads(err.read())

    def test_get_shapes(self) -> None:
        self.auto.get_status.return_value = {"reading_page": "https://firm.com", "profile_task": "LinkedIn"}
        self.auto.career_pages.return_value = [{"url": "https://firm.com"}]
        self.auto.site_profiles.return_value = {"linkedin": {}}
        self.assertEqual(self.call("/api/career-pages"), (200, {"pages": [{"url": "https://firm.com"}], "reading": "https://firm.com"}))
        self.assertEqual(self.call("/api/profile/sites"), (200, {"sites": {"linkedin": {}}, "running": "LinkedIn"}))
        for path, keys in (("/api/applications", {"jobs"}), ("/api/human", {"jobs"}), ("/api/auto/runs", {"runs", "paused_runs"}),
                           ("/api/jobs", {"jobs", "stats"}), ("/api/stats", None), ("/api/summary", None)):
            with self.subTest(path):
                code, body = self.call(path)
                self.assertEqual(code, 200)
                if keys:
                    self.assertEqual(set(body), keys)
        self.assertEqual(self.call("/api/auto/runs?status=nonsense")[0], 400)
        self.assertEqual(self.call("/api/nope"), (404, {"error": "Not found"}))

    def test_post_routes_call_the_manager(self) -> None:
        self.auto.stop_queue.return_value = {"ok": True, "stop_requested": True}
        self.assertEqual(self.call("/api/auto/stop-queue", {"force": True}), (200, {"ok": True, "stop_requested": True}))
        self.auto.stop_queue.assert_called_with(force=True)

        self.auto.remove_career_page.return_value = {"ok": True}
        self.assertEqual(self.call("/api/career-pages/remove", {"url": "https://firm.com"}), (200, {"ok": True}))
        self.auto.add_career_page.return_value = {"ok": False, "error": "bad"}
        self.assertEqual(self.call("/api/career-pages", {"url": "x", "apply_all": True})[0], 400)
        self.auto.add_career_page.assert_called_with("x", True)

        self.auto.autopilot_state.return_value = {"enabled": True}
        self.auto.configure_autopilot.return_value = {"ok": True}
        self.assertEqual(self.call("/api/auto/autopilot", {"settings": {"min_score": 70}, "enabled": True}),
                         (200, {"ok": True, "autopilot": {"enabled": True}}))
        self.auto.configure_autopilot.assert_called_with({"min_score": 70})
        self.auto.start_autopilot.assert_called_once()
        self.assertEqual(self.call("/api/auto/autopilot", {"settings": 1})[0], 400)

        self.assertEqual(self.call("/api/auto/apply-one", {"job_id": "x"})[0], 400)
        self.assertEqual(self.call("/api/auto/resume", {})[0], 400)
        self.auto.resume_run.return_value = {"ok": False, "error": "Run 1 is already running or queued."}
        code, body = self.call("/api/auto/resume", {"run_id": 1, "action": "skip"})
        self.assertEqual((code, set(body)), (409, {"ok", "error", "stats"}))
        self.auto.resume_run.assert_called_with(run_id=1, human_answer="", save_to_qa=True, action="skip", mode_override="")

    def test_discover_presets(self) -> None:
        presets = {"kariyer_queries": [{"name": "A", "url": "https://kariyer.net/a"}, {"name": "B", "url": "https://kariyer.net/b"}]}
        self.auto.discover_portal_async.return_value = {"ok": True, "started": True}
        with mock.patch.object(web_app.STATE, "companies", presets):
            self.assertEqual(self.call("/api/auto/discover", {"query_index": 1}), (200, {"ok": True, "started": True}))
            self.auto.discover_portal_async.assert_called_with(
                portal="kariyer", query_url="https://kariyer.net/b", query_name="B", max_jobs=15, engine="playwright_mcp")
            self.call("/api/auto/discover", {"query_name": "A"})
            self.assertEqual(self.auto.discover_portal_async.call_args.kwargs["query_url"], "https://kariyer.net/a")
            self.auto.discover_portal_async.return_value = {"ok": False, "error": "Another browser automation task is already running."}
            self.assertEqual(self.call("/api/auto/discover", {"portal": "linkedin"})[0], 409)

    def test_every_route_is_still_there(self) -> None:
        self.assertEqual(set(web_app.GET_ROUTES), {
            "/", "/index.html", "/api/meta", "/api/profile", "/api/career-pages", "/api/profile/sites", "/api/summary",
            "/api/applications", "/api/stats", "/api/jobs", "/api/export.csv", "/api/cv/view", "/api/auto/status",
            "/api/human", "/api/auto/runs", "/api/auto/screenshot"})
        self.assertEqual(set(web_app.POST_ROUTES), {
            "/api/profile", "/api/profile/cv", "/api/profile/read-cv", "/api/profile/sites/check", "/api/profile/sites/fill",
            "/api/career-pages", "/api/career-pages/read", "/api/career-pages/remove", "/api/harvest", "/api/jobs/manual",
            "/api/settings/engine", "/api/auto/login-browser", "/api/auto/autopilot", "/api/auto/clear-history",
            "/api/auto/apply-one", "/api/auto/start-queue", "/api/auto/stop-queue", "/api/auto/resume", "/api/auto/discover"})
        for name in (*web_app.GET_ROUTES.values(), *web_app.POST_ROUTES.values()):
            self.assertTrue(callable(getattr(web_app.OptimizerHandler, name)), name)

    def test_job_actions(self) -> None:
        self.assertEqual(self.call("/api/jobs/999999999/update", {}), (404, {"error": "Job not found"}))
        self.assertEqual(self.call("/api/jobs/abc/update", {})[0], 400)
        self.assertEqual(self.call("/api/jobs/999999999/x/y", {}), (404, {"error": "Not found"}))

    def test_setup_problem_blocks_only_actions_that_apply(self) -> None:
        with mock.patch.object(web_app, "setup_problem", return_value="Fill in About you first."):
            self.assertEqual(self.call("/api/auto/apply-one", {"job_id": 1}), (400, {"ok": False, "error": "Fill in About you first."}))
            self.assertEqual(self.call("/api/auto/autopilot", {"enabled": True})[0], 400)
            self.auto.resume_run.return_value = {"ok": True}
            self.assertEqual(self.call("/api/auto/resume", {"run_id": 1, "action": "skip"})[0], 200)
            self.auto.stop_queue.return_value = {"ok": True}
            self.auto.autopilot_state.return_value = {"enabled": False}
            self.assertEqual(self.call("/api/auto/autopilot", {"enabled": False})[0], 200)


if __name__ == "__main__":
    unittest.main()
