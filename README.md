<p align="center">
  <img src="assets/giga.jpg" alt="Unemployment Solver Giga" width="320" />
</p>

<h1 align="center">Unemployment Solver Giga</h1>

<p align="center">
  <b>Clone the repo, drop in your CV, and apply to jobs across the world while sleeping like a giga.</b>
</p>

A side project I built for my own job search. It harvests engineering jobs, scores them against your profile, picks the right CV, and applies through a real browser using Claude Code or Antigravity (LinkedIn, Kariyer.net, Lever, Greenhouse, Ashby, and custom career pages).

It works for me, on Linux. No promises beyond that.

## Good to know
- Automated applications can break a site's terms, and **your account can be restricted or closed**.
- Applications go out in your name, so check that everything in your profile is true.
- It does not solve robot tests or forms you must write yourself. Those jobs go to the **Apply yourself** list.
- Your profile, CV and the job pages are sent to the AI engine you use (Anthropic for Claude Code, Google for Antigravity). Your data is stored in `config/` and `data/`, which Git ignores.

## Run it
You need Python 3.12+, Node.js, Brave, Chromium or Chrome, and one AI engine, signed in: [Claude Code](https://claude.com/claude-code) (`claude`) or [Antigravity](https://antigravity.google) (`agy`).

```bash
git clone https://github.com/samliumay/unemployment_solver_giga.git
cd unemployment_solver_giga
python3 app.py
```

1. Open http://127.0.0.1:8787, go to **About you**, add your CV and check your details.
2. Press **Login Browser**, sign in to LinkedIn and Kariyer.net, and close that window.
3. Try one job first: open it under **Jobs** and press **Fill in, let me review**.
4. Press **Turn on** under **Auto-Apply**. It applies on its own until you turn it off.

To cover one company, paste its career page under **Career pages**.

Pick the engine in the app (the engine box at the bottom of the sidebar, or **Settings > AI engine**), or run `python3 cli.py engine antigravity` (or `claude`, or `auto`). How each engine is locked down: [docs/engines.md](docs/engines.md).

There is also a command line: `python3 cli.py --help`.

### Desktop app (Linux)
A window instead of a browser tab: it starts `app.py` on a private port with a one-time secret, shows Auto-Apply in the tray and stops the server when you quit. Building it needs Rust and the Tauri system packages ([desktop/README.md](desktop/README.md)). Build and install from your clone:

```bash
cd desktop && npm ci && npm run build:appimage
scripts/install-linux.sh src-tauri/target/release/bundle/appimage/Application-Optimizer_0.1.0_amd64.AppImage
```

Then start it with `unemployment-defeater-giga` (or `appopt`), or from the app menu.

- It runs the Python code from the clone you installed it from, so your `config/` and `data/` stay where they are. Changes to the Python code or the UI apply the next time you start it; rebuild only when `desktop/` changes.
- If the AppImage step fails with a `/usr/lib/vmware/...` library error, see the workaround in [desktop/README.md](desktop/README.md#building-the-appimage).

Details and security notes: [desktop/README.md](desktop/README.md).

### Rust port (branch `rust-port`, in progress)
The app is being moved to Rust: one `giga` binary (`giga serve` replaces `python3 app.py`, the other
subcommands replace `cli.py`) and the desktop app with the server built in, no Python. Same page, same
API, same `config/` and `data/`. Plan and status: [docs/rust-port/](docs/rust-port/README.md).

[MIT license](LICENSE)
