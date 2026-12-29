"""Playwright MCP configuration, browser discovery, login launcher, and preflight checks (both AI engines)."""

from __future__ import annotations

import glob
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from typing import Any
import urllib.request

from core import engine as ai

DEFAULT_CDP_PORT = 9333

DEFAULT_BROWSER_CANDIDATES: tuple[str, ...] = (
    "/usr/bin/brave",
    str(Path.home() / ".local/bin/brave-browser"),
    "/usr/bin/chromium",
    "/usr/bin/google-chrome",
)

DEFAULT_LOGIN_URLS: tuple[str, ...] = (
    "https://www.linkedin.com/login",
    "https://www.kariyer.net/aday/giris",
)


def get_profile_dir(root_dir: Path) -> Path:
    """Return the persistent Chromium/Brave user-data-dir path."""
    return Path(root_dir).resolve() / "data" / "browser_profile"


def get_mcp_config_path(root_dir: Path) -> Path:
    """Return the generated Playwright MCP config JSON path."""
    return Path(root_dir).resolve() / "data" / "playwright_mcp_config.json"


def _is_executable_file(path_str: str) -> bool:
    if not path_str:
        return False
    p = Path(path_str).expanduser()
    return p.is_file() and os.access(p, os.X_OK)


def find_browser_executable(preferred: str = "/usr/bin/brave") -> str | None:
    """Locate an installed Chromium-family browser or Playwright's cached Chromium."""
    candidates: list[str] = []
    if preferred:
        candidates.append(preferred)
        resolved_cmd = shutil.which(preferred)
        if resolved_cmd:
            candidates.append(resolved_cmd)

    candidates.extend(DEFAULT_BROWSER_CANDIDATES)

    for cand in candidates:
        if _is_executable_file(cand):
            return str(Path(cand).expanduser().resolve())

    # Check Playwright's cached Chromium builds (newest revision first)
    cache_root = Path.home() / ".cache" / "ms-playwright"
    patterns = (
        str(cache_root / "chromium-*" / "chrome-linux" / "chrome"),
        str(cache_root / "chromium-*" / "chrome-linux64" / "chrome"),
    )
    pw_matches: list[str] = []
    for pattern in patterns:
        pw_matches.extend(glob.glob(pattern))
    for match in sorted(set(pw_matches), reverse=True):
        if _is_executable_file(match):
            return str(Path(match).resolve())

    return None


def is_profile_locked(profile_dir: Path) -> tuple[bool, str]:
    """Check whether Chromium's SingletonLock in profile_dir is actively held by a live PID."""
    lock_path = Path(profile_dir) / "SingletonLock"
    if not os.path.lexists(lock_path):
        return False, ""

    if lock_path.is_symlink():
        try:
            target = os.readlink(lock_path)
        except OSError:
            return True, "Browser profile lockfile exists and could not be inspected."

        # Chromium writes "<hostname>-<pid>" as the symlink target on Linux.
        if "-" in target:
            pid_str = target.rsplit("-", 1)[-1]
            if pid_str.isdigit():
                pid = int(pid_str)
                try:
                    os.kill(pid, 0)
                    return True, f"Browser profile is currently held by active PID {pid} ({target})."
                except ProcessLookupError:
                    # Stale symlink left after an unclean browser exit; Chromium cleans it on launch.
                    return False, ""
                except PermissionError:
                    return True, f"Browser profile is held by PID {pid} ({target})."
        return True, f"Browser profile lockfile exists ({target})."

    return True, "Browser profile SingletonLock is present."


def _atomic_write_json(path: Path, payload: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    data = json.dumps(payload, indent=2, ensure_ascii=False) + "\n"
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".tmp", dir=str(path.parent))
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(data)
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp_name, path)
    except Exception:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def detect_cdp_endpoint(port: int = DEFAULT_CDP_PORT, timeout: float = 0.5) -> str | None:
    """Return `http://127.0.0.1:<port>` if a live Chromium/Brave CDP endpoint responds."""
    url = f"http://127.0.0.1:{int(port)}/json/version"
    try:
        with urllib.request.urlopen(url, timeout=timeout) as resp:
            if resp.status == 200:
                data = json.loads(resp.read().decode("utf-8", errors="replace"))
                if isinstance(data, dict) and data.get("webSocketDebuggerUrl"):
                    return f"http://127.0.0.1:{int(port)}"
    except Exception:
        return None
    return None


def playwright_mcp_server(
    root_dir: Path,
    browser_exe: str | None,
    screenshot_dir: Path,
    headless: bool = False,
    cdp_endpoint: str | None = None,
) -> dict[str, Any]:
    """The `@playwright/mcp@latest` server entry (command and args), shared by both AI engines."""
    root = Path(root_dir).resolve()
    profile_dir = get_profile_dir(root)
    profile_dir.mkdir(parents=True, exist_ok=True)

    shot_dir = Path(screenshot_dir).resolve()
    shot_dir.mkdir(parents=True, exist_ok=True)

    args: list[str] = [
        "-y",
        "@playwright/mcp@latest",
        "--caps",
        "vision",
        "--snapshot-boxes",
        "--output-dir",
        str(shot_dir),
        "--viewport-size",
        "1366x900",
        "--image-responses",
        "allow",
    ]
    if cdp_endpoint:
        # Attach live to the already-open authenticated Brave/Chromium login browser (zero lock conflict!)
        args.extend(["--cdp-endpoint", str(cdp_endpoint)])
    else:
        args.extend(["--user-data-dir", str(profile_dir)])
        if browser_exe:
            args.extend(["--executable-path", str(Path(browser_exe).expanduser().resolve())])
        if headless:
            args.append("--headless")
    return {"command": "npx", "args": args}


def write_playwright_mcp_config(
    root_dir: Path,
    browser_exe: str | None,
    screenshot_dir: Path,
    headless: bool = False,
    cdp_endpoint: str | None = None,
) -> Path:
    """Write `<root_dir>/data/playwright_mcp_config.json` for `@playwright/mcp@latest`."""
    server = playwright_mcp_server(root_dir, browser_exe, screenshot_dir, headless=headless, cdp_endpoint=cdp_endpoint)
    config_payload: dict[str, Any] = {"mcpServers": {"playwright": server}}

    config_path = get_mcp_config_path(Path(root_dir).resolve())
    _atomic_write_json(config_path, config_payload)
    return config_path


def launch_login_browser(
    root_dir: Path,
    preferred_browser: str = "/usr/bin/brave",
    urls: list[str] | None = None,
) -> dict[str, Any]:
    """Launch a detached visible browser with the persistent profile for one-time portal login."""
    root = Path(root_dir).resolve()
    profile_dir = get_profile_dir(root)
    profile_dir.mkdir(parents=True, exist_ok=True)

    locked, lock_reason = is_profile_locked(profile_dir)
    if locked:
        return {
            "ok": False,
            "locked": True,
            "profile_dir": str(profile_dir),
            "error": (
                f"{lock_reason} Close the existing browser/automation session before opening "
                "the login browser."
            ),
        }

    browser_exe = find_browser_executable(preferred_browser)
    if not browser_exe:
        return {
            "ok": False,
            "locked": False,
            "profile_dir": str(profile_dir),
            "error": "No Brave/Chromium browser executable found on this machine.",
        }

    # Only web addresses: anything else (such as "--gpu-launcher=...") would reach the browser as a switch.
    target_urls = [
        u.strip() for u in (urls or list(DEFAULT_LOGIN_URLS))
        if isinstance(u, str) and u.strip().lower().startswith(("http://", "https://"))
    ]
    if not target_urls:
        target_urls = list(DEFAULT_LOGIN_URLS)

    cmd = [
        browser_exe,
        f"--user-data-dir={profile_dir}",
        f"--remote-debugging-port={DEFAULT_CDP_PORT}",
        "--remote-debugging-address=127.0.0.1",
        "--remote-allow-origins=*",
        "--no-first-run",
        "--no-default-browser-check",
        *target_urls,
    ]
    try:
        proc = subprocess.Popen(
            cmd,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
    except Exception as exc:
        return {
            "ok": False,
            "locked": False,
            "browser": browser_exe,
            "profile_dir": str(profile_dir),
            "error": f"Failed to launch login browser: {exc}",
        }

    return {
        "ok": True,
        "locked": False,
        "pid": proc.pid,
        "browser": browser_exe,
        "profile_dir": str(profile_dir),
        "urls": target_urls,
    }


def _collect_profile_cvs(profile: dict[str, Any]) -> list[str]:
    paths: list[str] = []
    seen: set[str] = set()

    def _add(val: Any) -> None:
        if isinstance(val, str) and val.strip() and val not in seen:
            seen.add(val)
            paths.append(val)

    _add(profile.get("master_cv"))
    cvs = profile.get("cvs")
    if isinstance(cvs, dict):
        for tier_val in cvs.values():
            if isinstance(tier_val, dict):
                for p in tier_val.values():
                    _add(p)
            else:
                _add(tier_val)
    return paths


def _profile_has_cookies(profile_dir: Path) -> bool:
    if not profile_dir.is_dir():
        return False
    cookie_candidates = (
        profile_dir / "Default" / "Cookies",
        profile_dir / "Default" / "Network" / "Cookies",
        profile_dir / "Profile 1" / "Cookies",
        profile_dir / "Profile 1" / "Network" / "Cookies",
    )
    for cpath in cookie_candidates:
        try:
            if cpath.is_file() and cpath.stat().st_size > 0:
                return True
        except OSError:
            continue
    return False


def preflight_check(
    root_dir: Path,
    profile: dict[str, Any],
    preferred_browser: str = "/usr/bin/brave",
    automation_cfg: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Verify the AI engine (Claude Code or Antigravity), npx, browser binary, profile cookies and CV PDFs."""
    root = Path(root_dir).resolve()
    engine = ai.engine_status(automation_cfg or {})
    claude_path = ai.find_binary(ai.CLAUDE)
    npx_path = shutil.which("npx")
    browser_path = find_browser_executable(preferred_browser)

    profile_dir = get_profile_dir(root)
    profile_exists = profile_dir.is_dir()
    has_cookies = _profile_has_cookies(profile_dir)
    locked, lock_reason = is_profile_locked(profile_dir)
    cdp_endpoint = detect_cdp_endpoint()

    cv_paths = _collect_profile_cvs(profile if isinstance(profile, dict) else {})
    missing_cvs = [p for p in cv_paths if not Path(p).is_file()]
    existing_cvs = len(cv_paths) - len(missing_cvs)
    cvs_ok = len(cv_paths) > 0 and len(missing_cvs) == 0

    warnings: list[str] = list(engine["warnings"])
    if not npx_path:
        warnings.append("`npx` binary not found in PATH (required for @playwright/mcp).")
    if not browser_path:
        warnings.append("No Brave or Chromium executable found.")
    if not has_cookies:
        warnings.append(
            "Persistent browser profile has no saved session cookies yet — open the Login Browser "
            "and sign in to LinkedIn and Kariyer.net once."
        )
    if locked and not cdp_endpoint:
        warnings.append(
            f"{lock_reason} Close that Brave window and re-open it via 'Login Browser' (which enables live CDP attach on port {DEFAULT_CDP_PORT}) — OR leave it closed for Playwright MCP to launch automatically."
        )
    if missing_cvs:
        warnings.append(f"{len(missing_cvs)} configured CV PDF file(s) missing on disk.")

    ready = bool(engine["ok"] and npx_path and browser_path and cvs_ok)
    return {
        "ready": ready,
        "engine": engine,
        "claude": {"ok": bool(claude_path), "path": claude_path or ""},
        "npx": {"ok": bool(npx_path), "path": npx_path or ""},
        "browser": {"ok": bool(browser_path), "path": browser_path or ""},
        "cdp": {"active": bool(cdp_endpoint), "endpoint": cdp_endpoint or ""},
        "browser_profile": {
            "exists": profile_exists,
            "has_cookies": has_cookies,
            "locked": locked and not bool(cdp_endpoint),
            "lock_reason": "" if cdp_endpoint else lock_reason,
            "path": str(profile_dir),
        },
        "cvs": {
            "ok": cvs_ok,
            "total": len(cv_paths),
            "existing": existing_cvs,
            "missing": missing_cvs,
        },
        "warnings": warnings,
    }
