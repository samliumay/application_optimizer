#!/usr/bin/env python3
"""Write harvest.json: what the Python harvester answers on canned pages (no network).

    unshare -rn python3 -I rust/crates/giga-jobs/tests/data/gen_harvest.py     # from the repository root

Each case gives the pages (address -> body, or [status, reason] for an HTTP error), the sources, the
profile (a key of golden/scorer.json), the mode and the minimum score; the harvest runs on one worker
so the order of the results is fixed. tests/harvest_golden.rs replays every case with a fake Fetch.
"""

from __future__ import annotations

import io
import json
from pathlib import Path
import os
import sys
import urllib.error

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[4]
# The Python app is no longer in the tree: GIGA_PYTHON_REPO names a folder with its code
# (rust/parity/python-checkout.sh DIR puts the last Python commit there).
PYTHON_REPO = Path(os.environ.get("GIGA_PYTHON_REPO") or REPO)
sys.path.insert(0, str(PYTHON_REPO))

from core import harvester  # noqa: E402

PROFILES = json.loads((REPO / "rust/parity/golden/scorer.json").read_text(encoding="utf-8"))["profiles"]
LI = "https://www.linkedin.com/jobs-guest/jobs/api/seeMoreJobPostings/search"


def card(job_id: int | str, title: str, company: str | None = "Firm", location: str | None = "Ankara, Türkiye") -> str:
    parts = [f'<li><div class="base-card"><a class="base-card__full-link" href="https://tr.linkedin.com/jobs/view/x-{job_id}?refId=a&amp;trk=b"></a>',
             f'<h3 class="base-search-card__title">\n  {title}\n</h3>']
    if company is not None:
        parts.append(f'<h4 class="base-search-card__subtitle"><a>{company}</a></h4>')
    if location is not None:
        parts.append(f'<span class="job-search-card__location">\n  {location}\n</span>')
    return "".join(parts) + "</div></li>"


NATO = """<div><a href="/jobs/detail/111" class="t">Cyber Security Engineer</a>
<a href="/countries/be">Mons (Belgium)</a> <a href="/countries/nl">The Hague</a> <a href="/countries/x">Third</a> NATO Grade G13 Closes 05 Jan 2099</div>
<div><a href="/jobs/detail/222">Temporary Network Analyst</a><span>NATO Grade G19</span></div>
<div><a href="/jobs/detail/223">Data Scientist</a><span>NATO Grade G15</span> closes 1 Feb 2099</div>
<div><a href="/jobs/detail/333">Civil Engineer, Software</a></div>
<div><a href="/jobs/detail/444">Nurse</a></div><div><a href="/jobs/detail/445">AI</a></div>
<div><a href="/jobs/detail/111">Cyber Security Engineer</a></div>"""

CASES = {
    "boards": {
        "pages": {
            "https://api.lever.co/v0/postings/acme?mode=json": json.dumps([
                {"id": "l1", "text": " Security Engineer ", "categories": {"location": ["Berlin", "Remote"]},
                 "descriptionPlain": "SIEM &amp; EDR, 3+ years of experience", "lists": [{"text": "You", "content": "<li>Rust</li>"}],
                 "hostedUrl": "https://jobs.lever.co/acme/l1"},
                {"id": "l2", "text": "Account Executive"}, {"id": "l3", "text": ""},
                {"id": 4, "text": "Senior Backend Developer", "categories": {"allLocations": "London"}, "description": "<p>Python</p>", "applyUrl": "https://a/apply"},
                {"text": "Staff Platform Engineer"},
            ]),
            "https://boards-api.greenhouse.io/v1/boards/gh/jobs?content=true": json.dumps({"jobs": [
                {"id": 7, "title": "Backend Developer", "location": {"name": "London"}, "content": "&lt;p&gt;Python&lt;/p&gt;", "absolute_url": "https://boards.greenhouse.io/gh/jobs/7"},
                {"id": 8, "title": "Firmware Engineer", "location": "Istanbul", "content": ""},
                {"id": 9, "title": "Red Team Operator"},
            ]}),
            "https://api.ashbyhq.com/posting-api/job-board/ash": json.dumps({"jobs": [
                {"id": "a1", "title": "ML Engineer", "location": "Amsterdam", "isRemote": True, "descriptionHtml": "<b>LLM</b> agentic", "jobUrl": "https://jobs.ashbyhq.com/ash/a1"},
                {"title": "AI Engineer", "isRemote": True, "jobUrl": "https://jobs.ashbyhq.com/ash/a2"},
            ]}),
            "https://boards-api.greenhouse.io/v1/boards/odd/jobs?content=true": "[1, 2]",
        },
        "companies": {"ats_boards": [
            {"name": "Acme", "ats": "lever", "slug": "acme", "region": "EU", "tier": "global"},
            {"name": "GH", "ats": "greenhouse", "slug": "gh", "region": "TR"},
            {"name": "Ash", "ats": "ashby", "slug": "ash"},
            {"name": "Odd", "ats": "greenhouse", "slug": "odd"},
            {"name": "W", "ats": "workday", "slug": "w"},
            {"name": "Gone", "ats": "lever", "slug": "gone"},
        ]},
        "profile": "plain", "mode": "ats", "min_score": 0,
    },
    "boards_tr_only": {"pages": "boards", "companies": "boards", "profile": "with_guidance", "mode": "TR", "min_score": 40},
    "linkedin": {
        "pages": {
            f"{LI}?keywords=security+engineer&location=Turkey&start=0": "<ul>" + card(4100000001, "Security Engineer", "Firm &amp; Co")
            + card(4100000002, "Sales Manager") + card(4100000001, "Security Engineer") + card("abc", "Rust Developer", None, None)
            + card("abc", "Rust Developer", None, None) + card(4100000003, "Data Analyst", "X", "Remote") + "</ul>",
            f"{LI}?keywords=Data+Analyst&location=T%C3%BCrkiye&start=0": card(4100000004, "Senior Data Analyst", "Y", "İstanbul"),
            f"{LI}?keywords=slow&location=Turkey&start=0": [429, "Too Many Requests"],
        },
        "companies": {"linkedin_queries": [
            {"name": "a", "keywords": "security engineer", "location": "Turkey", "region": "TR"},
            {"name": "own", "keywords": "Data Analyst", "location": "Türkiye", "own": True, "tier": "global"},
            {"name": "b", "keywords": "slow", "location": "Turkey", "region": "TR"},
            {"name": "c", "keywords": "never", "location": "Turkey", "region": "TR"},
        ]},
        "profile": "plain", "mode": "linkedin", "min_score": 0,
    },
    "linkedin_failed_search": {
        "pages": {f"{LI}?keywords=a&location=Ankara&start=0": card(4100000009, "Backend Engineer", "A", "Ankara"),
                  f"{LI}?keywords=b&location=Ankara&start=0": [500, "Internal Server Error"]},
        "companies": {"linkedin_queries": [{"name": "a", "keywords": "a", "location": "Ankara", "region": "TR"},
                                           {"name": "b", "keywords": "b", "location": "Ankara", "region": "TR"},
                                           {"name": "c", "keywords": "c", "location": "Ankara", "region": "TR"}]},
        "profile": "empty", "mode": "TR", "min_score": 0,
    },
    "nato": {
        "pages": {"https://www.unjobnet.org/jobs?organizations%5B0%5D=NATO&page=1": NATO,
                  "https://www.unjobnet.org/jobs?organizations%5B0%5D=NATO&page=2": "<p>no more</p>",
                  "https://www.unjobnet.org/jobs?organizations%5B0%5D=NSPA+x&page=1": [403, "Forbidden"]},
        "companies": {"nato_feeds": [{"org": "NATO", "pages": "3"}, {"org": "NSPA x"}]},
        "profile": "plain", "mode": "NATO", "min_score": 99,
    },
    "baykar_and_public": {
        "pages": {
            "https://kariyer.baykartech.com/en/application/serializerProgram/?page=1&type=1": json.dumps({"results": [
                {"id": 1, "text": "Embedded Software Engineer", "category": {"text": "Avionics"}, "slug": "/en/embedded-sw/", "description": ""},
                {"id": 2, "text": "CNC Machining Engineer", "category": {"text": "Production"}},
                {"id": 1, "text": "Embedded Software Engineer"},
                {"id": 4, "text": "Thermal Analysis Engineer", "category": None},
            ], "next": "x"}),
            "https://kariyer.baykartech.com/en/application/serializerProgram/?page=2&type=1": json.dumps({"results": [
                {"id": 3, "text": "Yazılım Mühendisi", "category": {"text": "Yazılım"}, "description": "<p>C++ and Rust</p>"}], "next": None}),
            "https://remotive.com/api/remote-jobs?limit=150": json.dumps({"jobs": [
                {"id": 5, "title": "DevOps Engineer", "candidate_required_location": "Europe", "company_name": "R", "url": "https://remotive.com/5"},
                {"id": 6, "title": "Copywriter"}, {"id": 7, "title": "Cloud Security Engineer"}]}),
            "https://www.arbeitnow.com/api/job-board-api": json.dumps({"data": [
                {"slug": "x-1", "title": "Software Engineer", "location": "Berlin", "remote": True, "company_name": "", "description": "<i>Go</i>"},
                {"slug": "x-2", "title": "Embedded Developer"}]}),
        },
        "companies": {"tr_direct_feeds": [{"name": "Baykar", "type": "baykar"}, {"name": "Other", "type": "x"}, {"name": "Bad", "type": "baykar", "max_pages": "many"}],
                      "public_feeds": [{"name": "Remotive", "type": "remotive"}, {"name": "Arbeitnow", "type": "arbeitnow"}]},
        "profile": "with_guidance", "mode": "all", "min_score": 0,
    },
}


def run(case: dict) -> dict:
    pages = case["pages"]

    def fake_fetch(url: str, timeout: int = 12, accept: str = "*/*") -> str:
        if url not in pages:
            raise urllib.error.HTTPError(url, 404, "Not Found", {}, io.BytesIO())
        body = pages[url]
        if isinstance(body, list):
            raise urllib.error.HTTPError(url, body[0], body[1], {}, io.BytesIO())
        return body

    harvester._fetch_text = fake_fetch
    harvester.time.sleep = lambda s: None
    return harvester.harvest_all(case["companies"], PROFILES[case["profile"]], mode=case["mode"], min_score=case["min_score"], max_workers=1)


def main() -> None:
    out = {}
    for name, case in CASES.items():
        case = {k: (CASES[v][k] if isinstance(v, str) and k in ("pages", "companies") else v) for k, v in case.items()}
        out[name] = {**case, "result": run(case)}
    (HERE / "harvest.json").write_text(json.dumps(out, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {len(out)} cases")


if __name__ == "__main__":
    main()
