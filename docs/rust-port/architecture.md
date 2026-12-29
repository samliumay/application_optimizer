# Architecture of the Rust port

Goal: the whole app in Rust (and the existing Tauri 2 shell), no Python, with the same web page, the
same HTTP API, the same files and the same AI-engine lock-down, so the owner can switch without
migrating and switch back if needed. This document is the design the crate packages build on;
[work-packages.md](work-packages.md) splits the work. The inventory of what exists today is in
[routes.md](routes.md), [data.md](data.md), [processes.md](processes.md), [prompts.md](prompts.md) and
[tests.md](tests.md).

## Decisions

| Decision | Choice |
|---|---|
| Web UI | `static/` unchanged, built into the binary (`include_bytes!`); `--static-dir` for UI work |
| HTTP API | identical routes, methods, query parameters, JSON, status codes and error JSON; checked by the parity harness |
| HTTP server | axum 0.8.9 on tokio 1.55.1 (the versions the Tauri shell already locks), a single fallback handler; routes are synchronous functions run on tokio's blocking pool |
| Concurrency | the domain crates are synchronous: `std::thread`, `Mutex`, a `threading.Event` clone (`giga_core::sync::Event`), blocking `std::process`, blocking `ureq`. Only `giga-server` touches async, at the socket |
| Storage | the same `config/*.json`, `data/*.json`, `data/applications.db` (rusqlite 0.44, bundled SQLite), same schema SQL, same JSON formatting, same flock lock file |
| Root folder | one folder with `config/` and `data/` (below); the owner's clone by default, as today |
| AI engines | the same `claude`, `agy` and `npx @playwright/mcp@latest`, the same flags and session files; the guard hook becomes `<binary> agy-guard browser|none` |
| Prompts, weights | verbatim, pinned by golden files generated from the Python code |
| Binaries | `giga` (giga-cli: `serve`, the cli.py subcommands, `agy-guard`) and the desktop app (`desktop/src-tauri`, which embeds `giga-server` and also answers `agy-guard`) |
| Workspace | `rust/` (its own `Cargo.lock`); `desktop/src-tauri` stays a separate package with its own lock and depends on `rust/crates/*` by path (a quick resolution check showed only additions to its lock, no version changes) |
| Dependencies | every version pinned with `=` (as `desktop/` already requires); `cargo audit` clean at scaffold time |

## Workspace layout

```
rust/
  Cargo.toml            # workspace, pinned [workspace.dependencies], lints
  Cargo.lock            # committed
  rustfmt.toml          # max_width 120
  crates/
    giga-core/          # paths, config + state files, models, SQLite, Python-compat helpers
    giga-engine/        # claude/agy runners, lock-down, guard, tripwire, limits, MCP, preflight
    giga-jobs/          # scorer, harvester, discovery, career pages, prompts, profile sync, setup, text helpers
    giga-autopilot/     # AutoApplyManager, gates, worker output, the worker seam
    giga-server/        # HTTP API, auth, static files, AppState, serve()
    giga-cli/           # the `giga` binary
  parity/               # giga-parity: fixture, golden files, the Python-vs-Rust harness
desktop/src-tauri/      # the Tauri shell (separate package), changed to embed giga-server
```

Dependency graph (no cycles; every crate depends on giga-core):

```
giga-core ◄── giga-engine ◄──┐
    ▲    ◄── giga-jobs   ◄───┼── giga-autopilot ◄── giga-server ◄── giga-cli
    │                        │                          ▲
    └────────────────────────┴──────────────────────────┴── desktop/src-tauri, giga-parity
```

`giga-jobs` does **not** depend on `giga-engine`: it needs only `giga_core::ai::TextModel` (a text-only
call), which `giga-engine` implements. So the job/prompt work and the engine work are independent.

## The root folder

`giga_core::Root` holds every path (`config/`, `data/applications.db`, `data/cvs/`,
`data/screenshots/`, `data/browser_profile/`, `data/automation.lock`, ...; see data.md). Found in this
order:

1. `--root DIR` (`giga`), or the folder the desktop app chose;
2. `APPLICATION_OPTIMIZER_HOME`;
3. `giga`: the current folder if `Root::looks_like_root` (it has `config/profile.json`,
   `config/profile.example.json` or `app.py`); desktop: next to the binary/AppImage, then the folder
   remembered in `~/.config/io.github.samliumay.applicationoptimizer/settings.json` (both as today);
4. otherwise: `giga` stops with a message naming `--root`; the desktop app asks (Choose folder…).

So the owner's clone keeps working as is (`config/` and `data/` stay where they are). A new user
without a clone can point the root at any empty folder: `config/*.json` are created from the
built-in examples. (A default under `~/.local/share/...` can be added later; it is not needed to
switch.) A folder no longer needs `app.py`: the desktop's `checkout::is_checkout` becomes
`Root::looks_like_root`.

## Crates and their public APIs

The signatures are in the code (every public function exists, with a doc comment naming the Python
function it ports and `todo!("WPn: ...")` as the body). Summary:

### giga-core
* `paths::Root` (done), `childenv::ChildEnv` (done, moved from the desktop shell), `sync::Event`
  (done), `error::Error` (done: `Value` → 400, everything else → 500), `jsonfile::{atomic_write_json,
  read_json_object}` (done), `pyjson` (done: Python `json.dumps` formats incl. floats, `py_int`,
  `py_str`, `truthy`), `text` (done: char slicing, `py_strip`, `casefold`, `fold`, `ascii_fold`),
  `time` (done: Python isoformat strings, local midnight).
* `config::{Profile, QaBank, Companies}` (newtypes over ordered JSON objects with typed accessors,
  done), `config::load_config` (WP1), `automation_config::{AutomationConfig, read_automation_config}`
  (getters done, merge WP1), `autopilot_settings::{AutopilotSettings, load_autopilot_settings,
  clean_autopilot_settings}` (struct done, logic WP1), `state::{CareerPage, SiteProfile,
  ProfileChange}` (done), `models::{Job, NewJob, Run, Stats, Summary, Application, HumanJob,
  JobUpdate, RunUpdate, QueueFilter, Score, UpsertCounts}` + status constants (done).
* `db::JobDb`: every `JobDB` method (WP1). `pyurl`: `urlsplit`, `urljoin`, `quote`, `quote_plus`,
  `parse_qs` with Python's results (WP1). `ai::TextModel` trait + `FakeTextModel` (done).

### giga-engine
* `names::{AiEngine, normalize}` (done), `guard::{decide, run, dispatch_from_args}` (done, golden-tested).
* `toolbox::Toolbox` (PATH lookups in the child env + fallbacks), `choice::{choose, agy_model,
  save_engine_choice, engine_status, LoginCache}`, `agy::{agy_settings, guard_hooks,
  write_agy_workspace, remove_agy_workspace, agy_command, agy_stdin, parse_agy_output, tool_allowed,
  tool_violation, Tripwire, forget_conversation, GuardCommand, shlex_quote}`, `process::{run_streaming,
  kill_group, ProcessSlot, CommandSpec, RunningChild, StreamOutcome}`, `limits::{claude_limit_reset,
  agy_limit_reset, parse_agy_usage, limit_reset}` (regexes given), `text::{run_claude_text,
  run_agy_text, EngineTextModel}`, `browser::{BrowserRunner, ClaudeCodeRunner, AntigravityRunner,
  claude_browser_command, make_runners, WorkerResult}`, `mcp::{playwright_mcp_server,
  write_playwright_mcp_config, find_browser_executable, is_profile_locked, detect_cdp_endpoint,
  launch_login_browser, preflight_check}`, `status::{EngineStatus, Preflight, QuotaRow}` (types done),
  `host::{Host, SystemHost}` (WP3).

### giga-jobs
`scorer` (all patterns and the keyword table generated verbatim from Python), `harvester` (`Fetch`
trait + `HttpFetch`; `harvest_all`, `harvest_board`, `fetch_nato_posting`, `strip_html`), `discovery`,
`career_pages::{clean_page_url, CareerPageStore}`, `playbooks` (`detect_portal`, `build_apply_prompt`,
`build_discover_prompt`, markers), `profile_sync` (`SITES` done; prompts, `clean_changes`), `setup`
(`about_you`, `save_about_you`, `store_cv`, `cv_text`, `list_cvs`, `setup_problem`, `wanted`,
`unwanted`, `with_own_searches`, ...), `advice` (the five text helpers, each with a `*_prompt`).

### giga-autopilot
`manager::AutoApplyManager` (every public method of the Python class, `ManagerDeps`, `Status`, request
structs), `gates::{GateTracker, site_key, SKIP_REASONS}`, `outcome::ApplyOutcome`,
`worker_output::{parse_tagged_json, last_json_object, collect_screenshots, clean_worker_files}`,
`worker::{Worker, WorkerCall, EngineWorker, FnWorker}`.

### giga-server
`serve(ServerConfig) -> ServerHandle` (done: binds, runs axum on its own runtime thread, graceful
stop), `run_until_signal` (done: `giga serve`), `routes::{dispatch, GET_ROUTES, POST_ROUTES}`
(dispatch order, static files, `/api/jobs/<id>`, body reading done; handlers WP5), `auth` (done:
loopback/Host/Origin, `DesktopAuth`), `http::{HttpRequest, HttpResponse, conflict_or_bad}` (done),
`static_files` (done), `api::AutoApi` (the manager as a trait, implemented for
`Arc<AutoApplyManager>`, so route tests use a mock), `state::AppState` (WP5), `server::build_state`
(WP5: the wiring of `app.AppState`).

### giga-cli
`giga` with clap: `serve`, `harvest`, `top`, `export`, `preflight`, `engine`, `browser-login`,
`discover`, `apply`, `auto-apply`, `runs`, `clear-history` (same options and defaults as cli.py,
parsing done and tested), and `agy-guard` (done, dispatched before anything else).

## Config types

The user-edited files (`profile.json`, `qa_bank.json`, `companies.json`, and the merged automation
settings) are **ordered JSON objects with typed accessors**, not structs with a field per key. Reasons:
the Python code reads them with `dict.get(k) or default` and tolerates any value type; it writes them
back with every unknown key and in the original key order (`{**profile, "identity": identity}`); and
`save_about_you` depends on the identity's key order ("full_name comes before ascii_name"). A struct
would reorder keys, drop or fail on unexpected types and break those semantics. Each accessor
documents the Python lookup it reproduces (`Profile::routed_cv` is
`profile.get("cvs", {}).get(tier, {}).get(track) or None`, ...).

Files the app owns (`autopilot.json`, `career_pages.json`, `site_profiles.json`) and database rows
are typed structs with `#[serde(default)]` and `#[serde(flatten)] extra` for unknown keys; numbers
Python writes as int or float (`read_at`) stay `serde_json::Number`. Field order equals Python's key
order, so files and responses diff cleanly against the Python app's.

## Errors and logging

* `giga_core::Error` everywhere: `Value(msg)` is Python's `ValueError` (shown on the page, HTTP 400, so
  the message must be Python's text), `Runtime(msg)` Python's `RuntimeError`, `Internal(msg)` other
  Python exceptions the routes report as 500, plus `Io`, `Json`, `Db`. `Error::http_status()` gives the
  status the route sends.
* Manager answers are JSON objects (`Reply = Map<String, Value>`) with Python's keys: they go to the
  page unchanged and their `error` text picks 409 vs 400.
* Logging: `tracing`; `giga` installs a stderr subscriber (`GIGA_LOG=info`), the desktop app writes to
  `~/.local/share/io.github.samliumay.applicationoptimizer/logs/server.log` as today. Requests are not
  logged (Python silences them). The user-facing "last event" line stays a state field, not a log.

## Python behaviour that must be reproduced (pitfalls)

| Python | Rust |
|---|---|
| `s[:n]`, `s[-n:]` count code points | `text::take_chars`, `text::tail_chars` (never byte slicing) |
| `json.dumps(..., ensure_ascii=False)` uses `", "` and `": "`; `indent=2`; float `repr` (`1e+16`, `1e-05`, `0.0`) | `pyjson::to_string`, `to_string_pretty` (golden-tested) |
| `int(x)` accepts `" 7 "`, `"1_000"`, `True`, `7.9`; its error text reaches the page | `pyjson::py_int`, `py_int_str` |
| `str(True)` is `"True"`, `str(None)` is `"None"` | `pyjson::py_str` |
| `x or default` truthiness | `pyjson::truthy`, `str_or_empty` |
| `re.IGNORECASE` treats `i/I/ı/İ`, `s/ſ`, `k/K/K(Kelvin)` as equal; Rust's `(?i)` does not | WP2 adds `py_ignorecase(pattern)`, which widens those letters into classes before compiling; golden/engineering_role.json has `YAZILIM MÜHENDİSİ`, `SİBER GÜVENLİK UZMANI` and a Kelvin-sign title |
| `(?<!\w)…(?!\w)` (setup `_mentions`), `</\1>` (NATO page) | `fancy-regex` for those two, or hand-written checks |
| `.lower()` / `.casefold()` | `str::to_lowercase` / `text::casefold`; `İ`.lower() is `i̇` in both |
| `str.strip()` also strips U+001C..U+001F | `text::py_strip` |
| `urllib.parse` (`urlsplit().hostname`, `urljoin`, `quote`, `parse_qs` without blank values) | `giga_core::pyurl` ports (golden/urlsplit.json, urljoin.json, quote.json, parse_qs.json); not the `url` crate (it punycodes and normalises) |
| `datetime.isoformat()` omits zero microseconds | `time::utc_iso` |
| `datetime.fromisoformat` accepts `YYYY-MM-DD[THH:MM[:SS[.ffffff]]][±HH:MM]`; error `Invalid isoformat string: '...'` | WP1 (`update_job`) |
| dict order is insertion order | `serde_json` with `preserve_order`, `IndexMap` |
| `sorted`/`list.sort` are stable; `max(d, key=...)` returns the first maximum | `sort_by` (stable) and an explicit first-max loop |
| `subprocess` returncode is `-signal` when killed | `StreamOutcome::code` (`-signal`) |
| `random.uniform(a, b)` | `ManagerDeps::uniform` (tests return 0.01) |
| `html.unescape` (all HTML5 entities, also without `;`) | `htmlize::unescape` (golden/text.json `strip_html`) |
| `csv.writer` (QUOTE_MINIMAL, `\r\n`) | hand-written in `export_csv` |

### Known differences (accepted)

* Error texts that come from Python's runtime, not from the app: JSON decode errors (`Expecting
  value: line 1 column 1 (char 0)`), `OSError` (`[Errno 2] ...`), network errors in the harvest summary,
  `subprocess.TimeoutExpired`. Same status codes, different words. The parity harness compares only the
  status for those cases.
* `int()` of non-ASCII digits (`"٣"`) is accepted by Python, refused by Rust (400 either way for every
  realistic input).
* A known autopilot setting with a wrong type in `data/autopilot.json` (hand-edited) falls back to its
  default instead of failing later.
* Key order when the profile/Q&A files are rewritten: kept for existing keys; new keys are appended
  in Python's order. Files written by Rust are otherwise byte-identical (`indent=2` + newline).
* Responses have no `Server: BaseHTTP/...` header and may keep the connection alive (HTTP/1.1).
* The guard hook command in `.agents/hooks.json` names the Rust binary instead of Python.

## AI engines: the lock-down, unchanged

Everything in [processes.md](processes.md) and [docs/engines.md](../engines.md) is reproduced: the
Claude flags (`--strict-mcp-config`, `--tools ""`, `--allowedTools mcp__playwright__*`,
`--permission-mode dontAsk`, `--no-session-persistence`; never `bypassPermissions`), the agy session
files (deny rules including every global MCP server and `browser_run_code_unsafe`, `--sandbox`), the
PreToolUse guard (`giga_engine::guard`, already ported and golden-tested), the tripwire (kill the group
on any other finished tool, exit 125 `SECURITY STOP`), text calls with no tools, prompts on stdin,
conversation cleanup, the limit parsing and the 30-minute fallback. Two additions, both stricter:
every engine child also gets `PR_SET_PDEATHSIG`, and the desktop secret is never in any environment.

The guard command is `GuardCommand::current_exe()`: the absolute path of the running binary plus
`agy-guard`. Inside the AppImage that is the binary in the AppImage's mount, which exists as long as
the app runs (the hook only runs during a run). Both `main()`s call
`giga_engine::guard::dispatch_from_args` first, before logging, config, single-instance or GTK.

## The desktop app embeds the server

Today `desktop/src-tauri` finds a clone, finds Python 3.12+, picks a free port, starts `python3 app.py`
in its own process group with the secret in `APPLICATION_OPTIMIZER_TOKEN`, waits for `/api/stats`,
checks through `/proc` that the listener is its child, and kills the group on quit. After the port:

1. `main.rs`: `if let Some(code) = giga_engine::guard::dispatch_from_args(&args) { exit(code) }` first.
2. Start-up (`startup.rs`): find the root (as today, with `Root::looks_like_root`); detect a server
   already running on it (`running.rs`: also `giga serve` processes, not only `python3 app.py`; keep
   "Use the running server"); bind `TcpListener::bind("127.0.0.1:0")` **itself**; make a 256-bit secret
   (`secret.rs`); `giga_server::serve(ServerConfig { root, listener: Some(l), desktop_token:
   Some(secret), env: ChildEnv::from_process(), host: "127.0.0.1", start_autopilot: true, .. })`. No
   port race, so `listener.rs`, the port retries and the readiness wait go away; the secret never goes
   into an environment variable.
3. Window: unchanged (`/desktop/session?token=...` once, then the HttpOnly cookie; navigation lock,
   no capability for the main window, CSP, no devtools in release).
4. Tray: may keep polling `/api/auto/status` with `X-Desktop-Token`, or read
   `handle.state.auto.get_status()` directly (no HTTP): WP6 decides; the labels stay.
5. Quit: `ServerHandle::stop()` (stops accepting, `AutoApplyManager::shutdown()` ends the worker group,
   joins). The 10 s grace and SIGKILL of the old server group are replaced by the manager's own
   SIGTERM/5 s/SIGKILL of the worker group. Signals (SIGTERM/SIGINT/SIGHUP) still quit cleanly.
6. Removed: `python.rs`, `server.rs` (process part), `listener.rs`, `child_env.rs` (moved to giga-core),
   `tests/fixtures/fake_server.py`, the `python3` deb dependency. `checkout.rs` keeps the folder
   search. `tests/security_config.rs` stays and must pass (it also requires pinned deps: the giga
   crates are path deps of the same repo).
7. Logs: a `tracing` file writer to the existing `server.log`.

## Test strategy

1. **Unit tests per crate**: the Python tests of that crate, ported (tests.md maps all 213), against
   the seams below. Run with `cargo test` in `rust/`.
2. **Golden files** (`rust/parity/golden/*.json`, 22 files): `python3 -I rust/parity/gen_golden.py`
   calls the Python app's pure functions on fixed fake inputs: scorer (660 cases), engineering-role
   titles, all prompts (89), worker answer parsing, agy settings/command/stdin/output parsing/
   violations/guard/model mapping, limit parsing with a fixed `now`, URL checks and `urllib.parse`,
   discovery rows, setup helpers, settings checks, the automation-config merge, gate sequences,
   `strip_html`/`_ascii`/`_fold`/`closing_date`/`json.dumps`. Rust tests load them with
   `include_str!("../../../parity/golden/<name>.json")`. Regenerate only when the Python code changes
   on purpose.
3. **Parity harness** (`rust/parity/`, crate `giga-parity`): copies the fake fixture twice, creates the
   database with the Python app's own `JobDB`, seeds it once, copies it, starts `python3 app.py` and the
   Rust server (in-process) on the two copies, sends the same 96 requests (99 in the sandbox) in the
   same order, and compares status, content type and the normalised JSON (timestamps, the folder, clock
   ids masked). `rust/parity/run.sh` runs it inside `unshare -rn` (a private network namespace with
   only loopback), so no case can reach a job site, an AI engine or a browser's CDP port; cases that
   probe the machine (`/api/auto/status`, start-queue) only run there. `--python-only` exercises the
   Python side alone (it passes today: 96/96 answered); `--record DIR` writes the Python answers;
   `GIGA_PARITY_KEEP=1` keeps the temporary folders. As a test: `cargo test -p giga-parity -- --ignored`.
   The Python side is skipped when Python 3.12+ is missing.
4. **Desktop**: the shell's own unit tests and `security_config.rs`.
5. **Gate for the morning**: `cargo fmt --check`, `cargo clippy --workspace --all-targets -D warnings`,
   `cargo test --workspace`, `rust/parity/run.sh` with no DIFF, `cargo audit`.

### Test seams (what the Python tests patch → what Rust tests inject)

| Python patch | Rust seam |
|---|---|
| `AutoApplyManager._run_claude_browser`, `subprocess.Popen` in auto_applier | `ManagerDeps::worker: Some(Arc<FnWorker(...)>)` |
| `detect_cdp_endpoint`, `is_profile_locked`, `shutil.which`, `find_browser_executable`, `_notify_desktop`, `preflight_check`, `engine_status` | `ManagerDeps::host: Arc<dyn Host>` (a fake `Host`) |
| `random.uniform` | `ManagerDeps::uniform` |
| `claude_helper._run_claude`, `subprocess.run` in claude_helper | `giga_core::ai::FakeTextModel` |
| `ai.run_streaming`, `ai.find_binary`, `shutil.which` in engine | a fake `claude`/`agy` shell script in a temp dir on the `ChildEnv`'s `PATH`, `Toolbox::{claude,agy}_fallbacks` set to empty |
| `os.killpg` | real process groups of a `sleep` child |
| `urllib.request.urlopen` in harvester | `harvester::Fetch` |
| `STATE.auto` in app.py | `giga_server::api::AutoApi` mock |
| `os.environ` / `HOME` | `ChildEnv::from_vars(...)` (never `std::env::set_var` in tests) |
| `web_app.CONFIG_DIR` / `CV_DIR` | a temporary `Root` |

## Removing Python (after the parity harness is green)

Delete `app.py`, `cli.py`, `desktop_auth.py`, `core/`, `tests/` (their behaviour lives on in the Rust
tests and the golden files; keep `rust/parity/gen_golden.py` and the harness's Python side only until
then, or drop them in the same change). Update README.md (run `giga serve`, build with cargo),
docs/engines.md (`giga engine ...`, the guard is `giga agy-guard`) and desktop/README.md. The owner's
`config/` and `data/` need nothing.
