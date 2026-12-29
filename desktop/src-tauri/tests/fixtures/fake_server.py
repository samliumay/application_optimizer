"""A stand-in for app.py in the Rust tests: same arguments, same secret header, chosen behaviour.

FAKE_MODE: serve | slow_start | exit | silent | with_child | ignore_term. FAKE_DIR: where to write
child.pid (with_child).
"""

import json
import os
import signal
import subprocess
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

MODE = os.environ.get("FAKE_MODE", "serve")
TOKEN = os.environ.pop("APPLICATION_OPTIMIZER_TOKEN", "")
PORT = int(sys.argv[sys.argv.index("--port") + 1])


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if TOKEN and self.headers.get("X-Desktop-Token") != TOKEN:
            self.send_response(403)
            self.end_headers()
            return
        body = json.dumps({"autopilot": {"enabled": False}, "running": False}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


if MODE == "exit":
    print("ModuleNotFoundError: No module named 'core'", file=sys.stderr, flush=True)
    sys.exit(3)
if MODE == "silent":
    time.sleep(600)
if MODE == "slow_start":
    time.sleep(0.7)
if MODE == "ignore_term":
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
if MODE == "with_child":
    child = subprocess.Popen(["sleep", "300"])
    Path(os.environ["FAKE_DIR"], "child.pid").write_text(str(child.pid))

print(f"fake server on {PORT}", flush=True)
ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
