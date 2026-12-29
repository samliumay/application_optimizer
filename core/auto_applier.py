"""The auto-applier: runs the browser worker for applications, job searches and profile checks.

`AutoApplyManager` is the one object the web app (app.py) and the command line (cli.py) talk to. It
coordinates; the pieces it uses live in their own modules:

    core/browser_worker.py     starts the AI engine's browser worker (Claude Code or Antigravity), locked down
    core/gates.py              which sites to leave alone for the rest of a round (logins, robot tests)
    core/discovery.py          turns jobs read off a search page into scored job rows
    core/career_pages.py       the career pages the user added
    core/autopilot_settings.py the autopilot's saved settings
    core/worker_output.py      the worker's JSON answer and its run folder

Threads. Every task that uses the browser runs in a thread of its own (the autopilot loop, a single run, a
batch, a search, a profile check), but only one at a time: `_claim` reserves the browser (also against
other app windows and the CLI, through a lock file) and `_release` frees it. `_state_lock` guards the
fields the status page reads. `_stop_event` is Stop; long waits use it so Stop ends them at once.

Safety rules that the code below keeps:
- An unattended run never waits for the user: a login wall, robot test or question means "skip the job".
- A run that may have pressed Submit is never retried, because that could apply twice.
- A used-up usage limit pauses everything until the reset time, and the same job is tried again then.
"""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
import fcntl
import json
from pathlib import Path
import random
import shutil
import subprocess
import threading
import time
from typing import Any, Callable
from urllib.parse import urlsplit

from core import engine as ai
from core.automation_config import DEFAULT_AUTOMATION_CFG, with_defaults
from core.browser_worker import ProcessSlot, make_runners
from core.autopilot_settings import BOOKKEEPING_KEYS, DEFAULT_AUTOPILOT, clean_autopilot_settings, load_autopilot_settings
from core.career_pages import CAREER_PAGE, CAREER_PAGE_EVERY, CareerPageStore, clean_page_url
from core.discovery import DEFAULT_DISCOVER_URLS, jobs_from_discovery, make_discover_external_id
from core.engine import claude_limit_reset  # noqa: F401 - re-exported; it lived here before
from core.gates import SINGLE_SESSION_PORTALS, SKIP_REASONS, GateTracker, site_key
from core.jsonfile import atomic_write_json, read_json_object
from core.mcp_config import (
    detect_cdp_endpoint,
    find_browser_executable,
    get_profile_dir,
    is_profile_locked,
    preflight_check,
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
from core.setup import WANTED_MIN_SCORE, unwanted, wanted
from core.worker_output import clean_worker_files, collect_screenshots, parse_tagged_json

# Names that lived in this module before it was split, for code and tests that import them from here.
_atomic_write_json = atomic_write_json
_GateTracker = GateTracker
_make_discover_external_id = make_discover_external_id
__all__ = [
    "AutoApplyManager", "WorkerStopped", "BUSY_ERROR", "DEFAULT_AUTOMATION_CFG", "DEFAULT_AUTOPILOT",
    "DEFAULT_DISCOVER_URLS", "CAREER_PAGE", "SKIP_REASONS", "clean_page_url", "claude_limit_reset",
    "parse_tagged_json",
]

KARIYER_SEARCHES_PER_ROUND = 2  # every browser search costs a session, so Kariyer.net searches take turns
NATO_PREPARED_PER_ROUND = 3
BUSY_ERROR = "Another browser automation task is already running."
CLOSE_BROWSER_HINT = "Close that Brave window (or reopen via 'Login Browser' for live CDP attach)"


def _now_iso() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat()


def _append_note(existing: str, line: str) -> str:
    existing_clean = (existing or "").strip()
    if not existing_clean:
        return line
    if line in existing_clean:
        return existing_clean
    return f"{existing_clean}\n{line}"


def _discover_failure(status: str, error: str) -> dict[str, Any]:
    """The result of a discovery that found nothing because it could not run or was stopped by a gate."""
    return {"ok": False, "status": status, "inserted": 0, "updated": 0, "jobs": [], "error": error}


def _new_file_check(folder: Path) -> Callable[[Path], bool]:
    """A check for "was this file written after now?".

    A resumed run still has the screenshots of its first attempt; only new ones say anything about this one.
    """
    earlier = {p: p.stat().st_mtime_ns for p in folder.glob("*.png")}

    def is_new(shot: Path) -> bool:
        return shot.is_file() and earlier.get(shot) != shot.stat().st_mtime_ns

    return is_new


def _seconds_to_tomorrow() -> float:
    now = datetime.now().astimezone()
    tomorrow = (now + timedelta(days=1)).replace(hour=0, minute=1, second=0, microsecond=0)
    return max(60.0, (tomorrow - now).total_seconds())


class WorkerStopped(RuntimeError):
    """Stop was pressed before the browser worker started, so it was not started at all."""


class AutoApplyManager:
    """Runs and coordinates every browser task: single applications, batches, the autopilot, job searches,
    career pages and the user's own site profiles.

    The loaders may be callables (read on every use, so edits to the files take effect at once) or plain
    dicts. `harvester`, `discover_queries`, `nato_preparer` and `setup_check` come from the web app; the
    command line leaves them out, which turns those autopilot steps off.
    """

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
        # The running worker process (for Stop) and one runner per AI engine.
        self._process = ProcessSlot(self._stop_event)
        self._runners = make_runners(self.root_dir, self._process, lambda cfg: self._playwright_target(cfg))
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
        self._pages = CareerPageStore(self.root_dir / "data" / "career_pages.json")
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
        """Free the browser after `_claim`. Always called in a `finally`."""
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
        return load_autopilot_settings(self._autopilot_path)

    def _save_autopilot(self, **changes: Any) -> None:
        """Change some autopilot settings (or bookkeeping keys) and save them to data/autopilot.json."""
        with self._state_lock:
            self._autopilot.update(changes)
            atomic_write_json(self._autopilot_path, self._autopilot)

    # Kept as a method for callers from before the settings moved to core/autopilot_settings.py.
    _clean_autopilot_settings = staticmethod(clean_autopilot_settings)

    def daily_cap(self) -> int:
        """How many applications may be sent automatically today: the autopilot setting, else the config."""
        override = int(self._autopilot.get("max_per_day") or 0)
        return override or int(self._get_automation_cfg().get("max_per_day") or 50)

    # ------------------------------------------------------------------
    # Autopilot loop
    # ------------------------------------------------------------------
    def configure_autopilot(self, settings: dict[str, Any]) -> dict[str, Any]:
        """Save the settings the user sent and start the next round now. {"ok": False, "error"} if one is bad."""
        try:
            clean = clean_autopilot_settings(settings)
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
        """Turn the autopilot on (remembered for the next start) and run a round now.

        There is only ever one loop thread: turning it off and on again while a job runs keeps the same one.
        """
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
        """At app start: turn the autopilot back on if it was on when the app closed."""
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
        """The autopilot settings plus what it is doing now, for the page."""
        with self._state_lock:
            return {
                **{k: v for k, v in self._autopilot.items() if k not in BOOKKEEPING_KEYS},
                "enabled": self._autopilot_on,
                "phase": self._autopilot_phase,
                "next_cycle_at": self._next_cycle_at,
                "blocked_portals": dict(self._blocked_portals),
            }

    def _set_phase(self, phase: str) -> None:
        with self._state_lock:
            self._autopilot_phase = phase

    def _autopilot_loop(self) -> None:
        """The autopilot thread: a round, then a wait (cut short by `_wake`), until it is turned off."""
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
        if self._profile_lock():
            return "The automation browser is open in another window. Close it to continue."
        return ""

    def _profile_lock(self) -> str:
        """Why the app's own browser profile is in use by another window, or "".

        The login browser opened with "Login Browser" does not count: the worker attaches to it over CDP.
        """
        if detect_cdp_endpoint():
            return ""
        locked, reason = is_profile_locked(get_profile_dir(self.root_dir))
        return reason if locked else ""

    def _autopilot_cycle(self) -> float:
        """One round. Returns how many seconds to wait before the next one.

        First whatever the user queued meanwhile. Then, once the interval has passed: read career pages
        that are due, search for new jobs, prepare NATO texts and apply until nothing is left, the daily
        limit is reached, the usage limit is used up or the worker keeps failing.
        """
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

            tracker = GateTracker()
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

    def _read_due_pages(self, tracker: GateTracker) -> None:
        """Read the saved career pages not read in the last CAREER_PAGE_EVERY seconds."""
        for page in self.career_pages():
            if self._stop_event.is_set() or tracker.limit:
                return
            if time.time() - page["read_at"] >= CAREER_PAGE_EVERY:
                self._set_phase("harvesting")
                res = self._read_career_page(page["url"])
                if res.get("limit"):
                    tracker.record(CAREER_PAGE, res)

    def _refresh_jobs(self, interval: float, tracker: GateTracker) -> None:
        """Once per interval: the public job search, then the searches that need the signed-in browser."""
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

    def _prepare_nato(self, tracker: GateTracker) -> None:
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

    def _apply_until_done(self, tracker: GateTracker) -> tuple[int, int, int]:
        """Apply to the best job left, one at a time, with a random pause between jobs.

        Returns how many were (sent, already applied, skipped). Each job is tried once per round, and sites
        the tracker blocked are left out.
        """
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
                    or site_key(j) in tracker.blocked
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
            tracker.record(site_key(job), res)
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
        with self._state_lock:
            self._limit_until = reset
        when = datetime.fromtimestamp(reset)
        day = "" if when.date() == datetime.now().date() else f"{when:%d %b} "
        then = "Continues at {} with the same job." if self._autopilot_on else "It resets at {}. Start again after that."
        message = f"The {ai.SHORT_LABELS[engine]} limit is used up. {then.format(f'{day}{when:%H:%M}')}"
        self._set_event(message)
        return message

    def _drain_queued(self, tracker: GateTracker) -> None:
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
            tracker.record(site_key(job), res)

    def _apply_new(self, job: dict[str, Any], mode: str, engine: str, cv_override: str = "") -> dict[str, Any]:
        """Create a run for `job` and apply now. The caller holds the claim."""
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
        """The user's profile (config/profile.json)."""
        if callable(self._profile_loader):
            return self._profile_loader()
        return self._profile_loader

    def _get_qa_bank(self) -> dict[str, Any]:
        """The saved answers. The file wins over the loader, so answers learned a moment ago are included."""
        if self.qa_bank_path.is_file():
            try:
                return json.loads(self.qa_bank_path.read_text(encoding="utf-8"))
            except Exception:
                pass
        if callable(self._qa_bank_loader):
            return self._qa_bank_loader()
        return self._qa_bank_loader

    def _get_automation_cfg(self) -> dict[str, Any]:
        """The automation settings from the loader (or config/automation.json), on top of the defaults."""
        loader = self._automation_cfg_loader
        if callable(loader):
            try:
                loaded = loader() or {}
            except Exception:
                loaded = {}
        elif isinstance(loader, dict):
            loaded = loader
        else:
            loaded = read_json_object(self.root_dir / "config" / "automation.json")
        return with_defaults(loaded)

    # ------------------------------------------------------------------
    # Desktop notifications (best-effort)
    # ------------------------------------------------------------------
    def _notify_desktop(self, title: str, message: str) -> None:
        """A desktop popup through notify-send, if it is installed. Never fails."""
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
        """The "last event" line on the page and in the CLI."""
        with self._state_lock:
            self._last_event = f"[{datetime.now().strftime('%H:%M:%S')}] {message}"

    def _resolve_cv_path(self, job: dict[str, Any], cv_override: str = "") -> str | None:
        """The CV to send: the override, the job's own, the one routed by tier and track, then the master CV.

        The first that exists on disk wins; None if none does.
        """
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
        """update_run that falls back to `fallback_status` if the status is not a valid run status."""
        try:
            self.db.update_run(run_id, status=status, **kwargs)
        except ValueError:
            if status is not None and fallback_status:
                self.db.update_run(run_id, status=fallback_status, **kwargs)
            else:
                raise

    def _terminate_active_proc(self) -> bool:
        """End the running browser worker, if there is one. True if one was running."""
        return self._process.terminate()

    def _run_claude_browser(
        self,
        prompt: str,
        screenshot_dir: Path,
        engine: str = "playwright_mcp",
        timeout: int | None = None,
    ) -> tuple[int, str, str]:
        """Run the browser worker on the AI engine from the settings. Callers hold `_browser_lock`.

        The name is kept from when Claude Code was the only engine (tests replace this method with fakes).
        Returns (exit code, final text, stderr). Raises WorkerStopped if Stop was pressed while the run was
        being prepared, and RuntimeError if the worker cannot start.
        """
        if self._stop_event.is_set():
            raise WorkerStopped("Stopped before the browser worker started.")
        cfg = self._get_automation_cfg()
        return self._runners[ai.choose(cfg)].run(prompt, screenshot_dir, engine, timeout, cfg)

    def _playwright_target(self, cfg: dict[str, Any]) -> tuple[str | None, str | None]:
        """The browser to launch (or the live login browser to attach to) for Playwright MCP."""
        cdp_endpoint = detect_cdp_endpoint()
        profile_dir = get_profile_dir(self.root_dir)
        if not cdp_endpoint:
            locked, lock_reason = is_profile_locked(profile_dir)
            if locked:
                raise RuntimeError(f"{lock_reason} {CLOSE_BROWSER_HINT} before running automation.")

        browser_exe = find_browser_executable(str(cfg.get("preferred_browser") or "/usr/bin/brave"))
        if not browser_exe and not cdp_endpoint:
            raise RuntimeError("No Brave/Chromium browser executable found for Playwright MCP.")
        return browser_exe, cdp_endpoint

    def _append_learned_answer(self, question: str, answer: str, portal: str) -> None:
        """Save the user's answer to a form question, so the worker uses it next time (replaces an older one)."""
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
            atomic_write_json(self.qa_bank_path, qa_data)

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
    # One application, from start to finish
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
        """Run one application and record how it ended, in the run and in the job.

        `on_limit` is the status the run gets if it did not start or a used-up limit stopped it before
        anything was sent: "cancelled", "queued" (try again later) or the paused status it had (it stays
        under "Needs you"). Returns a result dict for the caller and the GateTracker.
        """
        portal = detect_portal(job)
        shot_dir = self.screenshots_root / f"run_{run_id}"
        shot_dir.mkdir(parents=True, exist_ok=True)
        self._mark_running(run_id, job, portal, mode, human_answer)
        clean_worker_files(shot_dir)
        try:
            worker_cv, worker_transcript = self._copy_documents(shot_dir, cv_path)
        except OSError as exc:
            return self._fail_run(run_id, f"Could not read the CV: {exc}")
        is_new = _new_file_check(shot_dir)
        prompt = build_apply_prompt(
            job=job,
            profile=self._get_profile(),
            qa_bank=self._get_qa_bank(),
            cv_path=str(worker_cv),
            mode=mode,
            run_screenshot_dir=shot_dir,
            human_answer=human_answer,
            engine=engine,
            transcript_path=worker_transcript,
        )

        with self._browser_lock:
            try:
                rc, stdout, stderr = self._run_claude_browser(prompt=prompt, screenshot_dir=shot_dir, engine=engine)
            except WorkerStopped as exc:
                # Nothing was sent, so the run goes back to where it was (like a used-up limit).
                clean_worker_files(shot_dir)
                self._safe_update_run(run_id, status=on_limit, error_message=str(exc), mark_finished=on_limit == "cancelled")
                self._set_event(f"Run #{run_id} was not started: {exc}")
                return {"status": "cancelled", "error_message": str(exc), "run_id": run_id}
            except Exception as exc:
                clean_worker_files(shot_dir)
                return self._fail_run(run_id, str(exc), raw_output=str(exc))

        # A page dump or a new screenshot means the worker got as far as opening the application.
        opened_page = engine == "chrome" or any(shot_dir.glob("page-*")) or any(map(is_new, shot_dir.glob("*.png")))
        clean_worker_files(shot_dir)
        raw_output = (stdout if not stderr else f"{stdout}\n\n[STDERR]\n{stderr}")[-20000:]
        parsed = parse_tagged_json(stdout, APPLY_RESULT_START, APPLY_RESULT_END)
        if parsed is None:
            # The worker may have pressed Submit before it died; the pre-submit screenshot tells.
            may_be_sent = mode == "auto_submit" and (engine == "chrome" or is_new(shot_dir / "pre_submit.png"))
            return self._settle_lost_run(
                run_id, job, mode, on_limit, f"{stdout}\n{stderr}", raw_output, shot_dir,
                opened_page=opened_page, may_be_sent=may_be_sent,
                error=f"The browser worker exited (code {rc}) without a valid {APPLY_RESULT_START} payload. "
                      f"{(stderr or stdout)[-400:].strip()}".strip(),
            )
        return self._settle_reported_run(run_id, job, portal, mode, engine, parsed, raw_output, shot_dir)

    def _mark_running(
        self, run_id: int, job: dict[str, Any], portal: str, mode: str, human_answer: str | None
    ) -> None:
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
        self._safe_update_run(run_id, status="running", mode=mode, human_answer=human_answer if human_answer else None)

    def _copy_documents(self, shot_dir: Path, cv_path: str) -> tuple[Path, str]:
        """Copy the CV (and the transcript, if there is one) into the run folder, the only place the worker can read.

        Returns (the CV copy, the transcript copy or ""). Raises OSError if the CV cannot be copied.
        """
        # The name carries the CV's last change, so a site's saved older copy cannot pass for it.
        cv_file = Path(cv_path)
        changed = f"_{datetime.fromtimestamp(cv_file.stat().st_mtime):%Y%m%d-%H%M}" if cv_file.is_file() else ""
        worker_cv = shot_dir / f"{cv_file.stem}{changed}{cv_file.suffix}"
        shutil.copyfile(cv_path, worker_cv)
        transcript = Path(str(self._get_profile().get("transcript") or "")).expanduser()
        if not transcript.is_file():
            return worker_cv, ""
        try:
            return worker_cv, str(shutil.copyfile(transcript, shot_dir / f"transcript{transcript.suffix}"))
        except OSError:
            return worker_cv, ""  # most forms do not ask for it

    def _fail_run(self, run_id: int, error: str, **extra: Any) -> dict[str, Any]:
        """Close a run that could not be done at all."""
        self._safe_update_run(run_id, status="failed", error_message=error, mark_finished=True, **extra)
        self._set_event(f"Run #{run_id} failed: {error}")
        return {"status": "failed", "error_message": error, "run_id": run_id}

    def _settle_lost_run(
        self,
        run_id: int,
        job: dict[str, Any],
        mode: str,
        on_limit: str,
        output: str,
        raw_output: str,
        shot_dir: Path,
        opened_page: bool,
        may_be_sent: bool,
        error: str,
    ) -> dict[str, Any]:
        """Record a run whose worker ended without a valid answer."""
        shots = collect_screenshots(shot_dir, [])
        limit = self._note_limit(output)
        if limit and not may_be_sent:
            # Stopped by the usage limit before anything was sent: the job is tried again after the reset.
            self._safe_update_run(
                run_id, status=on_limit, error_message=limit, raw_output=raw_output,
                screenshots=shots, mark_finished=on_limit == "cancelled",
            )
            return {"status": "cancelled", "limit": limit, "error_message": limit, "run_id": run_id}
        # The worker may have pressed Submit before it died, and retrying could apply twice. So an unattended
        # run that reached the form is never retried; the user checks it under "Apply yourself".
        lost_status = "paused_unverified" if mode == "auto_submit" and opened_page else "failed"
        self._safe_update_run(
            run_id, status=lost_status, screenshots=shots, error_message=error, raw_output=raw_output, mark_finished=True,
        )
        self._set_event(f"Run #{run_id} ended without a result: {job.get('company')}")
        if lost_status == "paused_unverified":
            return {**self._skip_run(run_id, job, lost_status, error), "limit": limit}
        return {"status": lost_status, "error_message": error, "run_id": run_id}

    def _settle_reported_run(
        self,
        run_id: int,
        job: dict[str, Any],
        portal: str,
        mode: str,
        engine: str,
        parsed: dict[str, Any],
        raw_output: str,
        shot_dir: Path,
    ) -> dict[str, Any]:
        """Record a run from the worker's own answer."""
        status = str(parsed.get("status") or "failed").strip().lower()
        if status not in VALID_APPLY_STATUSES:
            status = "failed"
        steps = parsed.get("steps") if isinstance(parsed.get("steps"), list) else []
        filled_fields = parsed.get("filled_fields") if isinstance(parsed.get("filled_fields"), dict) else {}
        shots = collect_screenshots(shot_dir, parsed.get("screenshots"))
        question_needed = str(parsed.get("question_needed") or "").strip()
        confirmation_text = str(parsed.get("confirmation_text") or "").strip()
        error_message = str(parsed.get("error_message") or "").strip()

        # Unattended runs never wait for the user, so a gate there means "skip the job".
        # `draft_and_pause` runs were started by the user, so those do wait. A closed job is over in either mode.
        skip_gate = status if status in ("closed", "not_wanted") or (mode == "auto_submit" and status in SKIP_REASONS) else ""
        if skip_gate:
            status = "skipped"

        self._safe_update_run(
            run_id,
            status=status,
            steps=steps,
            filled_fields=filled_fields,
            screenshots=shots,
            question_needed=question_needed,
            confirmation_text=confirmation_text,
            error_message=error_message,
            raw_output=raw_output,
            mark_finished=status in ("applied", "already_applied", "failed"),
        )

        if skip_gate:
            site = str(parsed.get("gate_site") or "").lower()
            home = SINGLE_SESSION_PORTALS.get(portal, "")
            # Logged out of LinkedIn or Kariyer.net: the job itself is fine, so try it again next round.
            keep_job = skip_gate == "paused_login" and bool(home) and home in site
            res = self._skip_run(run_id, job, skip_gate, question_needed or error_message, keep_job=keep_job)
            return {**res, "gate_site": site}

        if status in ("applied", "already_applied"):
            self._record_sent(run_id, job, status, engine, confirmation_text)
        else:
            self._announce_stop(run_id, job, portal, status, question_needed, error_message)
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

    def _record_sent(self, run_id: int, job: dict[str, Any], status: str, engine: str, confirmation: str) -> None:
        """Mark the job applied, with a note saying which run did it."""
        note = f"[Auto-Apply #{run_id} · {_now_iso()}] " + (
            "Already applied on portal." if status == "already_applied" else f"Applied via {engine}."
        )
        if confirmation:
            note += f" {confirmation[:180]}"
        self.db.update_job(job["id"], status="applied", notes=_append_note(job.get("notes", ""), note))
        self._set_event(f"Run #{run_id} {status}: {job.get('company')} — {job.get('title')}")

    def _announce_stop(
        self, run_id: int, job: dict[str, Any], portal: str, status: str, question: str, error: str
    ) -> None:
        """Say why a run stopped short: on the dashboard, and in a desktop popup if it waits for the user."""
        company, title = job.get("company"), job.get("title")
        if status == "paused_review":
            self._set_event(f"Run #{run_id} paused for review (pre-submit saved): {company}")
            self._notify_run(
                "Auto-Apply Ready for Review",
                f"{company} — {title} is filled and paused before Submit (Run #{run_id}).",
            )
        elif status == "paused_question":
            self._set_event(f"Run #{run_id} needs human answer: {question[:120]}")
            self._notify_run("Auto-Apply Needs Your Answer", f"{company}: {question[:180] or 'Unanswered required question.'}")
        elif status == "paused_captcha":
            self._set_event(f"Run #{run_id} paused on CAPTCHA/anti-bot gate ({portal}).")
            self._notify_run(
                "Auto-Apply Paused — CAPTCHA Detected",
                f"{company} ({portal}) presented a CAPTCHA/challenge. Please handle manually.",
            )
        elif status == "paused_login":
            self._set_event(f"Run #{run_id} paused on login wall ({portal}).")
            self._notify_run(
                "Auto-Apply Paused — Login Required",
                f"Sign in to {portal} via the Login Browser, then resume Run #{run_id}.",
            )
        else:
            self._set_event(f"Run #{run_id} failed: {error[:140]}")

    # ------------------------------------------------------------------
    # Public API
    # ------------------------------------------------------------------
    def get_status(self) -> dict[str, Any]:
        """Everything the status page and the CLI show: what runs now, today's count, the readiness check."""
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
        """Apply to one job in a background thread. Returns at once with the new run's id.

        `mode` is "draft_and_pause" (fill in, stop before Submit) or "auto_submit". With `existing_run_id`
        an earlier run is resumed (the user answered its question). If the browser is busy and the
        autopilot is on, the run is queued and the autopilot starts it next; otherwise it is refused.
        """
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
        lock = self._profile_lock() if norm_engine != "chrome" and not (self._running or self._discover_running) else ""
        if lock:
            return {"ok": False, "error": f"{lock} {CLOSE_BROWSER_HINT} before starting auto-apply."}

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
        """Apply to the best matching jobs one after another, in a background thread (a "batch").

        The batch stops on Stop, at the daily limit, or when the worker keeps failing. Sites with a login
        wall or robot test are passed over for the rest of the batch.
        """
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

        lock = self._profile_lock() if norm_engine != "chrome" else ""
        if lock:
            return {"ok": False, "error": f"{lock} {CLOSE_BROWSER_HINT} before starting the queue."}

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
                tracker = GateTracker()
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

                    portal = site_key(job)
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
        """Act on a run that is waiting for the user.

        `action` is "resume" (run it again, with `human_answer` if given; the answer is saved to the Q&A
        bank when `save_to_qa`), "mark_applied" (the user sent it themselves) or "skip".
        """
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
        """Search a portal for jobs now and wait for the result (used by the CLI and `sync` requests)."""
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

        lock = self._profile_lock() if norm_engine != "chrome" else ""
        if lock:
            return _discover_failure("failed", f"{lock} Close the login browser window first.")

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
            return self._discover_failed("failed", str(exc), f"Discovery failed: {exc}")
        finally:
            clean_worker_files(shot_dir)

        parsed = parse_tagged_json(stdout, DISCOVER_RESULT_START, DISCOVER_RESULT_END)
        if parsed is None:
            err = f"Discovery worker exited (code {rc}) without valid {DISCOVER_RESULT_START} JSON. {(stderr or stdout)[-350:].strip()}".strip()
            res = self._discover_failed("failed", err, "Discovery failed to parse results.")
            res["limit"] = self._note_limit(f"{stdout}\n{stderr}")  # also lands in last_discover_result
            return res

        status = str(parsed.get("status") or "ok").strip().lower()
        if status in ("paused_login", "paused_captcha"):
            err = str(parsed.get("error_message") or f"Discovery paused due to {status} on {portal_norm}.")
            if notify:
                self._notify_desktop(f"Job Discovery Paused ({portal_norm})", err)
            return self._discover_failed(status, err, f"Discovery paused ({status}) on {portal_norm}.")

        if status != "ok":
            err = str(parsed.get("error_message") or f"Discovery returned status={status}")
            return self._discover_failed(status, err, f"Discovery failed: {err}")

        raw_jobs = parsed.get("jobs") if isinstance(parsed.get("jobs"), list) else []
        scored_jobs = jobs_from_discovery(raw_jobs, portal_norm, target_url, target_name, cap, self._get_profile())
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

    def _discover_failed(self, status: str, error: str, event: str) -> dict[str, Any]:
        """A failed discovery: remembered for the status page and shown as the last event."""
        res = _discover_failure(status, error)
        with self._state_lock:
            self._last_discover_result = res
        self._set_event(event)
        return res

    def discover_portal_async(
        self,
        portal: str = "kariyer",
        query_url: str = "",
        query_name: str = "",
        max_jobs: int = 15,
        engine: str = "playwright_mcp",
    ) -> dict[str, Any]:
        """Search a portal for jobs in a background thread. The result shows up in get_status()."""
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
        """The saved career pages, as stored in data/career_pages.json."""
        return self._pages.all()

    def add_career_page(self, url: Any, apply_all: bool = False) -> dict[str, Any]:
        """Save a career page and read it now, or in the next round if the browser is busy."""
        try:
            clean = clean_page_url(url)
        except ValueError as exc:
            return {"ok": False, "error": str(exc)}
        error = self._pages.save(clean, apply_all)
        if error:
            return {"ok": False, "error": error}
        res = self.read_career_page_async(clean)
        return {"ok": True, "started": res["ok"], "note": "" if res["ok"] else res["error"]}

    def remove_career_page(self, url: str) -> dict[str, Any]:
        """Forget a saved career page. Its jobs stay in the job list."""
        self._pages.remove(url)
        return {"ok": True}

    def read_career_page_async(self, url: str) -> dict[str, Any]:
        """Read a saved career page now, in a background thread."""
        if self._pages.find(url) is None:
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
        """Read a page's jobs into the job list and record how it went. The caller must hold the claim."""
        with self._state_lock:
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
                self._pages.change(url, message=message, **({} if again else {"read_at": time.time()}))
                return res
            page = self._pages.find(url)
            if page and page.get("apply_all"):
                found = {j["external_id"] for j in res["jobs"]}
                for job in self.db.list_jobs(status="new", limit=100_000):
                    if job["external_id"] in found:
                        self.db.update_job(job["id"], status="shortlisted")
            self._pages.change(url, read_at=time.time(), found=len(res["jobs"]), new=res["inserted"], message="")
            return res
        except Exception as exc:
            self._pages.change(url, read_at=time.time(), message=f"Could not read the page. {exc}"[:300])
            return {"ok": False, "status": "failed", "error": str(exc)}
        finally:
            with self._state_lock:
                self._reading_page = ""

    # ------------------------------------------------------------------
    # The user's own LinkedIn and Kariyer.net profiles
    # ------------------------------------------------------------------
    def site_profiles(self) -> dict[str, Any]:
        """The last check of each site, with what happened to every change."""
        saved = read_json_object(self._profiles_path)
        empty = {"checked_at": "", "status": "", "message": "", "changes": []}
        return {site: saved[site] if isinstance(saved.get(site), dict) and saved[site] else dict(empty) for site in SITES}

    def _save_site(self, site: str, **changes: Any) -> None:
        """Update the saved result of one site's profile check."""
        profiles = self.site_profiles()
        profiles[site].update(changes)
        atomic_write_json(self._profiles_path, profiles)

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
                with self._state_lock:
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
        """Read the user's profile on `site` and save the list of suggested changes. Writes nothing on the site."""
        self._set_event(f"Reading your {SITES[site]['name']} profile")
        prompt = build_check_prompt(site, self._get_profile(), self._get_qa_bank().get("auto_answers") or {})
        status, message, answer = self._run_profile_worker(prompt, timeout=600)
        if status == "ok":
            self._save_site(site, status=status, message="", checked_at=_now_iso(), changes=clean_changes(answer.get("changes")))
        else:
            self._save_site(site, status=status, message=message)  # the previous list stays
        self._set_event(message or f"Checked your {SITES[site]['name']} profile")

    def _fill_site(self, site: str, todo: list[dict[str, Any]]) -> None:
        """Enter the changes the user approved on `site` and record which were saved."""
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
