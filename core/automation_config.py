"""The automation settings: which model and browser to use, timeouts, limits and cool-downs.

They come from two places, in this order (later wins):
1. the `automation` block of `config/profile.json`, including a few older key names;
2. `config/automation.json`, which the engine picker on the page and `cli.py engine` write.

Both `app.py` and `cli.py` read them through `read_automation_config`, so they always agree.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

from core.jsonfile import read_json_object

# What the browser worker falls back to for any key the files leave out.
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

# Older names in profile.json's `automation` block, and the names the code uses now.
LEGACY_KEYS = {
    "browser_executable": "preferred_browser",
    "cooldown_min_sec": "cooldown_min",
    "cooldown_max_sec": "cooldown_max",
    "claude_timeout_sec": "apply_timeout_seconds",
}


def read_automation_config(profile: Any, config_dir: Path) -> dict[str, Any]:
    """The automation settings from the profile and `config_dir/automation.json`, without defaults.

    A broken automation.json is ignored, as if it were not there.
    """
    raw = profile.get("automation") if isinstance(profile, dict) else {}
    if not isinstance(raw, dict):
        raw = {}
    cfg: dict[str, Any] = dict(raw)
    for old, new in LEGACY_KEYS.items():
        if old in raw and new not in cfg:
            cfg[new] = raw[old]
    cfg.update(read_json_object(Path(config_dir) / "automation.json"))
    return cfg


def with_defaults(loaded: Any) -> dict[str, Any]:
    """`loaded` on top of DEFAULT_AUTOMATION_CFG (anything that is not a dict counts as empty)."""
    cfg = dict(DEFAULT_AUTOMATION_CFG)
    if isinstance(loaded, dict):
        cfg.update(loaded)
    return cfg
