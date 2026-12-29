"""PreToolUse hook for Antigravity sessions started by Application Optimizer.

    python3 -I agy_guard.py browser   # only the Playwright MCP browser tools may run
    python3 -I agy_guard.py none      # no tool may run (text-only helper calls)

Reads the hook payload on stdin and prints a decision on stdout. Anything unexpected is denied.
Standard library only, no imports from the app, so it runs the same under `python3 -I`.
"""

from __future__ import annotations

import json
import sys

PLAYWRIGHT_SERVER = "playwright"
BLOCKED_PLAYWRIGHT_TOOLS = {"browser_run_code_unsafe"}


def decide(payload: object, mode: str) -> dict[str, str]:
    """The hook answer for one tool call: allow only call_mcp_tool on the playwright server in browser mode, deny everything else."""
    call = payload.get("toolCall") if isinstance(payload, dict) else None
    call = call if isinstance(call, dict) else {}
    args = call.get("args") if isinstance(call.get("args"), dict) else {}
    tool = str(args.get("ToolName") or "")
    if (
        mode == "browser"
        and call.get("name") == "call_mcp_tool"
        and args.get("ServerName") == PLAYWRIGHT_SERVER
        and tool
        and tool not in BLOCKED_PLAYWRIGHT_TOOLS
    ):
        # "allow" passes the call on to Antigravity's own permission rules, which still apply.
        return {"decision": "allow"}
    if mode == "browser":
        reason = "Only the Playwright MCP browser tools (call_mcp_tool on the playwright server) are allowed in this session."
    else:
        reason = "No tools are allowed in this session. Answer with text only."
    return {"decision": "deny", "reason": reason}


def main() -> None:
    """Read the payload from stdin and print the decision. Anything that goes wrong is a deny."""
    mode = sys.argv[1] if len(sys.argv) > 1 else "none"
    try:
        payload = json.loads(sys.stdin.read() or "{}")
        answer = decide(payload, mode)
    except BaseException:  # noqa: BLE001 - a broken payload must never let a tool through
        answer = {"decision": "deny", "reason": "The tool call could not be checked."}
    sys.stdout.write(json.dumps(answer))
    sys.stdout.flush()


if __name__ == "__main__":
    main()
