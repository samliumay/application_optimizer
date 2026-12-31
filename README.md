<p align="center">
  <img src="assets/giga.jpg" alt="Unemployment Solver Giga" width="320" />
</p>

<h1 align="center">Unemployment Solver Giga</h1>

<p align="center">
  <b>Clone the repo, drop in your CV, and apply to jobs across the world while sleeping like a giga.</b>
</p>

A side project I built for my own job search. It harvests engineering jobs, scores them against your profile, picks the right CV, and applies through a real browser using Claude Code or Antigravity (LinkedIn, Kariyer.net, Indeed, the company boards Lever, Greenhouse, Ashby, Workable, SmartRecruiters, Recruitee, Personio and Teamtailor, the remote boards Remote OK, Himalayas and We Work Remotely, custom career pages, and if you pick them Yenibiriş, SecretCV, Youthall, XING, StepStone, Welcome to the Jungle and Wellfound).

It works for me, on Linux. No promises beyond that.

## Good to know
- Automated applications can break a site's terms, and **your account can be restricted or closed**.
- Applications go out in your name, so check that everything in your profile is true.
- It never solves robot tests (CAPTCHAs) itself. When one appears it sends you a desktop notification and waits up to 2 minutes for you to solve it in the browser window. If you don't, the job goes to the **Apply yourself** list, like forms you must write yourself. NATO vacancies are never filled in by the AI.
- If you sign in to Gmail in the Login Browser, the worker may open it to read a verification code a site has just emailed you (Greenhouse does this). It is told to read only that one email and never to click anything in it, but a page could still try to trick it. If you don't want that, leave Gmail signed out or turn it off (below).
- Your profile, CV and the job pages (and, for a code, that one email) are sent to the AI engine you use (Anthropic for Claude Code, Google for Antigravity). Your data is stored in `config/` and `data/`, which Git ignores.

## Run it
The app is written in Rust: one `giga` binary (the web app and the command line) and a desktop app with the server built in. **No Python is needed.**

You need:
- [Rust](https://rustup.rs) 1.90 or newer, to build it;
- Node.js, for the browser tools (`npx @playwright/mcp`);
- Brave, Chromium or Chrome;
- one AI engine, signed in: [Claude Code](https://claude.com/claude-code) (`claude`) or [Antigravity](https://antigravity.google) (`agy`).

```bash
git clone https://github.com/samliumay/unemployment_solver_giga.git
cd unemployment_solver_giga
cargo build --release --manifest-path rust/Cargo.toml -p giga-cli
rust/target/release/giga serve
```

1. Open http://127.0.0.1:8787 (in the [desktop app](#desktop-app-linux) the window opens by itself, so skip the address), go to **About you**, add your CV and check your details.
2. Press **Login Browser**, sign in to LinkedIn, Kariyer.net and Indeed (and Gmail and Baykar if you want), and close that window.
3. Try one job first: open it under **Jobs** and press **Fill in, let me review**.
4. Press **Turn on** under **Auto-Apply**. It applies on its own until you turn it off.

**Apply yourself** lists the jobs the worker had to skip. After you sign in with **Login Browser**, put a whole group (login or robot test) back in the queue with one button. For a form question, write your answer under the job: it is saved for later forms too, and the job is tried again. **History** shows which AI engine ran each application and how long it took.

To cover one company, paste its career page under **Career pages**, or add it to `ats_boards` in `config/companies.json` when it uses Greenhouse, Lever, Ashby, Workable (`"ats": "workable"`, `"slug"` from `apply.workable.com/<slug>`), SmartRecruiters, Recruitee, Personio or Teamtailor (the slug is the part before `.recruitee.com`, `.jobs.personio.de` or `.teamtailor.com`, or the company's own careers host). The remote boards are `public_feeds` with `"type": "remoteok"`, `"himalayas"` or `"weworkremotely"`.

Yenibiriş, SecretCV, Youthall, XING, StepStone, Welcome to the Jungle and Wellfound are searched only when you tick them under **Also search and apply on** (each search is a browser session). Then press **Login Browser** and sign in on their tabs too.

Two settings in `config/automation.json`: `"captcha_wait_seconds"` (default 120, `0` skips a CAPTCHA at once) and `"email_codes"` (default `true`; `false` stops the worker from opening Gmail).

Your settings and data are in the clone's `config/` and `data/`, which Git ignores. `giga` finds that folder by `--root DIR`, then `APPLICATION_OPTIMIZER_HOME`, then the current folder. Missing `config/*.json` files are made from the examples on first start.

Pick the engine in the app (the engine box at the bottom of the sidebar, or **Settings > AI engine**), or run `giga engine antigravity` (or `claude`, or `auto`). How each engine is locked down: [docs/engines.md](docs/engines.md).

The command line does the rest: `giga harvest`, `giga top`, `giga apply`, `giga browser-login`, `giga preflight`, `giga runs` and more (`giga --help`). To have `giga` on your PATH: `cargo install --path rust/crates/giga-cli` (into `~/.cargo/bin`).

### Desktop app (Linux)
A window instead of a browser tab: the server runs inside the app on a private port with a one-time secret, Auto-Apply shows in the tray, and quitting stops it. Building it needs the Tauri system packages ([desktop/README.md](desktop/README.md)). Build and install from your clone:

```bash
cd desktop && npm ci && npm run build:appimage
scripts/install-linux.sh src-tauri/target/release/bundle/appimage/Unemployment-Solver-Giga_0.1.1_amd64.AppImage
```

Then start it with `unemployment-solver-giga`, or "Unemployment Solver Giga" in the app menu. It runs on the clone you installed it from, so your `config/` and `data/` stay where they are. Changes to the page or the Rust code need a rebuild. If the AppImage step fails with a `/usr/lib/vmware/...` library error, see the workaround in [desktop/README.md](desktop/README.md#building-the-appimage).

### Switching from the Python version
Earlier versions were Python (`python3 app.py`, `python3 cli.py`, and the "Application Optimizer" desktop app). The Rust version reads and writes the same `config/` and `data/`, so there is nothing to migrate:

- `python3 app.py` → `giga serve`; `python3 cli.py <command>` → `giga <command>`, with the same options and output.
- **The desktop app installs next to the Python-based one, never over it.** It has its own app id (`io.github.samliumay.unemploymentsolvergiga`), AppImage name, settings, log and menu entry. The `unemployment-defeater-giga` command (and `appopt`) is set up only if it is free: if it still starts the Python-based app, the installer leaves it alone unless you ask with `scripts/install-linux.sh --switch-command <AppImage>`. Switching back is described in [desktop/README.md](desktop/README.md#install).
- Do not run the Python and the Rust version on one folder at the same time.
- The last commit with the Python code is `47d1bc0`; `rust/parity/run.sh` still compares the two from there.

Details and security notes: [desktop/README.md](desktop/README.md). How the port was done and checked against the Python version (route by route): [docs/rust-port/](docs/rust-port/README.md).

[MIT license](LICENSE)
