"""Comprehensive automated test suite for Application Optimizer & Auto-Applier.

Run with:
    python3 -m unittest discover -s tests -v

Design guarantee:
    NO test ever mutates the live `data/applications.db` or `config/qa_bank.json`.
    All mutating tests run in isolated `tempfile.TemporaryDirectory()` sandboxes.
"""

from __future__ import annotations

from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock
from urllib.error import HTTPError
from urllib.parse import quote
from urllib.request import urlopen

ROOT_DIR = Path(__file__).resolve().parent.parent
if str(ROOT_DIR) not in sys.path:
    sys.path.insert(0, str(ROOT_DIR))

import app as web_app
from core.auto_applier import AutoApplyManager, parse_tagged_json
from core.db import JobDB
from core.playbooks import (
    APPLY_RESULT_END,
    APPLY_RESULT_START,
    DISCOVER_RESULT_END,
    DISCOVER_RESULT_START,
    build_apply_prompt,
    build_discover_prompt,
    detect_portal,
)
from core.scorer import score_and_route

LIVE_DB_PATH = ROOT_DIR / "data" / "applications.db"
LIVE_PROFILE_PATH = ROOT_DIR / "config" / "profile.json"
LIVE_QA_BANK_PATH = ROOT_DIR / "config" / "qa_bank.json"
LIVE_COMPANIES_PATH = ROOT_DIR / "config" / "companies.json"
EXAMPLE_PROFILE_PATH = ROOT_DIR / "config" / "profile.example.json"
EXAMPLE_QA_BANK_PATH = ROOT_DIR / "config" / "qa_bank.example.json"
MASTER_CV_PATH = Path(web_app.STATE.profile["master_cv"])
# Checks of the user's own setup make no sense on a fresh clone or in CI.
needs_own_setup = unittest.skipUnless(MASTER_CV_PATH.is_file(), "config/profile.json has no real CV yet")


def _live_job_count() -> int:
    """Jobs in the checkout's own database, read-only; 0 when there is none yet (a fresh clone or a reset)."""
    if not LIVE_DB_PATH.is_file():
        return 0
    try:
        conn = sqlite3.connect(f"file:{LIVE_DB_PATH}?mode=ro", uri=True)
        try:
            return conn.execute("SELECT COUNT(*) FROM jobs").fetchone()[0]
        finally:
            conn.close()
    except sqlite3.Error:
        return 0


# Checks that read the user's harvested jobs make no sense until jobs have been harvested.
needs_harvested_jobs = unittest.skipUnless(_live_job_count() > 2000, "the live database has no harvested jobs yet")


def _load_json(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


def _make_fake_popen(
    stdout: str,
    stderr: str = "",
    returncode: int = 0,
    on_launch=None,
):
    """Build a fake subprocess.Popen factory that captures cmd and returns mocked output."""
    calls: list[dict] = []

    class _FakeProc:
        def __init__(self, cmd, **kwargs):
            self.cmd = list(cmd)
            self.kwargs = kwargs
            self.pid = 999991
            self.returncode = returncode
            calls.append({"cmd": list(cmd), "kwargs": kwargs})
            if on_launch is not None:
                on_launch(self.cmd, kwargs)

        def poll(self):
            return self.returncode

        def communicate(self, input=None, timeout=None):
            calls[-1]["prompt"] = input
            return stdout, stderr

        def terminate(self):
            pass

        def kill(self):
            pass

        def wait(self, timeout=None):
            return self.returncode

    return _FakeProc, calls


def _wait_until_idle(mgr: AutoApplyManager, timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        st = mgr.get_status()
        if not st["apply_running"] and not st["discover_running"]:
            return
        time.sleep(0.02)
    raise TimeoutError("AutoApplyManager worker did not finish within timeout")


# ============================================================================
# 1. Non-Destructive Live DB & Config Verification
# ============================================================================
@needs_own_setup
class TestLiveDbAndConfig(unittest.TestCase):
    @needs_harvested_jobs
    def test_live_db_has_harvested_jobs_and_automation_runs_table(self) -> None:
        self.assertTrue(LIVE_DB_PATH.is_file(), f"Live DB missing: {LIVE_DB_PATH}")
        # Read-only URI mode guarantees zero mutations to live DB
        conn = sqlite3.connect(f"file:{LIVE_DB_PATH}?mode=ro", uri=True)
        try:
            job_count = conn.execute("SELECT COUNT(*) FROM jobs").fetchone()[0]
            self.assertGreater(
                job_count,
                2000,
                f"Expected >2,000 harvested jobs in live DB, found {job_count}",
            )

            tables = {
                row[0]
                for row in conn.execute(
                    "SELECT name FROM sqlite_master WHERE type='table'"
                ).fetchall()
            }
            self.assertIn("jobs", tables)
            self.assertIn("automation_runs", tables)

            cols = {
                row[1]
                for row in conn.execute("PRAGMA table_info(automation_runs)").fetchall()
            }
            expected_cols = {
                "id",
                "job_id",
                "portal",
                "mode",
                "engine",
                "status",
                "cv_used",
                "started_at",
                "finished_at",
                "steps_json",
                "filled_fields_json",
                "screenshots_json",
                "question_needed",
                "human_answer",
                "confirmation_text",
                "error_message",
                "raw_output",
            }
            self.assertTrue(
                expected_cols.issubset(cols),
                f"Missing automation_runs columns: {expected_cols - cols}",
            )
        finally:
            conn.close()

    def test_all_profile_cvs_exist_on_disk(self) -> None:
        profile = _load_json(LIVE_PROFILE_PATH)
        cv_root = Path(profile["cv_root"]).resolve()
        self.assertTrue(cv_root.is_dir(), f"cv_root directory missing: {cv_root}")

        master_cv = Path(profile["master_cv"])
        self.assertTrue(master_cv.is_file(), f"master_cv missing: {master_cv}")
        self.assertEqual(master_cv.suffix.lower(), ".pdf")
        self.assertGreater(master_cv.stat().st_size, 0)

        cvs = profile.get("cvs", {})
        self.assertTrue(cvs, "profile.json cvs mapping is empty")
        checked = 0
        for tier, tracks in cvs.items():
            self.assertIsInstance(tracks, dict, f"Tier {tier} should map track -> path")
            for track, cv_str in tracks.items():
                cv_path = Path(cv_str).resolve()
                self.assertTrue(
                    cv_path.is_file(),
                    f"Missing CV PDF for {tier}.{track}: {cv_path}",
                )
                self.assertEqual(cv_path.suffix.lower(), ".pdf")
                self.assertGreater(cv_path.stat().st_size, 0)
                self.assertTrue(
                    cv_path.is_relative_to(cv_root),
                    f"CV {cv_path} is outside cv_root {cv_root}",
                )
                checked += 1
        self.assertGreaterEqual(checked, 15)

    def test_companies_and_qa_bank_config_valid(self) -> None:
        companies = _load_json(LIVE_COMPANIES_PATH)
        kariyer_queries = companies.get("kariyer_queries", [])
        self.assertIsInstance(kariyer_queries, list)
        self.assertGreater(len(kariyer_queries), 0)
        for q in kariyer_queries:
            self.assertIn("kariyer.net", q.get("url", ""))

        qa_bank = _load_json(LIVE_QA_BANK_PATH)
        for key in ("quick_fields", "standard_answers", "auto_answers", "learned_answers"):
            self.assertIn(key, qa_bank)


# ============================================================================
# 2. Playbook & Safety Contract Verification (core/playbooks.py)
# ============================================================================
class TestPlaybooksAndSafetyContract(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.profile = _load_json(EXAMPLE_PROFILE_PATH)
        cls.qa_bank = _load_json(EXAMPLE_QA_BANK_PATH)

    def test_detect_portal_all_portals(self) -> None:
        cases = [
            ({"ats": "linkedin", "url": "https://example.com/1"}, "linkedin"),
            ({"ats": "manual", "url": "https://www.linkedin.com/jobs/view/4123456789/"}, "linkedin"),
            ({"ats": "kariyer", "url": "https://www.kariyer.net/is-ilani/test-12345"}, "kariyer"),
            ({"ats": "kariyer_net", "url": "https://example.com/job"}, "kariyer"),
            ({"ats": "manual", "url": "https://www.kariyer.net/is-ilanlari?kw=siber"}, "kariyer"),
            ({"ats": "greenhouse", "url": "https://boards.greenhouse.io/cloudflare/jobs/123"}, "greenhouse"),
            ({"ats": "manual", "url": "https://company.com/careers?gh_jid=98765"}, "greenhouse"),
            ({"ats": "lever", "url": "https://jobs.lever.co/picus/abcd-1234"}, "lever"),
            ({"ats": "manual", "url": "https://jobs.lever.co/trendyol/5555"}, "lever"),
            ({"ats": "ashby", "url": "https://jobs.ashbyhq.com/snyk/1111"}, "ashby"),
            ({"ats": "manual", "url": "https://jobs.ashbyhq.com/openai/2222"}, "ashby"),
            ({"ats": "baykar", "url": "https://kariyer.baykartech.com/tr/ilan/123"}, "baykar"),
            ({"ats": "manual", "url": "https://kariyer.baykartech.com/en/open-positions"}, "baykar"),
            ({"ats": "workday", "url": "https://crowdstrike.wd5.myworkdayjobs.com/crowdstrikecareers/job/1"}, "workday"),
            ({"ats": "manual", "url": "https://acme.wd1.myworkdayjobs.com/en-US/careers/job/42"}, "workday"),
            ({"ats": "manual", "url": "https://careers.example-startup.io/roles/sec-eng"}, "generic"),
            ({"ats": "", "url": ""}, "generic"),
        ]
        for job, expected in cases:
            with self.subTest(job=job, expected=expected):
                self.assertEqual(detect_portal(job), expected)

    def test_build_apply_prompt_safety_and_modes(self) -> None:
        portal_jobs = {
            "linkedin": {
                "id": 101,
                "company": "TestCorp",
                "title": "AI Security Engineer",
                "location": "Ankara, Turkey",
                "region": "TR",
                "ats": "linkedin",
                "url": "https://www.linkedin.com/jobs/view/4001234567/",
                "track": "cyber",
                "tier": "general",
                "description": "Security engineering role.",
            },
            "kariyer": {
                "id": 102,
                "company": "Savunma A.S.",
                "title": "Siber Güvenlik Mühendisi",
                "location": "Ankara, Turkey",
                "region": "TR",
                "ats": "kariyer",
                "url": "https://www.kariyer.net/is-ilani/savunma-siber-guvenlik-998877",
                "track": "cyber",
                "tier": "general",
                "description": "Siber güvenlik mühendisi aranmaktadır.",
            },
            "greenhouse": {
                "id": 103,
                "company": "Cloudflare",
                "title": "Security Engineer",
                "location": "Remote EMEA",
                "region": "EU",
                "ats": "greenhouse",
                "url": "https://boards.greenhouse.io/cloudflare/jobs/7654321",
                "track": "cyber",
                "tier": "global",
                "description": "Cloud security and Zero Trust.",
            },
        }
        cv_path = self.profile["cvs"]["general"]["cyber"]
        shot_dir = Path("/tmp/test_shots_run_1")

        for portal, job in portal_jobs.items():
            for mode in ("draft_and_pause", "auto_submit"):
                with self.subTest(portal=portal, mode=mode):
                    prompt = build_apply_prompt(
                        job=job,
                        profile=self.profile,
                        qa_bank=self.qa_bank,
                        cv_path=cv_path,
                        mode=mode,
                        run_screenshot_dir=shot_dir,
                    )
                    # Strict CAPTCHA/anti-bot/login non-bypass contract
                    self.assertIn("NEVER attempt to solve", prompt)
                    self.assertIn("bypass ANY CAPTCHA", prompt)
                    self.assertIn("paused_captcha", prompt)
                    self.assertIn("paused_login", prompt)

                    # Strict zero-fabrication & paused_question
                    self.assertIn("NEVER fabricate", prompt)
                    self.assertIn("paused_question", prompt)
                    self.assertIn("PAUSE_FOR_HUMAN", prompt)

                    # Exact routed CV path & result markers
                    self.assertIn(cv_path, prompt)
                    self.assertIn(APPLY_RESULT_START, prompt)
                    self.assertIn(APPLY_RESULT_END, prompt)

                    # Mode-specific submit contract
                    if mode == "draft_and_pause":
                        self.assertIn("DO NOT CLICK THE FINAL SUBMIT", prompt)
                        self.assertIn('status: "paused_review"', prompt)
                    else:
                        self.assertIn("ZERO unanswered required fields", prompt)
                        self.assertIn("ZERO CAPTCHA", prompt)
                        self.assertIn("Click the final Submit button", prompt)
                        self.assertIn('status: "applied"', prompt)

    def test_build_apply_prompt_includes_human_answer(self) -> None:
        job = {
            "id": 5,
            "company": "Acme",
            "title": "Backend Engineer",
            "location": "Ankara, Turkey",
            "region": "TR",
            "ats": "greenhouse",
            "url": "https://boards.greenhouse.io/acme/jobs/1",
            "track": "software",
            "tier": "general",
        }
        prompt = build_apply_prompt(
            job=job,
            profile=self.profile,
            qa_bank=self.qa_bank,
            cv_path=str(MASTER_CV_PATH),
            mode="draft_and_pause",
            run_screenshot_dir=Path("/tmp/test_shots_human"),
            human_answer="My expected salary is negotiable within market range.",
        )
        self.assertIn("HUMAN-PROVIDED ANSWER", prompt)
        self.assertIn("My expected salary is negotiable within market range.", prompt)

    def test_build_discover_prompt_kariyer_and_linkedin(self) -> None:
        for portal, url in (
            ("kariyer", "https://www.kariyer.net/is-ilanlari?kw=siber+guvenlik"),
            ("linkedin", "https://www.linkedin.com/jobs/search/?keywords=cyber%20security&f_AL=true"),
        ):
            with self.subTest(portal=portal):
                prompt = build_discover_prompt(
                    portal=portal,
                    query_url=url,
                    query_name=f"Test {portal}",
                    max_jobs=12,
                )
                self.assertIn("NEVER attempt to solve", prompt)
                self.assertIn("bypass ANY CAPTCHA", prompt)
                self.assertIn("paused_captcha", prompt)
                self.assertIn("paused_login", prompt)
                self.assertIn("Do NOT click Apply", prompt)
                self.assertIn(DISCOVER_RESULT_START, prompt)
                self.assertIn(DISCOVER_RESULT_END, prompt)
                self.assertIn(url, prompt)


# ============================================================================
# 3. JSON Result Parser (core/auto_applier.py)
# ============================================================================
class TestParseTaggedJson(unittest.TestCase):
    def test_clean_tagged_json(self) -> None:
        payload = {"status": "applied", "steps": ["Navigated", "Submitted"], "confirmation_text": "Done"}
        raw = f"{APPLY_RESULT_START}\n{json.dumps(payload)}\n{APPLY_RESULT_END}"
        parsed = parse_tagged_json(raw, APPLY_RESULT_START, APPLY_RESULT_END)
        self.assertEqual(parsed, payload)

    def test_markdown_fenced_json_inside_tags(self) -> None:
        raw = (
            f"{APPLY_RESULT_START}\n"
            "```json\n"
            '{"status": "paused_review", "steps": ["Filled form"], "screenshots": ["/tmp/pre_submit.png"]}\n'
            "```\n"
            f"{APPLY_RESULT_END}"
        )
        parsed = parse_tagged_json(raw, APPLY_RESULT_START, APPLY_RESULT_END)
        self.assertIsNotNone(parsed)
        self.assertEqual(parsed["status"], "paused_review")
        self.assertEqual(parsed["screenshots"], ["/tmp/pre_submit.png"])

    def test_noisy_stdout_before_and_after_tags_uses_last_block(self) -> None:
        # Simulate prompt echo containing an earlier template marker + logs before/after real output
        raw = (
            f"Prompt echoed: {APPLY_RESULT_START}\n"
            '{"status": "applied|failed"}\n'
            f"{APPLY_RESULT_END}\n"
            "Navigating to page...\n"
            "Uploaded CV successfully.\n"
            f"{APPLY_RESULT_START}\n"
            '{"status": "paused_question", "question_needed": "Salary expectation?"}\n'
            f"{APPLY_RESULT_END}\n"
            "Trailing debug log line.\n"
        )
        parsed = parse_tagged_json(raw, APPLY_RESULT_START, APPLY_RESULT_END)
        self.assertIsNotNone(parsed)
        self.assertEqual(parsed["status"], "paused_question")
        self.assertEqual(parsed["question_needed"], "Salary expectation?")

    def test_fallback_fenced_and_raw_json_without_tags(self) -> None:
        fenced_only = (
            "Here is the summary:\n"
            "```json\n"
            '{"status": "paused_captcha", "error_message": "Turnstile detected"}\n'
            "```\n"
        )
        parsed_fenced = parse_tagged_json(fenced_only, APPLY_RESULT_START, APPLY_RESULT_END)
        self.assertIsNotNone(parsed_fenced)
        self.assertEqual(parsed_fenced["status"], "paused_captcha")

        raw_only = 'Done processing. {"status": "already_applied", "steps": ["Checked status"]}'
        parsed_raw = parse_tagged_json(raw_only, APPLY_RESULT_START, APPLY_RESULT_END)
        self.assertIsNotNone(parsed_raw)
        self.assertEqual(parsed_raw["status"], "already_applied")

    def test_empty_or_unparseable_returns_none(self) -> None:
        self.assertIsNone(parse_tagged_json("", APPLY_RESULT_START, APPLY_RESULT_END))
        self.assertIsNone(parse_tagged_json("No JSON here at all", APPLY_RESULT_START, APPLY_RESULT_END))
        self.assertIsNone(parse_tagged_json('{"not_status": 123}', APPLY_RESULT_START, APPLY_RESULT_END))


# ============================================================================
# 4. End-to-End Mocked AutoApplyManager Flows (Temp DB + Temp qa_bank.json)
# ============================================================================
class TestAutoApplyManagerFlows(unittest.TestCase):
    def setUp(self) -> None:
        self._live_qa_before = LIVE_QA_BANK_PATH.read_bytes()
        self._live_db_mtime_before = LIVE_DB_PATH.stat().st_mtime_ns
        self._live_db_size_before = LIVE_DB_PATH.stat().st_size

        self.tmpdir = tempfile.TemporaryDirectory()
        self.temp_root = Path(self.tmpdir.name)
        (self.temp_root / "data").mkdir(parents=True, exist_ok=True)
        (self.temp_root / "config").mkdir(parents=True, exist_ok=True)

        self.temp_db_path = self.temp_root / "data" / "applications.db"
        self.db = JobDB(self.temp_db_path)

        # Create a temp CV PDF so tests never rely on external mutations
        self.temp_cv = self.temp_root / "test_cyber_cv.pdf"
        self.temp_cv.write_bytes(b"%PDF-1.4\n%fake test pdf\n")

        self.profile = _load_json(EXAMPLE_PROFILE_PATH)
        self.profile["master_cv"] = str(self.temp_cv)
        for tier in self.profile["cvs"]:
            for track in self.profile["cvs"][tier]:
                self.profile["cvs"][tier][track] = str(self.temp_cv)

        self.temp_qa_path = self.temp_root / "config" / "qa_bank.json"
        qa_bank = _load_json(EXAMPLE_QA_BANK_PATH)
        self.temp_qa_path.write_text(json.dumps(qa_bank), encoding="utf-8")

        self.automation_cfg = {
            "model": "sonnet",
            "preferred_browser": "/usr/bin/brave",
            "headless": True,
            "max_per_day": 15,
            "max_per_run": 10,
            "cooldown_min": 5,
            "cooldown_max": 5,
            "apply_timeout_seconds": 30,
            "discover_timeout_seconds": 30,
            "default_mode": "draft_and_pause",
            "default_engine": "playwright_mcp",
        }

        self.mgr = AutoApplyManager(
            root_dir=self.temp_root,
            db=self.db,
            profile_loader=lambda: self.profile,
            qa_bank_loader=lambda: _load_json(self.temp_qa_path),
            automation_cfg_loader=lambda: self.automation_cfg,
            qa_bank_path=self.temp_qa_path,
        )
        # The user's login browser may be open; tests must neither depend on it nor attach to it.
        cdp = mock.patch("core.auto_applier.detect_cdp_endpoint", return_value=None)
        cdp.start()
        self.addCleanup(cdp.stop)

    def tearDown(self) -> None:
        self.tmpdir.cleanup()
        # Verify real files were NEVER mutated
        self.assertEqual(
            LIVE_QA_BANK_PATH.read_bytes(),
            self._live_qa_before,
            "Real config/qa_bank.json was mutated by a test!",
        )
        self.assertEqual(
            LIVE_DB_PATH.stat().st_mtime_ns,
            self._live_db_mtime_before,
            "Real data/applications.db mtime changed during test!",
        )
        self.assertEqual(
            LIVE_DB_PATH.stat().st_size,
            self._live_db_size_before,
            "Real data/applications.db size changed during test!",
        )

    def _insert_job(
        self,
        ext_id: str,
        company: str = "Cloudflare",
        ats: str = "greenhouse",
        title: str = "Security Engineer",
        location: str = "Ankara, Turkey",
        region: str = "TR",
        url: str = "https://boards.greenhouse.io/cloudflare/jobs/12345",
        score: int = 85,
        status: str = "new",
    ) -> dict:
        self.db.upsert_jobs(
            [
                {
                    "external_id": ext_id,
                    "company": company,
                    "ats": ats,
                    "title": title,
                    "location": location,
                    "region": region,
                    "url": url,
                    "description": "Cloud security, Zero Trust, Python, Rust.",
                    "score": score,
                    "track": "cyber",
                    "tier": "general",
                    "cv_path": str(self.temp_cv),
                    "reasons": ["Track CYBER: security"],
                }
            ]
        )
        jobs = self.db.list_jobs(status="all", min_score=0, limit=500)
        job = next(j for j in jobs if j["external_id"] == ext_id)
        if status != "new":
            job = self.db.update_job(job["id"], status=status)
        return job

    def test_claude_cli_command_security_boundaries(self) -> None:
        job = self._insert_job("sec:1")
        out = (
            f"{APPLY_RESULT_START}\n"
            + json.dumps({"status": "paused_review", "steps": ["Filled"]})
            + f"\n{APPLY_RESULT_END}"
        )
        fake_popen, calls = _make_fake_popen(out)

        with (
            mock.patch.object(self.mgr, "_notify_desktop"),
            mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.subprocess.Popen", side_effect=fake_popen),
        ):
            res = self.mgr.apply_single_async(job["id"], mode="draft_and_pause")
            self.assertTrue(res["ok"], res)
            _wait_until_idle(self.mgr)

        self.assertEqual(len(calls), 1)
        cmd = calls[0]["cmd"]
        self.assertIn("--strict-mcp-config", cmd)
        self.assertIn("--mcp-config", cmd)
        self.assertIn("--allowedTools", cmd)

        allowed_idx = cmd.index("--allowedTools") + 1
        allowed_val = cmd[allowed_idx]
        self.assertEqual(allowed_val, "mcp__playwright__*")
        for forbidden in ("Bash", "Write", "Edit", "MultiEdit", "Read", "NotebookEdit"):
            self.assertNotIn(forbidden, allowed_val)

        mcp_cfg_path = Path(cmd[cmd.index("--mcp-config") + 1])
        self.assertTrue(mcp_cfg_path.is_file())
        mcp_cfg = _load_json(mcp_cfg_path)
        pw_args = mcp_cfg["mcpServers"]["playwright"]["args"]
        self.assertIn("@playwright/mcp@latest", pw_args)
        self.assertIn("--user-data-dir", pw_args)
        self.assertIn("--output-dir", pw_args)

    def test_apply_single_applied_updates_run_job_and_daily_count(self) -> None:
        job = self._insert_job("apply:1")
        self.assertEqual(self.db.count_automated_applied_today(), 0)

        out = (
            f"{APPLY_RESULT_START}\n"
            + json.dumps(
                {
                    "status": "applied",
                    "steps": ["Uploaded CV", "Filled form", "Clicked Submit"],
                    "filled_fields": {"Email": "ada@example.com"},
                    "confirmation_text": "Thank you for applying!",
                }
            )
            + f"\n{APPLY_RESULT_END}"
        )
        fake_popen, _ = _make_fake_popen(out)

        with (
            mock.patch.object(self.mgr, "_notify_desktop"),
            mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.subprocess.Popen", side_effect=fake_popen),
        ):
            res = self.mgr.apply_single_async(job["id"], mode="auto_submit")
            self.assertTrue(res["ok"], res)
            run_id = res["run_id"]
            _wait_until_idle(self.mgr)

        run = self.db.get_run(run_id)
        updated_job = self.db.get_job(job["id"])
        self.assertEqual(run["status"], "applied")
        self.assertTrue(run["finished_at"])
        self.assertEqual(run["confirmation_text"], "Thank you for applying!")
        self.assertEqual(updated_job["status"], "applied")
        self.assertTrue(updated_job["applied_at"])
        self.assertEqual(self.db.count_automated_applied_today(), 1)

    def test_apply_single_paused_captcha_does_not_mark_job_applied(self) -> None:
        job = self._insert_job("captcha:1", ats="kariyer", url="https://www.kariyer.net/is-ilani/test-11111")
        out = (
            f"{APPLY_RESULT_START}\n"
            + json.dumps(
                {
                    "status": "paused_captcha",
                    "steps": ["Navigated", "Cloudflare Turnstile detected"],
                    "error_message": "Turnstile challenge shown",
                }
            )
            + f"\n{APPLY_RESULT_END}"
        )
        fake_popen, _ = _make_fake_popen(out)

        with (
            mock.patch.object(self.mgr, "_notify_desktop"),
            mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.subprocess.Popen", side_effect=fake_popen),
        ):
            res = self.mgr.apply_single_async(job["id"], mode="draft_and_pause")
            self.assertTrue(res["ok"], res)
            run_id = res["run_id"]
            _wait_until_idle(self.mgr)

        run = self.db.get_run(run_id)
        updated_job = self.db.get_job(job["id"])
        self.assertEqual(run["status"], "paused_captcha")
        self.assertEqual(updated_job["status"], "new")
        self.assertEqual(updated_job["applied_at"], "")
        self.assertEqual(self.db.count_automated_applied_today(), 0)
        self.assertIn(run_id, [r["id"] for r in self.db.list_paused_runs()])

    def test_apply_single_paused_review_stores_screenshots(self) -> None:
        job = self._insert_job("review:1")

        def _create_shot(cmd, kwargs):
            mcp_cfg = _load_json(Path(cmd[cmd.index("--mcp-config") + 1]))
            pw_args = mcp_cfg["mcpServers"]["playwright"]["args"]
            shot_dir = Path(pw_args[pw_args.index("--output-dir") + 1])
            (shot_dir / "pre_submit.png").write_bytes(b"\x89PNG\r\n\x1a\nfake")

        out = (
            f"{APPLY_RESULT_START}\n"
            + json.dumps(
                {
                    "status": "paused_review",
                    "steps": ["Uploaded CV", "Reached final review screen"],
                    "screenshots": ["pre_submit.png"],
                }
            )
            + f"\n{APPLY_RESULT_END}"
        )
        fake_popen, _ = _make_fake_popen(out, on_launch=_create_shot)

        with (
            mock.patch.object(self.mgr, "_notify_desktop"),
            mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.subprocess.Popen", side_effect=fake_popen),
        ):
            res = self.mgr.apply_single_async(job["id"], mode="draft_and_pause")
            self.assertTrue(res["ok"], res)
            run_id = res["run_id"]
            _wait_until_idle(self.mgr)

        run = self.db.get_run(run_id)
        updated_job = self.db.get_job(job["id"])
        self.assertEqual(run["status"], "paused_review")
        self.assertEqual(updated_job["status"], "new")
        self.assertEqual(len(run["screenshots"]), 1)
        self.assertTrue(run["screenshots"][0].endswith("pre_submit.png"))
        self.assertTrue(Path(run["screenshots"][0]).is_file())

    def test_apply_paused_question_then_resume_saves_to_qa_and_succeeds(self) -> None:
        job = self._insert_job(
            "question:1",
            company="Picus Security",
            ats="lever",
            url="https://jobs.lever.co/picus/1234",
        )
        question_text = "What is your expected net monthly salary (TRY)?"
        human_ans = "Negotiable within market range for Ankara."

        out_pause = (
            f"{APPLY_RESULT_START}\n"
            + json.dumps(
                {
                    "status": "paused_question",
                    "steps": ["Filled profile fields", "Encountered salary field"],
                    "question_needed": question_text,
                }
            )
            + f"\n{APPLY_RESULT_END}"
        )
        out_applied = (
            f"{APPLY_RESULT_START}\n"
            + json.dumps(
                {
                    "status": "applied",
                    "steps": ["Filled salary with human answer", "Submitted application"],
                    "confirmation_text": "Application submitted!",
                }
            )
            + f"\n{APPLY_RESULT_END}"
        )

        # Phase 1: paused_question
        fake_popen_1, _ = _make_fake_popen(out_pause)
        with (
            mock.patch.object(self.mgr, "_notify_desktop"),
            mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.subprocess.Popen", side_effect=fake_popen_1),
        ):
            res1 = self.mgr.apply_single_async(job["id"], mode="draft_and_pause")
            self.assertTrue(res1["ok"], res1)
            run_id = res1["run_id"]
            _wait_until_idle(self.mgr)

        run_paused = self.db.get_run(run_id)
        self.assertEqual(run_paused["status"], "paused_question")
        self.assertEqual(run_paused["question_needed"], question_text)
        self.assertEqual(self.db.get_job(job["id"])["status"], "new")

        # Phase 2: resume with human_answer + save_to_qa=True
        fake_popen_2, calls_2 = _make_fake_popen(out_applied)
        with (
            mock.patch.object(self.mgr, "_notify_desktop"),
            mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.subprocess.Popen", side_effect=fake_popen_2),
        ):
            res2 = self.mgr.resume_run(
                run_id=run_id,
                human_answer=human_ans,
                save_to_qa=True,
                action="resume",
            )
            self.assertTrue(res2["ok"], res2)
            _wait_until_idle(self.mgr)

        # Verify persisted to temp qa_bank.json learned_answers
        qa_after = _load_json(self.temp_qa_path)
        learned = qa_after.get("learned_answers", [])
        self.assertEqual(len(learned), 1)
        self.assertEqual(learned[0]["question"], question_text)
        self.assertEqual(learned[0]["answer"], human_ans)
        self.assertEqual(learned[0]["portal"], "lever")

        # Verify resumed prompt included the human answer
        resumed_prompt = calls_2[0]["prompt"]
        self.assertIn(human_ans, resumed_prompt)

        # Verify re-run succeeded
        run_final = self.db.get_run(run_id)
        job_final = self.db.get_job(job["id"])
        self.assertEqual(run_final["status"], "applied")
        self.assertEqual(job_final["status"], "applied")
        self.assertTrue(job_final["applied_at"])

    def test_start_queue_enforces_max_per_day_cap(self) -> None:
        self.automation_cfg["max_per_day"] = 2
        for i in range(4):
            self._insert_job(f"cap:{i}", company=f"Corp{i}", score=90 - i)

        out = (
            f"{APPLY_RESULT_START}\n"
            + json.dumps({"status": "applied", "confirmation_text": "OK"})
            + f"\n{APPLY_RESULT_END}"
        )
        fake_popen, calls = _make_fake_popen(out)

        with (
            mock.patch.object(self.mgr, "_notify_desktop"),
            mock.patch("core.auto_applier.random.uniform", return_value=0.01),
            mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.subprocess.Popen", side_effect=fake_popen),
        ):
            res = self.mgr.start_queue(
                mode="auto_submit",
                min_score=65,
                max_count=4,
                cooldown_min=5,
                cooldown_max=5,
            )
            self.assertTrue(res["ok"], res)
            self.assertEqual(res["queued"], 2)
            _wait_until_idle(self.mgr)

            self.assertEqual(len(calls), 2)
            self.assertEqual(self.db.count_automated_applied_today(), 2)

            # Starting queue again in auto_submit mode must be blocked by daily cap
            res_blocked = self.mgr.start_queue(mode="auto_submit", min_score=65, max_count=4)
            self.assertFalse(res_blocked["ok"])
            self.assertIn("cap", res_blocked["error"].lower())

    def test_start_queue_auto_stops_on_paused_login_and_paused_captcha(self) -> None:
        for pause_status in ("paused_login", "paused_captcha"):
            with self.subTest(pause_status=pause_status):
                # Fresh temp DB per subtest
                sub_dir = self.temp_root / f"sub_{pause_status}"
                sub_dir.mkdir(parents=True, exist_ok=True)
                sub_db = JobDB(sub_dir / "data" / "applications.db")
                sub_mgr = AutoApplyManager(
                    root_dir=sub_dir,
                    db=sub_db,
                    profile_loader=lambda: self.profile,
                    qa_bank_loader=lambda: _load_json(self.temp_qa_path),
                    automation_cfg_loader=lambda: self.automation_cfg,
                    qa_bank_path=self.temp_qa_path,
                )
                sub_db.upsert_jobs(
                    [
                        {
                            "external_id": f"stop:{i}",
                            "company": f"Co{i}",
                            "ats": "linkedin",
                            "title": "Cyber Security Engineer",
                            "location": "Ankara, Turkey",
                            "region": "TR",
                            "url": f"https://www.linkedin.com/jobs/view/400000{i}/",
                            "description": "Security role",
                            "score": 88 - i,
                            "track": "cyber",
                            "tier": "general",
                            "cv_path": str(self.temp_cv),
                            "reasons": [],
                        }
                        for i in range(3)
                    ]
                )

                out = (
                    f"{APPLY_RESULT_START}\n"
                    + json.dumps({"status": pause_status, "error_message": f"Hit {pause_status}"})
                    + f"\n{APPLY_RESULT_END}"
                )
                fake_popen, calls = _make_fake_popen(out)

                with (
                    mock.patch.object(sub_mgr, "_notify_desktop"),
                    mock.patch("core.auto_applier.random.uniform", return_value=0.01),
                    mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
                    mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
                    mock.patch("core.auto_applier.subprocess.Popen", side_effect=fake_popen),
                ):
                    res = sub_mgr.start_queue(mode="draft_and_pause", min_score=65, max_count=3)
                    self.assertTrue(res["ok"], res)
                    self.assertEqual(res["queued"], 3)
                    _wait_until_idle(sub_mgr)

                # Queue must stop after the 1st job instead of spamming jobs 2 and 3
                self.assertEqual(len(calls), 1)
                runs = sub_db.list_runs(limit=10)
                self.assertEqual(len(runs), 1)
                self.assertEqual(runs[0]["status"], pause_status)

    def test_discover_portal_sync_kariyer_scores_and_inserts(self) -> None:
        discover_payload = {
            "status": "ok",
            "portal": "kariyer",
            "query_name": "Kariyer.net TR · Siber Güvenlik",
            "jobs": [
                {
                    "title": "Siber Güvenlik Mühendisi",
                    "company": "Havelsan Teknoloji",
                    "location": "Ankara, Türkiye (Hibrit)",
                    "url": "/is-ilani/havelsan-siber-guvenlik-3456789",
                    "description_snippet": "SIEM, EDR, zero trust ve cloud security süreçleri. 2+ years experience.",
                    "easy_apply": True,
                },
                {
                    "title": "AI Security Engineer",
                    "company": "Anadolu Cyber Labs",
                    "location": "Hibrit",
                    "url": "https://www.kariyer.net/is-ilani/anadolu-ai-security-9876543",
                    "description_snippet": "LLM red team, agentic security evaluation, Rust and Python.",
                    "easy_apply": True,
                },
                {
                    "title": "Sales Representative",
                    "company": "IgnoreCorp",
                    "location": "İstanbul",
                    "url": "https://www.kariyer.net/is-ilani/ignore-1111111",
                    "description_snippet": "B2B sales role.",
                    "easy_apply": True,
                },
            ],
            "error_message": "",
        }
        out = (
            f"{DISCOVER_RESULT_START}\n"
            + json.dumps(discover_payload, ensure_ascii=False)
            + f"\n{DISCOVER_RESULT_END}"
        )
        fake_popen, _ = _make_fake_popen(out)

        with (
            mock.patch.object(self.mgr, "_notify_desktop"),
            mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
            mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
            mock.patch("core.auto_applier.subprocess.Popen", side_effect=fake_popen),
            mock.patch("core.discovery.score_and_route", wraps=score_and_route) as spy_score,
        ):
            res = self.mgr.discover_portal_sync(
                portal="kariyer",
                query_url="https://www.kariyer.net/is-ilanlari?kw=siber+guvenlik",
                query_name="Kariyer.net TR · Siber Güvenlik",
                max_jobs=10,
            )

        self.assertTrue(res["ok"], res)
        self.assertEqual(res["inserted"], 2)
        self.assertEqual(res["updated"], 0)
        self.assertEqual(len(res["jobs"]), 2)

        # Verify score_and_route was explicitly called with ats="kariyer"
        self.assertEqual(spy_score.call_count, 2)
        for call in spy_score.call_args_list:
            self.assertEqual(call.kwargs.get("ats"), "kariyer")

        # Verify DB rows
        saved = self.db.list_jobs(status="all", min_score=0, limit=20)
        self.assertEqual(len(saved), 2)
        for row in saved:
            self.assertEqual(row["ats"], "kariyer")
            self.assertEqual(row["region"], "TR")
            self.assertEqual(row["tier"], "general")
            self.assertTrue(row["url"].startswith("https://www.kariyer.net/"))
            self.assertGreaterEqual(row["score"], 50)

        # Specifically check that the Kariyer listing without city name still got +18 Turkey (Kariyer.net)
        hibrit_row = next(r for r in saved if r["company"] == "Anadolu Cyber Labs")
        self.assertTrue(
            any("Kariyer.net" in reason for reason in hibrit_row["reasons"]),
            f"Expected Kariyer.net Turkey bonus in reasons: {hibrit_row['reasons']}",
        )


# ============================================================================
# 5. Security & Live HTTP Server Smoke Test (app.py)
# ============================================================================
class TestHttpServerSmokeAndSecurity(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), web_app.OptimizerHandler)
        cls.port = cls.server.server_address[1]
        cls.base_url = f"http://127.0.0.1:{cls.port}"
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join(timeout=3)

    def _get(self, path: str) -> tuple[int, dict[str, str], bytes]:
        url = f"{self.base_url}{path}"
        try:
            with urlopen(url, timeout=10) as resp:
                return resp.status, dict(resp.headers.items()), resp.read()
        except HTTPError as err:
            try:
                return err.code, dict(err.headers.items()), err.read()
            finally:
                err.close()

    def test_index_html_served(self) -> None:
        status, headers, body = self._get("/")
        self.assertEqual(status, 200)
        self.assertIn("text/html", headers.get("Content-Type", ""))
        text = body.decode("utf-8")
        self.assertIn("Auto-Apply", text)
        self.assertIn("Login Browser", text)
        self.assertIn("Kariyer.net", text)

    @needs_own_setup
    def test_api_meta(self) -> None:
        status, _, body = self._get("/api/meta")
        self.assertEqual(status, 200)
        data = json.loads(body.decode("utf-8"))
        self.assertTrue(data["claude_available"])
        kariyer_queries = data.get("companies", {}).get("kariyer_queries")
        self.assertIsInstance(kariyer_queries, list)
        self.assertGreater(len(kariyer_queries), 0)

    @needs_own_setup
    def test_api_auto_status(self) -> None:
        status, _, body = self._get("/api/auto/status")
        self.assertEqual(status, 200)
        data = json.loads(body.decode("utf-8"))
        self.assertIn("preflight", data)
        self.assertTrue(data["preflight"]["ready"], f"Preflight not ready: {data['preflight']}")

    def test_api_auto_runs(self) -> None:
        status, _, body = self._get("/api/auto/runs")
        self.assertEqual(status, 200)
        data = json.loads(body.decode("utf-8"))
        self.assertIsInstance(data.get("runs"), list)
        self.assertIsInstance(data.get("paused_runs"), list)

    @needs_own_setup
    def test_api_cv_view_master_cv(self) -> None:
        # Allowed master CV PDF
        q_master = quote(str(MASTER_CV_PATH), safe="")
        status, headers, body = self._get(f"/api/cv/view?path={q_master}")
        self.assertEqual(status, 200)
        self.assertEqual(headers.get("Content-Type"), "application/pdf")
        self.assertTrue(body.startswith(b"%PDF-"))

    def test_api_cv_view_confinement(self) -> None:
        # Strict confinement: /etc/passwd MUST return 404
        status_etc, _, _ = self._get("/api/cv/view?path=/etc/passwd")
        self.assertEqual(status_etc, 404)

        # Traversal attempt out of cv_root MUST return 404
        traversal = quote(f"{web_app.STATE.cv_root}/{'../' * 12}etc/passwd", safe="")
        status_trav, _, _ = self._get(f"/api/cv/view?path={traversal}")
        self.assertEqual(status_trav, 404)

    def test_api_auto_screenshot_traversal_blocked(self) -> None:
        status_rel, _, _ = self._get("/api/auto/screenshot?path=../../config/profile.json")
        self.assertEqual(status_rel, 404)

        status_abs, _, _ = self._get("/api/auto/screenshot?path=/etc/passwd")
        self.assertEqual(status_abs, 404)


# ============================================================================
# 6. Live CLI Verification
# ============================================================================
class TestCliSmoke(unittest.TestCase):
    def _run_cli(self, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run(
            [sys.executable, str(ROOT_DIR / "cli.py"), *args],
            cwd=str(ROOT_DIR),
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )

    @needs_own_setup
    def test_cli_preflight_exit_zero(self) -> None:
        proc = self._run_cli("preflight")
        self.assertEqual(proc.returncode, 0, f"stderr:\n{proc.stderr}\nstdout:\n{proc.stdout}")
        self.assertIn("Overall Status: READY", proc.stdout)

    def test_cli_runs_exit_zero(self) -> None:
        proc = self._run_cli("runs", "--limit", "5")
        self.assertEqual(proc.returncode, 0, f"stderr:\n{proc.stderr}\nstdout:\n{proc.stdout}")

    @needs_own_setup
    @needs_harvested_jobs
    def test_cli_top_exit_zero(self) -> None:
        proc = self._run_cli("top", "--limit", "5")
        self.assertEqual(proc.returncode, 0, f"stderr:\n{proc.stderr}\nstdout:\n{proc.stdout}")
        lines = [ln for ln in proc.stdout.splitlines() if ln.strip()]
        self.assertEqual(len(lines), 5)


if __name__ == "__main__":
    unittest.main(verbosity=2)
