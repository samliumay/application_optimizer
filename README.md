<p align="center">
  <img src="assets/giga.jpg" alt="Unemployment Solver Giga" width="320" />
</p>

<h1 align="center">Unemployment Solver Giga</h1>

<p align="center">
  <b>Clone the repo, drop in your CV, and apply to jobs across the world while sleeping like a giga.</b>
</p>

A personal job-search tool written in Rust. It harvests engineering roles, scores them against your profile, picks a matching CV, and fills out applications in a real browser through [Claude Code](https://claude.com/claude-code) or [Antigravity](https://antigravity.google). Built and tested on Linux only; no promises beyond that.

## Quickstart

Requires [Rust](https://rustup.rs) 1.90+, Node.js (`npx @playwright/mcp`), Brave, Chromium, or Chrome, and either `claude` or `agy` signed in.

```bash
git clone https://github.com/samliumay/unemployment_solver_giga.git
cd unemployment_solver_giga
cargo build --release --manifest-path rust/Cargo.toml -p giga-cli
rust/target/release/giga serve
```

1. Open `http://127.0.0.1:8787`, go to **About you**, add your CV, and check your details.
2. Click **Login Browser**, sign in to LinkedIn, Kariyer.net, Indeed, and optionally Gmail for emailed verification codes, then close that window.
3. Open a job under **Jobs** and test once with **Fill in, let me review**.
4. Press **Turn on** under **Auto-Apply**. Skipped forms and saved answers live under **Apply yourself**; per-engine timings are in **History**.

## Before you run it

- **Account risk:** Automated applying can violate site terms and get your account restricted or closed. Everything submits in your name, so keep your profile accurate.
- **No CAPTCHA solving or NATO forms:** When a CAPTCHA appears, the app sends a desktop notification and waits up to 2 minutes for you to solve it, or moves the job to **Apply yourself**. NATO vacancies are never filled in by AI.
- **Gmail codes and privacy:** If Gmail is signed in, the worker can read one emailed verification code (like Greenhouse's) without clicking links. Your profile, CV, job pages, and any code email go to Anthropic or Google depending on your engine. Local settings and state stay in gitignored `config/` and `data/`.

## Desktop app (Linux)

Bundles the Rust server on a private port with a per-launch secret and a tray indicator. Requires Tauri system packages; see [desktop/README.md](desktop/README.md) for setup, security details, and the VMware `linuxdeploy` workaround.

```bash
cd desktop && npm ci && npm run build:appimage
scripts/install-linux.sh src-tauri/target/release/bundle/appimage/Unemployment-Solver-Giga_0.1.2_amd64.AppImage
```

Start it with `unemployment-solver-giga` or from your app menu. It opens its own window against the clone you installed from.

## Sources, config, and CLI

- **Job sources:** LinkedIn, Kariyer.net, Indeed, custom URLs under **Career pages**, ATS boards in `config/companies.json` (Greenhouse, Lever, Ashby, Workable, SmartRecruiters, Recruitee, Personio, Teamtailor), and remote feeds (Remote OK, Himalayas, We Work Remotely). Opt-in browser sites (Yenibiriş, SecretCV, Youthall, XING, StepStone, Welcome to the Jungle, Wellfound) run only when ticked under **Also search and apply on**.
- **AI engines:** Pick Claude Code, Antigravity, or auto in the UI or via `giga engine antigravity|claude|auto`. Lockdown and quota handling are documented in [docs/engines.md](docs/engines.md).
- **Config and data:** Missing `config/*.json` files are seeded from examples on first run. Set `captcha_wait_seconds` (default `120`, `0` to skip immediately) or `email_codes` (default `true`) in `config/automation.json`. With `email_applications: true`, an ad that asks for applications by email gets one from your Gmail in the same browser: only to an address the app read from the ad's own text, with only your CV attached, and never in review mode. Override the data directory with `--root DIR` or `APPLICATION_OPTIMIZER_HOME`.
- **CLI:** Run `giga --help` for `harvest`, `top`, `apply`, `browser-login`, `preflight`, `runs`, `queue-preview` (what Auto-Apply would pick next, nothing sent) and `import-history` (bring the sent jobs of an older `applications.db` back, so no role is applied to twice). Install globally with `cargo install --path rust/crates/giga-cli`.

[MIT License](LICENSE)
