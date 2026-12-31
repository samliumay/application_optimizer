# AI engines

The app can use either of two command-line agents. They do the same jobs: text calls (CV reading, match notes, answers, NATO texts) and the browser worker that fills in applications through Playwright.

| | Claude Code | Antigravity |
| --- | --- | --- |
| Command | `claude` | `agy` (1.6 or newer) |
| Sign in | run `claude` once | run `agy` once |
| Default model | `sonnet` (`model` in the config) | `gemini-4-neon-medium` (`agy_model` in the config) |
| Chrome extension engine (`--chrome`) | yes | no: use the Playwright browser |

## Choosing the engine

- **Web page:** *Auto-Apply > Settings > AI engine*. *Automatic* uses Claude Code when it is installed, else Antigravity. The line under the picker shows the engine in use, its model, whether `agy` is signed in and how much quota is left.
- **Command line:** `giga engine antigravity`, `giga engine claude` or `giga engine auto`. Add `--model gemini-4-carbon-medium` to change the Antigravity model (`agy models` lists them; `--model ""` goes back to the default). `giga engine` alone shows the current state. (It replaces the Python version's `python3 cli.py engine ...`.)
- **File:** `config/automation.json` holds the choice:

  ```json
  {"ai_engine": "antigravity", "agy_model": "gemini-4-neon-medium"}
  ```

  `agy_text_model` sets a different model for the text calls only. If the picked engine is not installed, the other one is used and the page says so.

Claude Code's model names map to Antigravity like this when `agy_model` is not set: `sonnet` to `gemini-4-neon-medium`, `opus` to `gemini-4-neon-high`, `haiku` to `gemini-helium-medium`.

## How the browser worker is locked down

The browser worker may use the Playwright MCP tools and nothing else: no terminal, no reading or writing files, no web search or URL fetching, no other MCP servers.

**Claude Code:** `--strict-mcp-config` with only the Playwright server, `--tools ""` (no built-in tools), `--allowedTools mcp__playwright__*` and `--permission-mode dontAsk` (everything else is denied), `--no-session-persistence`.

**Antigravity** has no switch that removes its built-in tools, so each run is locked down in three layers. All of it is per session; the app never changes your global `agy` settings or MCP servers.

1. **Session settings** (`agy --settings`, never saved): default execution mode (not `auto`), and deny rules for `command(*)`, `read_file(*)`, `write_file(*)`, `read_url(*)`, every MCP server in your global `~/.gemini/config/mcp_config.json`, and Playwright's `browser_run_code_unsafe`. The only allow rules are `mcp(playwright/*)` and `execute_url(*)`, because Antigravity checks Playwright's page navigation against `execute_url`. Deny rules win over every allow rule, including your own global ones. `--sandbox` keeps the terminal sandbox on as well.
2. **A PreToolUse hook** in the run folder's `.agents/hooks.json`: the app's own binary, run as `<exe> agy-guard browser` (or `<exe> agy-guard none` for text calls), where `<exe>` is the running `giga` binary or the desktop app's binary (for the desktop AppImage, the AppImage file itself, so its own start-up sets up its libraries). Both answer `agy-guard` first thing in `main()`, before any config, log or window, and print the decision on stdout. (The Python version ran `python3 -I core/agy_guard.py browser`.) It denies every tool call except `call_mcp_tool` on the `playwright` server, which covers Antigravity's own browser, web search, subagents, scheduling and anything added in later versions. Anything it cannot parse is denied. It also refuses to open Google account pages (account, passwords, Takeout, Drive, contacts) and any part of Gmail other than the inbox and search, so a page that tricks the worker cannot reach Gmail's settings or forwarding. On Claude Code, while `email_codes` is on, the same check runs as a PreToolUse hook (`<exe> agy-guard claude`, given with `--settings`) on Playwright's `browser_navigate` and `browser_tabs`. It only ever refuses those Google pages, and says nothing otherwise, so the call goes on through Claude Code's own checks. Neither hook sees clicks inside Gmail, so there the prompt's rules are the only check.
3. **A tripwire:** the app reads `agy`'s event stream and kills the whole process group if a tool other than those ever completes. The run then fails with `SECURITY STOP`.

Headless `agy` also turns every approval prompt into a denial, so nothing waits for a click.

The Playwright server is the same as with Claude Code (`npx @playwright/mcp@latest`, your Brave or Chromium, the app's own browser profile in `data/browser_profile`). It is declared in the run folder's `.agents/mcp_config.json`, which only that session reads. The `.agents` folder is removed when the run ends.

The prompt goes to `agy` on stdin (`--input-format stream-json`), never on the command line, and the saved conversation is deleted after each call (`agy conversations clean`). Set `"agy_keep_conversations": true` to keep them.

**Text calls** get no tools at all on either engine. On Claude Code they run with `--tools ""`, `--strict-mcp-config` (none of your own MCP servers), `--permission-mode dontAsk` and `--no-session-persistence`. On Antigravity they run in an empty temporary folder with deny rules for every tool and the guard hook in deny-all mode.

The Chrome extension worker (`--chrome`, Claude Code only) also runs with `--strict-mcp-config`, which keeps the built-in Claude in Chrome server and leaves out your own MCP servers.

In the code (`rust/crates/giga-engine/src/`): the browser worker's runner for each engine is in `browser.rs`; the Antigravity session files, the guard hook setup and the tripwire are in `agy.rs`; the hook itself is `guard.rs`; starting each engine in its own process group, Stop and timeouts are in `process.rs`; usage limits are in `limits.rs`. The Python version had them in `core/browser_worker.py`, `core/engine.py` and `core/agy_guard.py`.

## Usage limits

When a run stops because the limit is used up, auto-apply waits until the reset time and then continues with the same job instead of failing job after job.

- Claude Code: the time comes from messages like `You've hit your limit · resets 2am (Europe/Istanbul)`.
- Antigravity: the time comes from the message (`Resets 2027-01-02T11:30:40Z`, `Resets in 2h 5m`, `out of quota until ...`). If the message has none, the app reads `agy usage` and waits for the used-up window of the model's quota group to reset. Without either it tries again after 30 minutes.

## What is different on Antigravity

- The Chrome extension engine (`--chrome`) has no Antigravity counterpart. Runs that ask for it fail with a clear message.
- Your global MCP servers still start with each `agy` session (their tools are denied).
- Each call starts a new `agy` process, which takes a few seconds longer than Claude Code. Text calls get an extra minute before they time out.
