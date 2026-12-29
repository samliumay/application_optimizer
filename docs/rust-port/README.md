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

## Status (scaffold)

* `rust/` workspace with six crates and `giga-parity`; everything compiles; `cargo fmt --check`,
  `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass; `cargo audit`
  finds nothing.
* Implemented and tested now: the root folder, the child environment (moved from the desktop shell),
  Python-compatible JSON/`int()`/`str()`/slicing/folding/timestamps, the shared types, the agy guard hook
  (`giga agy-guard`), the loopback/Host/Origin checks and the desktop secret, static files, the route
  table and request dispatch order, `serve()`, the CLI's argument parsing.
* Every other public function exists with its final signature and `todo!("WPn: ...")`.
* `rust/parity/golden/`: 22 golden files generated from the Python code (`python3 -I rust/parity/gen_golden.py`).
* `rust/parity/run.sh --python-only`: the harness boots the Python app on the fake fixture inside a
  private network namespace and gets all 96 answers; the Rust side joins when WP5 is done.

## Commands (in `rust/`)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
parity/run.sh                       # Python vs Rust, route by route (needs python3 >= 3.12)
python3 -I parity/gen_golden.py     # regenerate the golden files, only when the Python behaviour changes on purpose
cargo audit
```
