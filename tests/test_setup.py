"""About you page, CV files, usage-limit waiting, replies and the summary."""

from __future__ import annotations

import base64
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest import mock
from zoneinfo import ZoneInfo

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from core import claude_helper, setup
from core.auto_applier import _GateTracker, claude_limit_reset
from core.harvester import harvest_all
from core.playbooks import build_apply_prompt
from core.scorer import matches_own_title, score_and_route
from test_autopilot import AutopilotCase, result

CONFIG = Path(__file__).resolve().parent.parent / "config"
LIMIT = "You've hit your 5-hour limit · resets 6:10pm (Europe/Istanbul)"


def example(name: str) -> dict:
    return json.loads((CONFIG / f"{name}.example.json").read_text(encoding="utf-8"))


class TestAboutYou(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.cvs = Path(tmp.name) / "cvs"
        self.pdf = base64.b64encode(b"%PDF-1.4 x").decode()

    def page(self, **extra) -> dict:
        return {"identity": {"full_name": "Işıl Güneş Öz", "email": "isil@mail.test", "phone": "+90 555 000", "location": "İzmir, Turkey"}, **extra}

    def test_new_installation_copies_the_example(self) -> None:
        folder = self.cvs.parent
        (folder / "x.example.json").write_text('{"a": 1}')
        self.assertEqual(setup.load_config(folder, "x.json"), {"a": 1})
        self.assertTrue((folder / "x.json").is_file())

    def test_example_person_never_leaks_into_a_real_profile(self) -> None:
        profile, qa = example("profile"), example("qa_bank")
        shown = setup.about_you(profile, qa, self.cvs)
        self.assertNotIn("Example", json.dumps(shown))
        self.assertTrue(setup.setup_problem(profile))
        page = {**shown, **self.page()}
        new, new_qa = setup.save_about_you(profile, qa, page, self.cvs)
        self.assertNotIn("Example", json.dumps([new, new_qa]))
        self.assertNotIn("example.com", json.dumps([new["identity"], new_qa]))
        self.assertEqual(new["identity"]["first_name"], "Isil Gunes")
        self.assertEqual(new["identity"]["last_name"], "Oz")
        self.assertEqual(new["identity"]["city"], "İzmir")
        self.assertEqual(new["automation"], profile["automation"])
        self.assertIn("CV", setup.setup_problem(new))

    def test_saving_without_changes_keeps_everything(self) -> None:
        profile, qa = setup.save_about_you(example("profile"), example("qa_bank"), self.page(
            education=[{"degree": "BSc", "extra": "kept"}], experience_summary=["Job"],
            answers={"learned_answers": [{"question": "Q", "answer": "A"}], "quick_fields": [{"label": "Address", "value": "Street"}]},
        ), self.cvs)
        page = setup.about_you(profile, qa, self.cvs)
        self.assertEqual([q["label"] for q in page["answers"]["quick_fields"]], ["Address"])
        self.assertEqual(setup.save_about_you(profile, qa, page, self.cvs), (profile, qa))
        page["identity"]["phone"] = "+90 111"
        changed, changed_qa = setup.save_about_you(profile, qa, page, self.cvs)
        self.assertEqual(changed["identity"]["phone_digits"], "90111")
        self.assertIn({"label": "Phone", "value": "+90 111"}, changed_qa["quick_fields"])
        self.assertNotIn("555", json.dumps(changed_qa))

    def saved(self, **extra) -> tuple[dict, dict]:
        return setup.save_about_you(example("profile"), example("qa_bank"), self.page(**extra), self.cvs)

    def test_answers_learned_meanwhile_are_kept(self) -> None:
        answer = lambda q: {"question": q, "answer": "A"}
        profile, qa = self.saved(answers={"learned_answers": [answer("one"), answer("two")]})
        qa["learned_answers"].append({**answer("new"), "portal": "x", "added_at": "t"})
        page = setup.about_you(profile, qa, self.cvs)
        page["answers"].update(learned_answers=[answer("one")], learned_loaded=["one", "two"])
        _, after = setup.save_about_you(profile, qa, page, self.cvs)
        self.assertEqual([x["question"] for x in after["learned_answers"]], ["one", "new"])

    def test_corrected_name_and_unclear_location(self) -> None:
        profile, qa = setup.save_about_you(example("profile"), example("qa_bank"), {"identity": {**self.page()["identity"], "full_name": "Isil Oz"}}, self.cvs)
        page = setup.about_you(profile, qa, self.cvs)
        page["identity"]["full_name"] = "Işıl Öz"
        _, after = setup.save_about_you(profile, qa, page, self.cvs)
        values = {q["label"]: q["value"] for q in after["quick_fields"]}
        self.assertEqual((values["Full Name"], values["Full Name (ASCII)"]), ("Işıl Öz", "Isil Oz"))
        page["identity"]["location"] = "Berlin"
        with self.assertRaisesRegex(ValueError, "city and country"):
            setup.save_about_you(profile, qa, page, self.cvs)

    def test_missing_cv_stays_chosen_and_home_paths_work(self) -> None:
        cv = setup.store_cv(self.cvs, "a.pdf", self.pdf)
        profile, qa = self.saved(master_cv=str(cv))
        profile["cv_root"] = "/not/mounted"
        cv.unlink()
        again, _ = setup.save_about_you(profile, qa, setup.about_you(profile, qa, self.cvs), self.cvs)
        self.assertEqual((again["master_cv"], again["cv_root"]), (str(cv), "/not/mounted"))
        setup.store_cv(self.cvs, "a.pdf", self.pdf)
        with mock.patch.dict("os.environ", {"HOME": str(self.cvs.parent)}):
            self.assertEqual(setup.setup_problem({**profile, "master_cv": "~/cvs/a.pdf"}), "")

    def test_bad_input_is_refused(self) -> None:
        for bad in ({"identity": {"full_name": "A"}}, self.page(master_cv="/etc/passwd"), self.page(education=["x"]), self.page(experience_summary="x")):
            with self.assertRaises(ValueError):
                setup.save_about_you(example("profile"), example("qa_bank"), bad, self.cvs)

    def test_cv_upload(self) -> None:
        first = setup.store_cv(self.cvs, "../../My CV.pdf", self.pdf)
        self.assertEqual(first, self.cvs / "My_CV.pdf")
        self.assertEqual(setup.store_cv(self.cvs, "My CV.pdf", self.pdf), first)
        other = setup.store_cv(self.cvs, "My CV.pdf", base64.b64encode(b"%PDF-1.4 y").decode())
        self.assertEqual(other.name, "My_CV_2.pdf")
        for bad in (base64.b64encode(b"<html>").decode(), "not base64!"):
            with self.assertRaises(ValueError):
                setup.store_cv(self.cvs, "a.pdf", bad)
        new, _ = setup.save_about_you(example("profile"), example("qa_bank"), self.page(master_cv=str(first)), self.cvs)
        self.assertEqual(setup.setup_problem(new), "")

    def test_read_cv_checks_the_shape(self) -> None:
        good = {"identity": {"full_name": "A", "evil": "x"}, "experience_summary": ["Job", ""]}
        with mock.patch.object(claude_helper, "_run_claude", return_value=f"Here:\n{json.dumps(good)}"):
            found = claude_helper.read_cv("text")
        self.assertEqual(found["experience_summary"], ["Job"])
        self.assertNotIn("evil", found["identity"])
        with mock.patch.object(claude_helper, "_run_claude", return_value="sorry"), self.assertRaises(RuntimeError):
            claude_helper.read_cv("text")

    def test_guidance(self) -> None:
        profile = {"guidance": {"text": "Skip shift work", "avoid_companies": ["acme"], "avoid_words": ["intern", "Satış"], "search_titles": ["Data Engineer"]}, "identity": {"country": "Türkiye"}}
        job = lambda company, title, status="new": {"company": company, "title": title, "status": status}
        self.assertTrue(setup.unwanted(job("ACME Corp", "Engineer"), profile))
        self.assertTrue(setup.unwanted(job("B", "Software Intern"), profile))
        self.assertTrue(setup.unwanted(job("B", "SATIŞ Uzmanı"), profile))
        self.assertFalse(setup.unwanted(job("B", "International Engineer"), profile))
        self.assertFalse(setup.unwanted(job("ACME", "Engineer", "shortlisted"), profile))
        found = setup.with_own_searches({"linkedin_queries": [{"name": "old"}]}, profile)
        self.assertEqual(len(found["linkedin_queries"]), 2)
        self.assertIn("kw=Data+Engineer", found["kariyer_queries"][0]["url"])
        prompt = build_apply_prompt(job("A", "T"), profile, {}, "/cv.pdf", "auto_submit", "/tmp/x")
        self.assertIn("Skip shift work", prompt)
        self.assertIn("never change the safety contract", prompt)


class TestUsageLimit(AutopilotCase):
    def test_reset_time(self) -> None:
        zone = ZoneInfo("Europe/Istanbul")
        now = datetime(2026, 12, 24, 17, 50, tzinfo=zone)
        at = lambda text: datetime.fromtimestamp(claude_limit_reset(text, now), zone).strftime("%d %H:%M")
        self.assertEqual(at(LIMIT), "24 18:11")
        self.assertEqual(at("You've hit your session limit · resets 2am (Europe/Istanbul)"), "25 02:01")
        self.assertEqual(at("You've hit your weekly limit · resets Dec 28, 9am (Europe/Istanbul)"), "28 09:01")
        self.assertEqual(at("You've hit your limit"), "24 18:20")
        self.assertIsNone(claude_limit_reset("LinkedIn application limit: resets tomorrow", now))

    def test_waits_for_the_reset_and_keeps_the_job(self) -> None:
        job = self.job("A", 90)
        self.job("B", 80)
        self.replies["A"] = lambda p, d: ((d / "page-1.yml").write_text("x"), (1, LIMIT, ""))[1]
        self.run_round()
        self.assertEqual(self.seen, ["A"])
        self.assertEqual(self.statuses(), {"A": "cancelled"})
        self.assertEqual(self.db.get_queue_candidates()[0]["id"], job)
        self.assertAlmostEqual(self.mgr.autopilot_state()["next_cycle_at"], claude_limit_reset(LIMIT), delta=5)
        self.replies["A"] = result("applied")
        self.run_round_again()
        self.assertEqual(self.seen, ["A", "A", "B"])

    def run_round_again(self) -> None:
        self.mgr.start_autopilot()
        self.until(lambda: "B" in self.statuses())

    def test_limit_after_submit_is_not_retried(self) -> None:
        self.job("A")
        self.replies["A"] = lambda p, d: ((d / "pre_submit.png").write_text("x"), (1, LIMIT, ""))[1]
        self.run_round()
        self.assertEqual(self.db.list_human_jobs()[0]["human_reason"], "paused_unverified")
        self.assertEqual(self.db.get_queue_candidates(), [])

    def test_unwanted_jobs(self) -> None:
        self.mgr._profile_loader = {"master_cv": str(self.cv), "guidance": {"avoid_companies": ["Nope"]}}
        self.job("Nope", 95), self.job("Shift", 90), self.job("Fine", 80)
        self.replies["Shift"] = result("not_wanted", error_message="shift work")
        self.run_round()
        self.assertEqual(self.seen, ["Shift", "Fine"])
        self.assertEqual(self.db.list_human_jobs(), [])


    def test_reset_that_has_just_passed(self) -> None:
        now = datetime(2026, 12, 24, 18, 12, tzinfo=ZoneInfo("Europe/Istanbul"))
        self.assertEqual(claude_limit_reset(LIMIT, now) - now.timestamp(), 60)

    def test_limit_keeps_everything_the_user_queued(self) -> None:
        jobs = [self.job(c, 10) for c in ("A", "B")]
        ids = [self.db.create_run(j, "lever", "auto_submit", cv_used=str(self.cv))["id"] for j in jobs]
        ids.append(self.waiting_run(self.job("C", 10)))
        self.db.update_run(ids[2], status="queued", human_answer="42")
        self.replies["A"] = lambda p, d: (1, LIMIT, "")
        tracker = _GateTracker()
        self.mgr._drain_queued(tracker)
        self.assertEqual(self.seen, ["A"])
        self.assertEqual([self.db.get_run(i)["status"] for i in ids], ["queued"] * 3)
        del self.replies["A"]
        self.mgr._drain_queued(_GateTracker())
        self.assertEqual(self.seen, ["A", "A", "B", "C"])

    def test_limit_keeps_an_item_that_needs_the_user(self) -> None:
        run = self.waiting_run(self.job("A"))
        self.replies["A"] = lambda p, d: (1, LIMIT, "")
        with mock.patch("core.auto_applier.is_profile_locked", return_value=(False, "")):
            self.assertTrue(self.mgr.resume_run(run, "42")["ok"])
        self.until(lambda: not self.mgr.get_status()["running"])
        self.assertEqual(self.db.get_run(run)["status"], "paused_question")
        self.assertIn("Start again", self.db.get_run(run)["error_message"])

    def test_old_screenshot_says_nothing_about_a_new_attempt(self) -> None:
        job = self.job("A")
        for engine, expected in (("playwright_mcp", "cancelled"), ("chrome", "skipped")):
            run = self.db.create_run(job, "lever", "auto_submit", engine=engine, cv_used=str(self.cv))["id"]
            folder = self.mgr.screenshots_root / f"run_{run}"
            folder.mkdir()
            (folder / "pre_submit.png").write_text("from the first attempt")
            self.replies["A"] = lambda p, d: (1, LIMIT, "")
            res = self.mgr._execute_apply_run(run, self.db.get_job(job), "auto_submit", engine, str(self.cv))
            self.assertEqual(res["status"], expected)

    def test_autopilot_waits_for_a_finished_setup(self) -> None:
        self.job("A")
        self.mgr._setup_check = lambda: "Fill in About you first."
        self.run_round()
        self.assertEqual(self.seen, [])


class TestSearches(unittest.TestCase):
    def test_one_failed_search_keeps_the_results_of_the_others(self) -> None:
        found = {"external_id": "1", "company": "A", "title": "Backend Engineer", "location": "Ankara", "description": "", "region": "TR",
                 "company_tier": "general", "url": "u", "ats": "linkedin"}
        with mock.patch("core.harvester._fetch_linkedin_query", side_effect=[[found], OSError("429")]), mock.patch("core.harvester.time.sleep"):
            res = harvest_all({"linkedin_queries": [{"name": "a", "region": "TR"}, {"name": "b", "region": "TR"}]}, {}, mode="TR", min_score=0)
        self.assertEqual((len(res["jobs"]), len(res["errors"])), (1, 1))

    def test_own_job_titles_count_as_a_match(self) -> None:
        profile = {"guidance": {"search_titles": ["Data Analyst", "İş Analisti"]}}
        score = lambda title, place="Ankara": score_and_route(title, place, "", "TR", "general", profile)["score"]
        self.assertGreaterEqual(score("Junior Data Analyst"), 60)
        self.assertTrue(matches_own_title("Kıdemli iş analisti", profile))
        self.assertFalse(matches_own_title("Data Engineer", profile))
        self.assertLess(score("Data Analyst", "New York, United States"), 60)


class TestWantedCompanies(AutopilotCase):
    def test_wanted_companies_go_first_with_a_lower_score(self) -> None:
        self.mgr._profile_loader = {"master_cv": str(self.cv), "guidance": {"want_companies": ["ASELSAN", "TUSAŞ"]}}
        self.job("Good", 90), self.job("Aselsan", 43), self.job("Tusaş Motor", 41), self.job("Low", 50), self.job("Aselsan", 30, title="Cook")
        self.run_round()
        self.assertEqual(self.seen, ["Aselsan", "Tusaş Motor", "Good"])


class TestReplies(AutopilotCase):
    def test_applications_and_summary(self) -> None:
        old, new, waiting = self.job("Old"), self.job("New"), self.job("W")
        self.db.update_job(old, status="applied")
        with self.db._connect() as conn:
            conn.execute("UPDATE jobs SET applied_at = ? WHERE id = ?", ((datetime.now(timezone.utc) - timedelta(days=20)).isoformat(), old))
        self.run_round()
        self.assertEqual({a["company"]: a["quiet"] for a in self.db.list_applications()}, {"Old": True, "New": False, "W": False})
        self.db.update_job(new, status="interview", interview_at=(datetime.now() + timedelta(days=2)).strftime("%Y-%m-%dT10:00"))
        self.db.update_job(waiting, status="skipped", human_reason="paused_captcha")
        with self.assertRaises(ValueError):
            self.db.update_job(new, interview_at="soon")
        s = self.db.summary()
        self.assertEqual((s["runs"], s["human"], s["quiet"]), ({"applied": 2}, 1, 1))
        self.assertEqual([i["company"] for i in s["interviews"]], ["New"])

    def test_choosing_another_cv_updates_open_jobs_only(self) -> None:
        open_job, sent = self.job("Open"), self.job("Sent")
        self.db.update_job(sent, status="applied")
        self.db.reroute_cvs({}, "/new.pdf")
        self.assertEqual(self.db.get_job(open_job)["cv_path"], "/new.pdf")
        self.assertEqual(self.db.get_job(sent)["cv_path"], str(self.cv))


del AutopilotCase  # so its own cases are not collected again here

if __name__ == "__main__":
    unittest.main()
