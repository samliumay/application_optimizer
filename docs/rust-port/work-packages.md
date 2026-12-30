# Work packages

Five packages run **in parallel**, one crate (or crate pair) each, so no two packages edit the same
file. A sixth (the desktop shell and the docs) can start at the same time but is finished last,
because it is verified against the working server. Read [architecture.md](architecture.md) first;
the inventory is in [routes.md](routes.md), [data.md](data.md), [processes.md](processes.md),
[prompts.md](prompts.md) and [tests.md](tests.md).

## Rules for every package

* **Branch and worktree**: branch `rust-port-wpN-<name>` from `origin/rust-port`, worktree
  `.dev/wt/ao-rust-wpN` next to the other worktrees (outside the owner's clone). Commit there (with the `Co-Authored-By`
  line), push the branch. Do not open a PR to `main` and do not merge; the main session merges the
  packages into `rust-port`.
* **Only your files** (listed per package). If an API in another crate is missing or wrong, do not edit
  it: write the exact signature you need in your report, and work around it locally meanwhile. Additive
  changes to the scaffold's signatures inside your own crate are fine; changing a public signature that
  another package calls must be reported.
* **Dependencies**: use the pinned `[workspace.dependencies]` of `rust/Cargo.toml` (`dep.workspace =
  true` in your crate's `Cargo.toml`). Do not edit `rust/Cargo.toml`. If you really need a new crate,
  report it (name, exact version, why) instead. `rust/Cargo.lock` may change through your build; on a
  merge conflict the integrator regenerates it, so never hand-edit it.
* **Behaviour is Python's**: port from the Python source, not from the docs alone. Prompts, messages
  shown to the user, patterns and weights are copied verbatim. Use the giga-core helpers for slicing,
  JSON, `int()`, `str()`, truthiness, casefolding, URLs and timestamps (architecture.md, "pitfalls").
* **Tests**: port the Python tests of your package (tests.md), as Rust tests with a doc comment naming the
  Python test; add the golden tests listed for you (`include_str!` the files in `rust/parity/golden/`,
  never edit them; if a golden case looks wrong, report it). No test may reach the network, start a real
  `claude`, `agy`, browser or `npx`, or read the owner's `config/`, `data/`, `~/.gemini`, `~/.config`;
  use temp folders, `ChildEnv::from_vars`, fake scripts and the seams in architecture.md. Never call
  `std::env::set_var` in tests.
* **The owner's running app must not be disturbed**: do not kill, restart or connect to any running
  `app.py` or Application-Optimizer process, do not touch `~/Applications`, `~/.local/bin/...`,
  `~/.config/io.github.samliumay.applicationoptimizer`, or the owner's clone; use your own ports and
  temp folders. Do not read the owner's `config/*.json` or `data/` (personal data).
* **Done means**: no `todo!()` left in your crate, `cargo fmt --check`, `cargo clippy --workspace
  --all-targets -- -D warnings` and `cargo test --workspace` pass in `rust/` (other packages' stubs may
  still panic in *their* tests, which are not yet written; your tests must not depend on another
  package's unfinished code: use fakes, or mark such an integration test `#[ignore = "needs WPn"]` and
  list it in your report).
* **Report**: branch and last commit, what is done, every known difference from Python, signatures you
  need from other packages, ignored tests.

The packages can all start at once. WP1 (core) is on the critical path for the *integration* tests of
WP4 and WP5 (they need the database): WP1 should finish `db.rs` first and push early; WP4 and WP5 write
their logic and fake-based tests meanwhile and then merge `rust-port-wp1-core` into their branch to
run the rest.

---

## WP1: giga-core (database, config files, Python-compat helpers)

**Files**: `rust/crates/giga-core/**` only.

**Port**: `core/db.py` (all of `JobDB`, `closing_date`, `is_turkey_job`, `TURKEY_RE`,
`HIDDEN_EMPLOYER_RE`, `_fold` is done), `setup.load_config`, `core/automation_config.py`
(`read_automation_config`; the getters exist), `core/autopilot_settings.py` (`load_autopilot_settings`,
`clean_autopilot_settings`, `AutopilotSettings::apply`, `public_view`), `giga_core::pyurl` (`urlsplit`
with `hostname`/`username`, `netloc`, `urljoin`, `quote`, `quote_plus`, `parse_qs`: Python's
algorithms, not the `url` crate), and a `fromisoformat` check for `update_job`.
Already done in the scaffold (keep, extend if needed): `paths`, `childenv`, `error`, `jsonfile`,
`pyjson`, `text`, `time`, `sync`, `models`, `config` accessors, `state`.

**Details that matter**:
* The schema SQL verbatim from `core/db.py` (data.md), the column upgrades and the one-time
  `OLD_SKIP_REASONS` back-fill; one connection per call, `busy_timeout(5 s)`, one transaction per call.
* Row → JSON exactly as `_row_to_dict` / `_run_row_to_dict` (`reasons` parsed or `[]`; the three run
  JSON columns parsed, wrong types → their empty default; `raw_output` only from `get_run`).
* `get_queue_candidates`: port line by line, including the three stable sorts in order, the hidden
  employer rule, `taken` roles, the 30-day company counter and `skip`/`wanted` callbacks.
* Timestamps through `giga_core::time` (seconds-only for stored stamps, Python isoformat with
  microseconds where Python compares against `now - delta`).
* `export_csv`: Python `csv.writer` (QUOTE_MINIMAL: quote fields containing `,`, `"`, `\r`, `\n`; double
  quotes; `\r\n`).
* `update_job` messages: `Invalid status: <x>`, `Invalid isoformat string: '<x>'` (Python's
  `fromisoformat` grammar for 3.12: date, optional `T`/space time `HH[:MM[:SS[.f+]]]`, optional `Z` or
  `±HH:MM[:SS]`).

**Tests to port**: `TestApplyYourself.test_old_database_is_upgraded_with_reasons`, the DB halves of
`TestClearHistory`, `TestNoDoubleApplications.test_crash_recovery` (SQL part),
`TestNoSecondApplicationFromTheQueue` (`handled_by_another_run`), `TestReplies` (applications, summary,
`reroute_cvs`), `TestWantedCompanies` and the queue rules of `TestAutopilot` (`test_turkey_focus`,
`test_hidden_employers_are_not_one_company`, `test_company_limit_and_duplicate_listing`,
`test_easy_apply_first_and_tag_survives_public_search`, `test_closed_jobs_switch_to_kariyer_with_its_own_score`,
`test_job_is_dropped_after_two_real_failures`) as direct `JobDb` tests, `TestAutopilotSettingsCheck`,
`TestAutomationConfigFiles`, `TestAboutYou.test_new_installation_copies_the_example` (load_config).
Plus a test that a database created by Rust has byte-identical `sqlite_master.sql` to one created by
Python (generate the Python one in the test only if `python3` exists; otherwise compare against the
SQL text in data.md).

**Golden**: `clean_autopilot_settings.json`, `read_automation_config.json`, `urlsplit.json`,
`urljoin.json`, `quote.json`, `parse_qs.json`, `text.json` (`fold`, `closing_date`; `json_dumps` done).

**Acceptance**: every `JobDb` method implemented and tested; the Python app can open a database the
Rust code created and vice versa (test with `python3` when present); all golden cases equal; no
`todo!()` in giga-core.

---

## WP2: giga-jobs (scorer, harvester, discovery, career pages, prompts, setup, text helpers)

**Files**: `rust/crates/giga-jobs/**` only.

**Port**: `core/scorer.py` (constants already generated verbatim), `core/harvester.py` (every source,
`strip_html`, `fetch_nato_posting`, `harvest_all` on 8 threads with `std::thread::scope` or a small pool,
the LinkedIn 2.5 s pacing and 429 stop), `core/discovery.py`, `core/career_pages.py`, `core/playbooks.py`,
`core/profile_sync.py`, `core/setup.py` (except `load_config`, which is WP1), and the prompt builders and
answer handling of `core/claude_helper.py` (`read_cv` parsing, `NO_AI_RULE`, the `_wishes` line). The text
call itself is `giga_core::ai::TextModel` (WP3 implements it; you use `FakeTextModel`).

**Details that matter**:
* Python's `re.IGNORECASE` equivalences (`i/I/ı/İ`, `s/ſ`, `k/K/K`): write `py_ignorecase(pattern) ->
  Regex` that widens those letters into classes before compiling with `(?i)`, and use it for every
  `re.I` pattern (scorer, harvester NATO cues, Baykar filter, `NO_AI_RULE`, `LIMIT_*` are WP3's).
  golden/engineering_role.json contains the cases that fail without it.
* Prompts: assemble with `push_str` from raw constants copied from Python (prompts.md); JSON blocks
  with `pyjson::to_string_pretty`; descriptions sliced with `take_chars`; the run folder resolved.
* `setup._mentions` uses `(?<!\w)…(?!\w)`: `fancy-regex` or a manual word-boundary check on
  `ascii_fold(...).casefold()` text.
* `store_cv`: `base64` STANDARD with Python's `validate=True` behaviour (only alphabet + padding,
  otherwise `The file did not arrive correctly. Try again.`), `[^\w.-]+` → `_`, strip `._`, 80 chars,
  `CV` if empty, `_2`, `_3` … unless the same bytes are already there.
* `cv_text` runs `pdftotext -layout <path> -` through the `ChildEnv` (30 s timeout; tests use a fake
  `pdftotext` script on a fake PATH).
* `harvest_all`: per-source errors are `str(exc)`-like messages (they may differ from Python's);
  `per_company` and job order: completion order, then a stable sort by score.

**Tests to port**: `TestPlaybooksAndSafetyContract`, `TestCareerPageAddress`, `TestDiscoveredJobsToday`,
`TestDiscoveredAddressesAreChecked`, `TestBrokenStateFilesDoNotCrash.test_career_pages`, `TestAboutYou`
(except the load_config test), `TestSearches`, `TestUsageLimit.test_unwanted_jobs`,
`TestApplyYourself.test_no_letter_where_nato_forbids_ai` and the NATO prompt parts,
`TestCareerPages.test_a_page_address_keeps_its_fragment` / private addresses.

**Golden**: `scorer.json`, `engineering_role.json`, `same_title.json`, `prompts.json` (every `apply/*`,
`discover/*`, `profile_check/*`, `profile_fill/*`, `text/*`), `clean_page_url.json`, `detect_portal.json`
(`portal`), `external_ids.json`, `jobs_from_discovery.json`, `with_own_searches.json`,
`wanted_unwanted.json`, `is_example.json`, `text.json` (`strip_html`, `ascii`).

**Acceptance**: all golden cases equal (every prompt byte for byte, every score and reason); the harvester
tested only with a fake `Fetch` (canned Lever/Greenhouse/Ashby JSON, LinkedIn/UNjobnet HTML, Baykar
pages, a 429); no `todo!()` in giga-jobs.

---

## WP3: giga-engine (Claude Code, Antigravity, lock-down, limits, MCP, preflight)

**Files**: `rust/crates/giga-engine/**` only.

**Port**: `core/engine.py` (all), `core/browser_worker.py` (both runners, `claude_browser_command`,
`ProcessSlot`), `core/mcp_config.py` (all), the text runners of `core/claude_helper.py`
(`_run_claude_code`, `_run_agy`, `TEXT_RUNNERS` → `EngineTextModel`), `AutoApplyManager._notify_desktop`
(`SystemHost::notify`), and `SystemHost::limit_reset` (with the real `agy usage`). `guard.rs` and
`names.rs` are done.

**Details that matter** (processes.md has every argv):
* Own process group for every engine child (`process_group(0)`), `PR_SET_PDEATHSIG(SIGTERM)` on Linux,
  the `ChildEnv` as the whole environment, the prompt on stdin, stdin closed after writing.
* `run_streaming`: stdout read line by line on a thread (the tripwire sees each line as it arrives),
  stderr on another, wall-clock timeout, kill the group on timeout or on the watcher's request, join the
  readers for at most 5 s, exit code `-signal` when killed.
* `ProcessSlot::started` must end the process at once if Stop is already set (the race in
  `TestStopBeforeTheWorkerStarts.test_a_stop_that_lands_while_the_process_starts_ends_it`).
* `GuardCommand::command_line` quotes like `shlex.quote` (`'...'` with `'"'"'`, nothing for
  `[A-Za-z0-9@%+=:,./-]+`).
* Limits: Python regexes are given as constants; `AGY_RESET_IN_RE` has a look-ahead `(?=\d)` (check the
  next char by hand); `_clock_reset` with `jiff` time zones (`Europe/Istanbul` etc. from the system tz
  database); all results are Unix seconds as `f64`, plus 60 s as in Python.
* `engine_status` / `LoginCache`: `agy usage` (20 s) only when Antigravity is chosen and `check_login`.
* `detect_cdp_endpoint`: a plain `TcpStream` GET with a 0.5 s timeout (or `ureq`), only on 127.0.0.1.

**Tests to port**: everything in `tests/test_engine.py` (`TestEngineSelection`, `TestTextHelper`,
`TestBrowserWorker`, `TestOutputParsing`, `TestLimitParsing`, `TestReadiness`; `TestGuardHook` is
done), `tests/test_browser_worker.py` (all), `TestClaudeCommand`, `TestWorkerCommandsToday`,
`TestChromeWorkerHasNoOtherMcpServers`, `TestTextCallsHaveNoTools`, `TestOddAgyEventsDoNotCrash`,
`TestLoginBrowserTakesOnlyWebAddresses`, `TestStopBeforeTheWorkerStarts.test_a_stop_that_lands_while_the_process_starts_ends_it`,
`TestWorkerSandbox.test_worker_has_no_built_in_tools_and_sees_only_its_folder`,
`TestUsageLimit.test_reset_time` / `test_reset_that_has_just_passed`. Use fake `claude`/`agy` shell scripts
that print canned stream-json (including a forbidden tool event to prove the tripwire kills the group:
check that a grandchild `sleep` in the same group is gone).

**Golden**: `agy.json` (settings with global servers, command, stdin, parse, violations, agy_model,
normalize), `limits.json` (fixed `now` = 2026-12-30T10:00 Europe/Istanbul; usage text included).

**Acceptance**: every flag of the lock-down asserted by a test (a test fails if any is removed); the
tripwire proven to kill the whole group; text calls proven to pass no tools and read the prompt from
stdin; all golden cases equal; no `todo!()` in giga-engine.

---

## WP4: giga-autopilot (the auto-applier)

**Files**: `rust/crates/giga-autopilot/**` only.

**Port**: `core/auto_applier.py` (all of `AutoApplyManager`), `core/gates.py`, `core/worker_output.py`.

**Details that matter** (processes.md, "Threads and locks", "One autopilot round", "One application"):
* `claim`/`release` with the state mutex and an exclusive non-blocking lock on `data/automation.lock`:
  `std::fs::File::try_lock` (stable since 1.89; it is `flock(2)` on Linux, so it excludes the Python
  app's `fcntl.flock` too). Keep the `File` open while claimed; dropping it releases the lock.
* One autopilot thread at most; turning it off and on during a job keeps the same thread; `shutdown`
  keeps the saved `enabled`.
* `_execute_apply_run` and the two settle paths exactly (the "never apply twice" rules); the CV copy name
  from the file's mtime in local time (`%Y%m%d-%H%M`); "opened the page" from `page-*` dumps or new
  `*.png` (mtime_ns changed).
* Every user-facing message (events, errors, notifications) verbatim; the event line is
  `[HH:MM:SS] <message>` in local time.
* `Status` and `autopilot_state` keys exactly as `TestStatusShapes`.
* Cool-downs from `ManagerDeps::uniform`; waits on the stop event so Stop ends them at once.

**Tests to port**: `tests/test_autopilot.py` (all classes except `TestServerSecurity`), the manager parts
of `tests/test_auto_applier.py` (`TestParseTaggedJson`, `TestAutoApplyManagerFlows` without the command
test), `TestGateTrackerToday`, `TestStatusShapes`, `TestRunnerChoice.test_the_manager_uses_the_runner_of_the_chosen_engine`
/ `test_nothing_runs_after_stop`, `tests/test_fixes.py` `TestStopBeforeTheWorkerStarts` (manager parts),
`TestNoSecondApplicationFromTheQueue`, `TestBrokenStateFilesDoNotCrash.test_site_profiles`,
`tests/test_setup.py` `TestUsageLimit` (manager parts), `TestWantedCompanies`. All with
`FnWorker` + a fake `Host` + `FakeTextModel`, in temp roots. Tests that need the real database are
`#[ignore = "needs WP1"]` until WP1 is merged into your branch, then un-ignored.

**Golden**: `parse_tagged_json.json`, `gates.json`, `detect_portal.json` (`site_key`).

**Acceptance**: every ported test passes with WP1 merged in; no real process is ever started by a test
(the fake `Host` and `FnWorker` panic if a real program would run); no `todo!()` in giga-autopilot.

---

## WP5: giga-server + giga-cli + the parity harness

**Files**: `rust/crates/giga-server/**`, `rust/crates/giga-cli/**`, `rust/parity/src/**`,
`rust/parity/tests/**`, `rust/parity/fixture/**`, `rust/parity/run.sh` (not `golden/` or
`gen_golden.py`, which belong to everyone read-only).

**Port**: `app.py` (every route handler, `AppState`, `main`), `desktop_auth.py` (done: `auth.rs`,
`dispatch`), `cli.py` (every subcommand, the same printed lines, `sys.exit` codes 1 and 2).
Done in the scaffold: `serve`/`run_until_signal`, `dispatch` order, static files, body reading,
`/api/jobs/<id>` matching, auth, the route table, clap parsing.

**Details that matter**:
* `build_state`: `AppState` as `app.AppState` (profile, Q&A, companies in memory, reloaded after every
  change; `cv_root` resolved), the manager with the server's harvester / discover queries / NATO
  preparer / setup check, `EngineTextModel` reading the automation config on every call
  (`ai.set_config_source`), `HttpFetch`, `SystemHost`.
* Every handler's inputs, defaults, coercions (`int(...)` with Python's messages), answers and status
  codes as routes.md. `post_job_action`'s `cv-advice` uses `AutoApi::resolve_cv_path`.
* `/api/cv/view` and `/api/auto/screenshot`: `resolve()` (canonicalize, but Python's `resolve()` does
  not fail on missing paths: emulate `strict=False`) before the containment check; `Content-Disposition`
  with `quote(name)`.
* CLI output formats (`f"{x:>4s}"`-style padding, `[  OK  ]` badges, the runs table) byte for byte.
* `giga serve` prints the two start lines of `app.main`.

**Tests to port**: `TestRoutesToday` (with a mock `AutoApi`), `TestHttpServerSmokeAndSecurity`,
`TestServerSecurity`, `tests/test_desktop_auth.py`, `TestOnlyThisComputerMayUseTheServer`,
`TestRequestBodyMustBeAnObject`, `TestReplies` (route parts), `TestCliSmoke`,
`TestPreflightShowsTheRealDailyLimit`, `TestAutomationConfigFiles` (server/CLI agree).

**Parity**: `rust/parity/run.sh` must end with `N of N cases answered the same` (no DIFF) on this
machine (Python 3.12+ is installed). Add cases for any route behaviour you implement that the 96 cases do
not reach yet (never a case that starts the worker, a text call, the login browser or a network fetch).

**Acceptance**: all routes implemented; parity green in the sandbox; CLI subcommands implemented and
tested against a temp root; no `todo!()` in giga-server, giga-cli.

---

## WP6 (last): the desktop shell embeds the server; docs

**Files**: `desktop/**`, `README.md`, `docs/engines.md`, `desktop/README.md`, `docs/rust-port/README.md`
(status section only). Can start in parallel against the scaffold's `giga_server::serve` signature; its
end-to-end check needs WP5.

**Do** (architecture.md, "The desktop app embeds the server"):
* `main.rs`: `giga_engine::guard::dispatch_from_args` first.
* `Cargo.toml`: `giga-server`, `giga-engine`, `giga-core` as path deps (`../../rust/crates/...`), keep
  every other pin; update `desktop/src-tauri/Cargo.lock` by building.
* `startup.rs`: bind 127.0.0.1:0, new secret, `giga_server::serve` with the listener, the secret and
  `ChildEnv::from_process()`; keep the "already running" detection (Python `app.py` and `giga serve`).
* `state.rs`/quit: hold the `ServerHandle`; `stop()` on exit.
* Remove `python.rs`, the process part of `server.rs`, `listener.rs`, `child_env.rs`, the fake Python
  server fixture and the deb's `python3` dependency; `checkout::is_checkout` → `Root::looks_like_root`.
* Logs through `tracing` into the existing `server.log`.
* `tests/security_config.rs` and all remaining unit tests pass; `npm run lint` and `npm test` pass.
* Docs: README.md "Run it" (`cargo run -p giga-cli -- serve` / the desktop app; Python no longer
  needed once Python is removed), docs/engines.md (`giga engine ...`, the guard is `giga agy-guard`),
  desktop/README.md (no Python; what was removed).

**Do not**: install or replace the owner's AppImage, `~/.local/bin/...`, the desktop entry or settings;
build the AppImage only into the worktree's own `target/`.

**Acceptance**: a debug build of the shell starts, opens the page from the in-process server on a
temp root (`APPLICATION_OPTIMIZER_HOME=<temp root>`, separate XDG folders), the tray shows the
Auto-Apply state, quitting stops the server; `agy-guard` answers from the desktop binary.

---

## After the packages: remove Python

When WP1-WP6 are merged into `rust-port` and the parity harness is green, one last change deletes
`app.py`, `cli.py`, `desktop_auth.py`, `core/`, `tests/` (and `rust/parity`'s Python side and
`gen_golden.py`, or keep them until the owner has switched), and updates the README. The owner reviews
`rust-port` in the morning; nothing is merged into `main` before that.
