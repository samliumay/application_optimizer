# The Rust port

Branch `rust-port`: the whole app moves from Python to Rust (and the existing Tauri 2 shell), with the
same web page, HTTP API, files and AI-engine lock-down. Nothing here is merged into `main` until the
owner has reviewed it.

| Document | What it holds |
|---|---|
| [architecture.md](architecture.md) | decisions, workspace and crates, APIs, the root folder, config types, Python pitfalls, the desktop embedding, the test strategy and parity harness, known differences |
| [work-packages.md](work-packages.md) | the five parallel packages (+ the desktop/docs package), with files, Python sources, tests and acceptance criteria |
| [routes.md](routes.md) | every route: inputs, answers, status codes, side effects, the security checks |
| [data.md](data.md) | the SQLite schema and upgrades, every config and state file and key, defaults |
| [processes.md](processes.md) | every external program (exact argv, env, stdin, timeouts, process groups), network calls, threads and locks, the autopilot round |
| [prompts.md](prompts.md) | every prompt by location, and how to port them verbatim |
| [tests.md](tests.md) | the 213 Python tests, what each pins and where it goes |

## Status: done

* Every crate is implemented; no `todo!()` is left. The Python code (`app.py`, `cli.py`,
  `desktop_auth.py`, `core/`, `tests/`) is removed; its last commit is
  `47d1bc0dd4c19fb35ca1dca91718c74e07acb96c`.
* `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo test --workspace` pass in `rust/`; the desktop shell's tests pass in `desktop/src-tauri`.
* Parity: `rust/parity/run.sh` compares the Python app (at that commit) and the Rust server route by
  route and command by command: 164 of 164 cases answer the same.
* `rust/parity/golden/`: 22 golden files generated from the Python code; the golden tests stay.
* The desktop app embeds the server (`desktop/`); from its AppImage, Antigravity's guard hook is the
  AppImage file itself (`giga_engine::agy::appimage_of`).
* Tests cannot start a real `claude`, `agy` or `npx`: the `test-guard` feature of giga-engine
  (`process::refuse_real_program`) is on in the other crates' tests and in the parity build, and
  `GIGA_NO_TOOL_FALLBACKS=1` turns off the engine fallback paths (`/usr/bin/claude`, ...) there.

Accepted differences since Python was removed: the hints that named Python commands now name `giga`
("Run `giga browser-login`", "Run `giga serve` and open the page.", and the page's "Start the app with:
giga serve"). The harness maps the Python CLI's old wording before comparing (`PYTHON_HINTS`); no case
reaches those strings today. The page both servers serve in the harness is this tree's `static/`.

## The Python code, for comparisons

The Python app is kept only as a git commit. `rust/parity/python-checkout.sh DIR` writes its code into
`DIR`. Everything that compares with Python reads it from `GIGA_PYTHON_REPO`:

* `rust/parity/run.sh` does this by itself (into a temporary folder that it removes afterwards), unless
  `GIGA_PYTHON_REPO` is already set;
* the golden-file generators: `GIGA_PYTHON_REPO=DIR python3 -I parity/gen_golden.py` (likewise
  `crates/giga-jobs/tests/data/gen_harvest.py` and `gen_setup.py`); run them inside `unshare -rn`;
* the `core/db.py` cross-check in `crates/giga-core/tests/db.rs`, which is skipped without it.

## Commands (in `rust/`)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
unshare -rn sh -c 'ip link set lo up; cargo test --workspace'
                                           # GIGA_PYTHON_REPO=DIR also runs the core/db.py cross-check
parity/run.sh                              # Python (47d1bc0) vs Rust, route by route (needs python3 >= 3.12)
parity/python-checkout.sh /tmp/py && GIGA_PYTHON_REPO=/tmp/py python3 -I parity/gen_golden.py
                                           # regenerate the golden files (only to pin a new case)
cargo audit
```
