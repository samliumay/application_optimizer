"""SQLite storage: the jobs, and the automation runs that applied to them (data/applications.db).

The schema is created on first use and grows by ALTER TABLE ADD COLUMN, so old databases keep working.
All timestamps are UTC ISO strings, which sort and compare as text.
"""

from __future__ import annotations

from contextlib import contextmanager
import csv
from datetime import datetime, timedelta, timezone
import io
import json
from pathlib import Path
import re
import sqlite3
from typing import Any, Callable, Iterator

VALID_STATUSES = ("new", "shortlisted", "applied", "interview", "offer", "rejected", "skipped")
VALID_RUN_STATUSES = (
    "queued",
    "running",
    "paused_review",
    "paused_captcha",
    "paused_login",
    "paused_question",
    "paused_unverified",
    "applied",
    "already_applied",
    "skipped",
    "failed",
    "cancelled",
)
PAUSED_RUN_STATUSES = (
    "paused_review",
    "paused_captcha",
    "paused_login",
    "paused_question",
    "paused_unverified",
)
ACTIVE_RUN_STATUSES = ("queued", "running") + PAUSED_RUN_STATUSES
SOURCE_ATS_MAP: dict[str, tuple[str, ...]] = {
    "ats": ("greenhouse", "lever", "ashby"),
    "linkedin": ("linkedin",),
    "kariyer": ("kariyer",),
    "baykar": ("baykar",),
}


def _now_iso() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat()


def from_chosen_page(job: Any) -> bool:
    """True for a job from a career page where the user asked to apply to everything."""
    return job["ats"] == "career_page" and job["status"] == "shortlisted"


TURKEY_RE = re.compile(
    r"t[uü]rk(ey|iye)|\b(istanbul|ankara|izmir|kocaeli|gebze|bursa|eski[sş]ehir|antalya|manisa|konya|tur)\b"
)
# Turkish job sites hide some employers; these names are not one company.
HIDDEN_EMPLOYER_RE = re.compile(r"^(gizli|confidential|linkedin employer|kariyer employer)\b")


def _fold(text: str) -> str:
    """Lowercase that also handles Turkish dotted and dotless i."""
    return (text or "").replace("İ", "i").replace("ı", "i").strip().casefold()


NATO_ATS = "nato_unjobnet"
NATO_LIST_MIN_SCORE = 35
QUIET_AFTER_DAYS = 14
# Messages of runs that ended before jobs had `human_reason`; used once, to fill in that column.
OLD_SKIP_REASONS = {
    "paused_captcha": "Skipped: the site showed a CAPTCHA.",
    "paused_login": "Skipped: the site asked for a login.",
    "paused_unverified": "Skipped: the worker stopped before confirming, so it may already be sent.",
    "paused_question": "Skipped: the form needs answers only you can give.",
}


def closing_date(job: Any) -> str:
    """Deadline of a NATO vacancy as YYYY-MM-DD, or an empty string."""
    match = re.search(r"Closing: (\d{1,2} [A-Z][a-z]{2} \d{4})", job["description"])
    if not match:
        return ""
    try:
        return datetime.strptime(match.group(1), "%d %b %Y").date().isoformat()
    except ValueError:
        return ""


EASY_APPLY_TAG = "[Easy Apply]"


def is_easy_apply(job: Any) -> bool:
    """True for a LinkedIn job that can be applied to inside LinkedIn."""
    return job["ats"] == "linkedin" and job["description"].startswith(EASY_APPLY_TAG)


def is_turkey_job(job: Any) -> bool:
    """True for a job in Turkey (every Kariyer.net and Baykar job is)."""
    return job["ats"] in ("kariyer", "baykar") or bool(TURKEY_RE.search(_fold(job["location"])))


# The SQL behind the dashboard's Turkey and NATO filters and counts (the list and the counts must agree).
TURKEY_SQL = "(lower(location) LIKE '%turkey%' OR lower(location) LIKE '%türkiye%' OR lower(location) LIKE '%ankara%' OR lower(location) LIKE '%istanbul%' OR lower(location) LIKE '%izmir%')"
NATO_SQL = "(region = 'NATO' OR tier = 'nato' OR ats = 'nato_unjobnet')"


def _local_midnight_iso() -> str:
    """Start of the user's local day, expressed in UTC like every stored timestamp."""
    midnight = datetime.now().astimezone().replace(hour=0, minute=0, second=0, microsecond=0)
    return midnight.astimezone(timezone.utc).isoformat()


class JobDB:
    """The SQLite database in data/applications.db: jobs, and the automation runs that applied to them. Each call opens its own connection, so any thread may use it."""
    def __init__(self, db_path: Path):
        self.db_path = db_path
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._init_schema()

    @contextmanager
    def _connect(self) -> Iterator[sqlite3.Connection]:
        conn = sqlite3.connect(self.db_path)
        conn.row_factory = sqlite3.Row
        try:
            with conn:
                yield conn
        finally:
            conn.close()

    def _init_schema(self) -> None:
        with self._connect() as conn:
            conn.execute(
                """
                CREATE TABLE IF NOT EXISTS jobs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    external_id TEXT UNIQUE NOT NULL,
                    company TEXT NOT NULL,
                    ats TEXT NOT NULL,
                    title TEXT NOT NULL,
                    location TEXT NOT NULL,
                    region TEXT NOT NULL,
                    url TEXT NOT NULL,
                    description TEXT NOT NULL,
                    score INTEGER NOT NULL,
                    track TEXT NOT NULL,
                    tier TEXT NOT NULL,
                    cv_path TEXT NOT NULL,
                    reasons_json TEXT NOT NULL,
                    status TEXT NOT NULL DEFAULT 'new',
                    notes TEXT NOT NULL DEFAULT '',
                    claude_analysis TEXT NOT NULL DEFAULT '',
                    claude_draft TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    applied_at TEXT NOT NULL DEFAULT ''
                )
                """
            )
            conn.execute("CREATE INDEX IF NOT EXISTS idx_jobs_score ON jobs(score DESC)")
            conn.execute("CREATE INDEX IF NOT EXISTS idx_jobs_status ON jobs(status)")
            conn.execute(
                """
                CREATE TABLE IF NOT EXISTS automation_runs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    job_id INTEGER NOT NULL,
                    portal TEXT NOT NULL,
                    mode TEXT NOT NULL,
                    engine TEXT NOT NULL DEFAULT 'playwright_mcp',
                    status TEXT NOT NULL DEFAULT 'queued',
                    cv_used TEXT NOT NULL DEFAULT '',
                    started_at TEXT NOT NULL,
                    finished_at TEXT NOT NULL DEFAULT '',
                    steps_json TEXT NOT NULL DEFAULT '[]',
                    filled_fields_json TEXT NOT NULL DEFAULT '{}',
                    screenshots_json TEXT NOT NULL DEFAULT '[]',
                    question_needed TEXT NOT NULL DEFAULT '',
                    human_answer TEXT NOT NULL DEFAULT '',
                    confirmation_text TEXT NOT NULL DEFAULT '',
                    error_message TEXT NOT NULL DEFAULT '',
                    raw_output TEXT NOT NULL DEFAULT '',
                    FOREIGN KEY (job_id) REFERENCES jobs(id)
                )
                """
            )
            conn.execute(
                "CREATE INDEX IF NOT EXISTS idx_runs_status_started ON automation_runs(status, started_at DESC)"
            )
            conn.execute(
                "CREATE INDEX IF NOT EXISTS idx_runs_job_id ON automation_runs(job_id)"
            )
            job_cols = {row["name"] for row in conn.execute("PRAGMA table_info(jobs)")}
            for col in ("human_reason", "human_detail", "prepared", "interview_at", "cv_advice"):
                if col not in job_cols:
                    conn.execute(f"ALTER TABLE jobs ADD COLUMN {col} TEXT NOT NULL DEFAULT ''")
            if "human_reason" not in job_cols:
                for reason, prefix in OLD_SKIP_REASONS.items():
                    conn.execute(
                        """
                        UPDATE jobs SET human_reason = ?, human_detail = trim(substr(notes, instr(notes, ?) + ?))
                        WHERE status = 'skipped' AND instr(notes, ?) > 0
                        """,
                        (reason, prefix, len(prefix), prefix),
                    )
            run_cols = {row["name"] for row in conn.execute("PRAGMA table_info(automation_runs)")}
            if "archived" not in run_cols:
                conn.execute("ALTER TABLE automation_runs ADD COLUMN archived INTEGER NOT NULL DEFAULT 0")

    def upsert_jobs(self, jobs: list[dict[str, Any]]) -> dict[str, int]:
        """Insert new jobs and refresh known ones (matched by external_id). The user's status, notes and texts are kept."""
        now = _now_iso()
        inserted = 0
        updated = 0
        with self._connect() as conn:
            for j in jobs:
                reasons_json = json.dumps(j.get("reasons", []), ensure_ascii=False)
                cur = conn.execute("SELECT id, description FROM jobs WHERE external_id = ?", (j["external_id"],))
                row = cur.fetchone()
                if row is None:
                    conn.execute(
                        """
                        INSERT INTO jobs (
                            external_id, company, ats, title, location, region, url,
                            description, score, track, tier, cv_path, reasons_json,
                            status, created_at, updated_at
                        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'new', ?, ?)
                        """,
                        (
                            j["external_id"],
                            j["company"],
                            j.get("ats", "manual"),
                            j["title"],
                            j.get("location", ""),
                            j.get("region", "Global"),
                            j.get("url", ""),
                            j.get("description", ""),
                            int(j.get("score", 50)),
                            j.get("track", "software"),
                            j.get("tier", "global"),
                            j.get("cv_path", ""),
                            reasons_json,
                            now,
                            now,
                        ),
                    )
                    inserted += 1
                else:
                    description = j.get("description", "")
                    if row["description"].startswith(EASY_APPLY_TAG) and not description.startswith(EASY_APPLY_TAG):
                        description = f"{EASY_APPLY_TAG} {description}"  # public search cannot see the badge
                    # Preserve user status, notes, and Claude drafts while refreshing score/JD/URL
                    conn.execute(
                        """
                        UPDATE jobs
                        SET title = ?, location = ?, url = ?, description = ?,
                            score = ?, track = ?, tier = ?, cv_path = ?,
                            reasons_json = ?, updated_at = ?
                        WHERE external_id = ?
                        """,
                        (
                            j["title"],
                            j.get("location", ""),
                            j.get("url", ""),
                            description,
                            int(j.get("score", 50)),
                            j.get("track", "software"),
                            j.get("tier", "global"),
                            j.get("cv_path", ""),
                            reasons_json,
                            now,
                            j["external_id"],
                        ),
                    )
                    updated += 1
        return {"inserted": inserted, "updated": updated}

    def list_jobs(
        self,
        status: str = "",
        track: str = "",
        region: str = "",
        min_score: int = 0,
        search: str = "",
        limit: int = 200,
    ) -> list[dict[str, Any]]:
        """Jobs filtered for the job list, best first. status "" hides skipped jobs; "all" shows them."""
        clauses = ["score >= ?"]
        params: list[Any] = [min_score]

        if status and status != "all":
            clauses.append("status = ?")
            params.append(status)
        elif status == "":
            clauses.append("status != 'skipped'")

        if track and track != "all":
            clauses.append("track = ?")
            params.append(track)

        if region and region != "all":
            if region == "TR":
                clauses.append(TURKEY_SQL)
            elif region == "NATO":
                clauses.append(NATO_SQL)
            elif region == "EMEA":
                clauses.append("(region IN ('EU', 'TR', 'NATO') OR lower(location) LIKE '%europe%' OR lower(location) LIKE '%emea%' OR lower(location) LIKE '%remote%')")
            else:
                clauses.append("region = ?")
                params.append(region)

        if search:
            like = f"%{search.lower()}%"
            clauses.append("(lower(title) LIKE ? OR lower(company) LIKE ? OR lower(location) LIKE ? OR lower(description) LIKE ?)")
            params.extend([like, like, like, like])

        sql = f"""
            SELECT * FROM jobs
            WHERE {' AND '.join(clauses)}
            ORDER BY
                CASE status
                    WHEN 'interview' THEN 1
                    WHEN 'shortlisted' THEN 2
                    WHEN 'new' THEN 3
                    WHEN 'applied' THEN 4
                    ELSE 5
                END,
                score DESC,
                updated_at DESC
            LIMIT ?
        """
        params.append(limit)
        with self._connect() as conn:
            rows = conn.execute(sql, params).fetchall()
        return [self._row_to_dict(r) for r in rows]

    def get_job(self, job_id: int) -> dict[str, Any] | None:
        """One job, or None."""
        with self._connect() as conn:
            row = conn.execute("SELECT * FROM jobs WHERE id = ?", (job_id,)).fetchone()
        return self._row_to_dict(row) if row else None

    def update_job(
        self,
        job_id: int,
        status: str | None = None,
        notes: str | None = None,
        claude_analysis: str | None = None,
        claude_draft: str | None = None,
        human_reason: str | None = None,
        human_detail: str = "",
        prepared: str | None = None,
        interview_at: str | None = None,
        cv_advice: str | None = None,
    ) -> dict[str, Any] | None:
        """Change some fields of a job. Setting any status also takes the job off the Apply yourself list."""
        now = _now_iso()
        sets = ["updated_at = ?"]
        params: list[Any] = [now]

        if status is not None:
            if status not in VALID_STATUSES:
                raise ValueError(f"Invalid status: {status}")
            sets.append("status = ?")
            params.append(status)
            if status == "applied":
                sets.append("applied_at = CASE WHEN applied_at = '' THEN ? ELSE applied_at END")
                params.append(now)

        # Any status the user sets settles the job, so it leaves the "Apply yourself" list.
        if status is not None or human_reason is not None:
            sets.append("human_reason = ?, human_detail = ?")
            params.extend([human_reason or "", human_detail])

        if interview_at is not None:
            if interview_at:
                datetime.fromisoformat(interview_at)  # a ValueError tells the page the date is wrong
            sets.append("interview_at = ?")
            params.append(interview_at)

        if cv_advice is not None:
            sets.append("cv_advice = ?")
            params.append(cv_advice)

        if prepared is not None:
            sets.append("prepared = ?")
            params.append(prepared)

        if notes is not None:
            sets.append("notes = ?")
            params.append(notes)

        if claude_analysis is not None:
            sets.append("claude_analysis = ?")
            params.append(claude_analysis)

        if claude_draft is not None:
            sets.append("claude_draft = ?")
            params.append(claude_draft)

        params.append(job_id)
        with self._connect() as conn:
            conn.execute(f"UPDATE jobs SET {', '.join(sets)} WHERE id = ?", params)
        return self.get_job(job_id)

    def list_human_jobs(self) -> list[dict[str, Any]]:
        """Jobs the user has to finish: skipped at a gate, plus open NATO vacancies."""
        today = datetime.now().date().isoformat()
        with self._connect() as conn:
            rows = conn.execute(
                """
                SELECT * FROM jobs
                WHERE (status = 'skipped' AND human_reason != '')
                   OR (ats = ? AND status IN ('new', 'shortlisted') AND score >= ?)
                ORDER BY score DESC, id
                """,
                (NATO_ATS, NATO_LIST_MIN_SCORE),
            ).fetchall()
        jobs = []
        for row in rows:
            job = self._row_to_dict(row)
            job["closes"] = closing_date(job)
            if job["ats"] == NATO_ATS:
                job["human_reason"] = "nato"
                if job["closes"] and job["closes"] < today:
                    continue
            jobs.append(job)
        return jobs

    def reroute_cvs(self, cvs: dict[str, dict[str, str]], master_cv: str) -> None:
        """Point jobs not applied to yet at the CVs the user has just chosen."""
        open_jobs = "(status IN ('new', 'shortlisted') OR human_reason != '')"
        with self._connect() as conn:
            for row in conn.execute(f"SELECT DISTINCT tier, track FROM jobs WHERE {open_jobs}").fetchall():
                path = (cvs.get(row["tier"]) or {}).get(row["track"]) or master_cv
                conn.execute(
                    f"UPDATE jobs SET cv_path = ? WHERE tier = ? AND track = ? AND {open_jobs}",
                    (path, row["tier"], row["track"]),
                )

    def list_applications(self) -> list[dict[str, Any]]:
        """Everything applied to, newest first, with how long it has been quiet."""
        with self._connect() as conn:
            rows = conn.execute(
                """
                SELECT id, company, title, location, url, status, applied_at, interview_at, notes, cv_path FROM jobs
                WHERE status IN ('applied', 'interview', 'offer') OR (status = 'rejected' AND applied_at != '')
                ORDER BY applied_at DESC, id DESC
                """
            ).fetchall()
        quiet_since = (datetime.now(timezone.utc) - timedelta(days=QUIET_AFTER_DAYS)).isoformat()
        return [
            {**dict(r), "quiet": r["status"] == "applied" and "" < r["applied_at"] < quiet_since} for r in rows
        ]

    def summary(self) -> dict[str, Any]:
        """What happened in the last 24 hours and what is coming up in the next 7 days."""
        now = datetime.now()
        today, week = now.date().isoformat(), (now + timedelta(days=7)).date().isoformat()
        since = (datetime.now(timezone.utc) - timedelta(hours=24)).isoformat()
        with self._connect() as conn:
            runs = {
                r["status"]: r["n"]
                for r in conn.execute(
                    "SELECT status, COUNT(*) AS n FROM automation_runs WHERE finished_at >= ? GROUP BY status", (since,)
                )
            }
            sent = [
                dict(r)
                for r in conn.execute(
                    """
                    SELECT j.company, j.title FROM automation_runs r JOIN jobs j ON j.id = r.job_id
                    WHERE r.status = 'applied' AND r.finished_at >= ? ORDER BY r.id DESC
                    """,
                    (since,),
                )
            ]
        human = self.list_human_jobs()
        applications = self.list_applications()
        return {
            "runs": runs,
            "sent": sent,
            "human": len(human),
            "closing": sorted(
                ({"title": j["title"], "closes": j["closes"]} for j in human if today <= j["closes"] <= week),
                key=lambda j: j["closes"],
            ),
            "interviews": sorted(
                (
                    {"company": a["company"], "title": a["title"], "at": a["interview_at"]}
                    for a in applications
                    if a["status"] == "interview" and today <= a["interview_at"][:10] <= week
                ),
                key=lambda a: a["at"],
            ),
            "quiet": sum(a["quiet"] for a in applications),
        }

    def stats(self) -> dict[str, Any]:
        """Counts for the dashboard."""
        with self._connect() as conn:
            total = conn.execute("SELECT COUNT(*) FROM jobs").fetchone()[0]
            high_match = conn.execute("SELECT COUNT(*) FROM jobs WHERE score >= 65 AND status NOT IN ('skipped','rejected')").fetchone()[0]
            tr_count = conn.execute(
                f"SELECT COUNT(*) FROM jobs WHERE {TURKEY_SQL} AND status != 'skipped'"
            ).fetchone()[0]
            nato_count = conn.execute(
                f"SELECT COUNT(*) FROM jobs WHERE {NATO_SQL} AND status != 'skipped'"
            ).fetchone()[0]
            by_status = {
                r["status"]: r["cnt"]
                for r in conn.execute("SELECT status, COUNT(*) as cnt FROM jobs GROUP BY status").fetchall()
            }
            by_track = {
                r["track"]: r["cnt"]
                for r in conn.execute("SELECT track, COUNT(*) as cnt FROM jobs WHERE status != 'skipped' GROUP BY track").fetchall()
            }
            applied_today = conn.execute(
                "SELECT COUNT(*) FROM automation_runs WHERE status = 'applied' AND finished_at >= ?",
                (_local_midnight_iso(),),
            ).fetchone()[0]
            paused_placeholders = ",".join("?" for _ in PAUSED_RUN_STATUSES)
            paused_runs = conn.execute(
                f"SELECT COUNT(*) FROM automation_runs WHERE status IN ({paused_placeholders})",
                PAUSED_RUN_STATUSES,
            ).fetchone()[0]
        return {
            "total": total,
            "high_match": high_match,
            "tr_count": tr_count,
            "nato_count": nato_count,
            "by_status": by_status,
            "by_track": by_track,
            "applied_today": applied_today,
            "paused_runs": paused_runs,
        }

    def create_run(
        self,
        job_id: int,
        portal: str,
        mode: str,
        engine: str = "playwright_mcp",
        cv_used: str = "",
    ) -> dict[str, Any]:
        """A new run for a job, in status queued."""
        now = _now_iso()
        with self._connect() as conn:
            cur = conn.execute(
                """
                INSERT INTO automation_runs (
                    job_id, portal, mode, engine, status, cv_used, started_at
                ) VALUES (?, ?, ?, ?, 'queued', ?, ?)
                """,
                (job_id, portal, mode, engine, cv_used, now),
            )
            run_id = int(cur.lastrowid)
        run = self.get_run(run_id)
        assert run is not None
        return run

    def update_run(
        self,
        run_id: int,
        status: str | None = None,
        steps: list[Any] | None = None,
        filled_fields: dict[str, Any] | None = None,
        screenshots: list[str] | None = None,
        question_needed: str | None = None,
        human_answer: str | None = None,
        confirmation_text: str | None = None,
        error_message: str | None = None,
        raw_output: str | None = None,
        mode: str | None = None,
        mark_finished: bool = False,
    ) -> dict[str, Any] | None:
        """Change some fields of a run. ValueError on an unknown status."""
        sets: list[str] = []
        params: list[Any] = []

        if status is not None:
            if status not in VALID_RUN_STATUSES:
                raise ValueError(f"Invalid run status: {status}")
            sets.append("status = ?")
            params.append(status)

        if steps is not None:
            sets.append("steps_json = ?")
            params.append(json.dumps(steps, ensure_ascii=False))

        if filled_fields is not None:
            sets.append("filled_fields_json = ?")
            params.append(json.dumps(filled_fields, ensure_ascii=False))

        if screenshots is not None:
            sets.append("screenshots_json = ?")
            params.append(json.dumps(screenshots, ensure_ascii=False))

        if question_needed is not None:
            sets.append("question_needed = ?")
            params.append(question_needed)

        if human_answer is not None:
            sets.append("human_answer = ?")
            params.append(human_answer)

        if confirmation_text is not None:
            sets.append("confirmation_text = ?")
            params.append(confirmation_text)

        if error_message is not None:
            sets.append("error_message = ?")
            params.append(error_message)

        if raw_output is not None:
            sets.append("raw_output = ?")
            params.append(raw_output)

        if mode is not None:
            sets.append("mode = ?")
            params.append(mode)

        if mark_finished:
            sets.append("finished_at = ?")
            params.append(_now_iso())

        if not sets:
            return self.get_run(run_id)

        params.append(run_id)
        with self._connect() as conn:
            conn.execute(f"UPDATE automation_runs SET {', '.join(sets)} WHERE id = ?", params)
        return self.get_run(run_id)

    def get_run(self, run_id: int) -> dict[str, Any] | None:
        """One run with its job's company, title and address, or None."""
        with self._connect() as conn:
            row = conn.execute(
                """
                SELECT r.*, j.company, j.title, j.url, j.location, j.ats
                FROM automation_runs r
                LEFT JOIN jobs j ON j.id = r.job_id
                WHERE r.id = ?
                """,
                (run_id,),
            ).fetchone()
        return self._run_row_to_dict(row) if row else None

    def list_runs(self, status: str = "", limit: int = 50) -> list[dict[str, Any]]:
        """Recent runs, newest first, without their raw output."""
        clauses: list[str] = ["r.archived = 0"]
        params: list[Any] = []
        if status and status != "all":
            if status not in VALID_RUN_STATUSES:
                raise ValueError(f"Invalid run status: {status}")
            clauses.append("r.status = ?")
            params.append(status)

        where_sql = f"WHERE {' AND '.join(clauses)}" if clauses else ""
        sql = f"""
            SELECT r.*, j.company, j.title, j.url, j.location, j.ats
            FROM automation_runs r
            LEFT JOIN jobs j ON j.id = r.job_id
            {where_sql}
            ORDER BY r.started_at DESC, r.id DESC
            LIMIT ?
        """
        params.append(limit)
        with self._connect() as conn:
            rows = conn.execute(sql, params).fetchall()
        return [self._run_row_to_dict(r, with_raw=False) for r in rows]

    def list_paused_runs(self) -> list[dict[str, Any]]:
        """Runs waiting for the user (the Needs you list)."""
        placeholders = ",".join("?" for _ in PAUSED_RUN_STATUSES)
        sql = f"""
            SELECT r.*, j.company, j.title, j.url, j.location, j.ats
            FROM automation_runs r
            LEFT JOIN jobs j ON j.id = r.job_id
            WHERE r.status IN ({placeholders})
            ORDER BY r.started_at DESC, r.id DESC
        """
        with self._connect() as conn:
            rows = conn.execute(sql, PAUSED_RUN_STATUSES).fetchall()
        return [self._run_row_to_dict(r, with_raw=False) for r in rows]

    def count_automated_applied_today(self) -> int:
        """Applications sent today (local time), which the daily limit counts."""
        with self._connect() as conn:
            return int(
                conn.execute(
                    "SELECT COUNT(*) FROM automation_runs WHERE status = 'applied' AND finished_at >= ?",
                    (_local_midnight_iso(),),
                ).fetchone()[0]
            )

    def get_queue_candidates(
        self,
        sources: list[str] | None = None,
        min_score: int = 65,
        only_shortlisted: bool = False,
        limit: int = 10,
        max_per_company: int = 0,
        max_failures: int = 2,
        region: str = "all",
        easy_apply_first: bool = False,
        kariyer_min_score: int | None = None,
        skip: Callable[[dict[str, Any]], bool] | None = None,
        wanted: Callable[[Any], bool] | None = None,
        wanted_min_score: int = 0,
    ) -> list[dict[str, Any]]:
        """Best jobs to apply to next.

        Leaves out jobs already handled or waiting on the user, jobs that failed
        `max_failures` times, repeats of the same role under another listing, and
        (if set) companies that got `max_per_company` applications in 30 days.
        `region` is "all", "turkey_first" or "turkey"; jobs the user shortlisted always qualify.
        Shortlisted jobs from a career page the user added need no score and have no company limit.
        Jobs for which `wanted` is true come first and only need `wanted_min_score`.
        """
        chosen_page = "(j.ats = 'career_page' AND j.status = 'shortlisted')"
        clauses = [f"({chosen_page} OR j.score >= CASE WHEN j.ats = 'kariyer' THEN ? ELSE ? END)", "trim(j.url) != ''", f"j.ats != '{NATO_ATS}'"]
        kariyer_min = min_score if kariyer_min_score is None else kariyer_min_score
        low = wanted_min_score if wanted else 100
        params: list[Any] = [min(kariyer_min, low), min(min_score, low)]

        if only_shortlisted:
            clauses.append("j.status = 'shortlisted'")
        else:
            clauses.append("j.status NOT IN ('applied', 'interview', 'offer', 'rejected', 'skipped')")

        active_placeholders = ",".join("?" for _ in ACTIVE_RUN_STATUSES)
        clauses.append(
            f"NOT EXISTS (SELECT 1 FROM automation_runs r WHERE r.job_id = j.id AND r.status IN ({active_placeholders}))"
        )
        params.extend(ACTIVE_RUN_STATUSES)
        # A run without steps never reached the form (worker/browser trouble), so it is not the job's fault.
        clauses.append(
            "(SELECT COUNT(*) FROM automation_runs r WHERE r.job_id = j.id "
            "AND r.status = 'failed' AND r.steps_json != '[]') < ?"
        )
        params.append(max(1, int(max_failures)))

        if sources:
            expanded_ats: list[str] = []
            for src in sources:
                key = src.strip().lower()
                if not key:
                    continue
                if key in SOURCE_ATS_MAP:
                    expanded_ats.extend(SOURCE_ATS_MAP[key])
                else:
                    expanded_ats.append(key)
            # Deduplicate while preserving order
            unique_ats = list(dict.fromkeys(expanded_ats))
            if unique_ats:
                ats_placeholders = ",".join("?" for _ in unique_ats)
                clauses.append(f"j.ats IN ({ats_placeholders})")
                params.extend(unique_ats)

        sql = f"""
            SELECT j.*
            FROM jobs j
            WHERE {' AND '.join(clauses)}
            ORDER BY
                CASE WHEN j.status = 'shortlisted' THEN 0 ELSE 1 END,
                j.score DESC,
                j.updated_at DESC
        """
        month_ago = (datetime.now(timezone.utc) - timedelta(days=30)).isoformat()
        picked: list[dict[str, Any]] = []
        with self._connect() as conn:
            taken = {
                (r["company"].strip().casefold(), r["title"].strip().casefold())
                for r in conn.execute(
                    f"""
                    SELECT company, title FROM jobs j
                    WHERE status IN ('applied', 'interview', 'offer', 'rejected') OR EXISTS (
                        SELECT 1 FROM automation_runs r
                        WHERE r.job_id = j.id AND r.status IN ({active_placeholders})
                    )
                    """,
                    ACTIVE_RUN_STATUSES,
                )
            }
            per_company: dict[str, int] = {}
            for r in conn.execute("SELECT company FROM jobs WHERE applied_at >= ?", (month_ago,)):
                key = r["company"].strip().casefold()
                per_company[key] = per_company.get(key, 0) + 1
            rows = conn.execute(sql, params).fetchall()
            if wanted:
                rows = [
                    r for r in rows
                    if r["score"] >= (kariyer_min if r["ats"] == "kariyer" else min_score) or from_chosen_page(r) or wanted(r)
                ]
            if region == "turkey":
                rows = [r for r in rows if r["status"] == "shortlisted" or is_turkey_job(r)]
            elif region == "turkey_first":
                rows.sort(key=lambda r: (r["status"] != "shortlisted", not is_turkey_job(r)))
            if easy_apply_first:
                rows.sort(key=lambda r: (
                    r["status"] != "shortlisted",
                    region == "turkey_first" and not is_turkey_job(r),
                    not is_easy_apply(r),
                ))
            if wanted:
                rows.sort(key=lambda r: (r["status"] != "shortlisted", not wanted(r)))
            for row in rows:
                if len(picked) >= limit:
                    break
                company = row["company"].strip().casefold()
                role = (company, row["title"].strip().casefold())
                hidden = bool(HIDDEN_EMPLOYER_RE.match(_fold(row["company"])))
                if not hidden and (
                    role in taken
                    or (max_per_company and per_company.get(company, 0) >= max_per_company and not from_chosen_page(row))
                ):
                    continue
                job = self._row_to_dict(row)
                if skip is not None and skip(job):
                    continue
                taken.add(role)
                per_company[company] = per_company.get(company, 0) + 1
                picked.append(job)
        return picked

    def next_queued_run(self) -> dict[str, Any] | None:
        """The oldest queued run, or None."""
        with self._connect() as conn:
            row = conn.execute(
                "SELECT id FROM automation_runs WHERE status = 'queued' ORDER BY id LIMIT 1"
            ).fetchone()
        return self.get_run(int(row["id"])) if row else None

    def handled_by_another_run(self, run: dict[str, Any]) -> bool:
        """True if another run of the same job ended as sent, skipped or maybe sent after `run` was created.

        A run queued while the browser was busy must not apply to a job that was dealt with in the meantime.
        """
        with self._connect() as conn:
            row = conn.execute(
                """
                SELECT 1 FROM automation_runs
                WHERE job_id = ? AND id != ? AND finished_at != '' AND finished_at >= ?
                  AND status IN ('applied', 'already_applied', 'skipped', 'paused_unverified')
                LIMIT 1
                """,
                (run["job_id"], run["id"], run["started_at"]),
            ).fetchone()
        return row is not None

    def recover_interrupted_runs(self) -> int:
        """Settle runs left `queued`/`running` by a process that is gone.

        Only call while holding the automation lock. An interrupted auto-submit may already
        have been sent, so its job is skipped instead of being retried.
        """
        now = _now_iso()
        with self._connect() as conn:
            conn.execute(
                """
                UPDATE jobs SET status = 'skipped' WHERE status IN ('new', 'shortlisted') AND id IN (
                    SELECT job_id FROM automation_runs WHERE status = 'running' AND mode = 'auto_submit'
                )
                """
            )
            changed = conn.execute(
                """
                UPDATE automation_runs SET
                    status = CASE WHEN mode = 'auto_submit' THEN 'skipped' ELSE 'failed' END,
                    error_message = CASE WHEN mode = 'auto_submit'
                        THEN 'Skipped: the app closed during this application, so it may already be sent.'
                        ELSE 'The app closed while this application was in progress.' END,
                    finished_at = ?
                WHERE status = 'running'
                """,
                (now,),
            ).rowcount
            changed += conn.execute(
                """
                UPDATE automation_runs SET
                    status = CASE
                        WHEN question_needed != '' THEN 'paused_question'
                        WHEN steps_json != '[]' THEN 'paused_review'
                        ELSE 'cancelled'
                    END
                WHERE status = 'queued'
                """
            ).rowcount
        return changed

    def clear_runs(self, include_paused: bool = False) -> list[int]:
        """Delete finished run records and return their ids.

        Today's submissions are blanked and hidden, not deleted, because the daily limit counts them.
        """
        statuses = ["applied", "already_applied", "failed", "skipped", "cancelled"]
        if include_paused:
            statuses.extend(PAUSED_RUN_STATUSES)
        marks = ",".join("?" for _ in statuses)
        with self._connect() as conn:
            ids = [
                int(r["id"])
                for r in conn.execute(
                    f"SELECT id FROM automation_runs WHERE archived = 0 AND status IN ({marks})", statuses
                )
            ]
            id_marks = ",".join("?" for _ in ids)
            keep = "status = 'applied' AND finished_at >= ?"
            midnight = _local_midnight_iso()
            conn.execute(
                f"""
                UPDATE automation_runs SET archived = 1, steps_json = '[]', filled_fields_json = '{{}}',
                    screenshots_json = '[]', question_needed = '', human_answer = '', raw_output = ''
                WHERE id IN ({id_marks}) AND {keep}
                """,
                (*ids, midnight),
            )
            conn.execute(
                f"DELETE FROM automation_runs WHERE id IN ({id_marks}) AND NOT ({keep})", (*ids, midnight)
            )
            conn.execute("DELETE FROM automation_runs WHERE archived = 1 AND finished_at < ?", (midnight,))
        return ids

    def export_csv(self) -> str:
        """The job tracker as CSV (skipped jobs left out)."""
        buf = io.StringIO()
        writer = csv.writer(buf)
        writer.writerow(["ID", "Status", "Score", "Track", "Tier", "Company", "Title", "Location", "CV", "URL", "AppliedAt", "Notes"])
        with self._connect() as conn:
            rows = conn.execute("SELECT * FROM jobs WHERE status != 'skipped' ORDER BY score DESC").fetchall()
        for r in rows:
            writer.writerow([
                r["id"], r["status"], r["score"], r["track"], r["tier"],
                r["company"], r["title"], r["location"], r["cv_path"],
                r["url"], r["applied_at"], r["notes"],
            ])
        return buf.getvalue()

    @staticmethod
    def _row_to_dict(row: sqlite3.Row) -> dict[str, Any]:
        d = dict(row)
        try:
            d["reasons"] = json.loads(d.pop("reasons_json", "[]"))
        except Exception:
            d["reasons"] = []
        return d

    @staticmethod
    def _run_row_to_dict(row: sqlite3.Row, with_raw: bool = True) -> dict[str, Any]:
        d = dict(row)
        if not with_raw:
            d.pop("raw_output", None)
        for json_col, out_key, default in (
            ("steps_json", "steps", []),
            ("filled_fields_json", "filled_fields", {}),
            ("screenshots_json", "screenshots", []),
        ):
            raw = d.pop(json_col, None)
            try:
                parsed = json.loads(raw) if raw else default
                d[out_key] = parsed if isinstance(parsed, type(default)) else default
            except Exception:
                d[out_key] = default if not isinstance(default, (list, dict)) else type(default)()
        return d
