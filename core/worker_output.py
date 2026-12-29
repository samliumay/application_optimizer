"""Reading what a browser worker left behind: its JSON answer and the files in its run folder.

The worker ends its reply with a JSON object between two marker lines (see core/playbooks.py). Models do
not always follow the format exactly, so `parse_tagged_json` also accepts the JSON inside a Markdown
fence, or a bare object near the end of the reply.
"""

from __future__ import annotations

import json
from pathlib import Path
import re
from typing import Any

FENCE_RE = re.compile(r"^```(?:json)?\s*|\s*```$", re.I | re.S)
SCREENSHOT_PATTERNS = ("*.png", "*.jpg", "*.jpeg", "*.webp")
# Playwright's page dumps and console logs, and the copied CV and transcript. Screenshots stay.
WORKER_LEFTOVERS = ("*.yml", "*.yaml", "*.log", "*.pdf")


def _last_json_object(blob: str) -> dict[str, Any] | None:
    """The last `{...}` object that can be parsed anywhere in `blob`, or None."""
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


# The name it had in auto_applier; it returns the last object, not the first.
_extract_first_json_object = _last_json_object


def parse_tagged_json(text: str, start_tag: str, end_tag: str) -> dict[str, Any] | None:
    """The worker's JSON answer between `start_tag` and `end_tag`, or None if there is none.

    Tried in this order:
    1. the text after the LAST start tag (the prompt, with its own example, may be echoed earlier),
       with any Markdown fence removed;
    2. the last fenced ```json block that has a "status" key;
    3. the last bare JSON object with a "status" key in the final 12,000 characters.
    """
    if not text:
        return None

    start_idx = text.rfind(start_tag)
    if start_idx != -1:
        after_start = text[start_idx + len(start_tag):]
        end_idx = after_start.find(end_tag)
        candidate = after_start[:end_idx] if end_idx != -1 else after_start
        candidate = FENCE_RE.sub("", candidate.strip()).strip()
        try:
            parsed = json.loads(candidate)
            if isinstance(parsed, dict):
                return parsed
        except json.JSONDecodeError:
            extracted = _last_json_object(candidate)
            if extracted is not None:
                return extracted

    fenced_blocks = re.findall(r"```(?:json)?\s*(\{.*?\})\s*```", text, re.I | re.S)
    for block in reversed(fenced_blocks):
        try:
            parsed = json.loads(block.strip())
            if isinstance(parsed, dict) and "status" in parsed:
                return parsed
        except json.JSONDecodeError:
            continue

    tail_obj = _last_json_object(text[-12000:])
    if isinstance(tail_obj, dict) and "status" in tail_obj:
        return tail_obj
    return None


def collect_screenshots(shot_dir: Path, reported: Any) -> list[str]:
    """Absolute paths of the run's screenshots: the ones the worker named first, then any others in the folder."""
    paths: list[str] = []
    seen: set[str] = set()

    def add(p_str: str) -> None:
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
                add(item)

    if shot_dir.is_dir():
        for pattern in SCREENSHOT_PATTERNS:
            for fp in sorted(shot_dir.glob(pattern)):
                add(str(fp))

    return paths


def clean_worker_files(shot_dir: Path) -> None:
    """Delete the page dumps, console logs and document copies from a run folder. Screenshots stay."""
    for pattern in WORKER_LEFTOVERS:
        for fp in shot_dir.glob(pattern):
            try:
                fp.unlink()
            except OSError:
                pass
