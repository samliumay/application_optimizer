"""Autopilot, sandboxing, history and server-security tests. Everything runs in temp folders.

    python3 -m unittest tests.test_autopilot
"""

from __future__ import annotations

import os
import fcntl
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock
from urllib.error import HTTPError
from urllib.parse import quote
from urllib.request import Request, urlopen

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import app as web_app
from core import playbooks
from core.auto_applier import AutoApplyManager
from core.db import JobDB
from core.playbooks import APPLY_RESULT_END, APPLY_RESULT_START


def result(status: str, **extra) -> str:
    return f"{APPLY_RESULT_START}\n{json.dumps({'status': status, 'steps': ['x'], **extra})}\n{APPLY_RESULT_END}"


class AutopilotCase(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / "data").mkdir()
        self.cv = self.root / "My_CV.pdf"
        self.cv.write_bytes(b"%PDF-1.4")
        self.db = JobDB(self.root / "data" / "applications.db")
        self.cfg = {"max_per_day": 10, "max_per_run": 10}
        self.harvests = 0
        self.mgr = self.manager()
        self.seen: list[str] = []
        self.replies: dict[str, object] = {}
        for patcher in (
            mock.patch("core.auto_applier.random.uniform", return_value=0.01),
            mock.patch.object(AutoApplyManager, "_notify_desktop"),
            mock.patch.object(AutoApplyManager, "_browser_problem", return_value=""),
            mock.patch("core.auto_applier.detect_cdp_endpoint", return_value=None),
        ):
            patcher.start()
            self.addCleanup(patcher.stop)
        self.addCleanup(self.stop)

    def manager(self) -> AutoApplyManager:
        def harvest() -> dict:
            self.harvests += 1
            return {"inserted": 0}

        mgr = AutoApplyManager(
            self.root, self.db, {"master_cv": str(self.cv)}, {}, lambda: self.cfg,
            self.root / "qa.json", harvester=harvest,
        )
        mgr._run_claude_browser = self.worker
        return mgr

    def worker(self, prompt: str, screenshot_dir: Path, engine: str = "", timeout=None):
        """Stands in for the Claude process; replies are chosen by the company in the prompt."""
        job = json.loads(prompt.split("TARGET JOB:\n", 1)[1].split("\n\nCV_PATH", 1)[0])
        self.seen.append(job["company"])
        reply = self.replies.get(job["company"], result("applied"))
        return reply(prompt, screenshot_dir) if callable(reply) else (0, reply, "")

    def stop(self) -> None:
        self.mgr.shutdown()
        thread = self.mgr._autopilot_thread
        if thread:
            thread.join(5)

    def job(self, company: str, score: int = 80, title: str = "Engineer", ats: str = "lever", url: str = "https://x.test/1") -> int:
        ext = f"{company}:{title}:{ats}"
        self.db.upsert_jobs([{"external_id": ext, "company": company, "title": title, "ats": ats,
                              "url": url, "score": score, "cv_path": str(self.cv)}])
        return next(j["id"] for j in self.db.list_jobs(status="all") if j["external_id"] == ext)

    def waiting_run(self, job_id: int, question: str = "Q") -> int:
        """A run the user started in review mode that stopped to ask them something."""
        run_id = self.db.create_run(job_id, "lever", "draft_and_pause", cv_used=str(self.cv))["id"]
        self.db.update_run(run_id, status="paused_question", question_needed=question)
        return run_id

    def until(self, check, timeout: float = 8.0) -> None:
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            if check():
                return
            time.sleep(0.01)
        self.fail(f"Timed out. Last event: {self.mgr.get_status()['last_event']}")

    def run_round(self) -> None:
        self.mgr.start_autopilot()
        self.until(lambda: self.mgr.autopilot_state()["phase"] == "waiting")

    def statuses(self) -> dict[str, str]:
        return {r["company"]: r["status"] for r in self.db.list_runs()}


class TestSiteProfiles(AutopilotCase):
    CHANGES = [{"section": "Headline", "current": "Student", "new": "Security engineer", "reason": "Old"},
               {"section": "Skills", "current": "", "new": "Rust", "reason": "Missing"},
               {"section": "Empty", "new": ""}, {"section": "Same", "current": "x", "new": "x"}, "junk"]

    def run_site(self, answer: dict, approved: list | None = None, rc: int = 0) -> dict:
        def worker(prompt: str, screenshot_dir: Path, engine: str = "", timeout=None):
            self.prompt = prompt
            body = json.dumps(answer) if answer else ""
            return rc, f"===PROFILE_RESULT_START===\n{body}\n===PROFILE_RESULT_END===" if answer else "", ""

        self.mgr._run_claude_browser = worker
        res = self.mgr.profile_task_async("linkedin", approved)
        self.assertTrue(res["ok"], res)
        self.until(lambda: not self.mgr.get_status()["running"])
        return self.mgr.site_profiles()["linkedin"]

    def test_check_lists_changes_and_fill_sends_only_the_approved_ones(self) -> None:
        site = self.run_site({"status": "ok", "changes": self.CHANGES})
        self.assertIn("READ ONLY", self.prompt)
        self.assertEqual([(c["id"], c["section"], c["state"]) for c in site["changes"]],
                         [(1, "Headline", "open"), (2, "Skills", "open")])
        site = self.run_site({"status": "ok", "results": [{"id": 1, "done": True}]}, [{"id": 1, "new": "AI security engineer"}])
        self.assertIn("AI security engineer", self.prompt)
        self.assertNotIn("Rust", self.prompt)
        self.assertEqual([(c["new"], c["state"]) for c in site["changes"]],
                         [("AI security engineer", "saved"), ("Rust", "open")])
        self.assertFalse(self.mgr.profile_task_async("linkedin", [{"id": 1, "new": "again"}])["ok"])

    def test_a_worker_that_dies_never_counts_as_saved(self) -> None:
        self.run_site({"status": "ok", "changes": self.CHANGES})
        site = self.run_site({}, [{"id": 2, "new": "Rust"}], rc=124)
        self.assertEqual(site["changes"][1]["state"], "failed")
        self.assertIn("Look at your profile", site["changes"][1]["detail"])

    def test_a_login_page_keeps_the_previous_list(self) -> None:
        self.run_site({"status": "ok", "changes": self.CHANGES})
        site = self.run_site({"status": "paused_login"})
        self.assertIn("not signed in", site["message"])
        self.assertEqual(len(site["changes"]), 2)

    def test_unknown_site_and_empty_selection_are_refused(self) -> None:
        self.assertFalse(self.mgr.profile_task_async("facebook")["ok"])
        self.assertFalse(self.mgr.profile_task_async("linkedin", [])["ok"])


class TestTranscript(AutopilotCase):
    def test_the_transcript_is_offered_only_when_there_is_one(self) -> None:
        prompts: list[str] = []

        def reply(prompt: str, folder: Path):
            prompts.append(prompt)
            self.copied = (folder / "transcript.pdf").is_file()
            return 0, result("applied"), ""

        self.replies["A"] = self.replies["B"] = reply
        self.job("A")
        self.run_round()
        self.assertNotIn("TRANSCRIPT_PATH (", prompts[0])
        self.assertFalse(self.copied)
        self.mgr.shutdown()
        transcript = self.root / "grades.pdf"
        transcript.write_bytes(b"%PDF-1.4")
        self.mgr._profile_loader = {"master_cv": str(self.cv), "transcript": str(transcript)}
        self.mgr._execute_apply_run(
            run_id=self.db.create_run(self.job("B"), "lever", "auto_submit", cv_used=str(self.cv))["id"],
            job=self.db.get_job(self.job("B")), mode="auto_submit", engine="playwright_mcp", cv_path=str(self.cv),
        )
        self.assertIn("TRANSCRIPT_PATH (", prompts[1])
        self.assertTrue(self.copied)


class TestCareerPages(AutopilotCase):
    URL = "https://www.firm.com.tr/kariyer"

    def page_worker(self, jobs: list | None = None, status: str = "ok"):
        apply_worker = self.worker

        def run(prompt: str, screenshot_dir: Path, engine: str = "", timeout=None):
            if "TARGET JOB:" in prompt:
                return apply_worker(prompt, screenshot_dir, engine, timeout)
            self.prompt = prompt
            self.reads = getattr(self, "reads", 0) + 1
            body = json.dumps({"status": status, "jobs": jobs or []})
            return 0, f"{playbooks.DISCOVER_RESULT_START}\n{body}\n{playbooks.DISCOVER_RESULT_END}", ""

        self.mgr._run_claude_browser = run

    def add(self, apply_all: bool = True) -> dict:
        self.assertTrue(self.mgr.add_career_page(self.URL, apply_all)["started"])
        self.until(lambda: not self.mgr.get_status()["running"])
        return self.mgr.career_pages()[0]

    JOBS = [{"title": t, "company": "Firm", "location": "İstanbul", "url": f"/kariyer/{i}"}
            for i, t in enumerate(("Destek Uzmanı", "L1 Analist", "L2 Analist", "Purple Team", "Yazılım Mühendisi"))]

    def test_every_job_on_the_page_is_applied_to_whatever_the_score_or_company_limit(self) -> None:
        self.page_worker(self.JOBS + [{"title": "Trap", "url": "http://127.0.0.1:8787/x"}, {"title": "Script", "url": "javascript:x"}])
        page = self.add()
        self.assertEqual((page["found"], page["new"], page["message"]), (5, 5, ""))
        self.assertIn(self.URL, self.prompt)
        jobs = self.db.list_jobs(status="all")
        self.assertEqual({j["status"] for j in jobs}, {"shortlisted"})
        self.assertEqual({j["region"] for j in jobs}, {"TR"})
        self.assertIn("https://www.firm.com.tr/kariyer/0", {j["url"] for j in jobs})
        self.mgr.configure_autopilot({"min_score": 100, "max_per_company": 1})
        self.run_round()
        self.assertEqual(self.seen, ["Firm"] * 5)
        self.assertEqual(self.reads, 1)  # read today already

    def test_without_apply_to_all_the_usual_limits_hold(self) -> None:
        self.page_worker(self.JOBS)
        self.add(apply_all=False)
        self.assertEqual({j["status"] for j in self.db.list_jobs(status="all")}, {"new"})
        self.mgr.configure_autopilot({"min_score": 100})
        self.run_round()
        self.assertEqual(self.seen, [])

    def test_a_job_already_handled_is_not_put_back(self) -> None:
        self.page_worker(self.JOBS[:2])
        self.add()
        first = self.db.list_jobs(status="all")[0]
        self.db.update_job(first["id"], status="skipped")
        self.assertEqual(self.add()["new"], 0)
        self.assertEqual(self.db.get_job(first["id"])["status"], "skipped")

    def test_positions_without_their_own_page_stay_separate(self) -> None:
        self.page_worker([{"title": "A", "url": self.URL}, {"title": "B", "url": ""}])
        self.assertEqual(self.add()["found"], 2)

    def test_a_busy_browser_saves_the_page_for_the_next_round(self) -> None:
        self.page_worker(self.JOBS)
        self.assertIsNone(self.mgr._claim())
        res = self.mgr.add_career_page(self.URL, True)
        self.assertEqual((res["ok"], res["started"]), (True, False))
        self.mgr._release()
        self.run_round()
        self.assertEqual(len(self.seen), 5)

    def test_a_robot_test_on_one_company_site_does_not_block_another(self) -> None:
        for i in range(3):
            self.job("Walled", title=f"Role {i}", ats="career_page", url=f"https://walled.com/{i}")
        self.job("Open", score=60, ats="career_page", url="https://open.com/1")
        self.replies["Walled"] = result("paused_captcha")
        self.mgr.configure_autopilot({"min_score": 50, "max_per_company": 0})
        self.run_round()
        self.assertEqual(self.seen, ["Walled", "Walled", "Open"])
        self.assertEqual(self.mgr.autopilot_state()["blocked_portals"], {"walled.com": "paused_captcha"})

    def test_a_source_filter_does_not_hide_career_pages(self) -> None:
        self.page_worker(self.JOBS[:1])
        self.add()
        self.job("Lever Firm")
        self.mgr.configure_autopilot({"sources": ["linkedin"]})
        self.run_round()
        self.assertEqual(self.seen, ["Firm"])

    def test_a_page_hit_by_the_usage_limit_is_read_in_the_next_round(self) -> None:
        self.mgr._save_autopilot(last_harvest_at=time.time())  # no job search is due
        self.page_worker(self.JOBS)
        with mock.patch.object(self.mgr, "_discover", return_value={"ok": False, "status": "failed", "error": "x", "limit": "used up"}):
            self.add()
        self.assertEqual(self.mgr.career_pages()[0]["read_at"], 0)
        self.run_round()
        self.assertEqual(len(self.seen), 5)

    def test_a_page_address_keeps_its_fragment(self) -> None:
        self.page_worker([{"title": t, "url": f"https://spa.com/#/jobs/{t}"} for t in "AB"])
        self.mgr.add_career_page("spa.com/#/jobs", True)
        self.until(lambda: not self.mgr.get_status()["running"])
        self.assertIn("https://spa.com/#/jobs", self.prompt)
        self.assertEqual({j["url"] for j in self.db.list_jobs(status="all")}, {"https://spa.com/#/jobs/A", "https://spa.com/#/jobs/B"})

    def test_login_is_reported_and_private_addresses_are_refused(self) -> None:
        self.page_worker(status="paused_login")
        self.assertIn("sign in", self.add()["message"])
        for bad in ("", "x", "javascript:alert(1)", "file:///etc/passwd", "http://localhost:8787", "http://127.0.0.1/",
                    "http://[::1]/", "http://192.168.1.1", "http://2130706433/", "https://a:b@firm.com", "http://nas.local/"):
            with self.subTest(bad):
                self.assertFalse(self.mgr.add_career_page(bad)["ok"])
        self.assertTrue(self.mgr.remove_career_page(self.URL)["ok"])
        self.assertEqual(self.mgr.career_pages(), [])


class TestFreshCv(AutopilotCase):
    def test_an_updated_cv_gets_a_new_name_and_must_be_uploaded(self) -> None:
        names: list[str] = []
        prompts: list[str] = []

        def reply(prompt: str, folder: Path):
            prompts.append(prompt)
            names.extend(p.name for p in folder.glob("*.pdf"))
            return 0, result("applied"), ""

        self.replies["A"] = reply
        job = self.db.get_job(self.job("A"))
        for stamp in (1_700_000_000, 1_700_086_400):
            os.utime(self.cv, (stamp, stamp))
            self.mgr._execute_apply_run(
                run_id=self.db.create_run(job["id"], "linkedin", "auto_submit", cv_used=str(self.cv))["id"],
                job=job, mode="auto_submit", engine="playwright_mcp", cv_path=str(self.cv),
            )
        self.assertEqual(len(set(names)), 2)
        for name, prompt in zip(names, prompts, strict=True):
            self.assertIn(name, prompt)
        rules = playbooks._portal_playbook("linkedin")
        self.assertIn("ALWAYS upload `CV_PATH`", rules)
        self.assertNotIn("or verify the matching CV", rules)


class TestAutopilot(AutopilotCase):
    def test_harvests_then_applies_and_passes_over_jobs_that_need_the_user(self) -> None:
        self.job("A", 90), self.job("B", 85), self.job("C", 80), self.job("Low", 40)
        self.replies["A"] = result("paused_question", question_needed="Salary?")
        self.run_round()
        self.assertEqual(self.harvests, 1)
        self.assertEqual(self.seen, ["A", "B", "C"])
        self.assertEqual(self.statuses(), {"A": "skipped", "B": "applied", "C": "applied"})
        self.assertGreater(self.mgr.autopilot_state()["next_cycle_at"], time.time() + 3000)

    def test_everything_that_needs_the_user_is_skipped_with_a_reason(self) -> None:
        jobs = {}
        for i, gate in enumerate(("paused_question", "paused_login", "paused_captcha")):
            jobs[gate] = self.job(gate, 90 - i)
            self.replies[gate] = result(gate, question_needed="Detail 42")
        self.run_round()
        self.assertEqual(set(self.statuses().values()), {"skipped"})
        self.assertEqual(self.db.list_paused_runs(), [])
        for job_id in jobs.values():
            self.assertEqual(self.db.get_job(job_id)["status"], "skipped")
            self.assertIn("Detail 42", self.db.get_job(job_id)["notes"])
        self.assertEqual(self.db.get_queue_candidates(), [])

    def test_review_mode_started_by_the_user_still_waits(self) -> None:
        job = self.job("A")
        self.replies["A"] = result("paused_login")
        self.assertTrue(self.mgr.apply_single_async(job, mode="draft_and_pause")["ok"])
        self.until(lambda: self.statuses()["A"] == "paused_login")
        self.assertEqual(self.db.get_job(job)["status"], "new")

    def test_login_wall_blocks_that_portal_only(self) -> None:
        for i in range(3):
            self.job(f"L{i}", 95 - i, ats="linkedin")
        self.job("Lever", 70)
        self.replies["L0"] = result("paused_login")
        self.run_round()
        self.assertEqual(self.seen, ["L0", "Lever"])
        self.assertEqual(self.mgr.autopilot_state()["blocked_portals"], {"linkedin": "paused_login"})

    def test_login_on_an_employer_site_does_not_block_linkedin(self) -> None:
        for i in range(3):
            self.job(f"L{i}", 95 - i, ats="linkedin")
        self.replies["L0"] = result("paused_login", gate_site="acme.wd1.myworkdayjobs.com")
        self.replies["L1"] = result("paused_login", gate_site="www.linkedin.com")
        self.run_round()
        self.assertEqual(self.seen, ["L0", "L1"])

    def test_switches_platform_after_three_already_applied(self) -> None:
        for i in range(5):
            self.job(f"K{i}", 95 - i, ats="kariyer")
            self.replies[f"K{i}"] = result("already_applied")
        self.job("Lever", 70)
        self.run_round()
        self.assertEqual(self.seen, ["K0", "K1", "K2", "Lever"])
        self.assertEqual(self.mgr.autopilot_state()["blocked_portals"], {"kariyer": "no_progress"})
        self.assertIn("1 sent, 3 already applied", self.mgr.get_status()["last_event"])

    def test_closed_jobs_switch_to_kariyer_with_its_own_score(self) -> None:
        for i in range(4):
            self.job(f"L{i}", 95 - i, ats="linkedin")
            self.replies[f"L{i}"] = result("closed")
        self.job("Kariyer", 56, ats="kariyer"), self.job("Weak", 50, ats="kariyer"), self.job("Lever", 56)
        self.run_round()
        self.assertEqual(self.seen, ["L0", "L1", "L2", "Kariyer"])
        self.assertEqual(self.statuses()["L0"], "skipped")
        self.assertLess(self.mgr.autopilot_state()["next_cycle_at"], time.time() + 1900)

    def test_job_level_failures_do_not_stop_the_round(self) -> None:
        for i in range(3):
            self.job(f"L{i}", 95 - i, ats="linkedin")
            self.replies[f"L{i}"] = result("failed", error_message="odd form")
        self.job("Lever", 70)
        self.run_round()
        self.assertEqual(self.seen, ["L0", "L1", "L2", "Lever"])

    def test_job_is_kept_when_linkedin_itself_is_logged_out(self) -> None:
        job = self.job("L", ats="linkedin")
        self.replies["L"] = result("paused_login", gate_site="www.linkedin.com")
        self.run_round()
        self.assertEqual((self.statuses()["L"], self.db.get_job(job)["status"]), ("skipped", "new"))

    def test_switches_platform_when_nothing_can_be_sent(self) -> None:
        for i in range(7):
            self.job(f"L{i}", 95 - i, ats="linkedin")
            self.replies[f"L{i}"] = result("paused_question")
        self.job("Lever", 70)
        self.run_round()
        self.assertEqual(self.seen, [f"L{i}" for i in range(5)] + ["Lever"])

    def test_easy_apply_first_and_tag_survives_public_search(self) -> None:
        self.job("Top", 99), self.job("Plain", 90, ats="linkedin")
        easy = self.db.get_job(self.job("Easy", 70, ats="linkedin"))
        self.db.upsert_jobs([{**easy, "description": "[Easy Apply] x"}])
        self.db.upsert_jobs([{**easy, "description": "public text"}])
        self.assertEqual(self.db.get_job(easy["id"])["description"], "[Easy Apply] public text")
        self.assertEqual([j["company"] for j in self.db.get_queue_candidates(easy_apply_first=True)], ["Easy", "Top", "Plain"])

    def test_browser_searches_cover_linkedin_and_take_turns_on_kariyer(self) -> None:
        self.mgr._discover_queries = lambda: [{"portal": "linkedin", "name": "E"}] + [
            {"portal": "kariyer", "name": f"K{i}"} for i in range(3)
        ]
        names: list[str] = []
        self.mgr._discover = lambda **kw: names.append(kw["query_name"]) or {"status": "ok"}
        self.run_round()
        self.assertEqual(names, ["E", "K0", "K1"])
        self.assertTrue(self.mgr.configure_autopilot({"easy_apply_first": True})["ok"])
        self.until(lambda: len(names) == 6)
        self.assertEqual(names[3:], ["E", "K2", "K0"])

    def test_focus_changed_during_a_round_starts_a_new_search(self) -> None:
        self.job("Slow")
        gate = threading.Event()
        self.replies["Slow"] = lambda p, d: (gate.wait(5), (0, result("applied"), ""))[1]
        self.mgr.start_autopilot()
        self.until(lambda: "Slow" in self.seen)
        self.mgr.configure_autopilot({"easy_apply_first": True})
        gate.set()
        self.until(lambda: self.harvests == 2)

    def test_daily_limit_and_wait_until_tomorrow(self) -> None:
        self.cfg["max_per_day"] = 2
        for i in range(4):
            self.job(f"C{i}", 90 - i)
        self.run_round()
        self.assertEqual(len(self.seen), 2)
        self.assertIn("Daily limit", self.mgr.get_status()["last_event"])

    def test_stops_round_after_three_failures_in_a_row(self) -> None:
        for i in range(5):
            self.job(f"F{i}", 90 - i)
            self.replies[f"F{i}"] = "worker crashed"
        self.run_round()
        self.assertEqual(len(self.seen), 3)

    def test_turkey_focus(self) -> None:
        for company, score, place in (("Abroad", 99, "London"), ("Picked", 98, "Berlin"), ("Ist", 80, "İSTANBUL"),
                                      ("Ank", 70, "Ankara, TUR"), ("Tr", 75, "Türkiye")):
            job = self.job(company, score)
            self.db.upsert_jobs([{**self.db.get_job(job), "location": place}])
            if company == "Picked":
                self.db.update_job(job, status="shortlisted")

        def order(region: str) -> list[str]:
            return [j["company"] for j in self.db.get_queue_candidates(region=region)]

        self.assertEqual(order("turkey"), ["Picked", "Ist", "Tr", "Ank"])
        self.assertEqual(order("turkey_first"), ["Picked", "Ist", "Tr", "Ank", "Abroad"])
        self.assertEqual(order("all"), ["Picked", "Abroad", "Ist", "Tr", "Ank"])
        self.assertFalse(self.mgr.configure_autopilot({"region": "mars"})["ok"])
        self.assertTrue(self.mgr.configure_autopilot({"region": "turkey"})["ok"])
        self.run_round()
        self.assertNotIn("Abroad", self.seen)

    def test_hidden_employers_are_not_one_company(self) -> None:
        for i in range(4):
            self.job("Gizli Şirket", 90, title=f"Role {i}")
        self.assertEqual(len(self.db.get_queue_candidates(max_per_company=2)), 4)

    def test_company_limit_and_duplicate_listing(self) -> None:
        self.mgr.configure_autopilot({"max_per_company": 2})
        for i in range(4):
            self.job("Big", 90 - i, title=f"Role {i}")
        self.job("Solo", 70, title="Dev", ats="lever")
        self.job("solo ", 69, title="dev", ats="linkedin")
        self.run_round()
        self.assertEqual(sorted(c.strip().lower() for c in self.seen), ["big", "big", "solo"])

    def test_answer_given_while_busy_is_queued_and_used(self) -> None:
        first, _ = self.job("Ask", 90), self.job("Slow", 80)
        self.waiting_run(first, "Salary?")
        gate = threading.Event()
        self.replies["Slow"] = lambda p, d: (gate.wait(5), (0, result("applied"), ""))[1]
        self.mgr.start_autopilot()
        self.until(lambda: "Slow" in self.seen)
        prompts = []
        self.replies["Ask"] = lambda p, d: (prompts.append(p), (0, result("applied"), ""))[1]
        run = self.db.list_paused_runs()[0]
        res = self.mgr.resume_run(run["id"], human_answer="50k gross", mode_override="auto_submit")
        self.assertTrue(res["ok"] and res["queued"], res)
        self.assertFalse(self.mgr.resume_run(run["id"])["ok"], "a queued run must not be queued twice")
        gate.set()
        self.until(lambda: self.db.get_job(first)["status"] == "applied")
        self.assertIn("50k gross", prompts[0])

    def test_answer_while_waiting_does_not_start_a_new_round(self) -> None:
        self.waiting_run(self.job("Ask"))
        self.run_round()
        self.job("New", 99)
        run_id = self.db.list_paused_runs()[0]["id"]
        self.assertTrue(self.mgr.resume_run(run_id, human_answer="a", mode_override="auto_submit")["ok"])
        self.until(lambda: self.statuses()["Ask"] == "applied")
        time.sleep(0.1)
        self.assertNotIn("New", self.seen)

    def test_turning_off_is_remembered_and_closing_the_app_is_not(self) -> None:
        self.run_round()
        self.stop()
        self.assertTrue(self.manager()._autopilot["enabled"], "closing the app keeps autopilot enabled")
        self.mgr = self.manager()
        self.assertTrue(self.mgr.resume_autopilot_if_enabled())
        self.mgr.stop_queue()
        self.until(lambda: self.mgr._autopilot_thread is None)
        self.assertFalse(self.manager()._autopilot["enabled"])

    def test_off_and_on_again_during_a_job_keeps_one_loop(self) -> None:
        self.job("Slow", 90), self.job("Next", 80)
        gate = threading.Event()
        self.replies["Slow"] = lambda p, d: (gate.wait(5), (0, result("applied"), ""))[1]
        self.mgr.start_autopilot()
        self.until(lambda: self.seen == ["Slow"])
        self.mgr.stop_queue()
        self.mgr.start_autopilot()
        gate.set()
        self.until(lambda: self.statuses().get("Next") == "applied")
        self.assertEqual(self.seen, ["Slow", "Next"])
        self.assertEqual(sum(t.name == "autopilot" for t in threading.enumerate()), 1)

    def test_bad_settings_are_refused(self) -> None:
        for bad in ({"min_score": "x"}, {"min_score": 101}, {"sources": "ats"}, {"discover": "yes"}):
            self.assertFalse(self.mgr.configure_autopilot(bad)["ok"], bad)


class TestNoDoubleApplications(AutopilotCase):
    def test_worker_lost_after_opening_the_form_is_never_retried(self) -> None:
        job = self.job("Lost")

        def die(prompt, shots):
            (shots / "page-1.yml").write_text("x")
            return 124, "", "timeout"

        self.replies["Lost"] = die
        self.run_round()
        self.assertEqual(self.statuses()["Lost"], "skipped")
        self.assertIn("may already be sent", self.db.list_runs()[0]["error_message"])
        self.assertEqual(self.db.get_queue_candidates(), [])
        self.assertEqual(self.db.get_job(job)["status"], "skipped")

    def test_job_is_dropped_after_two_real_failures(self) -> None:
        job = self.job("Bad")
        for _ in range(2):
            self.assertEqual(len(self.db.get_queue_candidates()), 1)
            run = self.db.create_run(job, "lever", "auto_submit")
            self.db.update_run(run["id"], status="failed", steps=["opened"], mark_finished=True)
        self.assertEqual(self.db.get_queue_candidates(), [])

    def test_sent_application_cannot_be_resumed(self) -> None:
        self.job("Done")
        self.run_round()
        self.assertFalse(self.mgr.resume_run(self.db.list_runs()[0]["id"])["ok"])

    def test_crash_recovery(self) -> None:
        job = self.job("X")
        ids = [self.db.create_run(job, "lever", m)["id"] for m in ("auto_submit", "draft_and_pause", "auto_submit")]
        for i in ids[:2]:
            self.db.update_run(i, status="running")
        self.assertEqual(self.mgr.recover(), 3)
        self.assertEqual([self.db.get_run(i)["status"] for i in ids], ["skipped", "failed", "cancelled"])
        self.assertEqual(self.db.get_job(job)["status"], "skipped")

    def test_second_process_cannot_use_the_browser(self) -> None:
        job = self.job("X")
        with open(self.root / "data" / "automation.lock", "a") as other:
            fcntl.flock(other, fcntl.LOCK_EX)
            res = self.mgr.apply_single_async(job)
            self.assertFalse(res["ok"])
            self.assertIn("already running", res["error"])
            self.assertEqual(self.mgr.recover(), 0)


class TestApplyYourself(AutopilotCase):
    def nato(self, title: str, closes: str, score: int = 60) -> int:
        job = self.job("NATO (NATO)", score, title=title, ats="nato_unjobnet")
        self.db.upsert_jobs([{**self.db.get_job(job), "description": f"Vacancy. Closing: {closes}. Staff."}])
        return job

    def reasons(self) -> dict[str, str]:
        return {j["title"]: j["human_reason"] for j in self.db.list_human_jobs()}

    def test_gated_jobs_are_listed_until_the_user_settles_them(self) -> None:
        robot, login = self.job("R", 90, title="Robot"), self.job("L", 80, title="Login")
        self.job("C", 70, title="Closed", ats="ashby")
        self.replies["R"] = result("paused_captcha", error_message="hCaptcha")
        self.replies["L"] = result("paused_login")
        self.replies["C"] = result("closed")
        self.run_round()
        self.assertEqual(self.reasons(), {"Robot": "paused_captcha", "Login": "paused_login"})
        self.assertEqual(self.db.list_human_jobs()[0]["human_detail"], "hCaptcha")
        self.mgr.clear_history()
        self.assertEqual(len(self.reasons()), 2, "clearing history keeps the list")
        self.db.update_job(robot, notes="called them")
        self.assertIn("Robot", self.reasons())
        self.db.update_job(robot, status="skipped")
        self.db.update_job(login, status="new")
        self.assertEqual(self.reasons(), {})
        self.assertEqual([j["id"] for j in self.db.get_queue_candidates()], [login])

    def test_nato_is_prepared_but_never_sent(self) -> None:
        done: list[str] = []
        self.mgr._nato_preparer = lambda job: done.append(job["title"]) or "LETTER"
        for i in range(4):
            self.nato(f"N{i}", "14 Jan 2099", 60 - i)
        self.nato("Old", "14 Dec 2020", 90)
        self.run_round()
        self.assertEqual(done, ["N0", "N1", "N2"])
        self.assertEqual(self.seen, [])
        self.assertEqual(set(self.reasons()), {"N0", "N1", "N2", "N3"})
        self.assertEqual(self.db.list_human_jobs()[0]["closes"], "2099-01-14")

    def test_failed_preparation_does_not_stop_applying(self) -> None:
        self.mgr._nato_preparer = mock.Mock(side_effect=RuntimeError("limit"))
        self.nato("N0", "14 Jan 2099"), self.nato("N1", "14 Jan 2099"), self.job("A")
        self.run_round()
        self.assertEqual(self.mgr._nato_preparer.call_count, 1)
        self.assertEqual(self.seen, ["A"])

    def test_no_letter_where_nato_forbids_ai(self) -> None:
        from core import claude_helper
        profile = {"identity": {"full_name": "X"}, "education": 1, "experience_summary": 1,
                   "embedded_and_systems": 1, "certifications": 1}
        job = {"title": "T", "location": "L", "description": "D"}
        with mock.patch.object(claude_helper, "_run_claude", return_value="REQUIREMENTS") as run:
            banned = claude_helper.prepare_nato_application(
                job, "or generative artificial-intelligence (AI) tools will be rejected", profile)
            self.assertNotIn("MOTIVATION LETTER", run.call_args.args[0])
            allowed = claude_helper.prepare_nato_application(job, "Security duties", profile)
            self.assertIn("MOTIVATION LETTER", run.call_args.args[0])
        self.assertTrue(banned.startswith("NO LETTER"))
        self.assertEqual(allowed, "REQUIREMENTS")

    def test_prompt_is_sent_on_stdin(self) -> None:
        from core import claude_helper
        done = mock.Mock(returncode=0, stdout="ok", stderr="")
        # Pin the engine: the checkout's own config/ may choose Antigravity.
        with mock.patch("shutil.which", return_value="claude"), \
             mock.patch.object(claude_helper.ai, "choose", return_value=claude_helper.ai.CLAUDE), \
             mock.patch.object(claude_helper.subprocess, "run", return_value=done) as run:
            claude_helper._run_claude("PROMPT")
        self.assertEqual(run.call_args.kwargs["input"], "PROMPT")
        self.assertNotIn("PROMPT", run.call_args.args[0])

    def test_old_database_is_upgraded_with_reasons(self) -> None:
        job = self.job("Old")
        self.db.update_job(job, status="skipped", notes="Skipped: the site showed a CAPTCHA. hCaptcha box")
        with self.db._connect() as conn:
            for col in ("human_reason", "human_detail", "prepared"):
                conn.execute(f"ALTER TABLE jobs DROP COLUMN {col}")
        listed = JobDB(self.root / "data" / "applications.db").list_human_jobs()
        self.assertEqual([(j["human_reason"], j["human_detail"]) for j in listed], [("paused_captcha", "hCaptcha box")])


class TestWorkerSandbox(AutopilotCase):
    def test_worker_has_no_built_in_tools_and_sees_only_its_folder(self) -> None:
        shots = self.root / "data" / "screenshots" / "run_1"
        for engine in ("playwright_mcp", "chrome"):
            with (
                mock.patch("core.auto_applier.shutil.which", return_value="/usr/bin/claude"),
                mock.patch("core.auto_applier.find_browser_executable", return_value="/usr/bin/brave"),
                mock.patch("core.auto_applier.subprocess.Popen") as popen,
            ):
                popen.return_value.communicate.return_value = ("", "")
                AutoApplyManager._run_claude_browser(self.mgr, "PROMPT", shots, engine)
            cmd = popen.call_args.args[0]
            self.assertEqual(cmd[cmd.index("--tools") + 1], "")
            self.assertNotIn("PROMPT", cmd)  # other users can read command lines
            self.assertEqual(popen.return_value.communicate.call_args.kwargs["input"], "PROMPT")
            self.assertEqual(cmd[cmd.index("--permission-mode") + 1], "dontAsk")
            self.assertEqual(popen.call_args.kwargs["cwd"], str(shots))
        config = (self.root / "data" / "playwright_mcp_config.json").read_text()
        self.assertNotIn("unrestricted", config)

    def test_page_dumps_and_cv_copy_are_removed_but_screenshots_stay(self) -> None:
        self.job("A")

        def work(prompt, shots):
            self.assertEqual(len(list(shots.glob("My_CV_*.pdf"))), 1)
            for name in ("page-1.yml", "console-1.log", "confirmation.png"):
                (shots / name).write_text("x")
            return 0, result("applied"), ""

        self.replies["A"] = work
        self.run_round()
        left = [p.name for p in (self.root / "data" / "screenshots" / "run_1").iterdir()]
        self.assertEqual(left, ["confirmation.png"])
        self.assertTrue(self.cv.is_file())


class TestClearHistory(AutopilotCase):
    def test_clear_keeps_daily_count_and_open_items(self) -> None:
        self.job("Sent", 90), self.job("Fail", 80)
        self.waiting_run(self.job("Ask", 70))
        self.replies["Fail"] = result("failed")
        self.run_round()
        self.assertEqual(self.mgr.clear_history(), 2)
        self.assertEqual(self.statuses(), {"Ask": "paused_question"})
        self.assertEqual(self.db.count_automated_applied_today(), 1)
        self.assertEqual([p.name for p in (self.root / "data" / "screenshots").iterdir()], [])
        self.assertEqual(self.mgr.clear_history(), 0)
        self.assertEqual(self.mgr.clear_history(include_paused=True), 1)


class TestServerSecurity(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), web_app.OptimizerHandler)
        cls.port = cls.server.server_address[1]
        threading.Thread(target=cls.server.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()

    def call(self, path: str, body: bytes | None = None, **headers: str) -> int:
        try:
            with urlopen(Request(f"http://127.0.0.1:{self.port}{path}", data=body, headers=headers), timeout=10) as r:
                return r.status
        except HTTPError as err:
            err.close()
            return err.code

    def test_other_websites_are_refused(self) -> None:
        with mock.patch.object(web_app.STATE, "auto") as auto:
            self.assertEqual(self.call("/api/auto/autopilot", b'{"enabled":true}', Origin="https://evil.test"), 403)
            self.assertEqual(self.call("/api/auto/autopilot", b'{"enabled":true}', Origin="null"), 403)
            auto.start_autopilot.assert_not_called()
        self.assertEqual(self.call("/api/meta", Host="evil.test"), 403)
        self.assertEqual(self.call("/api/stats", Origin=f"http://127.0.0.1:{self.port}"), 200)

    def test_bad_input_is_a_400(self) -> None:
        self.assertEqual(self.call("/api/jobs/manual", b"{broken"), 400)
        self.assertEqual(self.call("/api/jobs?min_score=abc"), 400)
        self.assertEqual(self.call("/api/jobs/manual", b'{"company":"a","title":"b","url":"javascript:alert(1)"}'), 400)
        self.assertEqual(self.call("/api/jobs/999999999"), 404)

    def test_cv_with_turkish_letters_opens(self) -> None:
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(web_app, "CV_DIR", Path(tmp)):
            (Path(tmp) / "Özgeçmiş_ığ.pdf").write_bytes(b"%PDF-1.4")
            url = f"http://127.0.0.1:{self.port}/api/cv/view?path={quote(tmp + '/Özgeçmiş_ığ.pdf')}"
            with urlopen(url, timeout=10) as r:
                self.assertEqual((r.status, r.read()), (200, b"%PDF-1.4"))

    def test_static_files(self) -> None:
        for path in ("/", "/static/app.css", "/static/app.js", "/static/giga.jpg"):
            self.assertEqual(self.call(path), 200)
        self.assertEqual(self.call("/static/../app.py"), 404)
        self.assertEqual(self.call("/static/other.jpg"), 404)  # only the one cover image is served


if __name__ == "__main__":
    unittest.main()
