"""The autopilot's settings, saved in data/autopilot.json, and the check of settings sent by the page.

Two keys are bookkeeping rather than settings, and the page never sees them:
`last_harvest_at` (when jobs were last searched for) and `discover_index` (whose turn it is among the
Kariyer.net searches).
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

from core.jsonfile import read_json_object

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
BOOKKEEPING_KEYS = ("last_harvest_at", "discover_index")
REGIONS = ("all", "turkey_first", "turkey")

# Whole-number settings and their allowed range, both ends included.
NUMBER_LIMITS = {
    "min_score": (0, 100),
    "kariyer_min_score": (0, 100),
    "interval_hours": (1, 48),
    "max_per_day": (0, 100),
    "max_per_company": (0, 50),
}
SWITCHES = ("only_shortlisted", "discover", "easy_apply_first", "prepare_nato")


def load_autopilot_settings(path: Path) -> dict[str, Any]:
    """The saved settings on top of the defaults. Unknown keys in the file are ignored."""
    settings = dict(DEFAULT_AUTOPILOT)
    settings.update({k: v for k, v in read_json_object(path).items() if k in DEFAULT_AUTOPILOT})
    return settings


def clean_autopilot_settings(raw: dict[str, Any]) -> dict[str, Any]:
    """The settings the user sent, checked. Raises ValueError on anything malformed; unknown keys are dropped."""
    clean: dict[str, Any] = {}
    for key, (low, high) in NUMBER_LIMITS.items():
        if key in raw:
            try:
                value = int(raw[key])
            except (TypeError, ValueError):
                raise ValueError(f"{key} must be a whole number.") from None
            if not low <= value <= high:
                raise ValueError(f"{key} must be between {low} and {high}.")
            clean[key] = value
    for key in SWITCHES:
        if key in raw:
            if not isinstance(raw[key], bool):
                raise ValueError(f"{key} must be true or false.")
            clean[key] = raw[key]
    if "region" in raw:
        if raw["region"] not in REGIONS:
            raise ValueError("region must be all, turkey_first or turkey.")
        clean["region"] = raw["region"]
    if "sources" in raw:
        sources = raw["sources"]
        if not isinstance(sources, list) or not all(isinstance(x, str) for x in sources):
            raise ValueError("sources must be a list of names.")
        clean["sources"] = [x.strip().lower() for x in sources if x.strip()]
    return clean
