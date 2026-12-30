#!/usr/bin/env python3
"""Write the golden files that pin the Python app's pure behaviour for the Rust port.

    python3 -I rust/parity/gen_golden.py            # from the repository root

It imports the Python app from this checkout (core/), calls its pure functions on fixed, made-up
inputs and writes rust/parity/golden/*.json. The Rust crates load these files in their tests
(`include_str!`) and must produce the same outputs. Regenerate only when the Python code changes on
purpose; the diff of the golden files then shows what changed.

Nothing here touches the network, the user's config/ or data/, or a real engine: time-dependent
functions get a fixed `now`, file-system ones a temporary folder, and AI calls are replaced by a
function that returns the prompt.
"""

from __future__ import annotations

import json
import os
from datetime import datetime
from pathlib import Path
import sys
import tempfile
from zoneinfo import ZoneInfo

REPO = Path(__file__).resolve().parents[2]
# The Python app is no longer in the tree: GIGA_PYTHON_REPO names a folder with its code
# (rust/parity/python-checkout.sh DIR puts the last Python commit there).
PYTHON_REPO = Path(os.environ.get("GIGA_PYTHON_REPO") or REPO)
sys.path.insert(0, str(PYTHON_REPO))

from core import claude_helper, discovery, engine, gates, harvester, playbooks, profile_sync, scorer, setup  # noqa: E402
from core import agy_guard, autopilot_settings, career_pages, worker_output  # noqa: E402
from core.automation_config import read_automation_config  # noqa: E402
from urllib.parse import parse_qs, quote, quote_plus, urljoin, urlsplit  # noqa: E402

OUT = Path(__file__).resolve().parent / "golden"
NOW = datetime(2026, 12, 30, 10, 0, 0, tzinfo=ZoneInfo("Europe/Istanbul"))
SHOT_DIR = "/tmp/giga-golden/run_7"  # resolve() keeps it as it is (no symlinks, need not exist)


def write(name: str, data: object) -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / f"{name}.json").write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def error_of(fn, *args, **kwargs) -> dict:
    """{"ok": value} or {"error": [type name, message]}."""
    try:
        return {"ok": fn(*args, **kwargs)}
    except Exception as exc:  # noqa: BLE001
        return {"error": [type(exc).__name__, str(exc)]}


# ----------------------------------------------------------------------
# Profiles (made up)
# ----------------------------------------------------------------------
CVS = {
    tier: {track: f"/cv/{tier}_{track}.pdf" for track in setup.TRACKS} for tier in setup.TIERS
}
PROFILE = {
    "identity": {
        "full_name": "Deniz Fixture", "ascii_name": "Deniz Fixture", "first_name": "Deniz", "last_name": "Fixture",
        "email": "deniz@giga-fixture.invalid", "phone": "+900000000001", "location": "İstanbul, Türkiye",
        "city": "İstanbul", "country": "Türkiye", "github": "https://github.com/fixture", "website": "",
        "availability": "One month", "linkedin": "https://www.linkedin.com/in/fixture/",
    },
    "education": [{"degree": "M.Sc.", "institution": "Fixture University", "dates": "2022 - 2024", "gpa": "4.00"}],
    "experience_summary": ["Security Engineer, Fixture Ltd (2024 - Present): Rust detection rules."],
    "embedded_and_systems": ["STM32 board."],
    "certifications": ["Fixture Cert"],
    "master_cv": "/cv/master.pdf",
    "cvs": CVS,
    "guidance": {"text": "Prefer security roles; no relocation.", "search_titles": ["Rust Developer", "Siber Güvenlik Uzmanı"],
                 "want_companies": ["Wanted Co", "Çağrı Teknoloji"], "avoid_companies": ["Avoid Corp"], "avoid_words": ["sales", "intern"]},
}
PLAIN = {k: v for k, v in PROFILE.items() if k != "guidance"}
PROFILES = {"plain": PLAIN, "with_guidance": PROFILE, "empty": {}}
QA = {
    "quick_fields": [{"label": "Full Name", "value": "Deniz Fixture"}],
    "standard_answers": [{"label": "Bio", "value": "Engineer."}],
    "auto_answers": {"english_proficiency": "Professional", "turkish_proficiency": "Native"},
    "learned_answers": [{"question": "Notice?", "answer": "One month", "portal": "generic", "added_at": "2026-01-01T00:00:00+00:00"}],
}


def scorer_golden() -> None:
    titles = [
        "Security Engineer", "Senior Security Engineer", "Staff Software Engineer", "Principal AI Researcher",
        "Junior Backend Developer", "Sales Engineer", "Account Executive", "HR Business Partner", "YAZILIM MÜHENDİSİ",
        "Siber Güvenlik Uzmanı", "SİBER GÜVENLİK UZMANI", "Gömülü Yazılım Geliştirici", "DevSecOps Engineer II",
        "ML Engineer, LLM Evaluation", "Firmware Engineer (STM32)", "Rust Developer", "Senior Rust Developer",
        "Red Team Operator", "Cyber Security Analyst - NATO", "Product Designer", "Intern, Cloud Security",
        "C++ Systems Engineer", "Head of Platform", "Security Architect", "Mid-level Full-Stack Developer",
        "Technical Writer", "Data Engineer", "KERNEL ENGINEER", "\u212aernel developer", "Agentic AI Engineer",
    ]
    write("engineering_role", [{"title": t, "is_engineering_role": scorer.is_engineering_role(t)} for t in titles])

    cases = []
    descriptions = [
        "",
        "We use Rust, SIEM and EDR. 3+ years of experience required. LLM and AI security work.",
        "Kubernetes security, CI/CD security, Terraform, GitHub Actions. 8+ years experience.",
        "Embedded firmware on STM32 and ESP32, RTOS, UART, SPI. 5 years of experience.",
        "Posted on kariyer.net. Python, FastAPI, PostgreSQL, Docker.",
        "Agentic AI, MCP, model context protocol, LoRA fine-tuning, vLLM, AI security, red team.",
        "x" * 7000 + " rust",
    ]
    locations = ["İstanbul, Türkiye", "Ankara, Turkey", "Berlin, Germany", "Remote", "Remote (US only)", "San Francisco, CA",
                 "", "London, United Kingdom", "Kocaeli", "Worldwide", "Tokyo, Japan"]
    for i, title in enumerate(titles):
        for j, loc in enumerate(locations):
            if (i + j) % 3:
                continue
            desc = descriptions[(i * 7 + j) % len(descriptions)]
            for region, tier, ats in (("TR", "general", ""), ("Global", "global", "kariyer"), ("EU", "bogus", "lever")):
                for pkey in ("plain", "with_guidance"):
                    args = dict(title=title, location=loc, description=desc, company_region=region, company_tier=tier, ats=ats)
                    case_in = {**args, "description": (i * 7 + j) % len(descriptions), "profile": pkey}
                    cases.append({"input": case_in, "output": scorer.score_and_route(**args, profile=PROFILES[pkey])})
    # `description` in a case is an index into `descriptions` (keeps the file small).
    write("scorer", {"profiles": PROFILES, "descriptions": descriptions, "cases": cases})
    write("same_title", [
        {"title": t, "wanted": w, "same_title": scorer.same_title(t, w)}
        for t in ("Senior Rust Developer", "RUST DEVELOPER (İstanbul)", "Siber Güvenlik Uzmanı", "Developer")
        for w in ("Rust Developer", "siber güvenlik uzmanı", "", "rust")
    ])


def prompts_golden() -> None:
    prompts: dict[str, str] = {"agy_browser_preamble": engine.AGY_BROWSER_PREAMBLE}
    job = {
        "id": 7, "company": "Fixture Security", "title": "Security Engineer", "location": "İstanbul, Türkiye", "region": "TR",
        "ats": "linkedin", "url": "https://www.linkedin.com/jobs/view/4100000001/", "track": "cyber", "tier": "general",
        "description": "Rust detection engineering. " * 200, "cv_path": "/cv/general_cyber.pdf",
    }
    portals = {
        "linkedin": ("linkedin", "https://www.linkedin.com/jobs/view/1/"),
        "kariyer": ("kariyer", "https://www.kariyer.net/is-ilani/x-1234567"),
        "greenhouse": ("", "https://boards.greenhouse.io/x/jobs/1"),
        "lever": ("lever", "https://jobs.lever.co/x/1"),
        "ashby": ("ashby", "https://jobs.ashbyhq.com/x/1"),
        "baykar": ("baykar", "https://kariyer.baykartech.com/en/x/"),
        "workday": ("", "https://x.wd3.myworkdayjobs.com/en-US/jobs/1"),
        "generic": ("career_page", "https://firm.example/careers#/jobs"),
    }
    for name, (ats, url) in portals.items():
        for mode in ("draft_and_pause", "auto_submit", "nonsense"):
            for eng in ("playwright_mcp", "chrome"):
                if name not in ("linkedin", "generic") and (mode == "nonsense" or eng == "chrome"):
                    continue
                prompts[f"apply/{name}/{mode}/{eng}"] = playbooks.build_apply_prompt(
                    job={**job, "ats": ats, "url": url}, profile=PROFILE, qa_bank=QA, cv_path="/tmp/giga-golden/run_7/CV_20261230-0900.pdf",
                    mode=mode, run_screenshot_dir=SHOT_DIR, engine=eng)
    prompts["apply/with_human_answer_transcript_no_guidance"] = playbooks.build_apply_prompt(
        job=job, profile=PLAIN, qa_bank=QA, cv_path="/tmp/cv.pdf", mode="auto_submit", run_screenshot_dir=SHOT_DIR,
        human_answer="  50000 TRY net  ", transcript_path="/tmp/giga-golden/run_7/transcript.pdf")
    prompts["apply/empty_profile"] = playbooks.build_apply_prompt(
        job={"id": None}, profile={}, qa_bank={}, cv_path="", mode="draft_and_pause", run_screenshot_dir=SHOT_DIR, human_answer="   ")
    for portal in ("kariyer", "linkedin", "career_page", "", "  LinkedIn "):
        for eng in ("playwright_mcp", "chrome", ""):
            for max_jobs in (15, 0, 99):
                prompts[f"discover/{portal.strip() or 'none'}/{eng or 'none'}/{max_jobs}"] = playbooks.build_discover_prompt(
                    portal=portal, query_url="https://www.kariyer.net/is-ilanlari?kw=siber", query_name="Kariyer.net · Siber \"Güvenlik\"" if max_jobs == 15 else "",
                    max_jobs=max_jobs, engine=eng)
    changes = profile_sync.clean_changes([
        {"section": "Headline", "current": "", "new": "Security Engineer | Rust", "reason": "Missing."},
        {"section": "About", "current": "old", "new": "old"},
        "junk",
        {"section": "Skills", "current": "Python", "new": "Python, Rust", "reason": 5},
    ])
    for key, site in profile_sync.SITES.items():
        prompts[f"profile_check/{key}"] = profile_sync.build_check_prompt(key, PROFILE, QA["auto_answers"])
        prompts[f"profile_check/{key}/no_guidance"] = profile_sync.build_check_prompt(key, PLAIN, {})
        prompts[f"profile_fill/{key}"] = profile_sync.build_fill_prompt(key, changes)

    captured: list[str] = []

    def fake_run(prompt: str, model: str = "sonnet", timeout: int = 90) -> str:
        captured.append(f"[model={model} timeout={timeout}]\n{prompt}")
        return '{"identity": {}}'

    original = claude_helper._run_claude
    claude_helper._run_claude = fake_run
    try:
        claude_helper.read_cv("CV TEXT\nDeniz Fixture\nRust")
        prompts["text/read_cv"] = captured.pop()
        for pkey in ("plain", "with_guidance"):
            claude_helper.analyze_fit(job, PROFILES[pkey])
            prompts[f"text/analyze_fit/{pkey}"] = captured.pop()
            claude_helper.draft_answer(job, "Why us?", PROFILES[pkey], language="Turkish")
            prompts[f"text/draft_answer/{pkey}"] = captured.pop()
            claude_helper.suggest_cv_changes(job, "general_cyber.pdf", "CV TEXT " * 3000, [f"cv{i}.pdf" for i in range(45)], PROFILES[pkey])
            prompts[f"text/cv_advice/{pkey}"] = captured.pop()
        for name, posting in (("nato", "Duties: SOC work."), ("nato_no_ai", "Applications prepared with Generative AI are rejected.")):
            nato = {**job, "ats": "nato_unjobnet", "description": "NATO official vacancy. Closing: 05 Jan 2099."}
            result = claude_helper.prepare_nato_application(nato, posting, PROFILE)
            prompts[f"text/{name}"] = captured.pop()
            prompts[f"text/{name}/result"] = result
    finally:
        claude_helper._run_claude = original
    write("prompts", prompts)


def worker_output_golden() -> None:
    S, E = playbooks.APPLY_RESULT_START, playbooks.APPLY_RESULT_END
    texts = {
        "clean": f"done\n{S}\n{{\"status\": \"applied\", \"steps\": [\"a\"]}}\n{E}\n",
        "fenced_inside": f"{S}\n```json\n{{\"status\": \"paused_review\"}}\n```\n{E}",
        "echoed_prompt_then_answer": f"{S}\n{{\"status\": \"applied|already_applied\", ...}}\n{E}\nreal:\n{S}\n{{\"status\": \"failed\", \"error_message\": \"x\"}}\n{E}",
        "no_end_tag": f"{S} {{\"status\": \"closed\"}} trailing words",
        "garbage_after_start": f"{S} not json {{\"a\": 1}} {{\"b\": {{\"c\": 2}}}} end",
        "fenced_without_tags": "Result:\n```json\n{\"status\": \"applied\", \"x\": [1, 2]}\n```\nbye",
        "bare_tail_object": "blah {\"status\": \"paused_login\", \"gate_site\": \"linkedin.com\"} more",
        "bare_without_status": "blah {\"x\": 1}",
        "empty": "",
        "nothing": "no json here at all",
        "unicode": f"{S}\n{{\"status\": \"applied\", \"confirmation_text\": \"Başvurunuz alındı ✓\"}}\n{E}",
        "nested_braces_in_strings": f"{S}{{\"status\": \"failed\", \"error_message\": \"{{not a brace}}\"}}{E}",
    }
    write("parse_tagged_json", [
        {"name": k, "text": v, "parsed": worker_output.parse_tagged_json(v, S, E)} for k, v in texts.items()
    ])


def agy_golden() -> None:
    with tempfile.TemporaryDirectory() as home:
        cfg_dir = Path(home) / ".gemini" / "config"
        cfg_dir.mkdir(parents=True)
        (cfg_dir / "mcp_config.json").write_text(json.dumps({"mcpServers": {"planning": {}, "playwright": {}, "bad name!": {}, "a.b-c_d": {}}}))
        old_home = os.environ.get("HOME")
        os.environ["HOME"] = home
        try:
            settings = {"browser": engine.agy_settings(True), "none": engine.agy_settings(False)}
        finally:
            if old_home is not None:
                os.environ["HOME"] = old_home
    events = [
        {"event": "init", "conversation_id": "0a1b2c3d-0000-4000-8000-000000000001"},
        {"event": "step_update", "step_update": {"step_type": "agent_response", "text_delta": "Hel"}},
        {"event": "step_update", "step_update": {"step_type": "agent_response", "text_delta": "lo"}},
        {"event": "step_update", "step_update": {"step_type": "tool", "state": "DONE", "tool_name": "call_mcp_tool",
                                                 "tool_info": {"parameters": {"ServerName": "playwright", "ToolName": "browser_navigate"}}}},
        {"event": "step_update", "step_update": {"step_type": "tool", "state": "DONE", "tool_name": "run_command",
                                                 "tool_info": {"parameters": {"CommandLine": "id"}}}},
        {"event": "step_update", "step_update": {"step_type": "tool", "state": "DONE", "tool_info": {"name": "call_mcp_tool",
                                                 "parameters": {"ServerName": "planning", "ToolName": "get_today"}}}},
        {"event": "step_update", "step_update": {"step_type": "tool", "state": "DONE", "tool_name": "read_file",
                                                 "tool_info": {"error": "denied", "parameters": {}}}},
        {"event": "step_update", "step_update": {"step_type": "tool", "state": "RUNNING", "tool_name": "run_command"}},
        {"event": "step_update", "step_update": "odd"},
        {"event": "result", "result": {"status": "SUCCESS", "response": "Final answer", "conversation_id": "0a1b2c3d-0000-4000-8000-000000000002"}},
    ]
    stdout_full = "\n".join(json.dumps(e) for e in events) + "\nnot json\n[1]\n"
    stdout_deltas = "\n".join(json.dumps(e) for e in events[:3])
    stdout_json_envelope = json.dumps({"status": "ERROR", "error": "quota", "response": ""})

    def parsed(text: str, browser: bool) -> dict:
        r = engine.parse_agy_output(text, browser=browser)
        return {"text": r.text, "status": r.status, "error": r.error, "conversation_id": r.conversation_id, "violations": r.violations}

    guard_payloads = [
        {"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": "playwright", "ToolName": "browser_click"}}},
        {"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": "playwright", "ToolName": 5}}},
        {"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": "playwright", "ToolName": "browser_run_code_unsafe"}}},
        {"toolCall": {"name": "call_mcp_tool", "args": "x"}},
        {"toolCall": [1]},
        [1, 2],
        None,
    ]
    write("agy", {
        "settings_with_global_servers_planning_and_a.b-c_d": settings,
        "command": [str(x) for x in engine.agy_command("/usr/bin/agy", "gemini-4-neon-medium", Path("/w/.agents/agy_settings.json"), 0)],
        "command_420": [str(x) for x in engine.agy_command("/usr/bin/agy", "m", Path("/s.json"), 420)],
        "stdin": engine.agy_stdin("Hello \"world\" ğ\nline"),
        "parse": {
            "full/browser": parsed(stdout_full, True),
            "full/text": parsed(stdout_full, False),
            "deltas": parsed(stdout_deltas, True),
            "json_envelope": parsed(stdout_json_envelope, False),
            "empty": parsed("", False),
        },
        "violations": [{"event": e, "browser": b, "violation": engine.tool_violation(e, b)} for e in events for b in (True, False)],
        "guard": [{"payload": p, "mode": m, "decision": agy_guard.decide(p, m)} for p in guard_payloads for m in ("browser", "none")],
        "agy_model": [
            {"cfg": cfg, "claude_model": cm, "text": t, "model": engine.agy_model(cfg, cm, text=t)}
            for cfg in ({}, {"agy_model": "gemini-x-1"}, {"agy_text_model": "gemini-t", "agy_model": "gemini-x"}, {"agy_model": "  "})
            for cm in ("sonnet", "OPUS", "haiku", "gemini-4-carbon-medium", "gemini-BAD", "", "claude-3")
            for t in (False, True)
        ],
        "normalize": {n: engine.normalize(n) for n in ("claude", " Claude ", "agy", "gemini", "claude-code", "claude_code", "auto", "", "x")},
    })


def limits_golden() -> None:
    claude_texts = [
        "You've hit your limit · resets 2am (Europe/Istanbul)",
        "You've hit your limit · resets 11am",
        "You've hit your limit · resets 9:58am",
        "You've hit your weekly limit · resets Jan 3, 9pm (Europe/Istanbul)",
        "Claude usage limit reached. Your limit will reset at 5pm (UTC).",
        "You've hit your limit",
        "everything is fine",
        "You've hit your limit · resets 10am (Mars/Olympus)",
    ]
    agy_texts = [
        "You've reached your quota limit. Resets 2027-01-02T11:30:40Z.",
        "You've reached your gemini-4 quota limit. Resets in 2h 5m",
        "Model quota exhausted. Try again in 3 days",
        "model gemini-x is out of quota until 2026-12-30 18:00",
        "5-hour usage limit reached",
        "RESOURCE_EXHAUSTED",
        "You have exhausted your quota on this model. resets at 4pm",
        "nothing about quotas",
    ]
    usage = "Group\tWindow\tRemaining\tReset\ngemini\t5h\t0%\t2026-12-30T15:00:00Z\nclaude and gpt\tweekly\t0%\t2027-01-01T00:00:00+00:00\ngemini\tweekly\t40%\t\nbad line\n"
    write("limits", {
        "now": NOW.isoformat(),
        "now_timestamp": NOW.timestamp(),
        "claude": [{"text": t, "reset": engine.claude_limit_reset(t, NOW)} for t in claude_texts],
        "agy": [{"text": t, "model": m, "reset": engine.agy_limit_reset(t, NOW, usage=lambda: usage, model=m)}
                for t in agy_texts for m in ("gemini-4-neon-medium", "claude-opus", "")],
        "agy_no_usage": [{"text": t, "reset": engine.agy_limit_reset(t, NOW, usage=None)} for t in agy_texts],
        "usage_text": usage,
        "usage_rows": engine.parse_agy_usage(usage),
    })


def urls_golden() -> None:
    addresses = [
        "https://company.com/careers", "company.com/careers", "http://jobs.firm.example/#/jobs", "HTTPS://Firm.Example/Jobs",
        "ftp://firm.example", "https://user@firm.example", "https://10.0.0.1/jobs", "https://[::1]/", "https://localhost/",
        "https://nas/", "https://printer.local/", "https://x.internal/", "https://a b.com/", "", None, 5, "javascript:alert(1)",
        "https://firm.example." , "https://xn--fiq228c.com/", "https://şirket.com.tr/kariyer", "https://firm.example:8443/jobs",
        "https://" + "a" * 1000 + ".com", "https://firm.example/" + "a" * 990, "https://[bad/",
    ]
    write("clean_page_url", [{"raw": a, "result": error_of(career_pages.clean_page_url, a)} for a in addresses])
    jobs = [
        {"ats": "linkedin", "url": ""}, {"ats": "", "url": "https://www.linkedin.com/jobs/view/1"},
        {"ats": "kariyer_net", "url": ""}, {"ats": "", "url": "https://boards.greenhouse.io/x?gh_jid=1"},
        {"ats": "", "url": "https://jobs.lever.co/x"}, {"ats": "ASHBY ", "url": ""}, {"ats": "", "url": "https://kariyer.baykartech.com/x"},
        {"ats": "", "url": "https://x.wd3.myworkdayjobs.com/y"}, {"ats": "career_page", "url": "https://firm.example/jobs"},
        {"ats": None, "url": None}, {"ats": "", "url": "HTTPS://WWW.KARIYER.NET/is-ilani/x"},
    ]
    write("detect_portal", [{"job": j, "portal": playbooks.detect_portal(j), "site_key": gates.site_key(j)} for j in jobs])
    write("external_ids", [
        {"args": a, "id": discovery.make_discover_external_id(*a)} for a in (
            ("linkedin", "https://www.linkedin.com/jobs/view/4100000001/", "C", "T"),
            ("LinkedIn", "https://www.linkedin.com/jobs/view/123/", "C", "T"),
            ("kariyer", "https://www.kariyer.net/is-ilani/x-1234567", "C", "T"),
            ("kariyer", "https://www.kariyer.net/is-ilani/x-1234567?x=1", "C", "T"),
            ("kariyer", "https://www.kariyer.net/is-ilani/x", "C", "T"),
            ("career_page", "https://firm.example/jobs/1", "Firm", "Engineer"),
            ("career_page", "", "Firm", "Engineer"), ("", "", "Çağrı", "İş"),
        )
    ])
    urls = ["https://Firm.Example:8443/a/b?q=1#frag", "//127.0.0.1:8787", "//[::1]:8787", "//user:pw@Host.com", "mailto:x@y.z",
            "firm.example/jobs", "https://firm.example", "HTTP://X.COM/", "//evil.test", "//", "https://şirket.com.tr/"]
    write("urlsplit", [
        {"url": u, **{k: getattr(urlsplit(u), k) for k in ("scheme", "netloc", "path", "query", "fragment", "hostname", "username")}}
        for u in urls
    ])
    write("urljoin", [{"base": b, "url": u, "joined": urljoin(b, u)} for b in ("https://firm.example/careers/", "https://firm.example/careers#/jobs", "https://www.kariyer.net")
                      for u in ("/jobs/1", "jobs/1", "../x", "https://other.example/y", "", "#/jobs/2", "?page=2", "//cdn.example/z")])
    write("quote", [{"text": t, "quote": quote(t), "quote_plus": quote_plus(t)} for t in ("Siber Güvenlik", "a/b c&d=e", "C++ ~_.-", "İstanbul, Türkiye", "")])
    write("parse_qs", [{"query": q, "parsed": parse_qs(q)} for q in ("status=new&limit=5", "status=&limit=", "a=1&a=2", "path=%2Ftmp%2Fx+y.pdf", "token=abc%ZZ", "x", "=1", "q=%C3%96zge%C3%A7mi%C5%9F")])


def discovery_golden() -> None:
    items = [
        {"title": "Security Engineer", "company": "Firm", "location": "İstanbul, Türkiye", "url": "/jobs/view/4100000001/?trk=x", "easy_apply": True, "description_snippet": "Rust, SIEM"},
        {"title": "Sales Manager", "company": "Firm", "url": "https://www.linkedin.com/jobs/view/4100000002/"},
        {"title": "Rust Developer", "company": "", "location": "", "url": "javascript:alert(1)"},
        {"title": "Rust Developer", "url": "https://www.linkedin.com/jobs/view/4100000003/"},
        {"title": "Rust Developer", "url": "https://www.linkedin.com/jobs/view/4100000003/"},
        {"title": "", "url": "https://www.linkedin.com/jobs/view/4100000004/"},
        "junk",
        {"title": "Platform Engineer", "location": "Remote, Europe", "url": "https://www.linkedin.com/jobs/view/4100000005/"},
        {"title": "Siber Güvenlik Uzmanı", "url": "https://10.0.0.5/job"},
    ]
    page_items = [
        {"title": "Office Manager", "url": ""},
        {"title": "Backend Developer", "url": "/careers/backend"},
        {"title": "Open application", "url": "https://firm.example/careers/"},
        {"title": "Open application", "url": "https://firm.example/careers"},
        {"title": "QA Analyst", "url": "https://firm.example/careers"},
    ]
    out = {}
    for pkey in ("plain", "with_guidance"):
        out[f"linkedin/{pkey}"] = discovery.jobs_from_discovery(items, "linkedin", "https://www.linkedin.com/jobs/search/?x", "LinkedIn · X", 8, PROFILES[pkey])
        out[f"kariyer/{pkey}"] = discovery.jobs_from_discovery(items, "kariyer", "https://www.kariyer.net/is-ilanlari?kw=x", "Kariyer · X", 40, PROFILES[pkey])
        out[f"career_page/{pkey}"] = discovery.jobs_from_discovery(page_items, "career_page", "https://firm.example/careers", "firm.example", 40, PROFILES[pkey])
    write("jobs_from_discovery", {"items": items, "page_items": page_items, "results": out})


def setup_golden() -> None:
    companies = {"linkedin_queries": [{"name": "LI", "keywords": "k"}], "kariyer_queries": [{"name": "K"}], "ats_boards": []}
    write("with_own_searches", [
        {"profile": p, "result": setup.with_own_searches(companies, p)} for p in (
            PROFILE, PLAIN, {"guidance": {"search_titles": [f"T{i} & Co" for i in range(10)]}, "identity": {"country": "Germany"}},
            {"guidance": {"search_titles": ["Siber Güvenlik"]}, "identity": {"country": "Türkiye"}},
        )
    ])
    jobs = [{"company": c, "title": t, "status": s} for c, t, s in (
        ("Avoid Corp", "Engineer", "new"), ("avoid corp.", "Engineer", "new"), ("Avoid Corporation", "Engineer", "new"),
        ("Firm", "Sales Engineer", "new"), ("Firm", "Wholesales Engineer", "new"), ("Avoid Corp", "Engineer", "shortlisted"),
        ("Çağrı Teknoloji A.Ş.", "Engineer", "new"), ("CAGRI TEKNOLOJI", "Engineer", "new"), ("Wanted Co", "Intern", "new"))]
    write("wanted_unwanted", [{"job": j, "unwanted": setup.unwanted(j, PROFILE), "wanted": setup.wanted(j, PROFILE)} for j in jobs])
    write("is_example", [{"profile": p, "is_example": setup.is_example(p)} for p in (
        {}, {"identity": {"email": "ada@example.com"}}, {"identity": {"email": " ADA@EXAMPLE.COM "}}, {"identity": {"email": "a@b.co"}}, {"identity": None})])
    settings = [
        {"min_score": 70}, {"min_score": "70"}, {"min_score": 70.9}, {"min_score": True}, {"min_score": "x"}, {"min_score": 101},
        {"interval_hours": 0}, {"discover": "yes"}, {"discover": False, "region": "turkey"}, {"region": "mars"},
        {"sources": [" LinkedIn ", "", "ats"]}, {"sources": "linkedin"}, {"sources": [1]}, {"unknown": 1, "max_per_company": 50},
        {"max_per_day": None},
    ]
    write("clean_autopilot_settings", [{"raw": s, "result": error_of(autopilot_settings.clean_autopilot_settings, s)} for s in settings])
    with tempfile.TemporaryDirectory() as tmp:
        merged = []
        for profile, file_text in (
            ({"automation": {"browser_executable": "/opt/brave", "cooldown_min_sec": 1, "claude_timeout_sec": 3, "model": "haiku"}}, '{"model": "opus", "ai_engine": "claude"}'),
            ({"automation": {"preferred_browser": "/a", "browser_executable": "/b"}}, "not json"),
            ({"automation": "x"}, "[1]"),
            ({}, '{"agy_model": "gemini-x"}'),
        ):
            (Path(tmp) / "automation.json").write_text(file_text)
            merged.append({"profile": profile, "automation_json": file_text, "result": read_automation_config(profile, Path(tmp))})
    write("read_automation_config", merged)


def gates_golden() -> None:
    sequences = {
        "login_on_linkedin": [("linkedin", {"status": "paused_login"})],
        "employer_login_from_linkedin": [("linkedin", {"status": "skipped", "gate": "paused_login", "gate_site": "jobs.firm.com"})],
        "two_captchas_elsewhere": [("firm.com", {"status": "paused_captcha"}), ("firm.com", {"status": "paused_captcha"})],
        "dead_ends": [("kariyer", {"status": "already_applied", "steps": []})] * 3,
        "unsent": [("lever", {"status": "skipped", "gate": "paused_question", "steps": []})] * 5,
        "applied_resets": [("lever", {"status": "skipped"}), ("lever", {"status": "applied", "steps": []}), ("lever", {"status": "skipped"})],
        "not_wanted": [("linkedin", {"status": "skipped", "gate": "not_wanted"})],
        "dying_workers": [("a", {"status": "failed", "error_message": "x" * 200}), ("b", {"status": "paused_unverified"}), ("c", {"status": "failed"})],
        "answered_failures_do_not_count": [("a", {"status": "failed", "steps": ["x"]})] * 4,
        "limit": [("a", {"status": "cancelled", "limit": "The Claude limit is used up."})],
    }
    out = {}
    for name, seq in sequences.items():
        t = gates.GateTracker()
        for portal, res in seq:
            t.record(portal, res)
        out[name] = {"records": seq, "gates": t.gates, "blocked": t.blocked, "dead_ends": t.dead_ends, "unsent": t.unsent,
                     "failures": t.failures, "last_error": t.last_error, "limit": t.limit, "broken": t.broken}
    write("gates", out)


def text_golden() -> None:
    from core.db import _fold, closing_date
    html_bits = ["<p>Hello&nbsp;<b>world</b></p>", "a &amp; b &lt;c&gt; &#39;q&#39; &quot;", "&amp;lt;p&amp;gt;", "x<br/>y\n\n z",
                 "&copy &notanentity; &eacute;t&eacute;", "<a href='x'>link</a>\t\t", "", "&#x1F600; &#128512;", "tag <unclosed"]
    write("text", {
        "strip_html": [{"raw": h, "text": harvester.strip_html(h)} for h in html_bits],
        "ascii": [{"name": n, "ascii": setup._ascii(n)} for n in ("Çağrı Şahin", "Øre ø ß ł", "İlknur Işık", "Zoë Brontë")],
        "fold": [{"text": t, "fold": _fold(t)} for t in ("  İSTANBUL ", "Kırıkkale", "Straße", "GİZLİ Firma")],
        "closing_date": [{"description": d, "closes": closing_date({"description": d})} for d in (
            "Closing: 05 Jan 2099.", "Closing: 5 Feb 2027", "Closing: 31 Feb 2027", "no date", "Closing: 05 jan 2099")],
        "json_dumps": [{"value": v, "compact": json.dumps(v, ensure_ascii=False), "pretty": json.dumps(v, indent=2, ensure_ascii=False)}
                       for v in ({"a": [1, 2.5, None, True], "b": {}}, [0.1, 1e16, 1e-05, 123456789.125, -0.0], "ğ\"\\\n\t\u0001", {"e": [], "n": {"m": []}})],
    })


def main() -> None:
    scorer_golden()
    prompts_golden()
    worker_output_golden()
    agy_golden()
    limits_golden()
    urls_golden()
    discovery_golden()
    setup_golden()
    gates_golden()
    text_golden()
    print(f"wrote {len(list(OUT.glob('*.json')))} golden files to {OUT}")


if __name__ == "__main__":
    main()
