"""Career pages the user added: the address check and the saved list in data/career_pages.json.

Each saved page looks like
    {"url": ..., "apply_all": bool, "read_at": unix time, "found": n, "new": n, "message": "..."}
`read_at` is 0 until the page has been read; auto-apply reads every page again after CAREER_PAGE_EVERY.
"""

from __future__ import annotations

import ipaddress
from pathlib import Path
import re
import threading
from typing import Any
from urllib.parse import urlsplit

from core.jsonfile import atomic_write_json, read_json_object

CAREER_PAGE = "career_page"  # the `ats` (source) of jobs found on these pages
CAREER_PAGE_EVERY = 24 * 3600  # auto-apply reads each saved career page once a day
MAX_CAREER_PAGES = 50

_ADDRESS_HELP = "Enter the web address of a career page, such as https://company.com/careers."


def clean_page_url(raw: Any) -> str:
    """A public web address, or ValueError. The worker must not be pointed at this computer or its network.

    A missing scheme becomes https://. Refused: other schemes, user names in the address, IP addresses,
    names without a real top-level domain (localhost, nas) and .local, .localhost and .internal names.
    The check is on the name only; a public name that points to a private address is not caught.
    """
    url = str(raw or "").strip()
    if url and "://" not in url:
        url = f"https://{url}"
    try:
        parts = urlsplit(url)
        host = (parts.hostname or "").rstrip(".").lower()
    except ValueError:
        raise ValueError(_ADDRESS_HELP) from None
    try:
        ipaddress.ip_address(host)
        host = ""  # any IP address, public or private
    except ValueError:
        pass
    if (
        not host or parts.scheme not in ("http", "https") or parts.username or len(url) > 1000 or re.search(r"\s", url)
        or not re.search(r"\.[a-z][a-z0-9-]+$", host) or host.endswith((".local", ".localhost", ".internal"))
    ):
        raise ValueError(_ADDRESS_HELP)
    return url  # with its fragment: some career pages are only reachable as company.com/#/jobs


class CareerPageStore:
    """The saved career pages. Every change reads the file, changes it and writes it back under one lock."""

    def __init__(self, path: Path) -> None:
        self.path = Path(path)
        self._lock = threading.Lock()

    def all(self) -> list[dict[str, Any]]:
        """Every saved page that has an address. A broken file reads as no pages."""
        pages = read_json_object(self.path).get("pages")
        return [p for p in pages if isinstance(p, dict) and p.get("url")] if isinstance(pages, list) else []

    def find(self, url: str) -> dict[str, Any] | None:
        """The saved page with exactly this address, or None."""
        return next((p for p in self.all() if p["url"] == url), None)

    def save(self, url: str, apply_all: bool) -> str:
        """Add `url` (already cleaned), or update its `apply_all`. Returns an error message, or ""."""
        with self._lock:
            pages = self.all()
            page = next((p for p in pages if p["url"] == url), None)
            if page is None:
                if len(pages) >= MAX_CAREER_PAGES:
                    return f"You can save up to {MAX_CAREER_PAGES} career pages."
                page = {"url": url, "read_at": 0, "found": 0, "new": 0, "message": ""}
                pages.append(page)
            page["apply_all"] = bool(apply_all)
            self._write(pages)
        return ""

    def change(self, url: str, **changes: Any) -> None:
        """Update one saved page. A page removed in the meantime stays removed."""
        with self._lock:
            pages = self.all()
            for page in pages:
                if page["url"] == url:
                    page.update(changes)
            self._write(pages)

    def remove(self, url: str) -> None:
        """Forget a saved page (no error if it is not saved)."""
        with self._lock:
            self._write([p for p in self.all() if p["url"] != url])

    def _write(self, pages: list[dict[str, Any]]) -> None:
        atomic_write_json(self.path, {"pages": pages})
