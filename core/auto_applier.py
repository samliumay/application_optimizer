"""Thread-safe Playwright MCP Auto-Applier and Portal Discovery Engine, driven by Claude Code or Antigravity."""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
import fcntl
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import random
import re
import shutil
import signal
import subprocess
import tempfile
import threading
import time
from typing import Any, Callable
from urllib.parse import urljoin, urlsplit

from core import engine as ai
from core.engine import claude_limit_reset  # noqa: F401 - re-exported; it lived here before
from core.mcp_config import (
    detect_cdp_endpoint,
    find_browser_executable,
    get_profile_dir,
    is_profile_locked,
    playwright_mcp_server,
    preflight_check,
    write_playwright_mcp_config,
)
from core.playbooks import (
    APPLY_RESULT_END,
    APPLY_RESULT_START,
    DISCOVER_RESULT_END,
    DISCOVER_RESULT_START,
    VALID_APPLY_MODES,
    VALID_APPLY_STATUSES,
    build_apply_prompt,
    build_discover_prompt,
    detect_portal,
)
from core.profile_sync import (
    MAX_TEXT,
    PROFILE_RESULT_END,
    PROFILE_RESULT_START,
    SITES,
    build_check_prompt,
    build_fill_prompt,
    clean_changes,
)
from core.scorer import is_engineering_role, matches_own_title, score_and_route
from core.setup import WANTED_MIN_SCORE, unwanted, wanted

FENCE_RE = re.compile(r"^```(?:json)?\s*|\s*```$", re.I | re.S)

DEFAULT_AUTOMATION_CFG: dict[str, Any] = {
    "model": "sonnet",
    "preferred_browser": "/usr/bin/brave",
    "headless": False,
    "max_per_day": 50,
    "max_per_run": 50,
    "cooldown_min": 35,
    "cooldown_max": 65,
    "apply_timeout_seconds": 420,
    "discover_timeout_seconds": 240,
    "default_mode": "draft_and_pause",
    "default_engine": "playwright_mcp",
}

DEFAULT_AUTOPILOT: dict[str, Any] = {
    "enabled": False,
    "min_score": 65,
    "kariyer_min_score": 55,  # Kariyer.net listings are short, so good matches score lower there
    "sources": [],  # empty = every source
    "only_shortlisted": False,
    "easy_apply_first": False,
    "region": "all",  # all, turkey_first or turkey
    "interval_hours": 3,
    "max_per_day": 0,  # 0 = use max_per_day from the automation config
    "max_per_company": 3,
    "discover": True,
    "prepare_nato": True,
    "last_harvest_at": 0.0,
    "discover_index": 0,
}

# One gate on these means the shared account session is blocked; elsewhere it may be a single employer.
SINGLE_SESSION_PORTALS = {"linkedin": "linkedin.com", "kariyer": "kariyer.net"}
MAX_DEAD_ENDS = 3  # already applied, closed or failed in a row on one portal, then use the others
MAX_WITHOUT_SENDING = 5  # the same, but also counting skipped jobs
KARIYER_SEARCHES_PER_ROUND = 2
NATO_PREPARED_PER_ROUND = 3
MAX_CONSECUTIVE_FAILURES = 3
BUSY_ERROR = "Another browser automation task is already running."
CAREER_PAGE = "career_page"
CAREER_PAGE_EVERY = 24 * 3600  # auto-apply reads each saved career page once a day
MAX_CAREER_PAGES = 50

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


def _now_iso() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat()


def _extract_first_json_object(blob: str) -> dict[str, Any] | None:
    decoder = json.JSONDecoder()
    idx = 0
    last_obj: dict[str, Any] | None = None
    while idx < len(blob):
        brace = blob.find("{", idx)
        if brace == -1:
            break
        try:
            obj, end = decoder.raw_decode(blob, brace)
            if isinstance(obj, dict):
                last_obj = obj
            idx = max(end, brace + 1)
        except json.JSONDecodeError:
            idx = brace + 1
    return last_obj


def parse_tagged_json(text: str, start_tag: str, end_tag: str) -> dict[str, Any] | None:
    """Parse JSON wrapped between start_tag and end_tag, handling markdown fences or raw fallback."""
    if not text:
        return None

    # Use the LAST occurrence of start_tag in case the prompt template was echoed earlier
    start_idx = text.rfind(start_tag)
    if start_idx != -1:
        after_start = text[start_idx + len(start_tag) :]
        end_idx = after_start.find(end_tag)
        candidate = after_start[:end_idx] if end_idx != -1 else after_start
        candidate = candidate.strip()
        candidate = FENCE_RE.sub("", candidate).strip()
        try:
            parsed = json.loads(candidate)
            if isinstance(parsed, dict):
                return parsed
        except json.JSONDecodeError:
            extracted = _extract_first_json_object(candidate)
            if extracted is not None:
                return extracted

    # Fallback: search markdown fenced JSON blocks from the end of text
    fenced_blocks = re.findall(r"```(?:json)?\s*(\{.*?\})\s*```", text, re.I | re.S)
    for block in reversed(fenced_blocks):
        try:
            parsed = json.loads(block.strip())
            if isinstance(parsed, dict) and "status" in parsed:
                return parsed
        except json.JSONDecodeError:
            continue

    # Last-resort fallback: scan tail of text for a raw JSON object containing "status"
    tail_obj = _extract_first_json_object(text[-12000:])
    if isinstance(tail_obj, dict) and "status" in tail_obj:
        return tail_obj
    return None


def _atomic_write_json(path: Path, payload: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    content = json.dumps(payload, indent=2, ensure_ascii=False) + "\n"
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".tmp", dir=str(path.parent))
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(content)
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp_name, path)
    except Exception:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def _read_json_object(path: Path) -> dict[str, Any]:
    """A JSON file holding an object, or {} if it is missing, broken or holds something else."""
    try:
        saved = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    return saved if isinstance(saved, dict) else {}


def _collect_screenshots(shot_dir: Path, reported: Any) -> list[str]:
    paths: list[str] = []
    seen: set[str] = set()

    def _add(p_str: str) -> None:
        if not p_str:
            return
        p = Path(p_str)
        if not p.is_absolute():
            p = shot_dir / p
        try:
            resolved = str(p.resolve())
        except OSError:
            resolved = str(p)
        if Path(resolved).is_file() and resolved not in seen:
            seen.add(resolved)
            paths.append(resolved)

    if isinstance(reported, list):
        for item in reported:
            if isinstance(item, str):
                _add(item)

    if shot_dir.is_dir():
        for ext in ("*.png", "*.jpg", "*.jpeg", "*.webp"):
            for fp in sorted(shot_dir.glob(ext)):
                _add(str(fp))

    return paths


def _append_note(existing: str, line: str) -> str:
    existing_clean = (existing or "").strip()
    if not existing_clean:
        return line
    if line in existing_clean:
        return existing_clean
    return f"{existing_clean}\n{line}"


def _make_discover_external_id(portal: str, url: str, company: str, title: str) -> str:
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


def clean_page_url(raw: Any) -> str:
    """A public web address, or ValueError. The worker must not be pointed at this computer or its network."""
    url = str(raw or "").strip()
    if url and "://" not in url:
        url = f"https://{url}"
    try:
        parts = urlsplit(url)
        host = (parts.hostname or "").rstrip(".").lower()
    except ValueError:
        host = ""
    try:
        ipaddress.ip_address(host)
        host = ""
    except ValueError:
        pass
    if (
        not host or parts.scheme not in ("http", "https") or parts.username or len(url) > 1000 or re.search(r"\s", url)
        or not re.search(r"\.[a-z][a-z0-9-]+$", host) or host.endswith((".local", ".localhost", ".internal"))
    ):
        raise ValueError("Enter the web address of a career page, such as https://company.com/careers.")
    return url  # with its fragment: some career pages are only reachable as company.com/#/jobs


def _clean_worker_files(shot_dir: Path) -> None:
    """Drop Playwright's page dumps and console logs; screenshots stay."""
    for pattern in ("*.yml", "*.yaml", "*.log", "*.pdf"):
        for fp in shot_dir.glob(pattern):
            try:
                fp.unlink()
            except OSError:
                pass


def _seconds_to_tomorrow() -> float:
    now = datetime.now().astimezone()
    tomorrow = (now + timedelta(days=1)).replace(hour=0, minute=1, second=0, microsecond=0)
    return max(60.0, (tomorrow - now).total_seconds())


# Why an unattended application was skipped instead of waiting for the user.
SKIP_REASONS = {
    "paused_question": "the form needs answers only you can give",
    "paused_login": "the site asked for a login",
    "paused_captcha": "the site showed a CAPTCHA",
    "closed": "the job no longer accepts applications",
    "not_wanted": "your instructions rule it out",
    "paused_unverified": "the worker stopped before confirming, so it may already be sent",
}


def _site_key(job: dict[str, Any]) -> str:
    """The site whose login wall or robot test counts. Each company's own site stands alone."""
    portal = detect_portal(job)
    return (urlsplit(job.get("url") or "").hostname or portal) if portal == "generic" else portal


class WorkerStopped(RuntimeError):
    """Stop was pressed before the browser worker started, so it was not started at all."""


class _GateTracker:
    """Stops visiting a portal after it shows a login wall or CAPTCHA, and spots repeated failures."""

    def __init__(self) -> None:
        self.gates: dict[str, int] = {}
        self.blocked: dict[str, str] = {}
        self.dead_ends: dict[str, int] = {}
        self.unsent: dict[str, int] = {}
        self.failures = 0
        self.last_error = ""
        self.limit = ""

    def record(self, portal: str, result: dict[str, Any]) -> None:
        if result.get("limit"):
            self.limit = self.last_error = str(result["limit"])
            return
        if result.get("gate") == "not_wanted":
            return  # the user's choice, so it says nothing about the portal
        status = result.get("gate") or result.get("status")
        # LinkedIn often links to an employer's own site; a login there says nothing about LinkedIn.
        home = SINGLE_SESSION_PORTALS.get(portal)
        site = str(result.get("gate_site") or "").lower()
        elsewhere = bool(home and site and home not in site)
        if status in ("paused_login", "paused_captcha") and not elsewhere:
            self.gates[portal] = self.gates.get(portal, 0) + 1
            if portal in SINGLE_SESSION_PORTALS or self.gates[portal] >= 2:
                self.blocked[portal] = str(status)
        dead_end = status in ("already_applied", "closed", "failed")
        self.dead_ends[portal] = self.dead_ends.get(portal, 0) + 1 if dead_end else 0
        self.unsent[portal] = 0 if status == "applied" else self.unsent.get(portal, 0) + 1
        if self.dead_ends[portal] >= MAX_DEAD_ENDS or self.unsent[portal] >= MAX_WITHOUT_SENDING:
            self.blocked.setdefault(portal, "no_progress")
        # Only a worker that died without an answer points to a broken setup (or used-up Claude limit).
        if status == "paused_unverified" or (status == "failed" and "steps" not in result):
            self.failures += 1
            self.last_error = str(result.get("error_message") or "unknown error")[:160]
        else:
            self.failures = 0

    @property
    def broken(self) -> bool:
        return bool(self.limit) or self.failures >= MAX_CONSECUTIVE_FAILURES


class AutoApplyManager:
    """Thread-safe manager for single-job auto-apply, batch queues, resume, and portal discovery."""

    def __init__(
        self,
        root_dir: Path,
        db: Any,
        profile_loader: Callable[[], dict[str, Any]] | dict[str, Any],
        qa_bank_loader: Callable[[], dict[str, Any]] | dict[str, Any],
        automation_cfg_loader: Callable[[], dict[str, Any]] | dict[str, Any] | None = None,
        qa_bank_path: Path | None = None,
        harvester: Callable[[], dict[str, Any]] | None = None,
        discover_queries: Callable[[], list[dict[str, Any]]] | None = None,
        nato_preparer: Callable[[dict[str, Any]], str] | None = None,
        setup_check: Callable[[], str] | None = None,
    ) -> None:
        self._setup_check = setup_check
        self.root_dir = Path(root_dir).resolve()
        self.db = db
        self._profile_loader = profile_loader
        self._qa_bank_loader = qa_bank_loader
        self._automation_cfg_loader = automation_cfg_loader
        self.qa_bank_path = (
            Path(qa_bank_path).resolve()
            if qa_bank_path is not None
            else (self.root_dir / "config" / "qa_bank.json")
        )
        self.screenshots_root = self.root_dir / "data" / "screenshots"
        self.screenshots_root.mkdir(parents=True, exist_ok=True)

        self._state_lock = threading.Lock()
        self._browser_lock = threading.Lock()
        self.qa_file_lock = threading.Lock()
        self._stop_event = threading.Event()

        self._running = False
        self._discover_running = False
        self._mode = DEFAULT_AUTOMATION_CFG["default_mode"]
        self._engine = DEFAULT_AUTOMATION_CFG["default_engine"]
        self._current_job: dict[str, Any] | None = None
        self._current_run_id: int | None = None
        self._processed_in_batch = 0
        self._max_in_batch = 0
        self._last_event = "Idle"
        self._last_discover_result: dict[str, Any] | None = None
        self._active_proc: subprocess.Popen[str] | None = None
        self._worker_thread: threading.Thread | None = None

        self._harvester = harvester
        self._discover_queries = discover_queries
        self._nato_preparer = nato_preparer
        self._lock_path = self.root_dir / "data" / "automation.lock"
        self._lock_fh: Any = None
        self._autopilot_path = self.root_dir / "data" / "autopilot.json"
        self._autopilot = self._load_autopilot()
        self._autopilot_on = False
        self._autopilot_thread: threading.Thread | None = None
        self._autopilot_phase = "off"
        self._next_cycle_at = 0.0
        self._blocked_portals: dict[str, str] = {}
        self._limit_until = 0.0
        self._wake = threading.Event()
        self._profiles_path = self.root_dir / "data" / "site_profiles.json"
        self._profile_task = ""
        self._pages_path = self.root_dir / "data" / "career_pages.json"
        self._pages_lock = threading.Lock()
        self._reading_page = ""

    # ------------------------------------------------------------------
    # Exclusive use of the browser, across threads and processes
    # ------------------------------------------------------------------
    def _claim(self, discover: bool = False, **attrs: Any) -> str | None:
        """Reserve the browser. Returns an error message if something else is using it."""
        with self._state_lock:
            if self._running or self._discover_running:
                return BUSY_ERROR
            fh = open(self._lock_path, "a", encoding="utf-8")
            try:
                fcntl.flock(fh, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except OSError:
                fh.close()
                return f"{BUSY_ERROR[:-1]} in another window or terminal."
            self._lock_fh = fh
            self._running = not discover
            self._discover_running = discover
            if not self._autopilot_on:
                self._stop_event.clear()
            for key, value in attrs.items():
                setattr(self, f"_{key}", value)
        return None

    def _release(self) -> None:
        with self._state_lock:
            self._running = False
            self._discover_running = False
            self._current_job = None
            self._current_run_id = None
            self._worker_thread = None
            if self._lock_fh is not None:
                self._lock_fh.close()
                self._lock_fh = None

    def recover(self) -> int:
        """Settle runs a crashed process left behind. Does nothing while another process is applying."""
        if self._claim():
            return 0
        try:
            return self.db.recover_interrupted_runs()
        finally:
            self._release()

    # ------------------------------------------------------------------
    # Autopilot settings
    # ------------------------------------------------------------------
    def _load_autopilot(self) -> dict[str, Any]:
        settings = dict(DEFAULT_AUTOPILOT)
        try:
            saved = json.loads(self._autopilot_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return settings
        if isinstance(saved, dict):
            settings.update({k: v for k, v in saved.items() if k in DEFAULT_AUTOPILOT})
        return settings

    def _save_autopilot(self, **changes: Any) -> None:
        with self._state_lock:
            self._autopilot.update(changes)
            _atomic_write_json(self._autopilot_path, self._autopilot)

    @staticmethod
    def _clean_autopilot_settings(raw: dict[str, Any]) -> dict[str, Any]:
        """Validate user-supplied settings. Raises ValueError on anything malformed."""
        clean: dict[str, Any] = {}
        limits = {
            "min_score": (0, 100),
            "kariyer_min_score": (0, 100),
            "interval_hours": (1, 48),
            "max_per_day": (0, 100),
            "max_per_company": (0, 50),
        }
        for key, (low, high) in limits.items():
            if key in raw:
                try:
                    value = int(raw[key])
                except (TypeError, ValueError):
                    raise ValueError(f"{key} must be a whole number.") from None
                if not low <= value <= high:
                    raise ValueError(f"{key} must be between {low} and {high}.")
                clean[key] = value
        for key in ("only_shortlisted", "discover", "easy_apply_first", "prepare_nato"):
            if key in raw:
                if not isinstance(raw[key], bool):
                    raise ValueError(f"{key} must be true or false.")
                clean[key] = raw[key]
        if "region" in raw:
            if raw["region"] not in ("all", "turkey_first", "turkey"):
                raise ValueError("region must be all, turkey_first or turkey.")
            clean["region"] = raw["region"]
        if "sources" in raw:
            sources = raw["sources"]
            if not isinstance(sources, list) or not all(isinstance(x, str) for x in sources):
                raise ValueError("sources must be a list of names.")
            clean["sources"] = [x.strip().lower() for x in sources if x.strip()]
        return clean

    def daily_cap(self) -> int:
        """How many applications may be sent automatically today: the autopilot setting, else the config."""
        override = int(self._autopilot.get("max_per_day") or 0)
        return override or int(self._get_automation_cfg().get("max_per_day") or 50)

    # ------------------------------------------------------------------
    # Autopilot loop
    # ------------------------------------------------------------------
    def configure_autopilot(self, settings: dict[str, Any]) -> dict[str, Any]:
        try:
            clean = self._clean_autopilot_settings(settings)
        except ValueError as exc:
            return {"ok": False, "error": str(exc)}
        if any(clean.get(k, self._autopilot[k]) != self._autopilot[k] for k in ("region", "easy_apply_first")):
            clean["last_harvest_at"] = 0.0  # the new focus needs a fresh search right away
        self._save_autopilot(**clean)
        with self._state_lock:
            self._next_cycle_at = 0.0
        self._wake.set()
        return {"ok": True, "autopilot": self.autopilot_state()}

    def start_autopilot(self) -> dict[str, Any]:
        self._save_autopilot(enabled=True)
        with self._state_lock:
            self._autopilot_on = True
            self._next_cycle_at = 0.0
            self._stop_event.clear()
            if self._autopilot_thread is None:
                self._autopilot_phase = "starting"
                self._autopilot_thread = threading.Thread(
                    target=self._autopilot_loop, name="autopilot", daemon=True
                )
                self._autopilot_thread.start()
        self._wake.set()
        return {"ok": True, "autopilot": self.autopilot_state()}

    def resume_autopilot_if_enabled(self) -> bool:
        if self._autopilot.get("enabled"):
            self.start_autopilot()
            return True
        return False

    def shutdown(self) -> None:
        """Stop work because the app is closing. Autopilot stays enabled for the next start."""
        with self._state_lock:
            self._autopilot_on = False
        self._stop_event.set()
        self._wake.set()
        self._terminate_active_proc()

    def autopilot_state(self) -> dict[str, Any]:
        with self._state_lock:
            return {
                **{k: v for k, v in self._autopilot.items() if k not in ("last_harvest_at", "discover_index")},
                "enabled": self._autopilot_on,
                "phase": self._autopilot_phase,
                "next_cycle_at": self._next_cycle_at,
                "blocked_portals": dict(self._blocked_portals),
            }

    def _set_phase(self, phase: str) -> None:
        with self._state_lock:
            self._autopilot_phase = phase

    def _autopilot_loop(self) -> None:
        while True:
            with self._state_lock:
                if not self._autopilot_on:
                    self._autopilot_thread = None
                    self._autopilot_phase = "off"
                    self._next_cycle_at = 0.0
                    break
            self._wake.clear()
            try:
                wait = self._autopilot_cycle()
            except Exception as exc:  # keep the unattended loop alive; the reason is shown in the dashboard
                self._set_event(f"Autopilot hit an error and will retry in 5 minutes: {exc}")
                wait = 300.0
                with self._state_lock:
                    self._next_cycle_at = time.time() + wait
            if self._autopilot_on:
                self._set_phase("waiting")
                self._wake.wait(timeout=max(1.0, wait))
        self.recover()  # hand anything still queued back to the user

    def _browser_problem(self) -> str:
        """Why the worker cannot start right now, or an empty string."""
        status = ai.engine_status(self._get_automation_cfg())
        if not status["path"]:
            return f"The {'agy' if status['name'] == ai.ANTIGRAVITY else 'claude'} command was not found."
        if status["signed_in"] is False:
            return "Antigravity is not signed in. Run `agy` in a terminal once and sign in."
        if not shutil.which("npx"):
            return "The npx command was not found (it runs the browser driver)."
        if not detect_cdp_endpoint():
            locked, _ = is_profile_locked(get_profile_dir(self.root_dir))
            if locked:
                return "The automation browser is open in another window. Close it to continue."
        return ""

    def _autopilot_cycle(self) -> float:
        """Harvest, then apply until the queue is empty or the daily limit is hit. Returns seconds to wait."""
        busy = self._claim(
            mode="auto_submit", engine="playwright_mcp", processed_in_batch=0, max_in_batch=0
        )
        if busy:
            return 5.0
        try:
            problem = (self._setup_check() if self._setup_check else "") or self._browser_problem()
            if problem:
                self._set_event(f"{problem} Checking again in a minute.")
                return 60.0

            tracker = _GateTracker()
            self._drain_queued(tracker)
            if tracker.limit and self._autopilot_on:
                wait = max(60.0, self._limit_until - time.time())
                with self._state_lock:
                    self._next_cycle_at = time.time() + wait
                return wait
            remaining = self._next_cycle_at - time.time()
            if remaining > 0 or not self._autopilot_on:
                return remaining

            interval = float(self._autopilot["interval_hours"]) * 3600
            with self._state_lock:
                self._blocked_portals = {}
            self._read_due_pages(tracker)
            self._refresh_jobs(interval, tracker)
            self._prepare_nato(tracker)
            applied, already, skipped = self._apply_until_done(tracker)

            wait = interval
            if self.db.count_automated_applied_today() >= self.daily_cap():
                wait = max(_seconds_to_tomorrow(), 60.0)
                message = "Daily limit reached. Continues tomorrow."
            elif tracker.limit:
                wait = max(60.0, self._limit_until - time.time())
                message = tracker.limit
            elif tracker.broken:
                wait = min(interval, 1800.0)
                message = f"Paused after {tracker.failures} failures in a row: {tracker.last_error}"
            else:
                message = f"Round finished: {applied} sent, {already} already applied, {skipped} skipped."
                if not self._autopilot["last_harvest_at"]:
                    wait = 1.0  # the focus changed during this round, so search again now
                elif "no_progress" in tracker.blocked.values():
                    wait = min(interval, 1800.0)  # that portal still has jobs left to try
            if self._autopilot_on:
                with self._state_lock:
                    self._next_cycle_at = time.time() + wait
                self._set_event(message)
                if applied or already or skipped or tracker.broken:
                    self._notify_desktop("Autopilot", message)
            return wait
        finally:
            self._release()

    def _read_due_pages(self, tracker: _GateTracker) -> None:
        for page in self.career_pages():
            if self._stop_event.is_set() or tracker.limit:
                return
            if time.time() - page["read_at"] >= CAREER_PAGE_EVERY:
                self._set_phase("harvesting")
                res = self._read_career_page(page["url"])
                if res.get("limit"):
                    tracker.record(CAREER_PAGE, res)

    def _refresh_jobs(self, interval: float, tracker: _GateTracker) -> None:
        if tracker.limit or time.time() - float(self._autopilot.get("last_harvest_at") or 0) < interval:
            return
        self._set_phase("harvesting")
        if self._harvester is not None:
            self._set_event("Looking for new jobs.")
            try:
                found = self._harvester()
                self._set_event(f"Found {found.get('inserted', 0)} new jobs.")
            except Exception as exc:
                self._set_event(f"Job search failed, continuing with saved jobs: {exc}")
        self._save_autopilot(last_harvest_at=time.time())

        sources = self._autopilot["sources"]
        queries = self._discover_queries() if self._discover_queries is not None else []
        if not self._autopilot["discover"]:
            return
        queries = [q for q in queries if not sources or q["portal"] in sources]
        linkedin = [q for q in queries if q["portal"] == "linkedin"]
        kariyer = [q for q in queries if q["portal"] == "kariyer"]
        # Every search costs a browser session, so Kariyer.net takes turns through its list.
        start = int(self._autopilot.get("discover_index") or 0)
        turns = min(len(kariyer), KARIYER_SEARCHES_PER_ROUND)
        planned = linkedin + [kariyer[(start + i) % len(kariyer)] for i in range(turns)]
        self._save_autopilot(discover_index=start + turns)
        for query in planned:
            if self._stop_event.is_set() or tracker.limit:
                return
            if query["portal"] in tracker.blocked:
                continue
            res = self._discover(
                portal=query["portal"],
                query_url=str(query.get("url") or ""),
                query_name=str(query.get("name") or ""),
                notify=False,
            )
            if res.get("limit") or res.get("status") in ("paused_login", "paused_captcha"):
                tracker.record(query["portal"], res)

    def _prepare_nato(self, tracker: _GateTracker) -> None:
        """Write the texts for NATO vacancies. NATO applications are always sent by the user."""
        if self._nato_preparer is None or not self._autopilot["prepare_nato"]:
            return
        todo = [j for j in self.db.list_human_jobs() if j["human_reason"] == "nato" and not j["prepared"]]
        for job in todo[:NATO_PREPARED_PER_ROUND]:
            if self._stop_event.is_set() or tracker.limit:
                return
            self._set_phase("preparing")
            self._set_event(f"Preparing NATO application: {job['title']}")
            try:
                self.db.update_job(job["id"], prepared=self._nato_preparer(job))
            except Exception as exc:
                limit = self._note_limit(str(exc))
                if limit:
                    tracker.record("", {"limit": limit})
                    return
                self._set_event(f"Could not prepare the NATO application, trying again next round: {exc}")
                return

    def _apply_until_done(self, tracker: _GateTracker) -> tuple[int, int]:
        self._set_phase("applying")
        cfg = self._get_automation_cfg()
        cd_min = max(5.0, float(cfg.get("cooldown_min") or 35))
        cd_max = max(cd_min, float(cfg.get("cooldown_max") or 65))
        applied = already = skipped = 0
        attempted: set[int] = set()
        while not self._stop_event.is_set():
            self._drain_queued(tracker)
            cap = self.daily_cap()
            sent_today = self.db.count_automated_applied_today()
            with self._state_lock:
                self._processed_in_batch = sent_today
                self._max_in_batch = cap
                self._blocked_portals = dict(tracker.blocked)
            if sent_today >= cap or tracker.broken or self._stop_event.is_set():
                break
            settings = self._autopilot
            profile = self._get_profile()
            picked = self.db.get_queue_candidates(
                # The user added career pages one by one, so the list of sources does not hide them.
                sources=[*settings["sources"], CAREER_PAGE] if settings["sources"] else None,
                min_score=int(settings["min_score"]),
                kariyer_min_score=int(settings["kariyer_min_score"]),
                only_shortlisted=bool(settings["only_shortlisted"]),
                limit=1,
                max_per_company=int(settings["max_per_company"]),
                region=str(settings["region"]),
                easy_apply_first=bool(settings["easy_apply_first"]),
                skip=lambda j: (
                    j["id"] in attempted
                    or _site_key(j) in tracker.blocked
                    or not self._resolve_cv_path(j)
                    or unwanted(j, profile)
                ),
                wanted=lambda j: wanted(j, profile),
                wanted_min_score=WANTED_MIN_SCORE,
            )
            if not picked:
                break
            job = picked[0]
            attempted.add(job["id"])
            res = self._apply_new(job, "auto_submit", "playwright_mcp")
            tracker.record(_site_key(job), res)
            if res["status"] == "applied":
                applied += 1
            elif res["status"] == "already_applied":
                already += 1
            elif res["status"] == "skipped":
                skipped += 1
            if tracker.broken or self._stop_event.is_set():
                continue
            self._stop_event.wait(timeout=random.uniform(cd_min, cd_max))
        return applied, already, skipped

    def _note_limit(self, text: str) -> str:
        """If the text says the engine's usage limit is used up, remember when it resets and return a message."""
        cfg = self._get_automation_cfg()
        engine = ai.choose(cfg)
        reset = ai.limit_reset(text, engine, model=ai.agy_model(cfg, str(cfg.get("model") or "sonnet")))
        if reset is None:
            return ""
        self._limit_until = reset
        when = datetime.fromtimestamp(reset)
        day = "" if when.date() == datetime.now().date() else f"{when:%d %b} "
        then = "Continues at {} with the same job." if self._autopilot_on else "It resets at {}. Start again after that."
        message = f"The {ai.SHORT_LABELS[engine]} limit is used up. {then.format(f'{day}{when:%H:%M}')}"
        self._set_event(message)
        return message

    def _drain_queued(self, tracker: _GateTracker) -> None:
        """Run what the user started or answered while the browser was busy."""
        while not self._stop_event.is_set() and not tracker.limit:
            run = self.db.next_queued_run()
            if run is None:
                return
            if (
                run["mode"] == "auto_submit"
                and self.db.count_automated_applied_today() >= self.daily_cap()
            ):
                return
            if self.db.handled_by_another_run(run):
                # The user asked for this job while another run of it was going; that run settled it.
                self._safe_update_run(
                    run["id"], status="cancelled", mark_finished=True,
                    error_message="Not started: another run of this job finished while this one was waiting.",
                )
                continue
            job = self.db.get_job(int(run["job_id"]))
            cv_path = self._resolve_cv_path(job, cv_override=run["cv_used"]) if job else None
            if not job or not cv_path:
                self._safe_update_run(
                    run["id"], status="failed", error_message="The job or its CV no longer exists.",
                    mark_finished=True,
                )
                continue
            res = self._execute_apply_run(
                run_id=run["id"], job=job, mode=run["mode"], engine=run["engine"], cv_path=cv_path,
                human_answer=run["human_answer"] or None, on_limit="queued",
            )
            tracker.record(_site_key(job), res)

    def _apply_new(self, job: dict[str, Any], mode: str, engine: str, cv_override: str = "") -> dict[str, Any]:
        cv_path = self._resolve_cv_path(job, cv_override=cv_override) or ""
        run = self.db.create_run(
            job_id=job["id"], portal=detect_portal(job), mode=mode, engine=engine, cv_used=cv_path
        )
        return self._execute_apply_run(
            run_id=int(run["id"]), job=job, mode=mode, engine=engine, cv_path=cv_path
        )

    # ------------------------------------------------------------------
    # History
    # ------------------------------------------------------------------
    def clear_history(self, include_paused: bool = False) -> int:
        """Delete finished run records together with their screenshot folders."""
        removed = self.db.clear_runs(include_paused=include_paused)
        for run_id in removed:
            shutil.rmtree(self.screenshots_root / f"run_{run_id}", ignore_errors=True)
        return len(removed)

    # ------------------------------------------------------------------
    # Config loaders
    # ------------------------------------------------------------------
    def _get_profile(self) -> dict[str, Any]:
        if callable(self._profile_loader):
            return self._profile_loader()
        return self._profile_loader

    def _get_qa_bank(self) -> dict[str, Any]:
        if self.qa_bank_path.is_file():
            try:
                return json.loads(self.qa_bank_path.read_text(encoding="utf-8"))
            except Exception:
                pass
        if callable(self._qa_bank_loader):
            return self._qa_bank_loader()
        return self._qa_bank_loader

    def _get_automation_cfg(self) -> dict[str, Any]:
        cfg = dict(DEFAULT_AUTOMATION_CFG)
        loaded: dict[str, Any] = {}
        if callable(self._automation_cfg_loader):
            try:
                loaded = self._automation_cfg_loader() or {}
            except Exception:
                loaded = {}
        elif isinstance(self._automation_cfg_loader, dict):
            loaded = self._automation_cfg_loader
        else:
            auto_path = self.root_dir / "config" / "automation.json"
            if auto_path.is_file():
                try:
                    loaded = json.loads(auto_path.read_text(encoding="utf-8"))
                except Exception:
                    loaded = {}
        if isinstance(loaded, dict):
            cfg.update(loaded)
        return cfg

    # ------------------------------------------------------------------
    # Desktop notifications (best-effort)
    # ------------------------------------------------------------------
    def _notify_desktop(self, title: str, message: str) -> None:
        notify_bin = shutil.which("notify-send")
        if not notify_bin:
            return
        try:
            subprocess.Popen(
                [notify_bin, "-a", "Application Optimizer", str(title)[:120], str(message)[:400]],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
        except Exception:
            pass

    def _notify_run(self, title: str, message: str) -> None:
        # Autopilot sends one summary per round instead of a popup per job.
        if not self._autopilot_on:
            self._notify_desktop(title, message)

    # ------------------------------------------------------------------
    # Helpers
    # ------------------------------------------------------------------
    def _set_event(self, message: str) -> None:
        with self._state_lock:
            self._last_event = f"[{datetime.now().strftime('%H:%M:%S')}] {message}"

    def _resolve_cv_path(self, job: dict[str, Any], cv_override: str = "") -> str | None:
        candidates: list[str] = []
        if cv_override and cv_override.strip():
            candidates.append(cv_override.strip())
        if job.get("cv_path"):
            candidates.append(str(job["cv_path"]).strip())

        profile = self._get_profile()
        tier = (job.get("tier") or "general").strip()
        track = (job.get("track") or "software").strip()
        routed = profile.get("cvs", {}).get(tier, {}).get(track)
        if routed:
            candidates.append(str(routed).strip())
        if profile.get("master_cv"):
            candidates.append(str(profile["master_cv"]).strip())

        for cand in candidates:
            p = Path(cand).expanduser()
            if p.is_file():
                return str(p.resolve())
        return None

    def _safe_update_run(
        self,
        run_id: int,
        status: str | None = None,
        fallback_status: str = "failed",
        **kwargs: Any,
    ) -> None:
        try:
            self.db.update_run(run_id, status=status, **kwargs)
        except ValueError:
            if status is not None and fallback_status:
                self.db.update_run(run_id, status=fallback_status, **kwargs)
            else:
                raise

    def _terminate_active_proc(self) -> bool:
        with self._state_lock:
            proc = self._active_proc
        if proc is None or proc.poll() is not None:
            return False
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except ProcessLookupError:
            return False
        except Exception:
            try:
                proc.terminate()
            except Exception:
                return False
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except Exception:
                try:
                    proc.kill()
                except Exception:
                    pass
        return True

    def _worker_started(self, proc: subprocess.Popen) -> None:
        """Remember the worker so Stop can end it. A Stop that came while it was starting ends it now."""
        with self._state_lock:
            self._active_proc = proc
            stopped = self._stop_event.is_set()
        if stopped:
            self._terminate_active_proc()

    def _run_claude_browser(
        self,
        prompt: str,
        screenshot_dir: Path,
        engine: str = "playwright_mcp",
        timeout: int | None = None,
    ) -> tuple[int, str, str]:
        """Run the browser worker on the AI engine from the settings, inside `_browser_lock`.

        The name is kept from when Claude Code was the only engine. Returns (exit code, final text, stderr).
        Raises WorkerStopped if Stop was pressed while the run was being prepared.
        """
        if self._stop_event.is_set():
            raise WorkerStopped("Stopped before the browser worker started.")
        cfg = self._get_automation_cfg()
        if ai.choose(cfg) == ai.ANTIGRAVITY:
            return self._run_agy_browser(prompt, screenshot_dir, engine, timeout, cfg)
        return self._run_claude_code_browser(prompt, screenshot_dir, engine, timeout, cfg)

    def _playwright_target(self, cfg: dict[str, Any]) -> tuple[str | None, str | None]:
        """The browser to launch (or the live login browser to attach to) for Playwright MCP."""
        cdp_endpoint = detect_cdp_endpoint()
        profile_dir = get_profile_dir(self.root_dir)
        if not cdp_endpoint:
            locked, lock_reason = is_profile_locked(profile_dir)
            if locked:
                raise RuntimeError(
                    f"{lock_reason} Close that Brave window (or reopen via 'Login Browser' for live CDP attach) before running automation."
                )

        browser_exe = find_browser_executable(str(cfg.get("preferred_browser") or "/usr/bin/brave"))
        if not browser_exe and not cdp_endpoint:
            raise RuntimeError("No Brave/Chromium browser executable found for Playwright MCP.")
        return browser_exe, cdp_endpoint

    def _run_claude_code_browser(
        self,
        prompt: str,
        screenshot_dir: Path,
        engine: str,
        timeout: int | None,
        cfg: dict[str, Any],
    ) -> tuple[int, str, str]:
        """Invoke `claude -p` locked strictly to Playwright MCP (or `--chrome`)."""
        claude_bin = ai.find_binary(ai.CLAUDE)
        if not claude_bin:
            raise RuntimeError("`claude` CLI not found in PATH.")

        model = str(cfg.get("model") or "sonnet")
        effective_timeout = int(timeout or cfg.get("apply_timeout_seconds") or 420)
        norm_engine = (engine or "playwright_mcp").strip().lower()

        if norm_engine == "chrome":
            # --strict-mcp-config keeps the built-in Claude in Chrome server and drops the user's own ones.
            cmd = [
                claude_bin,
                "-p",
                "--model",
                model,
                "--chrome",
                "--strict-mcp-config",
                "--tools",
                "",
                "--allowedTools",
                "mcp__claude-in-chrome__*",
                "--permission-mode",
                "dontAsk",
                "--no-session-persistence",
            ]
        else:
            browser_exe, cdp_endpoint = self._playwright_target(cfg)
            mcp_cfg_path = write_playwright_mcp_config(
                root_dir=self.root_dir,
                browser_exe=browser_exe,
                screenshot_dir=screenshot_dir,
                headless=bool(cfg.get("headless", False)),
                cdp_endpoint=cdp_endpoint,
            )
            # Security boundary: `--tools ""` removes every built-in tool (shell, file access) and
            # `dontAsk` denies whatever is not in --allowedTools. bypassPermissions would ignore that list.
            cmd = [
                claude_bin,
                "-p",
                "--model",
                model,
                "--mcp-config",
                str(mcp_cfg_path),
                "--strict-mcp-config",
                "--tools",
                "",
                "--allowedTools",
                "mcp__playwright__*",
                "--permission-mode",
                "dontAsk",
                "--no-session-persistence",
            ]

        proc = subprocess.Popen(
            cmd,
            # On stdin, because every user of the computer can read command-line arguments.
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            # Playwright only reads and uploads files below its working directory, so the worker
            # sees this run's folder (with a copy of the CV) and nothing else on disk.
            cwd=str(screenshot_dir),
            start_new_session=True,
        )
        self._worker_started(proc)

        try:
            stdout, stderr = proc.communicate(input=prompt, timeout=effective_timeout)
            return proc.returncode, stdout or "", stderr or ""
        except subprocess.TimeoutExpired:
            self._terminate_active_proc()
            try:
                stdout, stderr = proc.communicate(timeout=3)
            except Exception:
                stdout, stderr = "", ""
            return (
                124,
                stdout or "",
                (stderr or "") + f"\nTimed out after {effective_timeout}s waiting for Claude browser worker.",
            )
        finally:
            with self._state_lock:
                if self._active_proc is proc:
                    self._active_proc = None

    def _run_agy_browser(
        self,
        prompt: str,
        screenshot_dir: Path,
        engine: str,
        timeout: int | None,
        cfg: dict[str, Any],
    ) -> tuple[int, str, str]:
        """Invoke headless `agy` locked to the Playwright MCP tools (see core/engine.py for the three layers)."""
        if (engine or "playwright_mcp").strip().lower() == "chrome":
            raise RuntimeError(
                "The Chrome extension engine needs Claude Code. With Antigravity, use the Playwright browser."
            )
        agy_bin = ai.find_binary(ai.ANTIGRAVITY)
        if not agy_bin:
            raise RuntimeError("`agy` CLI not found in PATH.")
        model = ai.agy_model(cfg, str(cfg.get("model") or "sonnet"))
        effective_timeout = int(timeout or cfg.get("apply_timeout_seconds") or 420)

        browser_exe, cdp_endpoint = self._playwright_target(cfg)
        server = playwright_mcp_server(
            self.root_dir, browser_exe, screenshot_dir,
            headless=bool(cfg.get("headless", False)), cdp_endpoint=cdp_endpoint,
        )
        settings_path = ai.write_agy_workspace(screenshot_dir, browser_mcp=server)
        cmd = ai.agy_command(agy_bin, model, settings_path, effective_timeout)
        violations: list[str] = []

        def watch(line: str) -> bool:
            try:
                event = json.loads(line)
            except ValueError:
                return False
            bad = ai.tool_violation(event, browser=True) if isinstance(event, dict) else ""
            if bad:
                violations.append(bad)
            return bool(bad)

        try:
            # The workspace is this run's folder: Playwright reads and uploads only below it.
            rc, stdout, stderr, why = ai.run_streaming(
                cmd, ai.agy_stdin(ai.AGY_BROWSER_PREAMBLE + prompt), screenshot_dir,
                effective_timeout + 30, on_line=watch, on_start=self._worker_started,
            )
        finally:
            with self._state_lock:
                self._active_proc = None
            ai.remove_agy_workspace(screenshot_dir)
        res = ai.parse_agy_output(stdout, browser=True)
        ai.forget_conversation(agy_bin, res.conversation_id, cfg)
        notes = []
        if res.error:
            notes.append(f"[Antigravity {res.status or 'ERROR'}] {res.error}")
        if violations:
            notes.append(f"SECURITY STOP: the worker used a tool it is not allowed to use ({', '.join(violations)}).")
            return 125, "", "\n".join([stderr, *notes]).strip()
        if why == "timeout":
            notes.append(f"Timed out after {effective_timeout}s waiting for the Antigravity browser worker.")
            rc = 124
        elif why == "stopped" or (rc != 0 and not res.text):
            notes.append(f"agy exited with code {rc}.")
        return rc, res.text, "\n".join([stderr, *notes]).strip()

    def _append_learned_answer(self, question: str, answer: str, portal: str) -> None:
        if not answer.strip():
            return
        with self.qa_file_lock:
            qa_data = self._get_qa_bank()
            if not isinstance(qa_data, dict):
                qa_data = {}
            learned = qa_data.get("learned_answers")
            if not isinstance(learned, list):
                learned = []
                qa_data["learned_answers"] = learned
            key = (question or "").strip().casefold()
            learned[:] = [
                item
                for item in learned
                if not (key and isinstance(item, dict) and str(item.get("question", "")).casefold() == key)
            ]
            learned.append(
                {
                    "question": (question or "").strip(),
                    "answer": answer.strip(),
                    "portal": portal or "generic",
                    "added_at": _now_iso(),
                }
            )
            _atomic_write_json(self.qa_bank_path, qa_data)

    def _skip_run(
        self, run_id: int, job: dict[str, Any], gate: str, detail: str, keep_job: bool = False
    ) -> dict[str, Any]:
        """Close a run that cannot be finished and, unless `keep_job`, take its job out of the queue."""
        reason = f"Skipped: {SKIP_REASONS[gate]}."
        message = f"{reason} {detail}".strip()
        self._safe_update_run(
            run_id, status="skipped", question_needed="", error_message=message, mark_finished=True
        )
        if not keep_job:
            self.db.update_job(
                job["id"], status="skipped", notes=_append_note(job.get("notes", ""), message),
                human_reason="" if gate in ("closed", "not_wanted") else gate, human_detail=detail,
            )
        self._set_event(f"{job.get('company')}: {reason}")
        return {"run_id": run_id, "job_id": job["id"], "status": "skipped", "gate": gate, "error_message": message}

    # ------------------------------------------------------------------
    # Core execution for a single run
    # ------------------------------------------------------------------
    def _execute_apply_run(
        self,
        run_id: int,
        job: dict[str, Any],
        mode: str,
        engine: str,
        cv_path: str,
        human_answer: str | None = None,
        on_limit: str = "cancelled",
    ) -> dict[str, Any]:
        """Run one application. `on_limit` is the status the run gets if the Claude limit stopped it unsent."""
        portal = detect_portal(job)
        shot_dir = self.screenshots_root / f"run_{run_id}"
        shot_dir.mkdir(parents=True, exist_ok=True)

        with self._state_lock:
            self._current_run_id = run_id
            self._current_job = {
                "id": job["id"],
                "company": job.get("company", ""),
                "title": job.get("title", ""),
                "portal": portal,
                "url": job.get("url", ""),
            }
        self._set_event(f"Running #{run_id}: {job.get('company')} — {job.get('title')} ({mode})")
        self._safe_update_run(
            run_id, status="running", mode=mode, human_answer=human_answer if human_answer else None
        )
        _clean_worker_files(shot_dir)
        # The name carries the CV's last change, so a site's saved older copy cannot pass for it.
        cv_file = Path(cv_path)
        changed = f"_{datetime.fromtimestamp(cv_file.stat().st_mtime):%Y%m%d-%H%M}" if cv_file.is_file() else ""
        worker_cv = shot_dir / f"{cv_file.stem}{changed}{cv_file.suffix}"
        try:
            shutil.copyfile(cv_path, worker_cv)
        except OSError as exc:
            err_msg = f"Could not read the CV: {exc}"
            self._safe_update_run(run_id, status="failed", error_message=err_msg, mark_finished=True)
            self._set_event(f"Run #{run_id} failed: {err_msg}")
            return {"status": "failed", "error_message": err_msg, "run_id": run_id}
        profile = self._get_profile()
        worker_transcript = ""
        transcript = Path(str(profile.get("transcript") or "")).expanduser()
        if transcript.is_file():
            try:
                worker_transcript = str(shutil.copyfile(transcript, shot_dir / f"transcript{transcript.suffix}"))
            except OSError:
                worker_transcript = ""  # most forms do not ask for it

        # A resumed run still has the screenshots of its first attempt. Only new ones say anything about this one.
        earlier = {p: p.stat().st_mtime_ns for p in shot_dir.glob("*.png")}

        def is_new(shot: Path) -> bool:
            return shot.is_file() and earlier.get(shot) != shot.stat().st_mtime_ns

        qa_bank = self._get_qa_bank()
        prompt = build_apply_prompt(
            job=job,
            profile=profile,
            qa_bank=qa_bank,
            cv_path=str(worker_cv),
            mode=mode,
            run_screenshot_dir=shot_dir,
            human_answer=human_answer,
            engine=engine,
            transcript_path=worker_transcript,
        )

        with self._browser_lock:
            try:
                rc, stdout, stderr = self._run_claude_browser(
                    prompt=prompt,
                    screenshot_dir=shot_dir,
                    engine=engine,
                )
            except WorkerStopped as exc:
                # Nothing was sent, so the run goes back to where it was (like a used-up limit).
                _clean_worker_files(shot_dir)
                self._safe_update_run(
                    run_id, status=on_limit, error_message=str(exc), mark_finished=on_limit == "cancelled"
                )
                self._set_event(f"Run #{run_id} was not started: {exc}")
                return {"status": "cancelled", "error_message": str(exc), "run_id": run_id}
            except Exception as exc:
                _clean_worker_files(shot_dir)
                err_msg = str(exc)
                self._safe_update_run(
                    run_id,
                    status="failed",
                    error_message=err_msg,
                    raw_output=err_msg,
                    mark_finished=True,
                )
                self._set_event(f"Run #{run_id} failed: {err_msg}")
                return {"status": "failed", "error_message": err_msg, "run_id": run_id}

        # A page dump or screenshot means the worker got as far as opening the application.
        opened_page = engine == "chrome" or any(shot_dir.glob("page-*")) or any(map(is_new, shot_dir.glob("*.png")))
        _clean_worker_files(shot_dir)
        raw_combined = stdout if not stderr else f"{stdout}\n\n[STDERR]\n{stderr}"
        parsed = parse_tagged_json(stdout, APPLY_RESULT_START, APPLY_RESULT_END)
        if parsed is None:
            err_msg = (
                f"The browser worker exited (code {rc}) without a valid {APPLY_RESULT_START} payload. "
                f"{(stderr or stdout)[-400:].strip()}"
            ).strip()
            shots = _collect_screenshots(shot_dir, [])
            limit = self._note_limit(f"{stdout}\n{stderr}")
            # The worker saves pre_submit.png before it presses Submit, so without it nothing was sent.
            # The chrome engine cannot save files there, so its runs may always have been sent.
            may_be_sent = mode == "auto_submit" and (engine == "chrome" or is_new(shot_dir / "pre_submit.png"))
            if limit and not may_be_sent:
                self._safe_update_run(
                    run_id, status=on_limit, error_message=limit, raw_output=raw_combined[-20000:],
                    screenshots=shots, mark_finished=on_limit == "cancelled",
                )
                return {"status": "cancelled", "limit": limit, "error_message": limit, "run_id": run_id}
            # The worker may have pressed Submit before it died. Retrying could apply twice.
            lost_status = "paused_unverified" if mode == "auto_submit" and opened_page else "failed"
            self._safe_update_run(
                run_id,
                status=lost_status,
                screenshots=shots,
                error_message=err_msg,
                raw_output=raw_combined[-20000:],
                mark_finished=True,
            )
            self._set_event(f"Run #{run_id} ended without a result: {job.get('company')}")
            if lost_status == "paused_unverified":
                return {**self._skip_run(run_id, job, lost_status, err_msg), "limit": limit}
            return {"status": lost_status, "error_message": err_msg, "run_id": run_id}

        status = str(parsed.get("status") or "failed").strip().lower()
        if status not in VALID_APPLY_STATUSES:
            status = "failed"

        steps = parsed.get("steps") if isinstance(parsed.get("steps"), list) else []
        filled_fields = parsed.get("filled_fields") if isinstance(parsed.get("filled_fields"), dict) else {}
        shots = _collect_screenshots(shot_dir, parsed.get("screenshots"))
        question_needed = str(parsed.get("question_needed") or "").strip()
        confirmation_text = str(parsed.get("confirmation_text") or "").strip()
        error_message = str(parsed.get("error_message") or "").strip()

        # Unattended runs never wait for the user. `draft_and_pause` runs were started by them, so those do.
        # A closed job is over in either mode.
        skip_gate = status if status in ("closed", "not_wanted") or (mode == "auto_submit" and status in SKIP_REASONS) else ""
        if skip_gate:
            status = "skipped"

        is_finished = status in ("applied", "already_applied", "failed")
        self._safe_update_run(
            run_id,
            status=status,
            steps=steps,
            filled_fields=filled_fields,
            screenshots=shots,
            question_needed=question_needed,
            confirmation_text=confirmation_text,
            error_message=error_message,
            raw_output=raw_combined[-20000:],
            mark_finished=is_finished,
        )

        if skip_gate:
            site = str(parsed.get("gate_site") or "").lower()
            home = SINGLE_SESSION_PORTALS.get(portal, "")
            # Logged out of LinkedIn or Kariyer.net: the job itself is fine, so try it again next round.
            keep_job = skip_gate == "paused_login" and bool(home) and home in site
            res = self._skip_run(run_id, job, skip_gate, question_needed or error_message, keep_job=keep_job)
            return {**res, "gate_site": site}

        # Sync Job status & notes
        if status in ("applied", "already_applied"):
            note_tag = (
                f"[Auto-Apply #{run_id} · {_now_iso()}] "
                + ("Already applied on portal." if status == "already_applied" else f"Applied via {engine}.")
            )
            if confirmation_text:
                note_tag += f" {confirmation_text[:180]}"
            self.db.update_job(
                job["id"],
                status="applied",
                notes=_append_note(job.get("notes", ""), note_tag),
            )
            self._set_event(f"Run #{run_id} {status}: {job.get('company')} — {job.get('title')}")
        elif status == "paused_review":
            self._set_event(f"Run #{run_id} paused for review (pre-submit saved): {job.get('company')}")
            self._notify_run(
                "Auto-Apply Ready for Review",
                f"{job.get('company')} — {job.get('title')} is filled and paused before Submit (Run #{run_id}).",
            )
        elif status == "paused_question":
            self._set_event(f"Run #{run_id} needs human answer: {question_needed[:120]}")
            self._notify_run(
                "Auto-Apply Needs Your Answer",
                f"{job.get('company')}: {question_needed[:180] or 'Unanswered required question.'}",
            )
        elif status == "paused_captcha":
            self._set_event(f"Run #{run_id} paused on CAPTCHA/anti-bot gate ({portal}).")
            self._notify_run(
                "Auto-Apply Paused — CAPTCHA Detected",
                f"{job.get('company')} ({portal}) presented a CAPTCHA/challenge. Please handle manually.",
            )
        elif status == "paused_login":
            self._set_event(f"Run #{run_id} paused on login wall ({portal}).")
            self._notify_run(
                "Auto-Apply Paused — Login Required",
                f"Sign in to {portal} via the Login Browser, then resume Run #{run_id}.",
            )
        else:
            self._set_event(f"Run #{run_id} failed: {error_message[:140]}")

        return {
            "run_id": run_id,
            "job_id": job["id"],
            "status": status,
            "steps": steps,
            "filled_fields": filled_fields,
            "screenshots": shots,
            "question_needed": question_needed,
            "confirmation_text": confirmation_text,
            "error_message": error_message,
        }

    # ------------------------------------------------------------------
    # Public API
    # ------------------------------------------------------------------
    def get_status(self) -> dict[str, Any]:
        cfg = self._get_automation_cfg()
        profile = self._get_profile()
        preferred_browser = str(cfg.get("preferred_browser") or "/usr/bin/brave")
        max_per_day = self.daily_cap()

        with self._state_lock:
            snapshot = {
                "running": self._running or self._discover_running,
                "apply_running": self._running,
                "discover_running": self._discover_running,
                "stop_requested": self._stop_event.is_set(),
                "mode": self._mode,
                "engine": self._engine,
                "current_job": dict(self._current_job) if self._current_job else None,
                "current_run_id": self._current_run_id,
                "processed_in_batch": self._processed_in_batch,
                "max_in_batch": self._max_in_batch,
                "last_event": self._last_event,
                "profile_task": self._profile_task,
                "reading_page": self._reading_page,
                "last_discover_result": self._last_discover_result,
            }

        snapshot["applied_today"] = self.db.count_automated_applied_today()
        snapshot["max_per_day"] = max_per_day
        snapshot["preflight"] = preflight_check(
            self.root_dir, profile, preferred_browser=preferred_browser, automation_cfg=cfg
        )
        snapshot["paused_runs"] = self.db.list_paused_runs()
        snapshot["autopilot"] = self.autopilot_state()
        return snapshot

    def apply_single_async(
        self,
        job_id: int,
        mode: str = "draft_and_pause",
        cv_override: str = "",
        engine: str = "playwright_mcp",
        human_answer: str | None = None,
        existing_run_id: int | None = None,
    ) -> dict[str, Any]:
        norm_mode = mode if mode in VALID_APPLY_MODES else "draft_and_pause"
        norm_engine = (engine or "playwright_mcp").strip().lower()

        job = self.db.get_job(int(job_id))
        if not job:
            return {"ok": False, "error": f"Job {job_id} not found."}
        if not (job.get("url") or "").strip():
            return {"ok": False, "error": "Job has no application URL."}

        cv_path = self._resolve_cv_path(job, cv_override=cv_override)
        if not cv_path:
            return {"ok": False, "error": "No valid CV PDF file found for this job."}

        max_per_day = self.daily_cap()
        if norm_mode == "auto_submit" and self.db.count_automated_applied_today() >= max_per_day:
            return {
                "ok": False,
                "error": f"Daily auto-submit cap reached ({max_per_day}/{max_per_day}). Switch to draft_and_pause or try tomorrow.",
            }

        # The profile is locked while our own worker uses it; in that case autopilot queues the run below.
        if norm_engine != "chrome" and not (self._running or self._discover_running):
            if not detect_cdp_endpoint():
                locked, lock_reason = is_profile_locked(get_profile_dir(self.root_dir))
                if locked:
                    return {
                        "ok": False,
                        "error": f"{lock_reason} Close that Brave window (or reopen via 'Login Browser' for live CDP attach) before starting auto-apply.",
                    }

        portal = detect_portal(job)

        busy = self._claim(mode=norm_mode, engine=norm_engine, processed_in_batch=0, max_in_batch=1)
        if busy and not self._autopilot_on:
            return {"ok": False, "error": busy}

        try:
            if existing_run_id is not None:
                run_id = int(existing_run_id)
            else:
                run_rec = self.db.create_run(
                    job_id=job["id"],
                    portal=portal,
                    mode=norm_mode,
                    engine=norm_engine,
                    cv_used=cv_path,
                )
                run_id = int(run_rec["id"])
            if busy:
                self.db.update_run(run_id, status="queued", mode=norm_mode, human_answer=human_answer)
        except Exception as exc:
            if not busy:
                self._release()
            return {"ok": False, "error": f"Failed to initialize run in database: {exc}"}

        if busy:
            self._wake.set()
            return {"ok": True, "queued": True, "run_id": run_id, "job_id": job["id"], "mode": norm_mode}

        # An item under "Needs you" stays there if the Claude limit stops it.
        on_limit = "cancelled"
        if existing_run_id is not None:
            before = self.db.get_run(run_id)
            if before and str(before["status"]).startswith("paused_"):
                on_limit = str(before["status"])

        def _worker() -> None:
            try:
                self._execute_apply_run(
                    run_id=run_id,
                    job=job,
                    mode=norm_mode,
                    engine=norm_engine,
                    cv_path=cv_path,
                    human_answer=human_answer,
                    on_limit=on_limit,
                )
                with self._state_lock:
                    self._processed_in_batch = 1
            finally:
                self._release()

        t = threading.Thread(target=_worker, name=f"auto-apply-run-{run_id}", daemon=True)
        with self._state_lock:
            self._worker_thread = t
        t.start()

        return {
            "ok": True,
            "run_id": run_id,
            "job_id": job["id"],
            "portal": portal,
            "mode": norm_mode,
            "engine": norm_engine,
            "cv_used": cv_path,
        }

    def start_queue(
        self,
        mode: str = "draft_and_pause",
        sources: list[str] | None = None,
        min_score: int = 65,
        max_count: int = 10,
        only_shortlisted: bool = False,
        cooldown_min: int = 35,
        cooldown_max: int = 65,
        engine: str = "playwright_mcp",
        cv_override: str = "",
    ) -> dict[str, Any]:
        norm_mode = mode if mode in VALID_APPLY_MODES else "draft_and_pause"
        norm_engine = (engine or "playwright_mcp").strip().lower()
        cfg = self._get_automation_cfg()

        max_per_day = self.daily_cap()
        max_per_run = int(cfg.get("max_per_run") or max_per_day)
        requested_max = max(1, min(int(max_count or max_per_run), max_per_run))

        applied_today = self.db.count_automated_applied_today()
        if norm_mode == "auto_submit":
            remaining_today = max_per_day - applied_today
            if remaining_today <= 0:
                return {
                    "ok": False,
                    "error": f"Daily auto-submit cap reached ({applied_today}/{max_per_day}).",
                }
            effective_max = min(requested_max, remaining_today)
        else:
            effective_max = requested_max

        if norm_engine != "chrome":
            if not detect_cdp_endpoint():
                locked, lock_reason = is_profile_locked(get_profile_dir(self.root_dir))
                if locked:
                    return {
                        "ok": False,
                        "error": f"{lock_reason} Close that Brave window (or reopen via 'Login Browser' for live CDP attach) before starting the queue.",
                    }

        profile = self._get_profile()
        candidates = self.db.get_queue_candidates(
            sources=sources,
            min_score=int(min_score),
            only_shortlisted=bool(only_shortlisted),
            limit=effective_max,
            skip=lambda j: unwanted(j, profile),
            wanted=lambda j: wanted(j, profile),
            wanted_min_score=WANTED_MIN_SCORE,
            max_per_company=int(self._autopilot["max_per_company"]),
            region=str(self._autopilot["region"]),
            easy_apply_first=bool(self._autopilot["easy_apply_first"]),
        )
        if not candidates:
            return {
                "ok": False,
                "error": "No eligible jobs matched the queue filters.",
                "queued": 0,
            }

        cd_min = max(5, int(cooldown_min if cooldown_min is not None else cfg.get("cooldown_min", 35)))
        cd_max = max(cd_min, int(cooldown_max if cooldown_max is not None else cfg.get("cooldown_max", 65)))

        busy = self._claim(
            mode=norm_mode, engine=norm_engine, processed_in_batch=0, max_in_batch=len(candidates)
        )
        if busy:
            return {"ok": False, "error": busy}

        def _queue_worker() -> None:
            try:
                self._set_event(f"Queue started: {len(candidates)} job(s), mode={norm_mode}, engine={norm_engine}")
                tracker = _GateTracker()
                for idx, cand in enumerate(candidates):
                    if self._stop_event.is_set():
                        self._set_event("Queue stopped by user.")
                        break

                    if norm_mode == "auto_submit" and self.db.count_automated_applied_today() >= max_per_day:
                        self._set_event(f"Queue halted: daily cap ({max_per_day}) reached.")
                        break

                    job = self.db.get_job(cand["id"]) or cand
                    if not (job.get("url") or "").strip():
                        continue
                    cv_path = self._resolve_cv_path(job, cv_override=cv_override)
                    if not cv_path:
                        self._set_event(f"Skipping job #{job['id']} ({job.get('company')}): no valid CV PDF.")
                        continue

                    portal = _site_key(job)
                    if portal in tracker.blocked:
                        continue
                    res = self._apply_new(job, norm_mode, norm_engine, cv_override=cv_override)
                    tracker.record(portal, res)

                    with self._state_lock:
                        self._processed_in_batch = idx + 1

                    if tracker.broken:
                        self._set_event(
                            tracker.limit or f"Queue stopped after {tracker.failures} failures in a row: {tracker.last_error}"
                        )
                        self._notify_desktop("Auto-Apply Queue Stopped", tracker.last_error)
                        break

                    # Polite randomized cooldown between jobs (interruptible by stop_event)
                    if idx + 1 < len(candidates) and not self._stop_event.is_set():
                        delay = random.uniform(cd_min, cd_max)
                        self._set_event(f"Cooling down {delay:.0f}s before next application...")
                        if self._stop_event.wait(timeout=delay):
                            self._set_event("Queue stopped during cooldown.")
                            break

                else:
                    self._set_event(f"Queue finished ({len(candidates)} job(s) processed).")
                    self._notify_desktop(
                        "Auto-Apply Queue Complete",
                        f"Processed {len(candidates)} application(s) in {norm_mode} mode.",
                    )
            finally:
                self._release()

        t = threading.Thread(target=_queue_worker, name="auto-apply-queue", daemon=True)
        with self._state_lock:
            self._worker_thread = t
        t.start()

        return {
            "ok": True,
            "queued": len(candidates),
            "mode": norm_mode,
            "engine": norm_engine,
            "max_in_batch": len(candidates),
        }

    def stop_queue(self, force: bool = False) -> dict[str, Any]:
        """Stop everything: autopilot, a CLI batch, or a single run."""
        if self._autopilot_on:  # a CLI batch must not touch the dashboard's saved autopilot
            self._save_autopilot(enabled=False)
        with self._state_lock:
            self._autopilot_on = False
            self._stop_event.set()
        self._wake.set()
        terminated = False
        if force:
            terminated = self._terminate_active_proc()
            self._set_event("Force stop requested; active browser worker terminated.")
        else:
            self._set_event("Graceful stop requested; finishing current step then stopping.")
        return {
            "ok": True,
            "stop_requested": True,
            "force": bool(force),
            "terminated_process": terminated,
        }

    def resume_run(
        self,
        run_id: int,
        human_answer: str = "",
        save_to_qa: bool = True,
        action: str = "resume",
        mode_override: str = "",
    ) -> dict[str, Any]:
        run = self.db.get_run(int(run_id))
        if not run:
            return {"ok": False, "error": f"Run {run_id} not found."}

        job = self.db.get_job(int(run["job_id"]))
        act = (action or "resume").strip().lower()
        if run["status"] in ("running", "queued"):
            return {"ok": False, "error": f"Run {run_id} is already running or queued."}
        if act == "resume" and (
            run["status"] in ("applied", "already_applied") or (job and job["status"] == "applied")
        ):
            return {"ok": False, "error": "This application was already sent."}

        if act == "mark_applied":
            self._safe_update_run(
                run["id"],
                status="applied",
                human_answer=human_answer.strip() if human_answer and human_answer.strip() else None,
                confirmation_text="Marked as applied by user.",
                mark_finished=True,
            )
            if job:
                self.db.update_job(
                    job["id"],
                    status="applied",
                    notes=_append_note(
                        job.get("notes", ""),
                        f"[Auto-Apply #{run['id']} · {_now_iso()}] Marked applied by user.",
                    ),
                )
            self._set_event(f"Run #{run['id']} marked applied.")
            return {"ok": True, "action": "mark_applied", "run_id": run["id"], "job_id": run["job_id"]}

        if act == "skip":
            self._safe_update_run(
                run["id"],
                status="skipped",
                fallback_status="failed",
                error_message="Skipped by user.",
                mark_finished=True,
            )
            if job:
                self.db.update_job(job["id"], status="skipped")
            self._set_event(f"Run #{run['id']} skipped.")
            return {"ok": True, "action": "skip", "run_id": run["id"], "job_id": run["job_id"]}

        if act != "resume":
            return {"ok": False, "error": f"Unsupported resume action: {action}"}

        if not job:
            return {"ok": False, "error": f"Associated job {run['job_id']} no longer exists."}

        answer_clean = (human_answer or "").strip()
        if answer_clean:
            self._safe_update_run(run["id"], human_answer=answer_clean)
            if save_to_qa:
                self._append_learned_answer(
                    question=str(run.get("question_needed") or ""),
                    answer=answer_clean,
                    portal=str(run.get("portal") or detect_portal(job)),
                )

        target_mode = (
            mode_override
            if mode_override in VALID_APPLY_MODES
            else (run.get("mode") if run.get("mode") in VALID_APPLY_MODES else "draft_and_pause")
        )
        target_engine = str(run.get("engine") or "playwright_mcp")
        cv_used = str(run.get("cv_used") or "")

        return self.apply_single_async(
            job_id=int(job["id"]),
            mode=target_mode,
            cv_override=cv_used,
            engine=target_engine,
            human_answer=answer_clean or run.get("human_answer") or None,
            existing_run_id=int(run["id"]),
        )

    # ------------------------------------------------------------------
    # Portal discovery (Kariyer.net & LinkedIn Easy Apply)
    # ------------------------------------------------------------------
    def discover_portal_sync(
        self,
        portal: str = "kariyer",
        query_url: str = "",
        query_name: str = "",
        max_jobs: int = 15,
        engine: str = "playwright_mcp",
    ) -> dict[str, Any]:
        busy = self._claim(discover=True, engine=(engine or "playwright_mcp").strip().lower())
        if busy:
            return {"ok": False, "status": "busy", "inserted": 0, "updated": 0, "jobs": [], "error": busy}
        try:
            return self._discover(portal, query_url, query_name, max_jobs, engine)
        finally:
            self._release()

    def _discover(
        self,
        portal: str = "kariyer",
        query_url: str = "",
        query_name: str = "",
        max_jobs: int = 15,
        engine: str = "playwright_mcp",
        notify: bool = True,
    ) -> dict[str, Any]:
        """Read a portal's search results through the browser. The caller must hold the claim."""
        portal_norm = (portal or "kariyer").strip().lower()
        default_url, default_name = DEFAULT_DISCOVER_URLS.get(
            portal_norm,
            DEFAULT_DISCOVER_URLS["kariyer"],
        )
        target_url = (query_url or "").strip() or default_url
        target_name = (query_name or "").strip() or default_name
        cap = max(1, min(int(max_jobs or 15), 40))
        norm_engine = (engine or "playwright_mcp").strip().lower()

        if norm_engine != "chrome" and not detect_cdp_endpoint():
            locked, lock_reason = is_profile_locked(get_profile_dir(self.root_dir))
            if locked:
                return {
                    "ok": False,
                    "status": "failed",
                    "inserted": 0,
                    "updated": 0,
                    "jobs": [],
                    "error": f"{lock_reason} Close the login browser window first.",
                }

        cfg = self._get_automation_cfg()
        timeout = int(cfg.get("discover_timeout_seconds") or 240)
        if portal_norm == CAREER_PAGE:
            timeout = max(timeout, 600)  # up to 40 jobs, on a site the worker has not seen before
        shot_dir = self.screenshots_root / "discover"
        shot_dir.mkdir(parents=True, exist_ok=True)

        prompt = build_discover_prompt(
            portal=portal_norm,
            query_url=target_url,
            query_name=target_name,
            max_jobs=cap,
            engine=norm_engine,
        )

        self._set_event(f"Discovering {portal_norm} jobs: {target_name}")

        try:
            with self._browser_lock:
                rc, stdout, stderr = self._run_claude_browser(
                    prompt=prompt,
                    screenshot_dir=shot_dir,
                    engine=norm_engine,
                    timeout=timeout,
                )
        except Exception as exc:
            res = {
                "ok": False,
                "status": "failed",
                "inserted": 0,
                "updated": 0,
                "jobs": [],
                "error": str(exc),
            }
            with self._state_lock:
                self._last_discover_result = res
            self._set_event(f"Discovery failed: {exc}")
            return res
        finally:
            _clean_worker_files(shot_dir)

        parsed = parse_tagged_json(stdout, DISCOVER_RESULT_START, DISCOVER_RESULT_END)
        if parsed is None:
            err = f"Discovery worker exited (code {rc}) without valid {DISCOVER_RESULT_START} JSON. {(stderr or stdout)[-350:].strip()}".strip()
            res = {
                "ok": False,
                "status": "failed",
                "inserted": 0,
                "updated": 0,
                "jobs": [],
                "error": err,
            }
            with self._state_lock:
                self._last_discover_result = res
            self._set_event("Discovery failed to parse results.")
            res["limit"] = self._note_limit(f"{stdout}\n{stderr}")
            return res

        status = str(parsed.get("status") or "ok").strip().lower()
        if status in ("paused_login", "paused_captcha"):
            err = str(parsed.get("error_message") or f"Discovery paused due to {status} on {portal_norm}.")
            if notify:
                self._notify_desktop(f"Job Discovery Paused ({portal_norm})", err)
            res = {
                "ok": False,
                "status": status,
                "inserted": 0,
                "updated": 0,
                "jobs": [],
                "error": err,
            }
            with self._state_lock:
                self._last_discover_result = res
            self._set_event(f"Discovery paused ({status}) on {portal_norm}.")
            return res

        if status != "ok":
            err = str(parsed.get("error_message") or f"Discovery returned status={status}")
            res = {
                "ok": False,
                "status": status,
                "inserted": 0,
                "updated": 0,
                "jobs": [],
                "error": err,
            }
            with self._state_lock:
                self._last_discover_result = res
            self._set_event(f"Discovery failed: {err}")
            return res

        raw_jobs = parsed.get("jobs") if isinstance(parsed.get("jobs"), list) else []
        profile = self._get_profile()
        base_origin = "https://www.kariyer.net" if portal_norm == "kariyer" else "https://www.linkedin.com"
        own_page = portal_norm == CAREER_PAGE
        scored_jobs: list[dict[str, Any]] = []
        seen_ext: set[str] = set()

        for item in raw_jobs[:cap]:
            if not isinstance(item, dict):
                continue
            title = str(item.get("title") or "").strip()
            company = str(item.get("company") or "").strip() or (
                urlsplit(target_url).hostname if own_page else f"{portal_norm.title()} Employer"
            )
            # On a page the user chose, titles such as "Destek Uzmanı" count too.
            if not title or not (own_page or is_engineering_role(title) or matches_own_title(title, profile)):
                continue

            location = str(item.get("location") or ("Turkey" if portal_norm == "kariyer" else "")).strip()
            raw_url = str(item.get("url") or "").strip()
            job_url = urljoin(base_origin, raw_url) if raw_url and raw_url.startswith("/") else raw_url
            try:
                # The worker copies these from a web page, and the apply worker opens them later.
                if own_page:
                    job_url = clean_page_url(urljoin(target_url, raw_url))
                elif job_url:
                    job_url = clean_page_url(job_url)
            except ValueError:
                continue
            snippet = str(item.get("description_snippet") or "").strip()
            easy_apply = bool(item.get("easy_apply", False)) and not own_page

            # Positions without a page of their own share the career page's address.
            same_page = own_page and job_url.rstrip("/") == target_url.rstrip("/")
            ext_id = _make_discover_external_id(portal_norm, f"{job_url}#{title}" if same_page else job_url, company, title)
            if ext_id in seen_ext:
                continue
            seen_ext.add(ext_id)

            loc_low = location.lower().replace("i\u0307", "i")  # "İstanbul"
            is_tr = portal_norm == "kariyer" or any(
                k in loc_low for k in ("turkey", "türkiye", "ankara", "istanbul", "izmir")
            )
            company_region = "TR" if is_tr else ("EU" if "europe" in loc_low or "emea" in loc_low else "Global")
            company_tier = "general" if is_tr else "global"

            desc = snippet or f"Discovered via {target_name} ({portal_norm})."
            if easy_apply:
                desc = f"[Easy Apply] {desc}"

            scored = score_and_route(
                title=title,
                location=location or ("Turkey" if is_tr else "Remote"),
                description=desc,
                company_region=company_region,
                company_tier=company_tier,
                profile=profile,
                ats=portal_norm,
            )
            scored_jobs.append(
                {
                    "external_id": ext_id,
                    "company": company,
                    "ats": portal_norm,
                    "title": title,
                    "location": location or ("Turkey" if is_tr else "Remote"),
                    "region": company_region,
                    "url": job_url,
                    "description": desc[:8000],
                    "easy_apply": easy_apply,
                    **scored,
                }
            )

        db_res = self.db.upsert_jobs(scored_jobs) if scored_jobs else {"inserted": 0, "updated": 0}
        res = {
            "ok": True,
            "status": "ok",
            "portal": portal_norm,
            "query_name": target_name,
            "inserted": db_res["inserted"],
            "updated": db_res["updated"],
            "jobs": scored_jobs,
            "error": "",
        }
        with self._state_lock:
            self._last_discover_result = {
                "ok": True,
                "status": "ok",
                "portal": portal_norm,
                "query_name": target_name,
                "inserted": db_res["inserted"],
                "updated": db_res["updated"],
                "count": len(scored_jobs),
                "finished_at": _now_iso(),
            }
        self._set_event(
            f"Discovery done ({portal_norm}): {len(scored_jobs)} roles "
            f"({db_res['inserted']} new, {db_res['updated']} updated)."
        )
        return res

    def discover_portal_async(
        self,
        portal: str = "kariyer",
        query_url: str = "",
        query_name: str = "",
        max_jobs: int = 15,
        engine: str = "playwright_mcp",
    ) -> dict[str, Any]:
        busy = self._claim(discover=True, engine=(engine or "playwright_mcp").strip().lower())
        if busy:
            return {"ok": False, "error": busy}

        def _runner() -> None:
            try:
                self._discover(portal, query_url, query_name, max_jobs, engine)
            finally:
                self._release()

        t = threading.Thread(target=_runner, name=f"discover-{portal}", daemon=True)
        t.start()
        return {
            "ok": True,
            "started": True,
            "portal": (portal or "kariyer").strip().lower(),
            "query_name": query_name or portal,
        }

    # ------------------------------------------------------------------
    # Career pages the user added
    # ------------------------------------------------------------------
    def career_pages(self) -> list[dict[str, Any]]:
        pages = _read_json_object(self._pages_path).get("pages")
        return [p for p in pages if isinstance(p, dict) and p.get("url")] if isinstance(pages, list) else []

    def _change_page(self, url: str, **changes: Any) -> None:
        """Update one saved page. A page removed in the meantime stays removed."""
        with self._pages_lock:
            pages = self.career_pages()
            for page in pages:
                if page["url"] == url:
                    page.update(changes)
            _atomic_write_json(self._pages_path, {"pages": pages})

    def add_career_page(self, url: Any, apply_all: bool = False) -> dict[str, Any]:
        """Save a career page and read it now, or in the next round if the browser is busy."""
        try:
            clean = clean_page_url(url)
        except ValueError as exc:
            return {"ok": False, "error": str(exc)}
        with self._pages_lock:
            pages = self.career_pages()
            page = next((p for p in pages if p["url"] == clean), None)
            if page is None:
                if len(pages) >= MAX_CAREER_PAGES:
                    return {"ok": False, "error": f"You can save up to {MAX_CAREER_PAGES} career pages."}
                page = {"url": clean, "read_at": 0, "found": 0, "new": 0, "message": ""}
                pages.append(page)
            page["apply_all"] = bool(apply_all)
            _atomic_write_json(self._pages_path, {"pages": pages})
        res = self.read_career_page_async(clean)
        return {"ok": True, "started": res["ok"], "note": "" if res["ok"] else res["error"]}

    def remove_career_page(self, url: str) -> dict[str, Any]:
        with self._pages_lock:
            _atomic_write_json(self._pages_path, {"pages": [p for p in self.career_pages() if p["url"] != url]})
        return {"ok": True}

    def read_career_page_async(self, url: str) -> dict[str, Any]:
        if not any(p["url"] == url for p in self.career_pages()):
            return {"ok": False, "error": "This career page is not saved."}
        problem = self._browser_problem()
        if problem:
            return {"ok": False, "error": problem}
        busy = self._claim(discover=True, engine="playwright_mcp")
        if busy:
            return {"ok": False, "error": busy}

        def _runner() -> None:
            try:
                self._read_career_page(url)
            finally:
                self._release()

        threading.Thread(target=_runner, name="career-page", daemon=True).start()
        return {"ok": True, "started": True}

    def _read_career_page(self, url: str) -> dict[str, Any]:
        """List a page's jobs. The caller must hold the claim."""
        self._reading_page = url
        try:
            res = self._discover(CAREER_PAGE, url, urlsplit(url).hostname or url, max_jobs=40, notify=False)
            if not res["ok"]:
                messages = {
                    "paused_login": "The page asks you to sign in.",
                    "paused_captcha": "The page showed a robot test.",
                }
                message = messages.get(res["status"]) or res.get("limit") or f"Could not read the page. {res['error']}"[:300]
                # A usage limit or the user's Stop is not the page's fault, so it is read again in the next round.
                again = res.get("limit") or self._stop_event.is_set()
                self._change_page(url, message=message, **({} if again else {"read_at": time.time()}))
                return res
            page = next((p for p in self.career_pages() if p["url"] == url), None)
            if page and page.get("apply_all"):
                found = {j["external_id"] for j in res["jobs"]}
                for job in self.db.list_jobs(status="new", limit=100_000):
                    if job["external_id"] in found:
                        self.db.update_job(job["id"], status="shortlisted")
            self._change_page(url, read_at=time.time(), found=len(res["jobs"]), new=res["inserted"], message="")
            return res
        except Exception as exc:
            self._change_page(url, read_at=time.time(), message=f"Could not read the page. {exc}"[:300])
            return {"ok": False, "status": "failed", "error": str(exc)}
        finally:
            self._reading_page = ""

    # ------------------------------------------------------------------
    # The user's own LinkedIn and Kariyer.net profiles
    # ------------------------------------------------------------------
    def site_profiles(self) -> dict[str, Any]:
        """The last check of each site, with what happened to every change."""
        saved = _read_json_object(self._profiles_path)
        empty = {"checked_at": "", "status": "", "message": "", "changes": []}
        return {site: saved[site] if isinstance(saved.get(site), dict) and saved[site] else dict(empty) for site in SITES}

    def _save_site(self, site: str, **changes: Any) -> None:
        profiles = self.site_profiles()
        profiles[site].update(changes)
        _atomic_write_json(self._profiles_path, profiles)

    def profile_task_async(self, site: str, approved: list[dict[str, Any]] | None = None) -> dict[str, Any]:
        """Check one site's profile, or with `approved` ({id, new}) enter those changes."""
        if site not in SITES:
            return {"ok": False, "error": "Choose LinkedIn or Kariyer.net."}
        todo: list[dict[str, Any]] = []
        if approved is not None:
            texts = {a.get("id"): str(a.get("new") or "").strip()[:MAX_TEXT] for a in approved if isinstance(a, dict)}
            todo = [
                {**c, "new": texts[c["id"]]} for c in self.site_profiles()[site]["changes"]
                if texts.get(c["id"]) and c["state"] != "saved"
            ]
            if not todo:
                return {"ok": False, "error": "Select at least one change."}
        problem = self._browser_problem()
        if problem:
            return {"ok": False, "error": problem}
        busy = self._claim(discover=True, engine="playwright_mcp", profile_task=SITES[site]["name"])
        if busy:
            return {"ok": False, "error": busy}

        def _runner() -> None:
            try:
                if todo:
                    self._fill_site(site, todo)
                else:
                    self._check_site(site)
            except Exception as exc:
                self._save_site(site, status="failed", message=str(exc))
                self._set_event(f"{SITES[site]['name']} profile: {exc}")
            finally:
                self._profile_task = ""
                self._release()

        threading.Thread(target=_runner, name=f"profile-{site}", daemon=True).start()
        return {"ok": True, "started": True}

    def _run_profile_worker(self, prompt: str, timeout: int) -> tuple[str, str, dict[str, Any]]:
        """Run one browser task. Returns its status, a message for the user, and the worker's answer."""
        shot_dir = self.screenshots_root / "profile"
        shot_dir.mkdir(parents=True, exist_ok=True)
        try:
            with self._browser_lock:
                rc, stdout, stderr = self._run_claude_browser(prompt=prompt, screenshot_dir=shot_dir, timeout=timeout)
        finally:
            shutil.rmtree(shot_dir, ignore_errors=True)  # pictures of the user's own profile are not needed
        parsed = parse_tagged_json(stdout, PROFILE_RESULT_START, PROFILE_RESULT_END)
        if parsed is None:
            limit = self._note_limit(f"{stdout}\n{stderr}")
            return "failed", limit or ("It took too long." if rc == 124 else "The worker stopped without a result."), {}
        status = str(parsed.get("status") or "failed").strip().lower()
        messages = {
            "ok": "",
            "paused_login": "You are not signed in. Press Login Browser, sign in, close that window and try again.",
            "paused_captcha": "The site showed a robot test. Open it through Login Browser, pass the test yourself and try again.",
        }
        return status, messages.get(status, str(parsed.get("message") or "It did not work.")[:500]), parsed

    def _check_site(self, site: str) -> None:
        self._set_event(f"Reading your {SITES[site]['name']} profile")
        prompt = build_check_prompt(site, self._get_profile(), self._get_qa_bank().get("auto_answers") or {})
        status, message, answer = self._run_profile_worker(prompt, timeout=600)
        if status == "ok":
            self._save_site(site, status=status, message="", checked_at=_now_iso(), changes=clean_changes(answer.get("changes")))
        else:
            self._save_site(site, status=status, message=message)  # the previous list stays
        self._set_event(message or f"Checked your {SITES[site]['name']} profile")

    def _fill_site(self, site: str, todo: list[dict[str, Any]]) -> None:
        self._set_event(f"Filling in your {SITES[site]['name']} profile")
        status, message, answer = self._run_profile_worker(build_fill_prompt(site, todo), timeout=min(1800, 240 + 120 * len(todo)))
        results = {r.get("id"): r for r in answer.get("results") or [] if isinstance(r, dict)}
        texts = {c["id"]: c["new"] for c in todo}
        changes = self.site_profiles()[site]["changes"]
        for change in changes:
            if change["id"] not in texts:
                continue
            result = results.get(change["id"])
            done = bool(result) and result.get("done") is True
            change.update(
                new=texts[change["id"]],
                state="saved" if done else "failed",
                # Without a report it may have been saved before the worker stopped.
                detail="" if done else str((result or {}).get("detail") or "Not confirmed. Look at your profile before you try again.")[:500],
            )
        self._save_site(site, status=status, message=message, changes=changes)
        saved = sum(1 for c in changes if c["id"] in texts and c["state"] == "saved")
        self._set_event(message or f"{SITES[site]['name']} profile: {saved} of {len(todo)} changes saved")
