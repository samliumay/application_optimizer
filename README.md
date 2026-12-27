# Application Optimizer

A small side project I made for my own job search. It finds jobs, scores them against my profile, picks a CV and applies through a real browser with Claude Code or Antigravity. It is built for engineering jobs, mostly in Turkey (LinkedIn, Kariyer.net, Lever, Greenhouse, Ashby).

It works for me, on Linux. No promises beyond that.

## Good to know
- Automated applications can break a site's terms, and **your account can be restricted or closed**.
- Applications go out in your name, so check that everything in your profile is true.
- It does not solve robot tests or forms you must write yourself. Those jobs go to the **Apply yourself** list.
- Your profile, CV and the job pages are sent to the AI engine you use (Anthropic for Claude Code, Google for Antigravity). Your data is stored in `config/` and `data/`, which Git ignores.

## Run it
You need Python 3.12+, Node.js, Brave, Chromium or Chrome, and one AI engine, signed in: [Claude Code](https://claude.com/claude-code) (`claude`) or [Antigravity](https://antigravity.google) (`agy`).

```bash
git clone https://github.com/samliumay/application_optimizer.git
cd application_optimizer
python3 app.py
```

1. Open http://127.0.0.1:8787, go to **About you**, add your CV and check your details.
2. Press **Login Browser**, sign in to LinkedIn and Kariyer.net, and close that window.
3. Try one job first: open it under **Jobs** and press **Fill in, let me review**.
4. Press **Turn on** under **Auto-Apply**. It applies on its own until you turn it off.

To cover one company, paste its career page under **Career pages**.

Pick the engine under **Settings > AI engine**, or run `python3 cli.py engine antigravity` (or `claude`, or `auto`). How each engine is locked down: [docs/engines.md](docs/engines.md).

There is also a command line: `python3 cli.py --help`.

[MIT license](LICENSE)
