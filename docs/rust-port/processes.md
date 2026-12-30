# External processes, network calls, threads and locks

## Environment of every child

* Python: children inherit `os.environ` (the desktop secret was popped from it at start).
* Rust: every child gets a `giga_core::childenv::ChildEnv`, built once at start from the process
  environment: inside an AppImage, `$APPDIR` entries are removed from path lists and variables
  pointing into `$APPDIR` are dropped (moved here from `desktop/src-tauri/src/child_env.rs`, because the
  server now runs inside the desktop process); `APPLICATION_OPTIMIZER_TOKEN` is never passed on.
  Programs are looked up on that environment's `PATH` (`shutil.which` → `ChildEnv::which`).
* "Own process group" below is Python's `start_new_session=True` (`setsid`); Rust:
  `CommandExt::process_group(0)` or `pre_exec(setsid)`. Killing a group is `killpg(pid, SIGTERM)`, wait 5 s,
  `killpg(pid, SIGKILL)`, wait 5 s (`engine.kill_group`, `ProcessSlot.terminate`).
* New in Rust (the server is no longer a separate process the desktop can kill as a group): engine
  workers also get `prctl(PR_SET_PDEATHSIG, SIGTERM)` on Linux, so a crashed desktop app does not leave
  a worker applying alone. The thread that starts the child must wait for it (it does). The signal
  reaches only the engine, not the rest of its group (`npx @playwright/mcp`, the browser driver), so each
  engine child also gets a group guard: `/bin/sh` in its own session with `PR_SET_PDEATHSIG(SIGURG)`
  (a shell ignores SIGURG until its trap is set) that also checks once a second that the app is alive.
  When the app dies (even `kill -9`) it ends the whole group (SIGTERM, SIGKILL 5 s later), as the Python
  server's SIGTERM handler did when the desktop shell died; it exits by itself once the group is gone.
  A browser that Playwright starts in a group of its own is closed by Playwright when it gets SIGTERM.

## The browser worker on Claude Code (`browser_worker.ClaudeCodeRunner`)

```
claude -p --model <cfg.model or "sonnet">
       --mcp-config <root>/data/playwright_mcp_config.json --strict-mcp-config
       --tools "" --allowedTools "mcp__playwright__*" --permission-mode dontAsk --no-session-persistence
```
* Chrome extension engine (`engine == "chrome"`): `--chrome --strict-mcp-config` instead of the two
  `--mcp-config` arguments, and `--allowedTools "mcp__claude-in-chrome__*"`. Never `bypassPermissions`.
* `claude` from `PATH`, else `/usr/bin/claude`; missing → `RuntimeError("`claude` CLI not found in PATH.")`.
* stdin: the prompt (never on the command line); stdout/stderr captured; cwd: the run folder
  (`data/screenshots/run_<id>/`, `discover/` or `profile/`): Playwright only reads and uploads below it.
* Own process group; registered in the `ProcessSlot` (Stop can end it).
* Timeout: `int(timeout or cfg.apply_timeout_seconds or 420)`; callers pass discovery
  `discover_timeout_seconds or 240` (career pages at least 600), profile check 600, profile fill
  `min(1800, 240 + 120 * len(changes))`. On timeout: `slot.terminate()`, read what is left for 3 s,
  return exit code **124** and stderr + `"\nTimed out after <T>s waiting for Claude browser worker."`.
* Before each run `data/playwright_mcp_config.json` is written: `{"mcpServers": {"playwright": <server>}}`.

## The Playwright MCP server entry (`mcp_config.playwright_mcp_server`)

```json
{"command": "npx", "args": ["-y", "@playwright/mcp@latest", "--caps", "vision", "--snapshot-boxes",
  "--output-dir", "<run folder, resolved>", "--viewport-size", "1366x900", "--image-responses", "allow",
  "--cdp-endpoint", "http://127.0.0.1:9333"]}
```
Without a live login browser: `--user-data-dir <root>/data/browser_profile` (resolved),
`--executable-path <browser, resolved>` when found, `--headless` when `cfg.headless`, instead of
`--cdp-endpoint`. Antigravity's entry leaves out `--snapshot-boxes`. Creates the profile and run folders.
Started by the engine, not by the app.

## The browser worker on Antigravity (`AntigravityRunner`, `core/engine.py`)

1. Refuses `engine == "chrome"`: `RuntimeError("The Chrome extension engine needs Claude Code. With
   Antigravity, use the Playwright browser.")`. `agy` from `PATH`, else `~/.local/bin/agy`,
   `~/.agy/bin/agy`, `/usr/local/bin/agy`, `/usr/bin/agy`, `/opt/homebrew/bin/agy`.
2. Writes `<run folder>/.agents/`:
   * `hooks.json`: `{"application-optimizer-guard": {"PreToolUse": [{"matcher": "*", "hooks":
     [{"type": "command", "command": "<guard command> browser", "timeout": 15}]}]}}`. Python's command is
     `shlex.quote(sys.executable) -I <core/agy_guard.py> browser`; **Rust's is
     `shlex.quote(<current exe>) agy-guard browser`** (the `giga` binary or the desktop binary, both of
     which answer `agy-guard` before anything else).
   * `mcp_config.json`: `{"mcpServers": {"playwright": <server entry above, without --snapshot-boxes>}}`.
   * `agy_settings.json`:
     ```json
     {"agentMode": "", "toolPermission": "request-review", "enableTerminalSandbox": true,
      "allowNonWorkspaceAccess": false,
      "permissions": {"allow": ["mcp(playwright/*)", "execute_url(*)"], "ask": [],
                      "deny": ["command(*)", "read_file(*)", "write_file(*)", "read_url(*)",
                               "mcp(playwright/browser_run_code_unsafe)", "mcp(<each global server>/*)"]}}
     ```
     Global servers: the names in `~/.gemini/config/mcp_config.json` `mcpServers` matching `[\w.-]+`,
     sorted, without `playwright` (only names are read). Text calls: `allow: []`, deny adds
     `execute_url(*)` and `mcp(*)`.
3. Runs, in its own process group, cwd the run folder:
   ```
   agy --input-format stream-json --output-format stream-json --model <M> --sandbox
       --disable-slash-commands --settings <run>/.agents/agy_settings.json --print-timeout <max(1,T)>s
   ```
   stdin: `{"event": "user", "message": {"content": AGY_BROWSER_PREAMBLE + prompt}}\n` (Python JSON,
   `ensure_ascii=False`), then closed. Wall-clock limit `T + 30` s. `M` = `agy_model(cfg, cfg.model)`.
4. **Tripwire**: each stdout line is parsed as an event; a `step_update` whose step is a finished
   (`state == "DONE"`) `tool` step, with no `error` in `tool_info`, for any tool other than
   `call_mcp_tool` on server `playwright` (and not `browser_run_code_unsafe`) is a violation: the whole
   group is killed at once and the run returns exit code **125**, stdout `""`, stderr ending in
   `SECURITY STOP: the worker used a tool it is not allowed to use (<tool>[, ...]).`
5. Afterwards (always): the slot forgets the process, `.agents/` is removed, the output is parsed
   (`parse_agy_output`), and the conversation is deleted:
   `agy conversations clean --yes <id>` (stdin/stdout/stderr null, 60 s; skipped with
   `agy_keep_conversations` or an id not matching `[0-9a-fA-F-]{8,64}`).
6. Notes appended to stderr: `[Antigravity <status or ERROR>] <error>`; timeout → exit code 124 and
   `Timed out after <T>s waiting for the Antigravity browser worker.`; stopped or failed without text →
   `agy exited with code <rc>.`

## Text calls (no tools at all)

* Claude Code (`claude_helper._run_claude_code`):
  `claude -p --model <model> --tools "" --strict-mcp-config --permission-mode dontAsk --no-session-persistence`,
  prompt on stdin, `subprocess.run(..., timeout=T)` (**not** its own process group; on timeout Python
  kills the child and the route answers 500). Non-zero exit →
  `RuntimeError("Claude CLI failed (code N): <(stderr or stdout).strip()[:400]>")`. Answer: stdout stripped.
* Antigravity (`engine.run_agy_text`): a fresh `mkdtemp(prefix="ao-agy-")` folder, `.agents/` with deny-all
  settings and the guard in `none` mode (no `mcp_config.json`), the agy command above with
  `--print-timeout <T+60>s` (agy starts slower, so text calls get a minute more), wall limit `T + 60 + 30`,
  tripwire in text mode, conversation deleted, folder removed. Errors: violations →
  `Antigravity used a tool it is not allowed to use (...); stopped.`; timeout →
  `Antigravity timed out after <T+60>s.`; failure → `Antigravity failed (code <rc>, <status or 'no
  result'>): <first 400 chars>`.
* Timeouts: `read_cv` 150 s, `suggest_cv_changes` 150 s, `analyze_fit` 90 s, `prepare_nato_application`
  180 s, `draft_answer` 90 s. Model `sonnet` (mapped to `agy_text_model`/`agy_model`/default on agy).

## The guard hook (`core/agy_guard.py` → `giga agy-guard <mode>`)

Run by agy before every tool call with the hook payload on stdin. Prints
`{"decision": "allow"}` only for `toolCall.name == "call_mcp_tool"`, `args.ServerName == "playwright"`,
non-empty `str(args.ToolName)` not in `{browser_run_code_unsafe}`, in `browser` mode. Everything else,
including unparsable input and `none` mode, prints `{"decision": "deny", "reason": "..."}`. Already
implemented in `giga_engine::guard` and pinned by golden/agy.json.

## Other programs

| Program | Exact call | When |
|---|---|---|
| `agy usage` | `[agy, "usage"]`, stdin null, capture, 20 s | sign-in check (cached 300 s when signed in, 30 s otherwise); reset time for a used-up quota |
| login browser | `[<browser>, "--user-data-dir=<root>/data/browser_profile", "--remote-debugging-port=9333", "--remote-debugging-address=127.0.0.1", "--remote-allow-origins=*", "--no-first-run", "--no-default-browser-check", *urls]`, stdout/stderr null, own session, not waited for | `/api/auto/login-browser`, `giga browser-login`; only `http(s)://` URLs are passed (default LinkedIn and Kariyer.net login pages) |
| `pdftotext` | `[<which pdftotext>, "-layout", <path>, "-"]`, capture text, 30 s | reading a CV; fewer than 100 characters or a non-zero exit → `ValueError` |
| `notify-send` | `[<which notify-send>, "-a", "Application Optimizer", title[:120], message[:400]]`, null output, own session, not waited for, errors ignored | run ends (not while the autopilot is on: one summary per round), queue ends, discovery paused |
| `npx @playwright/mcp@latest` | started by the engine from the MCP config | each browser run |

Browser lookup (`find_browser_executable(preferred)`): `preferred`, `which(preferred)`,
`/usr/bin/brave`, `~/.local/bin/brave-browser`, `/usr/bin/chromium`, `/usr/bin/google-chrome`, then
`~/.cache/ms-playwright/chromium-*/chrome-linux{,64}/chrome` newest first; the first executable file,
resolved.

Profile lock (`is_profile_locked`): `<profile>/SingletonLock` missing → free; a symlink
`<host>-<pid>` with a live pid → `Browser profile is currently held by active PID <pid> (<target>).`;
dead pid → free; permission error → `Browser profile is held by PID <pid> (<target>).`; other targets →
`Browser profile lockfile exists (<target>).`; a regular file → `Browser profile SingletonLock is present.`

## Network calls

| Call | Details |
|---|---|
| CDP probe | `GET http://127.0.0.1:9333/json/version`, 0.5 s; live if 200 and `webSocketDebuggerUrl` is set |
| Harvester (`_fetch_text`) | GET with `User-Agent: Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36`, `Accept: */*` (JSON: `application/json`), `Accept-Language: en-US,en;q=0.9`; body decoded UTF-8 with replacement |
| Lever | `https://api.lever.co/v0/postings/<slug>?mode=json`, 12 s |
| Greenhouse | `https://boards-api.greenhouse.io/v1/boards/<slug>/jobs?content=true`, 16 s |
| Ashby | `https://api.ashbyhq.com/posting-api/job-board/<slug>`, 14 s |
| LinkedIn guest | `https://www.linkedin.com/jobs-guest/jobs/api/seeMoreJobPostings/search?keywords=<quote_plus>&location=<quote_plus>&start=<0>`, 12 s, one page per query, 2.5 s between queries, stop the batch on HTTP 429 |
| UNjobnet | `https://www.unjobnet.org/jobs?organizations%5B0%5D=<quote_plus(org)>&page=<n>`, 12 s, `pages` pages |
| NATO posting | the vacancy URL, 15 s (`fetch_nato_posting`) |
| Baykar | `https://kariyer.baykartech.com/en/application/serializerProgram/?page=<n>&type=1`, 12 s, up to `max_pages` |
| Remotive | `https://remotive.com/api/remote-jobs?limit=150`, 14 s |
| Arbeitnow | `https://www.arbeitnow.com/api/job-board-api`, 14 s |

All sources run concurrently on 8 threads (`ThreadPoolExecutor(max_workers=8)`); results are merged in
completion order and sorted by score (stable). Error strings are `str(exc)` and will differ in Rust
(they are only shown in the harvest summary).

## Threads and locks (`core/auto_applier.py`)

| Item | Python | Rust (giga-autopilot) |
|---|---|---|
| `_state_lock` | `threading.Lock` around the fields the status page reads: running flags, mode, engine, current job/run, batch counters, last event, autopilot dict + on flag + phase + next cycle + blocked portals, limit-until, profile task, reading page, last discovery, the lock file handle | one `Mutex<ManagerState>` |
| `_browser_lock` | held around every worker run (`_run_claude_browser`) | `Mutex<()>` |
| `qa_file_lock` | writes to `qa_bank.json` (learned answers; the server's "About you" save) | `Mutex<()>`, exposed |
| `_stop_event` | Stop. Set by `stop_queue`, `shutdown`; cleared by `_claim` when the autopilot is off and by `start_autopilot`. Cool-downs wait on it | `giga_core::sync::Event` |
| `_wake` | the autopilot's wait between rounds; set by configure, start, stop, shutdown and by a queued run | `Event` |
| `ProcessSlot` | the running worker process; `started()` ends it at once if Stop was pressed meanwhile; `terminate()` | `giga_engine::process::ProcessSlot` |
| `CareerPageStore._lock` | read-change-write of career_pages.json | `Mutex<()>` |
| `_login_lock` / `_login_cache` | agy sign-in check cache | `giga_engine::choice::LoginCache` |
| `data/automation.lock` | `flock(LOCK_EX|LOCK_NB)` while a task holds the browser (`_claim` / `_release`) | `libc::flock` on the same file |

Threads: `autopilot` (at most one; turning off and on during a job keeps it), `auto-apply-run-<id>`,
`auto-apply-queue`, `discover-<portal>`, `career-page`, `profile-<site>`, two pipe readers per streamed
engine run, the harvester's pool of 8, and the HTTP server's thread per request (Rust: tokio's blocking
pool).

### Claim and release

`_claim(discover=False, **attrs)`: under `_state_lock`, refuse if anything runs (`BUSY_ERROR`), take
the flock (else `"Another browser automation task is already running in another window or
terminal."`), set `running` or `discover_running`, clear Stop unless the autopilot is on, set the given
fields (`mode`, `engine`, `processed_in_batch`, `max_in_batch`, `profile_task`). `_release()`: clear
the flags, current job/run, worker thread, and close the lock file. Always in a `finally`.

### One autopilot round (`_autopilot_cycle`, returns the seconds to wait)

1. Claim (busy → 5). Setup problem or browser problem (`engine path`, agy signed out, no `npx`, profile
   locked by another window) → event "`<problem>` Checking again in a minute." → 60.
2. Drain queued runs (oldest first; auto_submit ones stop at the daily cap; runs settled by another run
   meanwhile are cancelled; missing job/CV → failed). A used-up limit → wait until the reset (≥ 60).
3. If the interval has not passed (`next_cycle_at`), return the remaining time.
4. Reset blocked portals; read due career pages (each once per 24 h); refresh jobs once per interval
   (harvester, then the browser searches: every LinkedIn Easy Apply query and 2 Kariyer.net queries in
   turn, honouring `sources` and blocked portals); prepare up to 3 NATO texts; apply until done.
5. Apply until done: drain queued, stop at the daily cap / broken tracker / Stop; pick one candidate
   (`get_queue_candidates` with the autopilot settings, `limit=1`, career pages always allowed, skipping
   jobs tried this round, blocked sites, jobs without a CV and unwanted ones; wanted companies need
   score 40), apply in `auto_submit`, record in the tracker, cool down `uniform(max(5, cooldown_min),
   max(that, cooldown_max))` (interruptible by Stop).
6. Wait: daily cap → until 00:01 tomorrow (≥ 60) "Daily limit reached. Continues tomorrow."; limit → until
   the reset; broken → `min(interval, 1800)` "Paused after N failures in a row: ..."; otherwise the
   interval, 1 s if the focus changed during the round, `min(interval, 1800)` if a portal was blocked
   for no progress. One desktop notification per round with a result.
7. An exception anywhere → event "Autopilot hit an error and will retry in 5 minutes: ..." → 300.

When the loop ends (turned off), it calls `recover()` to hand queued runs back to the user.

### One application (`_execute_apply_run`)

mark running (state + run status `running`, mode, human answer) → clean the run folder → copy the CV as
`<stem>_<YYYYmmdd-HHMM of its mtime><suffix>` (and `transcript<suffix>` if the profile has one) →
remember existing screenshots → build the prompt → under `_browser_lock` run the worker
(Stop pressed before start → `WorkerStopped`: run back to `on_limit`, nothing sent) → "opened the
page" = chrome engine, a `page-*` dump, or a new `*.png` → clean leftovers → parse
`<<<APPLY_RESULT_JSON>>>`:

* no answer: a used-up limit before anything could be sent → run back to `on_limit` (`queued` for
  drained runs, the paused status for "Needs you" items, else `cancelled`); otherwise `paused_unverified`
  (auto_submit that opened the page; the job is skipped, never retried) or `failed`.
* an answer: invalid status → failed; `closed`/`not_wanted` (any mode) and every gate in auto_submit
  become `skipped` with the reason (the job leaves the queue, except a LinkedIn/Kariyer.net login wall on
  the portal itself: the job is kept for the next round); `applied`/`already_applied` mark the job
  applied with a note `[Auto-Apply #<run> · <now>] ...`; paused statuses wait for the user (desktop
  notification unless the autopilot is on).
