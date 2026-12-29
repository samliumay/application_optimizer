#!/usr/bin/env python3
"""The web app: the page at http://127.0.0.1:8787 and the JSON API it uses (standard library only).

    python3 app.py [--host 127.0.0.1] [--port 8787]

`AppState` holds the services (database, settings, the auto-applier). `OptimizerHandler` turns each
request into one small route method; GET_ROUTES and POST_ROUTES list them. Only requests from this
computer and from the app's own page are answered, because the API can send applications in the user's
name.
"""

from __future__ import annotations

import argparse
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import ipaddress
import json
from pathlib import Path
import signal
import time
from typing import Any
from urllib.parse import parse_qs, quote, urlparse

from core import engine as ai
from core.auto_applier import AutoApplyManager
from core.automation_config import read_automation_config
from core.claude_helper import (
    analyze_fit,
    claude_available,
    draft_answer,
    prepare_nato_application,
    read_cv,
    suggest_cv_changes,
)
from core.db import JobDB
from core.harvester import fetch_nato_posting, harvest_all
from core.jsonfile import atomic_write_json
from core.mcp_config import launch_login_browser
from core.scorer import score_and_route
from core.setup import (
    about_you,
    cv_text,
    list_cvs,
    load_config,
    save_about_you,
    setup_problem,
    store_cv,
    with_own_searches,
)
from desktop_auth import DesktopAuth, guard

ROOT_DIR = Path(__file__).resolve().parent
CONFIG_DIR = ROOT_DIR / "config"
STATIC_DIR = ROOT_DIR / "static"
DB_PATH = ROOT_DIR / "data" / "applications.db"
CV_DIR = ROOT_DIR / "data" / "cvs"  # CVs uploaded on the page
MAX_BODY_BYTES = 16 * 1024 * 1024
STATIC_FILES = {
    "/static/app.css": "text/css; charset=utf-8",
    "/static/app.js": "text/javascript; charset=utf-8",
}
# The cover image from assets/ (also used by the README), shown on the Auto-Apply panel.
# A fixed path: nothing in the request picks the file.
IMAGE_FILES = {
    "/static/giga.jpg": ROOT_DIR / "assets" / "giga.jpg",
}


def load_json(name: str) -> dict[str, Any]:
    """A config file from config/ (created from its .example.json on a new installation)."""
    return load_config(CONFIG_DIR, name)


class AppState:
    """The services behind the routes: the database, the user's files and the auto-applier.

    The profile, Q&A bank and company list are kept in memory and read again after every change.
    """

    def __init__(self) -> None:
        self.db = JobDB(DB_PATH)
        self.profile = load_json("profile.json")
        self.qa_bank = load_json("qa_bank.json")
        self.companies = load_json("companies.json")
        self.cv_root = Path(self.profile["cv_root"]).expanduser().resolve()
        self.screenshots_root = (ROOT_DIR / "data" / "screenshots").resolve()
        self.auto = AutoApplyManager(
            root_dir=ROOT_DIR,
            db=self.db,
            profile_loader=lambda: self.profile,
            qa_bank_loader=lambda: self.qa_bank,
            automation_cfg_loader=self.get_automation_cfg,
            qa_bank_path=CONFIG_DIR / "qa_bank.json",
            harvester=self.harvest,
            discover_queries=self.discover_queries,
            nato_preparer=self.prepare_nato,
            setup_check=lambda: setup_problem(self.profile),
        )

    def prepare_nato(self, job: dict[str, Any]) -> str:
        """The texts for a NATO application, which the user always sends themselves."""
        posting = fetch_nato_posting(job["url"])
        if not posting:
            raise ValueError("The vacancy page has no job description. It may have been taken down.")
        return prepare_nato_application(job, posting, self.profile)

    def discover_queries(self) -> list[dict[str, Any]]:
        """Searches that need the logged-in browser."""
        companies = with_own_searches(self.companies, self.profile)
        return [
            {**query, "portal": portal}
            for portal, key in (("linkedin", "linkedin_easy_apply_queries"), ("kariyer", "kariyer_queries"))
            for query in companies.get(key) or []
        ]

    def harvest(self, mode: str = "all", min_score: int = 38) -> dict[str, Any]:
        """Search every configured source and store the matches."""
        self.reload_config()
        used = self.profile
        result = harvest_all(with_own_searches(self.companies, used), used, mode=mode, min_score=min_score)
        saved = self.db.upsert_jobs(result["jobs"])
        now = self.profile
        if any(now.get(k) != used.get(k) for k in ("cvs", "master_cv")):  # changed while searching
            self.db.reroute_cvs(now.get("cvs") or {}, now.get("master_cv") or "")
        return {
            "harvested": result["count"],
            "inserted": saved["inserted"],
            "updated": saved["updated"],
            "per_company": result["per_company"],
            "errors": result["errors"],
        }

    def get_automation_cfg(self) -> dict[str, Any]:
        """The automation settings: the profile's `automation` block, then config/automation.json."""
        return read_automation_config(self.profile, CONFIG_DIR)

    def save_about_you(self, sent: dict[str, Any]) -> None:
        """Save the "About you" page, keeping a backup of the previous files, and reroute jobs if the CVs changed."""
        with self.auto.qa_file_lock:  # an answer may be saved by a running application
            self.reload_config()
            profile, qa_bank = save_about_you(self.profile, self.qa_bank, sent, CV_DIR)
            for name, data, previous in (("profile", profile, self.profile), ("qa_bank", qa_bank, self.qa_bank)):
                atomic_write_json(CONFIG_DIR / f"{name}.backup.json", previous)
                atomic_write_json(CONFIG_DIR / f"{name}.json", data)
        cvs_changed = any(profile.get(k) != self.profile.get(k) for k in ("cvs", "master_cv"))
        self.reload_config()
        if cvs_changed:
            self.db.reroute_cvs(profile["cvs"], profile["master_cv"])

    def reload_qa_bank(self) -> None:
        """Read the Q&A bank again (a run may just have saved an answer to it)."""
        self.qa_bank = load_json("qa_bank.json")

    def reload_config(self) -> None:
        """Read the config files again."""
        self.profile = load_json("profile.json")
        self.qa_bank = load_json("qa_bank.json")
        self.companies = load_json("companies.json")
        self.cv_root = Path(self.profile["cv_root"]).expanduser().resolve()


STATE = AppState()
ai.set_config_source(STATE.get_automation_cfg)  # the text helpers use the engine from the settings


def _is_loopback(address: str) -> bool:
    """True for 127.0.0.0/8 and ::1 (also written as ::ffff:127.0.0.1)."""
    try:
        ip = ipaddress.ip_address(address)
    except ValueError:
        return False
    mapped = getattr(ip, "ipv4_mapped", None)
    return ip.is_loopback or bool(mapped and mapped.is_loopback)


def _conflict_or_bad(res: dict[str, Any]) -> int:
    """The HTTP status for a refused start: 409 when the browser is busy or locked, else 400."""
    err = str(res.get("error") or "").lower()
    return 409 if ("already running" in err or "lock" in err or "held by" in err) else 400


def _kariyer_preset(presets: list[dict[str, Any]], index: Any, name: str) -> dict[str, Any] | None:
    """The Kariyer.net search to run: by position, else by name, else the first one."""
    if index is not None:
        try:
            idx = int(index)
            if 0 <= idx < len(presets):
                return presets[idx]
        except (TypeError, ValueError):
            pass
    if name:
        for preset in presets:
            if preset.get("name") == name:
                return preset
    return presets[0] if presets else None


# Routes that start applying, so they wait until "About you" is filled in. Undoing (skip, mark applied)
# and turning the autopilot off are always allowed.
APPLYING_ROUTES = ("/api/auto/apply-one", "/api/auto/start-queue", "/api/auto/resume")
SCREENSHOT_TYPES = {".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".webp": "image/webp"}
# Long text left out of the job list; /api/jobs/<id> serves it.
LONG_JOB_FIELDS = ("description", "claude_analysis", "claude_draft", "prepared", "cv_advice")


class OptimizerHandler(BaseHTTPRequestHandler):
    """The web API and the page. Each route is a small method; GET_ROUTES and POST_ROUTES map paths to them.

    Every request must come from this computer and from the app's own page (see _is_local_request).
    A ValueError in a route becomes a 400 with its message, anything else a 500.
    """

    # ------------------------------------------------------------------
    # Plumbing
    # ------------------------------------------------------------------
    def log_message(self, fmt: str, *args: Any) -> None:
        pass  # keep the console quiet: one line per request would drown the app's own messages

    def _send_json(self, payload: Any, status: int = 200) -> None:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _send_bytes(self, data: bytes, content_type: str, status: int = 200, extra_headers: dict[str, str] | None = None) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("X-Content-Type-Options", "nosniff")
        if extra_headers:
            for k, v in extra_headers.items():
                self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)

    def _send_result(self, res: dict[str, Any]) -> None:
        """A manager's answer to "start this": 200 if it started, else 409 (busy or locked) or 400."""
        self._send_json(res, status=200 if res.get("ok") else _conflict_or_bad(res))

    def _read_json(self) -> dict[str, Any]:
        length = int(self.headers.get("Content-Length", "0"))
        if length <= 0:
            return {}
        if length > MAX_BODY_BYTES:
            self.close_connection = True
            raise ValueError("The file is too large.")
        raw = self.rfile.read(length).decode("utf-8", errors="replace")
        body = json.loads(raw) if raw.strip() else {}
        if not isinstance(body, dict):
            raise ValueError("The request body must be a JSON object.")
        return body

    def _is_local_request(self) -> bool:
        """Refuse other computers and other websites: they could otherwise start applications in the user's name.

        Three checks: the client is this computer; the Host header names this computer (a DNS-rebinding
        page would send its own name); an Origin header, if there is one, is this server (another site's
        form would send its own origin).
        """
        if not _is_loopback(self.client_address[0] if self.client_address else ""):
            return False  # with --host 0.0.0.0 another computer could send any Host header it likes
        host = (self.headers.get("Host") or "").strip().lower()
        hostname = urlparse(f"//{host}").hostname or ""
        if hostname not in ("127.0.0.1", "localhost", "::1", str(self.server.server_address[0])):
            return False
        origin = self.headers.get("Origin")
        return origin is None or origin.lower() == f"http://{host}"

    def _dispatch(self, routes: dict[str, str], path: str, arg: Any) -> bool:
        """Call the route method for `path`. False if there is none."""
        name = routes.get(path)
        if name is None:
            return False
        getattr(self, name)(arg)
        return True

    def do_GET(self) -> None:
        if not self._is_local_request():
            self._send_json({"error": "Forbidden"}, status=403)
            return
        parsed = urlparse(self.path)
        path = parsed.path
        try:
            if self._dispatch(GET_ROUTES, path, parse_qs(parsed.query)):
                return
            if path in STATIC_FILES:
                self._send_bytes((STATIC_DIR / Path(path).name).read_bytes(), STATIC_FILES[path])
                return
            if path in IMAGE_FILES:
                self._send_bytes(IMAGE_FILES[path].read_bytes(), "image/jpeg")
                return
            if path.startswith("/api/jobs/") and path.rsplit("/", 1)[-1].isdigit():
                self.get_job(int(path.rsplit("/", 1)[-1]))
                return
            self._send_json({"error": "Not found"}, status=HTTPStatus.NOT_FOUND)
        except (BrokenPipeError, ConnectionResetError):
            pass  # the browser tab went away mid-response
        except ValueError as exc:
            self._send_json({"error": str(exc)}, status=400)
        except Exception as exc:
            self._send_json({"error": str(exc)}, status=500)

    def do_POST(self) -> None:
        if not self._is_local_request():
            self._send_json({"error": "Forbidden"}, status=403)
            return
        path = urlparse(self.path).path
        try:
            body = self._read_json()
            starts_applying = path in APPLYING_ROUTES or (path == "/api/auto/autopilot" and body.get("enabled") is True)
            if starts_applying and str(body.get("action") or "resume") == "resume" and setup_problem(STATE.profile):
                self._send_json({"ok": False, "error": setup_problem(STATE.profile)}, status=400)
                return
            if self._dispatch(POST_ROUTES, path, body):
                return
            parts = [p for p in path.split("/") if p]
            if len(parts) == 4 and parts[0] == "api" and parts[1] == "jobs":
                if self.post_job_action(int(parts[2]), parts[3], body):
                    return
            self._send_json({"error": "Not found"}, status=HTTPStatus.NOT_FOUND)
        except (BrokenPipeError, ConnectionResetError):
            pass  # the browser tab went away mid-response
        except ValueError as exc:
            self._send_json({"error": str(exc)}, status=400)
        except Exception as exc:
            self._send_json({"error": str(exc)}, status=500)

    # ------------------------------------------------------------------
    # GET routes
    # ------------------------------------------------------------------
    def get_index(self, qs: dict[str, list[str]]) -> None:
        self._send_bytes((STATIC_DIR / "index.html").read_bytes(), "text/html; charset=utf-8")

    def get_meta(self, qs: dict[str, list[str]]) -> None:
        self._send_json({
            "profile": STATE.profile,
            "qa_bank": STATE.qa_bank,
            "companies": STATE.companies,
            "claude_available": claude_available(),
            "ai_engine": ai.engine_status(STATE.get_automation_cfg(), check_login=False),
            "stats": STATE.db.stats(),
        })

    def get_profile(self, qs: dict[str, list[str]]) -> None:
        self._send_json(about_you(STATE.profile, STATE.qa_bank, CV_DIR))

    def get_career_pages(self, qs: dict[str, list[str]]) -> None:
        self._send_json({"pages": STATE.auto.career_pages(), "reading": STATE.auto.get_status()["reading_page"]})

    def get_site_profiles(self, qs: dict[str, list[str]]) -> None:
        self._send_json({"sites": STATE.auto.site_profiles(), "running": STATE.auto.get_status()["profile_task"]})

    def get_summary(self, qs: dict[str, list[str]]) -> None:
        self._send_json(STATE.db.summary())

    def get_applications(self, qs: dict[str, list[str]]) -> None:
        self._send_json({"jobs": STATE.db.list_applications()})

    def get_stats(self, qs: dict[str, list[str]]) -> None:
        self._send_json(STATE.db.stats())

    def get_jobs(self, qs: dict[str, list[str]]) -> None:
        jobs = STATE.db.list_jobs(
            status=qs.get("status", [""])[0],
            track=qs.get("track", ["all"])[0],
            region=qs.get("region", ["all"])[0],
            min_score=int(qs.get("min_score", ["0"])[0] or 0),
            search=qs.get("search", [""])[0],
            limit=int(qs.get("limit", ["250"])[0] or 250),
        )
        for job in jobs:
            # Long text is served by /api/jobs/<id>; 250 of them would be megabytes.
            for key in LONG_JOB_FIELDS:
                job.pop(key, None)
        self._send_json({"jobs": jobs, "stats": STATE.db.stats()})

    def get_job(self, job_id: int) -> None:
        job = STATE.db.get_job(job_id)
        if not job:
            self._send_json({"error": "Job not found"}, status=404)
            return
        self._send_json({"job": job})

    def get_export(self, qs: dict[str, list[str]]) -> None:
        self._send_bytes(
            STATE.db.export_csv().encode("utf-8"),
            "text/csv; charset=utf-8",
            extra_headers={"Content-Disposition": 'attachment; filename="applications_export.csv"'},
        )

    def get_cv(self, qs: dict[str, list[str]]) -> None:
        """A CV as a PDF, but only from the CV folder, the upload folder or the master CV itself."""
        req_path = qs.get("path", [""])[0]
        if not req_path:
            self._send_json({"error": "Missing path parameter"}, status=400)
            return
        target = Path(req_path).expanduser().resolve()  # resolved first, so ../ cannot climb out
        master_cv_raw = (STATE.profile.get("master_cv") or "").strip()
        master_cv = Path(master_cv_raw).expanduser().resolve() if master_cv_raw else None
        allowed = target.is_relative_to(STATE.cv_root) or target.is_relative_to(CV_DIR.resolve()) or (
            master_cv is not None and target == master_cv
        )
        if not allowed or not target.is_file() or target.suffix.lower() != ".pdf":
            self._send_json({"error": "CV file not found or outside allowed CV paths"}, status=404)
            return
        self._send_bytes(
            target.read_bytes(),
            "application/pdf",
            extra_headers={"Content-Disposition": "inline; filename*=UTF-8''" + quote(target.name)},
        )

    def get_auto_status(self, qs: dict[str, list[str]]) -> None:
        status_payload = STATE.auto.get_status()
        status_payload["stats"] = STATE.db.stats()
        status_payload["setup_problem"] = setup_problem(STATE.profile)
        status_payload["human_count"] = len(STATE.db.list_human_jobs())
        self._send_json(status_payload)

    def get_human(self, qs: dict[str, list[str]]) -> None:
        jobs = STATE.db.list_human_jobs()
        for job in jobs:
            job.pop("description", None)
        self._send_json({"jobs": jobs})

    def get_runs(self, qs: dict[str, list[str]]) -> None:
        status_filter = qs.get("status", [""])[0].strip().lower()
        limit = max(1, min(int(qs.get("limit", ["50"])[0] or 50), 200))
        paused_runs = STATE.db.list_paused_runs()
        if status_filter == "paused":
            runs = paused_runs[:limit]
        else:
            try:
                runs = STATE.db.list_runs(status=status_filter, limit=limit)
            except ValueError as exc:
                self._send_json({"error": str(exc)}, status=400)
                return
        self._send_json({"runs": runs, "paused_runs": paused_runs})

    def get_screenshot(self, qs: dict[str, list[str]]) -> None:
        """A run's screenshot, only from inside data/screenshots."""
        req_path = qs.get("path", [""])[0]
        if not req_path:
            self._send_json({"error": "Missing path parameter"}, status=400)
            return
        shots_root = STATE.screenshots_root
        cand = Path(req_path)
        target = (cand if cand.is_absolute() else (shots_root / cand)).resolve()
        if not target.is_relative_to(shots_root) or not target.is_file():
            self._send_json({"error": "Screenshot not found or outside screenshots directory"}, status=404)
            return
        ctype = SCREENSHOT_TYPES.get(target.suffix.lower())
        if not ctype:
            self._send_json({"error": "Unsupported screenshot file type"}, status=400)
            return
        self._send_bytes(target.read_bytes(), ctype, extra_headers={"Cache-Control": "no-cache"})

    # ------------------------------------------------------------------
    # POST routes: "About you" and the user's own site profiles
    # ------------------------------------------------------------------
    def post_profile(self, body: dict[str, Any]) -> None:
        STATE.save_about_you(body)
        self._send_json({"ok": True, **about_you(STATE.profile, STATE.qa_bank, CV_DIR)})

    def post_cv(self, body: dict[str, Any]) -> None:
        saved = store_cv(CV_DIR, str(body.get("name") or ""), str(body.get("data") or ""))
        self._send_json({"ok": True, "path": str(saved), "cv_files": list_cvs(STATE.profile, CV_DIR)})

    def post_read_cv(self, body: dict[str, Any]) -> None:
        cv = str(body.get("path") or "")
        if cv not in list_cvs(STATE.profile, CV_DIR):
            self._send_json({"error": "Choose a CV from the list."}, status=400)
            return
        self._send_json({"ok": True, "found": read_cv(cv_text(cv))})

    def _site_profile_task(self, body: dict[str, Any], fill: bool) -> None:
        """Check a site profile, or (`fill`) enter the changes the user approved."""
        if setup_problem(STATE.profile):
            self._send_json({"ok": False, "error": setup_problem(STATE.profile)}, status=400)
            return
        approved = body.get("changes")
        if fill and not isinstance(approved, list):
            self._send_json({"ok": False, "error": "Select at least one change."}, status=400)
            return
        res = STATE.auto.profile_task_async(str(body.get("site") or ""), approved if fill else None)
        self._send_json(res, status=200 if res["ok"] else 400)

    def post_site_check(self, body: dict[str, Any]) -> None:
        self._site_profile_task(body, fill=False)

    def post_site_fill(self, body: dict[str, Any]) -> None:
        self._site_profile_task(body, fill=True)

    # ------------------------------------------------------------------
    # POST routes: career pages, job searches and settings
    # ------------------------------------------------------------------
    def post_career_page(self, body: dict[str, Any]) -> None:
        res = STATE.auto.add_career_page(str(body.get("url") or ""), body.get("apply_all") is True)
        self._send_json(res, status=200 if res["ok"] else 400)

    def post_career_page_read(self, body: dict[str, Any]) -> None:
        res = STATE.auto.read_career_page_async(str(body.get("url") or ""))
        self._send_json(res, status=200 if res["ok"] else 400)

    def post_career_page_remove(self, body: dict[str, Any]) -> None:
        res = STATE.auto.remove_career_page(str(body.get("url") or ""))
        self._send_json(res, status=200 if res["ok"] else 400)

    def post_harvest(self, body: dict[str, Any]) -> None:
        result = STATE.harvest(
            mode=str(body.get("mode") or body.get("region") or "all"),
            min_score=int(body.get("min_score", 38)),
        )
        self._send_json({**result, "stats": STATE.db.stats()})

    def post_manual_job(self, body: dict[str, Any]) -> None:
        """Add a job the user typed in."""
        company = (body.get("company") or "").strip()
        title = (body.get("title") or "").strip()
        location = (body.get("location") or "Ankara, Turkey").strip()
        url = (body.get("url") or "").strip()
        description = (body.get("description") or "").strip()
        region = (body.get("region") or "TR").strip()
        tier = (body.get("tier") or ("general" if region == "TR" else "global")).strip()
        if not company or not title:
            self._send_json({"error": "Company and title are required"}, status=400)
            return
        if url and urlparse(url).scheme not in ("http", "https"):
            self._send_json({"error": "The job link must start with http:// or https://"}, status=400)
            return
        scored = score_and_route(title, location, description, region, tier, STATE.profile)
        job_rec = {
            "external_id": f"manual:{time.time_ns()}",
            "company": company,
            "ats": "manual",
            "title": title,
            "location": location,
            "region": region,
            "url": url,
            "description": description,
            **scored,
        }
        STATE.db.upsert_jobs([job_rec])
        self._send_json({"ok": True, "job": job_rec, "stats": STATE.db.stats()})

    def post_engine(self, body: dict[str, Any]) -> None:
        try:
            ai.save_engine_choice(CONFIG_DIR, body.get("ai_engine"), body.get("agy_model"))
        except ValueError as exc:
            self._send_json({"ok": False, "error": str(exc)}, status=400)
            return
        self._send_json({"ok": True, "engine": ai.engine_status(STATE.get_automation_cfg())})

    def post_login_browser(self, body: dict[str, Any]) -> None:
        cfg = STATE.get_automation_cfg()
        preferred_browser = str(body.get("preferred_browser") or cfg.get("preferred_browser") or "/usr/bin/brave")
        urls = body.get("urls")
        if urls is not None and not isinstance(urls, list):
            self._send_json({"ok": False, "error": "urls must be a list of URL strings"}, status=400)
            return
        res = launch_login_browser(ROOT_DIR, preferred_browser=preferred_browser, urls=urls)
        self._send_json(res, status=200 if res.get("ok") else (409 if res.get("locked") else 400))

    def post_discover(self, body: dict[str, Any]) -> None:
        """Search a portal now. For Kariyer.net without an address, a preset from companies.json is used."""
        cfg = STATE.get_automation_cfg()
        portal = str(body.get("portal") or "kariyer").strip().lower()
        query_url = str(body.get("query_url") or "").strip()
        query_name = str(body.get("query_name") or "").strip()
        if portal == "kariyer" and not query_url:
            chosen = _kariyer_preset(STATE.companies.get("kariyer_queries") or [], body.get("query_index"), query_name)
            if chosen:
                query_url = str(chosen.get("url") or "")
                query_name = query_name or str(chosen.get("name") or "")
        search = {
            "portal": portal,
            "query_url": query_url,
            "query_name": query_name,
            "max_jobs": int(body.get("max_jobs", 15)),
            "engine": str(body.get("engine") or cfg.get("default_engine") or "playwright_mcp"),
        }
        if body.get("sync"):
            res = STATE.auto.discover_portal_sync(**search)
            res["stats"] = STATE.db.stats()
            self._send_json(res, status=200 if res.get("ok") else 400)
            return
        self._send_result(STATE.auto.discover_portal_async(**search))

    # ------------------------------------------------------------------
    # POST routes: applying
    # ------------------------------------------------------------------
    def post_autopilot(self, body: dict[str, Any]) -> None:
        """Change the autopilot settings and/or turn it on or off."""
        settings = body.get("settings")
        if settings is not None:
            if not isinstance(settings, dict):
                self._send_json({"ok": False, "error": "settings must be an object"}, status=400)
                return
            res = STATE.auto.configure_autopilot(settings)
            if not res["ok"]:
                self._send_json(res, status=400)
                return
        enabled = body.get("enabled")
        if enabled is True:
            STATE.auto.start_autopilot()
        elif enabled is False:
            STATE.auto.stop_queue(force=body.get("force") is True)
        self._send_json({"ok": True, "autopilot": STATE.auto.autopilot_state()})

    def post_clear_history(self, body: dict[str, Any]) -> None:
        removed = STATE.auto.clear_history(include_paused=body.get("include_paused") is True)
        self._send_json({"ok": True, "removed": removed, "stats": STATE.db.stats()})

    def post_apply_one(self, body: dict[str, Any]) -> None:
        try:
            job_id = int(body.get("job_id"))  # type: ignore[arg-type]
        except (TypeError, ValueError):
            self._send_json({"ok": False, "error": "Valid integer job_id is required"}, status=400)
            return
        if not STATE.db.get_job(job_id):
            self._send_json({"ok": False, "error": f"Job {job_id} not found"}, status=400)
            return
        cfg = STATE.get_automation_cfg()
        self._send_result(STATE.auto.apply_single_async(
            job_id=job_id,
            mode=str(body.get("mode") or cfg.get("default_mode") or "draft_and_pause"),
            cv_override=str(body.get("cv_override") or ""),
            engine=str(body.get("engine") or cfg.get("default_engine") or "playwright_mcp"),
        ))

    def post_start_queue(self, body: dict[str, Any]) -> None:
        cfg = STATE.get_automation_cfg()
        sources = body.get("sources")
        if isinstance(sources, str):
            sources = [s.strip() for s in sources.split(",") if s.strip()]
        if isinstance(sources, list) and ("all" in [str(s).lower() for s in sources] or len(sources) == 0):
            sources = None  # "all", or nothing picked, means every source
        self._send_result(STATE.auto.start_queue(
            mode=str(body.get("mode") or cfg.get("default_mode") or "draft_and_pause"),
            sources=sources,
            min_score=int(body.get("min_score", 65)),
            max_count=int(body.get("max_count", cfg.get("max_per_run", 10))),
            only_shortlisted=bool(body.get("only_shortlisted", False)),
            cooldown_min=int(body.get("cooldown_min", cfg.get("cooldown_min", 35))),
            cooldown_max=int(body.get("cooldown_max", cfg.get("cooldown_max", 65))),
            engine=str(body.get("engine") or cfg.get("default_engine") or "playwright_mcp"),
            cv_override=str(body.get("cv_override") or ""),
        ))

    def post_stop_queue(self, body: dict[str, Any]) -> None:
        self._send_json(STATE.auto.stop_queue(force=bool(body.get("force", False))))

    def post_resume(self, body: dict[str, Any]) -> None:
        try:
            run_id = int(body.get("run_id"))  # type: ignore[arg-type]
        except (TypeError, ValueError):
            self._send_json({"ok": False, "error": "Valid integer run_id is required"}, status=400)
            return
        human_answer = str(body.get("human_answer") or "")
        save_to_qa = bool(body.get("save_to_qa", True))
        action = str(body.get("action") or "resume")
        res = STATE.auto.resume_run(
            run_id=run_id,
            human_answer=human_answer,
            save_to_qa=save_to_qa,
            action=action,
            mode_override=str(body.get("mode_override") or ""),
        )
        if save_to_qa and human_answer.strip() and action.strip().lower() == "resume":
            STATE.reload_qa_bank()  # the answer was just saved to qa_bank.json
        res["stats"] = STATE.db.stats()
        self._send_result(res)

    # ------------------------------------------------------------------
    # POST /api/jobs/<id>/<action>
    # ------------------------------------------------------------------
    def post_job_action(self, job_id: int, action: str, body: dict[str, Any]) -> bool:
        """One job's actions: update, analyze, cv-advice, prepare, draft. False for an unknown action."""
        job = STATE.db.get_job(job_id)
        if not job:
            self._send_json({"error": "Job not found"}, status=404)
            return True
        if action == "update":
            updated = STATE.db.update_job(
                job_id, status=body.get("status"), notes=body.get("notes"), interview_at=body.get("interview_at"),
            )
            self._send_json({"job": updated, "stats": STATE.db.stats()})
        elif action == "analyze":
            analysis = analyze_fit(job, STATE.profile)
            self._send_json({"job": STATE.db.update_job(job_id, claude_analysis=analysis), "analysis": analysis})
        elif action == "cv-advice":
            self._job_cv_advice(job, body)
        elif action == "prepare":
            if job["ats"] != "nato_unjobnet":
                self._send_json({"error": "Only NATO jobs can be prepared"}, status=400)
            else:
                self._send_json({"job": STATE.db.update_job(job_id, prepared=STATE.prepare_nato(job))})
        elif action == "draft":
            question = (body.get("question") or "").strip()
            language = (body.get("language") or "English").strip()
            if not question:
                question = "Write a concise 3-4 sentence cover note explaining why I am a strong fit for this role."
            draft = draft_answer(job, question, STATE.profile, language=language)
            self._send_json({"job": STATE.db.update_job(job_id, claude_draft=draft), "draft": draft})
        else:
            return False
        return True

    def _job_cv_advice(self, job: dict[str, Any], body: dict[str, Any]) -> None:
        picked = str(body.get("cv") or "")
        if picked and picked not in list_cvs(STATE.profile, CV_DIR):
            self._send_json({"error": "Choose a CV from the list."}, status=400)
            return
        cv = STATE.auto._resolve_cv_path(job, cv_override=picked)
        if not cv:
            self._send_json({"error": "Add your CV under About you first."}, status=400)
            return
        others = [Path(p).name for p in list_cvs(STATE.profile, CV_DIR)]
        advice = suggest_cv_changes(job, Path(cv).name, cv_text(cv), others, STATE.profile)
        self._send_json({"job": STATE.db.update_job(job["id"], cv_advice=advice)})


GET_ROUTES: dict[str, str] = {
    "/": "get_index",
    "/index.html": "get_index",
    "/api/meta": "get_meta",
    "/api/profile": "get_profile",
    "/api/career-pages": "get_career_pages",
    "/api/profile/sites": "get_site_profiles",
    "/api/summary": "get_summary",
    "/api/applications": "get_applications",
    "/api/stats": "get_stats",
    "/api/jobs": "get_jobs",
    "/api/export.csv": "get_export",
    "/api/cv/view": "get_cv",
    "/api/auto/status": "get_auto_status",
    "/api/human": "get_human",
    "/api/auto/runs": "get_runs",
    "/api/auto/screenshot": "get_screenshot",
}
POST_ROUTES: dict[str, str] = {
    "/api/profile": "post_profile",
    "/api/profile/cv": "post_cv",
    "/api/profile/read-cv": "post_read_cv",
    "/api/profile/sites/check": "post_site_check",
    "/api/profile/sites/fill": "post_site_fill",
    "/api/career-pages": "post_career_page",
    "/api/career-pages/read": "post_career_page_read",
    "/api/career-pages/remove": "post_career_page_remove",
    "/api/harvest": "post_harvest",
    "/api/jobs/manual": "post_manual_job",
    "/api/settings/engine": "post_engine",
    "/api/auto/login-browser": "post_login_browser",
    "/api/auto/autopilot": "post_autopilot",
    "/api/auto/clear-history": "post_clear_history",
    "/api/auto/apply-one": "post_apply_one",
    "/api/auto/start-queue": "post_start_queue",
    "/api/auto/stop-queue": "post_stop_queue",
    "/api/auto/resume": "post_resume",
    "/api/auto/discover": "post_discover",
}


def main() -> None:
    """Start the server, settle runs a crash left behind and turn the autopilot back on if it was on."""
    parser = argparse.ArgumentParser(description="Application Optimizer Web Dashboard")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8787)
    args = parser.parse_args()

    desktop = DesktopAuth.from_env()  # only when the desktop app started this server (desktop_auth.py)
    handler = guard(OptimizerHandler, desktop) if desktop else OptimizerHandler
    server = ThreadingHTTPServer((args.host, args.port), handler)
    print(f"Application Optimizer running at http://{args.host}:{args.port}")
    status = ai.engine_status(STATE.get_automation_cfg(), check_login=False)
    print(f"AI engine: {status['label']} ({status['path'] or 'not found'}), model {status['model']}")

    def _on_sigterm(*_: Any) -> None:
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, _on_sigterm)
    STATE.auto.recover()
    if STATE.auto.resume_autopilot_if_enabled():
        print("Autopilot is on and continuing.")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\nShutting down.")
    finally:
        STATE.auto.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
