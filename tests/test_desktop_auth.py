"""The desktop app's per-launch secret (desktop_auth.py, used by app.py when the desktop app starts it)."""

from __future__ import annotations

from http.server import ThreadingHTTPServer
from pathlib import Path
import sys
import threading
import unittest
from urllib.error import HTTPError
from urllib.request import HTTPRedirectHandler, Request, build_opener

ROOT_DIR = Path(__file__).resolve().parent.parent
if str(ROOT_DIR) not in sys.path:
    sys.path.insert(0, str(ROOT_DIR))

import app as web_app
from desktop_auth import COOKIE, ENV_VAR, HEADER, SESSION_PATH, DesktopAuth, guard

SECRET = "a" * 64


class _NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):  # type: ignore[no-untyped-def]
        return None  # keep the 303 so the test can read it


class TestFromEnv(unittest.TestCase):
    def test_off_without_the_variable(self) -> None:
        self.assertIsNone(DesktopAuth.from_env({}))
        self.assertIsNone(DesktopAuth.from_env({ENV_VAR: "  "}))

    def test_takes_the_secret_out_of_the_environment(self) -> None:
        env = {ENV_VAR: SECRET, "OTHER": "1"}
        self.assertIsNotNone(DesktopAuth.from_env(env))
        self.assertEqual(env, {"OTHER": "1"})  # child processes do not inherit it

    def test_refuses_a_short_secret(self) -> None:
        with self.assertRaises(ValueError):
            DesktopAuth.from_env({ENV_VAR: "short"})


class TestGuardedServer(unittest.TestCase):
    """The real request handler from app.py, wrapped the way main() wraps it."""

    @classmethod
    def setUpClass(cls) -> None:
        handler = guard(web_app.OptimizerHandler, DesktopAuth(SECRET))
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        cls.base = f"http://127.0.0.1:{cls.server.server_address[1]}"
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join(timeout=3)

    def _open(self, path: str, method: str = "GET", headers: dict[str, str] | None = None) -> tuple[int, dict[str, str]]:
        data = b"{}" if method == "POST" else None
        req = Request(self.base + path, data=data, method=method, headers=headers or {})
        try:
            with build_opener(_NoRedirect).open(req, timeout=10) as resp:
                return resp.status, dict(resp.headers.items())
        except HTTPError as err:
            try:
                return err.code, dict(err.headers.items())
            finally:
                err.close()

    def test_refuses_requests_without_the_secret(self) -> None:
        self.assertEqual(self._open("/")[0], 403)
        self.assertEqual(self._open("/api/stats")[0], 403)
        self.assertEqual(self._open("/api/auto/stop-queue", method="POST")[0], 403)
        self.assertEqual(self._open("/api/stats", headers={HEADER: "b" * 64})[0], 403)
        self.assertEqual(self._open("/api/stats", headers={"Cookie": f"{COOKIE}={'b' * 64}"})[0], 403)

    def test_header_or_cookie_lets_the_request_through(self) -> None:
        self.assertEqual(self._open("/api/stats", headers={HEADER: SECRET})[0], 200)
        self.assertEqual(self._open("/", headers={"Cookie": f"other=1; {COOKIE}={SECRET}"})[0], 200)

    def test_session_link_sets_the_cookie_and_goes_home(self) -> None:
        status, headers = self._open(f"{SESSION_PATH}?token={SECRET}")
        self.assertEqual(status, 303)
        self.assertEqual(headers["Location"], "/")
        cookie = headers["Set-Cookie"]
        self.assertIn(f"{COOKIE}={SECRET}", cookie)
        self.assertIn("HttpOnly", cookie)
        self.assertIn("SameSite=Strict", cookie)
        self.assertEqual(headers["Cache-Control"], "no-store")

    def test_session_link_with_a_wrong_secret_sets_nothing(self) -> None:
        status, headers = self._open(f"{SESSION_PATH}?token={'b' * 64}")
        self.assertEqual(status, 403)
        self.assertNotIn("Set-Cookie", headers)
        self.assertEqual(self._open(SESSION_PATH)[0], 403)

    def test_still_refuses_other_websites(self) -> None:
        status, _ = self._open("/api/stats", headers={HEADER: SECRET, "Origin": "https://evil.example"})
        self.assertEqual(status, 403)
        # The session link too: another site cannot even try secrets through the user's browser.
        status, headers = self._open(f"{SESSION_PATH}?token={SECRET}", headers={"Origin": "https://evil.example"})
        self.assertEqual(status, 403)
        self.assertNotIn("Set-Cookie", headers)
        status, _ = self._open(f"{SESSION_PATH}?token={SECRET}", headers={"Host": "evil.example"})
        self.assertEqual(status, 403)

    def test_other_methods_are_not_answered(self) -> None:
        for method in ("HEAD", "PUT", "DELETE", "OPTIONS", "PATCH"):
            self.assertEqual(self._open("/api/stats", method=method)[0], 501, method)

    def test_routes_are_unchanged(self) -> None:
        # The secret is a wrapper: no route is added to or removed from the server's tables.
        self.assertNotIn(SESSION_PATH, web_app.GET_ROUTES)
        self.assertNotIn(SESSION_PATH, web_app.POST_ROUTES)


class TestEveryMethodIsGuarded(unittest.TestCase):
    """A method the handler gains later (here PUT and HEAD) needs the secret too."""

    def test_methods_added_to_the_handler_are_guarded(self) -> None:
        class WithMoreMethods(web_app.OptimizerHandler):
            def do_PUT(self) -> None:
                self._send_json({"ok": True})

            def do_HEAD(self) -> None:
                self._send_bytes(b"", "text/plain")

        server = ThreadingHTTPServer(("127.0.0.1", 0), guard(WithMoreMethods, DesktopAuth(SECRET)))
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{server.server_address[1]}"

        def status(method: str, headers: dict[str, str]) -> int:
            req = Request(base + "/api/stats", data=b"{}" if method == "PUT" else None, method=method, headers=headers)
            try:
                with build_opener(_NoRedirect).open(req, timeout=10) as resp:
                    return resp.status
            except HTTPError as err:
                err.close()
                return err.code

        try:
            for method in ("PUT", "HEAD"):
                self.assertEqual(status(method, {}), 403, method)
                self.assertEqual(status(method, {HEADER: SECRET}), 200, method)
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=3)


if __name__ == "__main__":
    unittest.main()
