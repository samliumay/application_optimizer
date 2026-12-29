"""The desktop app's per-launch secret (off unless the desktop app started this server).

When `python3 app.py` runs by hand nothing here is used. The server's own checks
(`OptimizerHandler._is_local_request`: a loopback client, a local Host, no foreign Origin) already
stop other computers, DNS rebinding and other websites. They do not stop another program on this
computer, including one run by another user account, since every account shares 127.0.0.1.

So the desktop app (`desktop/`) starts the server with a random secret in the
APPLICATION_OPTIMIZER_TOKEN environment variable, and from then on a request must also carry it:

* the desktop window opens `/desktop/session?token=<secret>` once; the answer stores the secret in a
  cookie the page's scripts cannot read (HttpOnly) and sends the window on to `/`;
* the desktop app itself sends it in the `X-Desktop-Token` header (readiness and tray checks).
"""

from __future__ import annotations

from collections.abc import MutableMapping
from http.cookies import CookieError, SimpleCookie
import hmac
import os
from typing import Any
from urllib.parse import parse_qs, urlparse

ENV_VAR = "APPLICATION_OPTIMIZER_TOKEN"
COOKIE = "ao_desktop"
HEADER = "X-Desktop-Token"
SESSION_PATH = "/desktop/session"
MIN_LENGTH = 32  # the desktop app sends 64 hex characters


class DesktopAuth:
    """Checks requests against the secret the desktop app chose for this launch."""

    def __init__(self, token: str) -> None:
        if len(token) < MIN_LENGTH:
            raise ValueError(f"{ENV_VAR} must be at least {MIN_LENGTH} characters long.")
        self._token = token

    @classmethod
    def from_env(cls, environ: MutableMapping[str, str] = os.environ) -> DesktopAuth | None:
        """Takes the secret out of the environment, so the AI engine and the browser never inherit it."""
        token = environ.pop(ENV_VAR, "").strip()
        return cls(token) if token else None

    def _matches(self, sent: str | None) -> bool:
        return bool(sent) and hmac.compare_digest(str(sent).encode(), self._token.encode())

    def allows(self, headers: Any) -> bool:
        """True if the request carries the secret in the header or in the session cookie."""
        if self._matches(headers.get(HEADER)):
            return True
        try:
            morsel = SimpleCookie(headers.get("Cookie") or "").get(COOKIE)
        except CookieError:
            return False
        return morsel is not None and self._matches(morsel.value)

    def open_session(self, path: str) -> tuple[int, dict[str, str]]:
        """The answer to `/desktop/session?token=...`: the cookie and a redirect home, or 403."""
        sent = parse_qs(urlparse(path).query).get("token", [""])[0]
        headers = {"Cache-Control": "no-store", "Referrer-Policy": "no-referrer"}
        if not self._matches(sent):
            return 403, headers
        headers["Set-Cookie"] = f"{COOKIE}={self._token}; Path=/; HttpOnly; SameSite=Strict"
        headers["Location"] = "/"
        return 303, headers


def guard(handler_class: type, auth: DesktopAuth) -> type:
    """A copy of the request handler that answers only requests carrying the secret.

    Every `do_<METHOD>` the handler has is wrapped, not only GET and POST, so a method added to the
    handler later is guarded too. Methods it does not have stay unanswered (501), as before.
    """

    class DesktopHandler(handler_class):  # type: ignore[misc, valid-type]
        def _desktop_allowed(self) -> bool:
            if not self._is_local_request():  # the server's own checks come first
                self._send_json({"error": "Forbidden"}, status=403)
                return False
            if urlparse(self.path).path == SESSION_PATH and self.command == "GET":
                status, headers = auth.open_session(self.path)
                self._send_bytes(b"", "text/plain; charset=utf-8", status=status, extra_headers=headers)
                return False
            if auth.allows(self.headers):
                return True
            self._send_json({"error": "Forbidden"}, status=403)
            return False

    def _guarded(method: Any) -> Any:
        def checked(self: Any) -> None:
            if self._desktop_allowed():
                method(self)

        checked.__name__ = method.__name__
        return checked

    for name in dir(handler_class):
        if name.startswith("do_") and callable(getattr(handler_class, name)):
            setattr(DesktopHandler, name, _guarded(getattr(handler_class, name)))

    DesktopHandler.__name__ = f"Desktop{handler_class.__name__}"
    return DesktopHandler
