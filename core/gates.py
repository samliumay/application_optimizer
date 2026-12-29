"""Deciding when to stop visiting a site during one round of applications.

A "gate" is something only the user can get past: a login wall or a robot test (CAPTCHA). The tracker
also notices when a site gives nothing but dead ends, and when the worker itself keeps dying, which
points to a broken setup or a used-up usage limit rather than to the jobs.
"""

from __future__ import annotations

from typing import Any
from urllib.parse import urlsplit

from core.playbooks import detect_portal

# On these portals every job shares one signed-in account, so a single login wall or robot test means the
# whole portal is blocked. Anywhere else it may be one employer's own site.
SINGLE_SESSION_PORTALS = {"linkedin": "linkedin.com", "kariyer": "kariyer.net"}
MAX_DEAD_ENDS = 3  # already applied, closed or failed in a row on one portal, then use the others
MAX_WITHOUT_SENDING = 5  # the same, but also counting skipped jobs
MAX_CONSECUTIVE_FAILURES = 3  # workers that died without an answer, in a row, on any portal

# Why an unattended application was skipped instead of waiting for the user.
SKIP_REASONS = {
    "paused_question": "the form needs answers only you can give",
    "paused_login": "the site asked for a login",
    "paused_captcha": "the site showed a CAPTCHA",
    "closed": "the job no longer accepts applications",
    "not_wanted": "your instructions rule it out",
    "paused_unverified": "the worker stopped before confirming, so it may already be sent",
}


def site_key(job: dict[str, Any]) -> str:
    """The site whose login wall or robot test counts for this job. Each company's own site stands alone."""
    portal = detect_portal(job)
    return (urlsplit(job.get("url") or "").hostname or portal) if portal == "generic" else portal


class GateTracker:
    """Remembers, for one round, which sites to leave alone and whether the round should stop.

    Feed it every run's result with `record`. Then:
    - `blocked` maps a site to why it is skipped for the rest of the round
      ("paused_login", "paused_captcha" or "no_progress");
    - `broken` is True when the round should stop (a used-up limit, or too many dead workers).
    """

    def __init__(self) -> None:
        self.gates: dict[str, int] = {}
        self.blocked: dict[str, str] = {}
        self.dead_ends: dict[str, int] = {}
        self.unsent: dict[str, int] = {}
        self.failures = 0
        self.last_error = ""
        self.limit = ""

    def record(self, portal: str, result: dict[str, Any]) -> None:
        """Count one run's result against `portal` (a site key)."""
        if result.get("limit"):
            self.limit = self.last_error = str(result["limit"])
            return
        if result.get("gate") == "not_wanted":
            return  # the user's choice, so it says nothing about the portal
        status = result.get("gate") or result.get("status")
        self._count_gate(portal, status, str(result.get("gate_site") or "").lower())
        self._count_progress(portal, status)
        self._count_failure(status, result)

    def _count_gate(self, portal: str, status: Any, gate_site: str) -> None:
        # LinkedIn often links to an employer's own site; a login there says nothing about LinkedIn.
        home = SINGLE_SESSION_PORTALS.get(portal)
        elsewhere = bool(home and gate_site and home not in gate_site)
        if status in ("paused_login", "paused_captcha") and not elsewhere:
            self.gates[portal] = self.gates.get(portal, 0) + 1
            if portal in SINGLE_SESSION_PORTALS or self.gates[portal] >= 2:
                self.blocked[portal] = str(status)

    def _count_progress(self, portal: str, status: Any) -> None:
        dead_end = status in ("already_applied", "closed", "failed")
        self.dead_ends[portal] = self.dead_ends.get(portal, 0) + 1 if dead_end else 0
        self.unsent[portal] = 0 if status == "applied" else self.unsent.get(portal, 0) + 1
        if self.dead_ends[portal] >= MAX_DEAD_ENDS or self.unsent[portal] >= MAX_WITHOUT_SENDING:
            self.blocked.setdefault(portal, "no_progress")

    def _count_failure(self, status: Any, result: dict[str, Any]) -> None:
        # Only a worker that died without an answer (no "steps") points to a broken setup.
        if status == "paused_unverified" or (status == "failed" and "steps" not in result):
            self.failures += 1
            self.last_error = str(result.get("error_message") or "unknown error")[:160]
        else:
            self.failures = 0

    @property
    def broken(self) -> bool:
        """True when the round should stop: the usage limit is used up, or the worker keeps dying."""
        return bool(self.limit) or self.failures >= MAX_CONSECUTIVE_FAILURES
