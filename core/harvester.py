"""Concurrent job harvester for Lever, Greenhouse, Ashby, LinkedIn (public guest), NATO (UNjobnet), Remotive, and Arbeitnow."""

from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor, as_completed
import html
import json
import re
import time
from typing import Any
from urllib.parse import quote_plus
import urllib.request

from core.scorer import is_engineering_role, score_and_route, same_title

TAG_RE = re.compile(r"<[^>]+>")
WS_RE = re.compile(r"\s+")
NATO_TECH_CUES = re.compile(
    r"\b(cyber|security|software|network|cis\b|data|ai\b|cloud|digital|"
    r"information|osint|cryptograph|system|linux|splunk|risk|ikm|interoperab|devsecops|cdao)\b",
    re.I,
)
NATO_EXCLUDE = re.compile(r"\b(climate control|air conditioning|conference services|civil engineer|nurse|medical|travel clerk)\b", re.I)
BROWSER_UA = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36"


def strip_html(raw: str) -> str:
    """Plain text from an HTML fragment: tags removed, entities decoded, spaces squeezed."""
    if not raw:
        return ""
    text = html.unescape(raw)
    text = TAG_RE.sub(" ", text)
    return WS_RE.sub(" ", text).strip()


def _fetch_text(url: str, timeout: int = 12, accept: str = "*/*") -> str:
    req = urllib.request.Request(
        url,
        headers={
            "User-Agent": BROWSER_UA,
            "Accept": accept,
            "Accept-Language": "en-US,en;q=0.9",
        },
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read().decode("utf-8", errors="replace")


def _fetch_json(url: str, timeout: int = 12) -> Any:
    return json.loads(_fetch_text(url, timeout=timeout, accept="application/json"))


def _fetch_lever(board: dict[str, Any]) -> list[dict[str, Any]]:
    url = f"https://api.lever.co/v0/postings/{board['slug']}?mode=json"
    data = _fetch_json(url)
    out = []
    for item in data if isinstance(data, list) else []:
        title = (item.get("text") or "").strip()
        if not title or not is_engineering_role(title):
            continue
        cats = item.get("categories") or {}
        loc = cats.get("location") or cats.get("allLocations") or ""
        if isinstance(loc, list):
            loc = ", ".join(str(x) for x in loc)
        desc = strip_html(item.get("descriptionPlain") or item.get("description") or "")
        lists_text = " ".join(
            strip_html((lst.get("text") or "") + " " + (lst.get("content") or ""))
            for lst in (item.get("lists") or [])
        )
        full_desc = (desc + " " + lists_text).strip()
        out.append(
            {
                "external_id": f"lever:{board['slug']}:{item.get('id')}",
                "company": board["name"],
                "ats": "lever",
                "title": title,
                "location": str(loc or board.get("region", "")),
                "region": board.get("region", "Global"),
                "url": item.get("hostedUrl") or item.get("applyUrl") or "",
                "description": full_desc[:8000],
                "company_tier": board.get("tier", "global"),
            }
        )
    return out


def _fetch_greenhouse(board: dict[str, Any]) -> list[dict[str, Any]]:
    url = f"https://boards-api.greenhouse.io/v1/boards/{board['slug']}/jobs?content=true"
    data = _fetch_json(url, timeout=16)
    jobs = data.get("jobs", []) if isinstance(data, dict) else []
    out = []
    for item in jobs:
        title = (item.get("title") or "").strip()
        if not title or not is_engineering_role(title):
            continue
        loc_obj = item.get("location") or {}
        loc = loc_obj.get("name", "") if isinstance(loc_obj, dict) else str(loc_obj)
        desc = strip_html(item.get("content") or "")
        out.append(
            {
                "external_id": f"greenhouse:{board['slug']}:{item.get('id')}",
                "company": board["name"],
                "ats": "greenhouse",
                "title": title,
                "location": loc or board.get("region", ""),
                "region": board.get("region", "Global"),
                "url": item.get("absolute_url") or "",
                "description": desc[:8000],
                "company_tier": board.get("tier", "global"),
            }
        )
    return out


def _fetch_ashby(board: dict[str, Any]) -> list[dict[str, Any]]:
    url = f"https://api.ashbyhq.com/posting-api/job-board/{board['slug']}"
    data = _fetch_json(url, timeout=14)
    jobs = data.get("jobs", []) if isinstance(data, dict) else []
    out = []
    for item in jobs:
        title = (item.get("title") or "").strip()
        if not title or not is_engineering_role(title):
            continue
        loc = item.get("location") or ""
        if item.get("isRemote"):
            loc = f"{loc} (Remote)".strip() if loc else "Remote"
        desc = strip_html(item.get("descriptionPlain") or item.get("descriptionHtml") or "")
        out.append(
            {
                "external_id": f"ashby:{board['slug']}:{item.get('id') or item.get('jobUrl')}",
                "company": board["name"],
                "ats": "ashby",
                "title": title,
                "location": loc or board.get("region", ""),
                "region": board.get("region", "Global"),
                "url": item.get("jobUrl") or item.get("applyUrl") or "",
                "description": desc[:8000],
                "company_tier": board.get("tier", "global"),
            }
        )
    return out


def _fetch_linkedin_query(q: dict[str, Any], pages: int = 2) -> list[dict[str, Any]]:
    """Fetch public unauthenticated LinkedIn guest job search results."""
    out: list[dict[str, Any]] = []
    seen: set[str] = set()
    kw = quote_plus(q["keywords"])
    loc_q = quote_plus(q["location"])
    for page in range(pages):
        start = page * 10
        url = (
            f"https://www.linkedin.com/jobs-guest/jobs/api/seeMoreJobPostings/search"
            f"?keywords={kw}&location={loc_q}&start={start}"
        )
        body = _fetch_text(url, timeout=12)
        cards = re.split(r"<li\b", body)
        for card in cards[1:]:
            tm = re.search(r'base-search-card__title[^>]*>\s*(.*?)\s*<', card, re.S)
            if not tm:
                continue
            title = strip_html(tm.group(1))
            if not title or not (is_engineering_role(title) or (q.get("own") and same_title(title, q["keywords"]))):
                continue
            cm = re.search(r'base-search-card__subtitle[^>]*>(.*?)</h4>', card, re.S)
            company = strip_html(cm.group(1)) if cm else "LinkedIn Employer"
            lm = re.search(r'job-search-card__location[^>]*>\s*(.*?)\s*<', card, re.S)
            location = strip_html(lm.group(1)) if lm else q["location"]
            um = re.search(r'base-card__full-link[^>]*href="([^"]+)"', card)
            job_url = html.unescape(um.group(1)).split("?")[0] if um else ""
            id_m = re.search(r"(\d{6,})", job_url)
            jid = id_m.group(1) if id_m else re.sub(r"\W+", "", (company + title).lower())[:40]
            ext_id = f"linkedin:{jid}"
            if ext_id in seen:
                continue
            seen.add(ext_id)
            out.append(
                {
                    "external_id": ext_id,
                    "company": company,
                    "ats": "linkedin",
                    "title": title,
                    "location": location,
                    "region": q.get("region", "TR"),
                    "url": job_url,
                    "description": f"LinkedIn public listing matched by query '{q['keywords']}' in {location}. Open the LinkedIn URL to read full JD or paste JD into Notes/Sonnet.",
                    "company_tier": q.get("tier", "general"),
                }
            )
    return out


def _fetch_nato_unjobnet(org: str = "NATO", pages: int = 3) -> list[dict[str, Any]]:
    """Fetch live NATO / NSPA postings from UNjobnet's public listing pages."""
    out: list[dict[str, Any]] = []
    seen: set[str] = set()
    for page in range(1, pages + 1):
        url = f"https://www.unjobnet.org/jobs?organizations%5B0%5D={quote_plus(org)}&page={page}"
        body = _fetch_text(url, timeout=12)
        # Split around job detail links
        matches = list(re.finditer(r'href="(/jobs/detail/[^"]+)"[^>]*>(.*?)</a>', body, re.S))
        if not matches:
            break
        for m in matches:
            rel_url = m.group(1)
            title = strip_html(m.group(2))
            if not title or len(title) < 4 or rel_url in seen:
                continue
            if not NATO_TECH_CUES.search(title) or NATO_EXCLUDE.search(title):
                continue
            seen.add(rel_url)
            snippet = body[m.end() : m.end() + 900]
            # Extract location (City (Country)) and Grade
            loc_parts = re.findall(r'href="/countries/[^"]+"[^>]*>([^<]+)</a>', snippet)
            location = ", ".join(strip_html(p) for p in loc_parts[:2]) or "Europe (NATO)"
            gm = re.search(r"NATO Grade\s+([A-Z0-9\-]+)", snippet)
            grade = gm.group(1) if gm else ""
            cm = re.search(r"Closes\s+([^<]+)", snippet, re.I)
            closes = strip_html(cm.group(1)) if cm else ""
            is_temp = "temporary" in title.lower()
            desc = (
                f"{org} official vacancy ({location}). "
                f"{'Grade: NATO ' + grade + '. ' if grade else ''}"
                f"{'Closing: ' + closes + '. ' if closes else ''}"
                f"{'Temporary contract/pool. ' if is_temp else 'Staff / Project post. '}"
                f"Apply via NATO Talent Acquisition Platform (Taleo) or view full description on UNjobnet."
            )
            out.append(
                {
                    "external_id": f"nato:{rel_url}",
                    "company": f"NATO ({org})",
                    "ats": "nato_unjobnet",
                    "title": f"{title}" + (f" [NATO {grade}]" if grade else ""),
                    "location": location,
                    "region": "NATO",
                    "url": f"https://www.unjobnet.org{rel_url}",
                    "description": desc,
                    "company_tier": "nato",
                    "nato_grade": grade,
                    "is_temp": is_temp,
                }
            )
    return out


def _fetch_baykar(max_pages: int = 14) -> list[dict[str, Any]]:
    """Fetch full-time (type=1) engineering positions from Baykar's public open-positions feed."""
    out: list[dict[str, Any]] = []
    seen: set[int] = set()
    for page in range(1, max_pages + 1):
        url = f"https://kariyer.baykartech.com/en/application/serializerProgram/?page={page}&type=1"
        data = _fetch_json(url, timeout=12)
        results = data.get("results", []) if isinstance(data, dict) else []
        if not results:
            break
        for item in results:
            pid = item.get("id")
            if pid in seen:
                continue
            seen.add(pid)
            title = (item.get("text") or "").strip()
            cat = ((item.get("category") or {}).get("text") or "").strip()
            if not title or not is_engineering_role(title + " " + cat):
                continue
            # Filter out purely mechanical/manufacturing roles
            if re.search(r"\b(honing|machin|cnc|welding|composite|paint|mechanical manufacturing|structural|thermal|propulsion|aerodynamic|quality technician|sheet metal)\b", (title + " " + cat), re.I):
                continue
            slug_raw = (item.get("slug") or "").strip("/")
            slug_tail = slug_raw.split("/")[-1] if slug_raw else str(pid)
            job_url = f"https://kariyer.baykartech.com/en/open-positions/detail/{slug_tail}/"
            desc = strip_html(item.get("description") or "") or f"Baykar Tech ({cat}) full-time engineering role in Istanbul/Turkey. Position: {title}."
            out.append(
                {
                    "external_id": f"baykar:{pid}",
                    "company": "Baykar Tech",
                    "ats": "baykar",
                    "title": title,
                    "location": "Istanbul, Turkey",
                    "region": "TR",
                    "url": job_url,
                    "description": f"[{cat}] {desc}"[:8000],
                    "company_tier": "general",
                }
            )
        if not data.get("next"):
            break
    return out


def _fetch_remotive(feed: dict[str, Any]) -> list[dict[str, Any]]:
    data = _fetch_json("https://remotive.com/api/remote-jobs?limit=150", timeout=14)
    out = []
    for item in data.get("jobs", []):
        title = (item.get("title") or "").strip()
        if not title or not is_engineering_role(title):
            continue
        loc = item.get("candidate_required_location") or "Remote"
        desc = strip_html(item.get("description") or "")
        out.append(
            {
                "external_id": f"remotive:{item.get('id')}",
                "company": item.get("company_name") or "Remotive Employer",
                "ats": "remotive",
                "title": title,
                "location": f"Remote ({loc})",
                "region": "Global",
                "url": item.get("url") or "",
                "description": desc[:8000],
                "company_tier": "global",
            }
        )
    return out


def _fetch_arbeitnow(feed: dict[str, Any]) -> list[dict[str, Any]]:
    data = _fetch_json("https://www.arbeitnow.com/api/job-board-api", timeout=14)
    out = []
    for item in data.get("data", []):
        title = (item.get("title") or "").strip()
        if not title or not is_engineering_role(title):
            continue
        loc = item.get("location") or "Europe"
        if item.get("remote"):
            loc = f"{loc} (Remote)"
        desc = strip_html(item.get("description") or "")
        out.append(
            {
                "external_id": f"arbeitnow:{item.get('slug')}",
                "company": item.get("company_name") or "EU Employer",
                "ats": "arbeitnow",
                "title": title,
                "location": loc,
                "region": "EU",
                "url": item.get("url") or "",
                "description": desc[:8000],
                "company_tier": "global",
            }
        )
    return out


def fetch_nato_posting(url: str) -> str:
    """Full text of one NATO vacancy, or an empty string if the page has none."""
    body = re.sub(r"<(script|style)\b.*?</\1>", "", _fetch_text(url, timeout=15), flags=re.S | re.I)
    _, found, posting = strip_html(body).partition(" Posted ")
    _, heading, duties = posting.partition("Job Description ")
    # The rest is page chrome, including a "no longer open" template that open vacancies carry too.
    duties = re.split(r"\{\{waiting\}\}|Before you apply We review| Similar Jobs ", duties)[0]
    return duties[:20000] if found and heading else ""


def _score_list(raw_jobs: list[dict[str, Any]], profile: dict[str, Any], min_score: int) -> list[dict[str, Any]]:
    scored: list[dict[str, Any]] = []
    for j in raw_jobs:
        res = score_and_route(
            title=j["title"],
            location=j["location"],
            description=j["description"],
            company_region=j["region"],
            company_tier=j["company_tier"],
            profile=profile,
        )
        # Extra NATO grade calibration (G12-G15 permanent = sweet spot; temporary gets slight penalty)
        if j.get("ats") == "nato_unjobnet":
            grade = j.get("nato_grade", "")
            if grade in ("G12", "G13", "G14", "G15"):
                res["score"] = min(100, res["score"] + 16)
                res["reasons"].append(f"+16 Ideal NATO grade ({grade})")
            elif grade in ("G17", "G18", "G19", "G20"):
                res["score"] = min(100, res["score"] + 4)
                res["reasons"].append(f"+4 NATO senior grade ({grade})")
            if j.get("is_temp"):
                res["score"] = max(0, res["score"] - 12)
                res["reasons"].append("-12 Temporary NATO post")
            res["tier"] = "nato"
            res["cv_path"] = profile.get("cvs", {}).get("nato", {}).get(res["track"]) or res["cv_path"]

        if res["score"] < min_score:
            continue
        j.update(res)
        scored.append(j)
    return scored


def harvest_board(board: dict[str, Any], profile: dict[str, Any], min_score: int = 38) -> tuple[str, list[dict[str, Any]], str | None]:
    """Fetch and score one configured source. Returns (name, matching jobs, error message or None)."""
    ats = board.get("ats")
    try:
        if ats == "lever":
            raw = _fetch_lever(board)
        elif ats == "greenhouse":
            raw = _fetch_greenhouse(board)
        elif ats == "ashby":
            raw = _fetch_ashby(board)
        else:
            return board["name"], [], f"Unsupported ATS: {ats}"
        return board["name"], _score_list(raw, profile, min_score), None
    except Exception as exc:
        return board["name"], [], str(exc)


def harvest_all(
    companies_cfg: dict[str, Any],
    profile: dict[str, Any],
    mode: str = "all",
    min_score: int = 38,
    max_workers: int = 8,
) -> dict[str, Any]:
    """Harvest across ATS boards, LinkedIn guest queries, NATO UNjobnet, and public remote/EU feeds."""
    all_jobs: list[dict[str, Any]] = []
    errors: list[dict[str, str]] = []
    per_source: dict[str, int] = {}

    tasks: list[tuple[str, Any]] = []

    if mode in ("all", "TR", "ats"):
        boards = companies_cfg.get("ats_boards", [])
        if mode == "TR":
            boards = [b for b in boards if b.get("region") == "TR"]
        for b in boards:
            tasks.append((b["name"], lambda b=b: harvest_board(b, profile, min_score)))

        for tf in companies_cfg.get("tr_direct_feeds", []):
            if tf.get("type") == "baykar":
                def _run_baykar(tf=tf):
                    try:
                        raw = _fetch_baykar(max_pages=int(tf.get("max_pages", 14)))
                        return tf["name"], _score_list(raw, profile, min_score), None
                    except Exception as exc:
                        return tf["name"], [], str(exc)
                tasks.append((tf["name"], _run_baykar))

    if mode in ("all", "TR", "linkedin"):
        li_queries = companies_cfg.get("linkedin_queries", [])
        if mode == "TR":
            li_queries = [q for q in li_queries if q.get("region") == "TR"]

        def _run_linkedin_batch(qs=li_queries):
            batch_jobs: list[dict[str, Any]] = []
            batch_errs: list[str] = []
            for idx, q in enumerate(qs):
                if idx > 0:
                    time.sleep(2.5)
                try:
                    raw = _fetch_linkedin_query(q, pages=1)
                    batch_jobs.extend(_score_list(raw, profile, min_score))
                except Exception as exc:
                    batch_errs.append(f"{q['name']}: {exc}")
                    if getattr(exc, "code", None) == 429:
                        break  # LinkedIn asked us to slow down; the next round tries again
            return "LinkedIn (Public)", batch_jobs, ("; ".join(batch_errs) if batch_errs else None)

        if li_queries:
            tasks.append(("LinkedIn (Public)", _run_linkedin_batch))

    if mode in ("all", "NATO"):
        for nf in companies_cfg.get("nato_feeds", []):
            def _run_nato(nf=nf):
                label = f"NATO ({nf['org']})"
                try:
                    raw = _fetch_nato_unjobnet(nf["org"], pages=int(nf.get("pages", 3)))
                    return label, _score_list(raw, profile, min_score=25), None
                except Exception as exc:
                    return label, [], str(exc)
            tasks.append((f"NATO ({nf['org']})", _run_nato))

    if mode in ("all", "public"):
        for pf in companies_cfg.get("public_feeds", []):
            def _run_pub(pf=pf):
                try:
                    raw = _fetch_remotive(pf) if pf["type"] == "remotive" else _fetch_arbeitnow(pf)
                    return pf["name"], _score_list(raw, profile, min_score), None
                except Exception as exc:
                    return pf["name"], [], str(exc)
            tasks.append((pf["name"], _run_pub))

    with ThreadPoolExecutor(max_workers=max_workers) as pool:
        futures = [pool.submit(fn) for _, fn in tasks]
        for fut in as_completed(futures):
            name, jobs, err = fut.result()
            if err:
                errors.append({"company": name, "error": err})
            if jobs or not err:  # some searches of a source can work while another fails
                per_source[name] = len(jobs)
                all_jobs.extend(jobs)

    all_jobs.sort(key=lambda x: x["score"], reverse=True)
    return {
        "jobs": all_jobs,
        "count": len(all_jobs),
        "per_company": per_source,
        "errors": errors,
    }
