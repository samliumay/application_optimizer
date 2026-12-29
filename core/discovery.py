"""Turning the jobs a discovery worker read off a search page into job rows for the database.

Discovery runs on LinkedIn and Kariyer.net search results (which need the signed-in browser) and on
career pages the user added. The worker reports raw items; this module checks them, gives each a stable
id, guesses the region and scores it against the user's profile.
"""

from __future__ import annotations

import hashlib
import re
from typing import Any
from urllib.parse import urljoin, urlsplit

from core.career_pages import CAREER_PAGE, clean_page_url
from core.scorer import is_engineering_role, matches_own_title, score_and_route

# The search to run when none is given: (address, label).
DEFAULT_DISCOVER_URLS: dict[str, tuple[str, str]] = {
    "kariyer": (
        "https://www.kariyer.net/is-ilanlari?kw=siber+guvenlik",
        "Kariyer.net · Siber Güvenlik",
    ),
    "linkedin": (
        "https://www.linkedin.com/jobs/search/?keywords=cyber%20security%20engineer&location=Turkey&f_AL=true",
        "LinkedIn Easy Apply · Cyber Security (TR)",
    ),
}
TURKEY_WORDS = ("turkey", "türkiye", "ankara", "istanbul", "izmir")


def make_discover_external_id(portal: str, url: str, company: str, title: str) -> str:
    """A stable id for a discovered job, so finding it again updates the same row.

    LinkedIn and Kariyer.net addresses carry the listing number; anything else is a hash of the address,
    or of company and title when there is no address.
    """
    p = (portal or "portal").strip().lower()
    clean_url = (url or "").strip()
    if p == "linkedin":
        m = re.search(r"(\d{6,})", clean_url)
        if m:
            return f"linkedin:{m.group(1)}"
    elif p == "kariyer":
        m = re.search(r"(\d{5,})(?:[/?#]|$)", clean_url)
        if m:
            return f"kariyer:{m.group(1)}"

    digest_src = clean_url.lower() if clean_url else f"{company.lower()}|{title.lower()}"
    digest = hashlib.sha1(digest_src.encode("utf-8")).hexdigest()[:16]
    return f"{p}:{digest}"


def _job_url(portal: str, target_url: str, raw_url: str) -> str:
    """The job's absolute address. ValueError if it is not a public web address.

    The worker copies these from a web page, and the apply worker opens them later, so a javascript:,
    file: or private-network address is refused. An empty address stays empty (except on career pages,
    where it means the page itself).
    """
    if portal == CAREER_PAGE:
        return clean_page_url(urljoin(target_url, raw_url))
    base_origin = "https://www.kariyer.net" if portal == "kariyer" else "https://www.linkedin.com"
    job_url = urljoin(base_origin, raw_url) if raw_url.startswith("/") else raw_url
    return clean_page_url(job_url) if job_url else ""


def _region(portal: str, location: str) -> tuple[str, str]:
    """(region, tier) for a location: Turkey (every Kariyer.net job is), Europe, or anywhere else."""
    loc_low = location.lower().replace("i\u0307", "i")  # "İstanbul" lowercases to a dotted i
    if portal == "kariyer" or any(word in loc_low for word in TURKEY_WORDS):
        return "TR", "general"
    return ("EU" if "europe" in loc_low or "emea" in loc_low else "Global"), "global"


def jobs_from_discovery(
    raw_jobs: list[Any],
    portal: str,
    target_url: str,
    target_name: str,
    cap: int,
    profile: dict[str, Any],
) -> list[dict[str, Any]]:
    """Job rows (ready for JobDB.upsert_jobs) from the first `cap` items a discovery worker reported.

    Dropped: items without a title, titles that are not engineering roles or one of the user's own job
    titles (on a career page the user chose every title counts), unsafe addresses and repeats.
    """
    own_page = portal == CAREER_PAGE
    jobs: list[dict[str, Any]] = []
    seen_ids: set[str] = set()

    for item in raw_jobs[:cap]:
        if not isinstance(item, dict):
            continue
        title = str(item.get("title") or "").strip()
        company = str(item.get("company") or "").strip() or (
            urlsplit(target_url).hostname if own_page else f"{portal.title()} Employer"
        )
        if not title or not (own_page or is_engineering_role(title) or matches_own_title(title, profile)):
            continue

        location = str(item.get("location") or ("Turkey" if portal == "kariyer" else "")).strip()
        try:
            job_url = _job_url(portal, target_url, str(item.get("url") or "").strip())
        except ValueError:
            continue
        easy_apply = bool(item.get("easy_apply", False)) and not own_page

        # Positions without a page of their own share the career page's address, so the title tells them apart.
        same_page = own_page and job_url.rstrip("/") == target_url.rstrip("/")
        ext_id = make_discover_external_id(portal, f"{job_url}#{title}" if same_page else job_url, company, title)
        if ext_id in seen_ids:
            continue
        seen_ids.add(ext_id)

        region, tier = _region(portal, location)
        location = location or ("Turkey" if region == "TR" else "Remote")
        desc = str(item.get("description_snippet") or "").strip() or f"Discovered via {target_name} ({portal})."
        if easy_apply:
            desc = f"[Easy Apply] {desc}"

        scored = score_and_route(
            title=title,
            location=location,
            description=desc,
            company_region=region,
            company_tier=tier,
            profile=profile,
            ats=portal,
        )
        jobs.append({
            "external_id": ext_id,
            "company": company,
            "ats": portal,
            "title": title,
            "location": location,
            "region": region,
            "url": job_url,
            "description": desc[:8000],
            "easy_apply": easy_apply,
            **scored,
        })
    return jobs
