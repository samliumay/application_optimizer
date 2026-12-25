# Application Optimizer

A local job-application tool. It searches job boards, scores each job against your profile, picks the right CV, and fills in and submits applications with Claude Code driving a real browser. Jobs that need a person go to a separate list. It is built around the Turkish market (LinkedIn, Kariyer.net) and engineering roles, and also covers Lever, Greenhouse, Ashby, NATO and remote feeds.

> **Before you use it**
> - Automated activity can break the terms of LinkedIn, Kariyer.net and other sites, and **your account can be restricted or closed**. You use this at your own risk.
> - Applications go out in your name. Start in review mode, and check that every line in your profile is true.
> - Some employers reject applications written with AI. Read each employer's rules.
> - Your profile, CV and the job page text are sent to Claude. Everything else stays on your computer.

## Requirements
- Python 3.12 or newer. There are no Python packages to install.
- [Claude Code](https://claude.com/claude-code), signed in. Each application uses part of your Claude limit.
- Node.js (`npx` runs the Playwright MCP server).
- Brave, Chromium or Chrome. Tested on Linux only.

## Setup
```bash
git clone https://github.com/samliumay/application_optimizer.git
cd application_optimizer
python3 app.py
```
Open http://127.0.0.1:8787 and go to **About you**:
1. Add your CV as a PDF and press **Fill in this page from the CV**. Claude reads it; you check every line. This needs `pdftotext` (package `poppler` or `poppler-utils`); without it, type your details in.
2. Add the answers forms often ask for, such as notice period and salary.
3. Write instructions for the agent: what to avoid, how to answer, companies to always or never apply to, and job titles to look for.
4. Save. Nothing can be sent before your name, email and CV are there.

Everything is stored in `config/` and `data/` on your computer, and Git ignores those files. The boards and searches to watch are in `config/companies.json`. The match score is written for engineering jobs, so other fields will find little.

Sign in once to LinkedIn and Kariyer.net, close the window, then check the setup:
```bash
python3 cli.py browser-login
python3 cli.py preflight
```

## First application, in review mode
Claude fills in the form and stops before Submit:
```bash
python3 cli.py harvest
python3 cli.py top --limit 15
python3 cli.py apply --job-id 1 --mode draft_and_pause
```

## Auto-apply
Run `python3 app.py`, open http://127.0.0.1:8787 and press **Turn on**. From then on it works alone:
1. Searches every source for new jobs (every 3 hours by default).
2. Applies to the best matches and submits them, up to the daily limit and at most 3 per company in 30 days.
3. Answers the questions itself. Skips any job that needs you (login, CAPTCHA, missing facts, forms you must write yourself) and continues. The reason is in History, and the job is under Jobs with the status Skipped.
   **Where to apply** in Settings limits this to Turkey, puts Turkey first, or covers everywhere. Jobs you shortlist are always included.
   It switches platform for the rest of the round after 3 in a row that were closed, failed or already applied to, or 5 in a row that could not be sent, and returns to it after 30 minutes. Kariyer.net has its own minimum score (55 by default). **LinkedIn Easy Apply jobs first** puts those ahead of the rest.
4. Waits, then starts again. It stays on across restarts of `app.py` until you turn it off.

The app must be running for this to work. For a single batch from the terminal:
```bash
python3 cli.py auto-apply --min-score 65 --max 10      # submits; add --mode draft_and_pause to review first
```
Press `Ctrl+C` once to finish the current application and stop, twice to stop immediately.

## Safety
- **No CAPTCHA or login bypass.** The job is skipped. LinkedIn and Kariyer.net are skipped for the rest of the round after one login wall or CAPTCHA, other portals after two.
- **Worker sandbox.** The worker runs with `--tools "" --permission-mode dontAsk --allowedTools "mcp__playwright__*"`: no shell and no file tools. Playwright can only read that run's own folder, which holds a temporary copy of the CV, and of your transcript if `transcript` in `config/profile.json` names a file. It is uploaded only where a form asks for one.
- **No invented facts.** Answers come from `config/profile.json` and `config/qa_bank.json`. Optional unknown questions stay blank. If a required fact is missing, or the form says you must write the answers yourself, the job is skipped. Only runs you start with "Fill in, let me review" wait for you, under **Needs you**. Required privacy notices are accepted, marketing opt-ins declined, and "written without AI" pledges are never agreed to.
- **No double applications.** If the worker dies after opening a form, the job is skipped as "may already be sent" and is never retried automatically. The same role from another source is skipped.
- **Limits.** A daily cap, a per-company cap, a random 35–65s pause between applications, and a stop after 3 failures in a row.
- **Claude limit.** When your limit is used up, it waits until the reset time and continues with the same job. Jobs you queued yourself stay queued.
- **Local only.** The server refuses requests from other websites.

---

## Web Dashboard (`app.py`)
```bash
python3 app.py                # Starts http://127.0.0.1:8787
python3 app.py --port 8787
```
- **Auto-Apply:** the on/off switch, today's progress, jobs that need you, history and settings.
- **Apply yourself:** jobs only a person can finish, grouped by reason (robot test, login, your own answers, possibly sent) plus open NATO vacancies. For NATO, each round writes a requirement check for up to 3 vacancies, plus a letter draft unless the vacancy forbids AI-prepared applications; you review and send them.
- **Replies:** what each company answered, interview times, and applications without a reply for 2 weeks. You record the answers; the app does not read email.
- **About you:** your CV, details, form answers and instructions for the agent.
  It also checks your LinkedIn and Kariyer.net profiles: **Check profile** only reads and lists what is missing or wrong, and **Fill in selected** saves the changes you ticked. It never touches your photo, contact details or privacy settings and never deletes anything.
- **Jobs:** search and filter, apply to one job, CV choice, fit analysis, drafts and notes.

**Clear history** (or `python3 cli.py clear-history`) deletes finished run records and their screenshots. Jobs stay marked as applied.

### Auto-Applier HTTP API Endpoints
- `GET /api/auto/status` — Live queue state, preflight checks, daily cap progress, paused runs, and DB stats.
- `GET /api/auto/runs?status=&limit=50` — Recent automation runs + paused runs.
- `GET /api/auto/screenshot?path=...` — Serves run screenshots strictly confined inside `data/screenshots/`.
- `POST /api/auto/autopilot` — Turns autopilot on/off and saves settings (`{enabled, force, settings}`).
- `POST /api/auto/clear-history` — Deletes finished runs (`{include_paused}`).
- `POST /api/auto/login-browser` — Launches persistent Brave/Chromium login window.
- `POST /api/auto/apply-one` — Starts a single-job Claude Computer-Use run (`{job_id, mode, cv_override, engine}`).
- `POST /api/auto/start-queue` — Starts background autopilot batch (`{mode, sources, min_score, max_count, only_shortlisted, cooldown_min, cooldown_max, engine, cv_override}`).
- `POST /api/auto/stop-queue` — Requests graceful or force stop (`{force: bool}`).
- `POST /api/auto/resume` — Resumes, marks applied, or skips a paused run (`{run_id, human_answer, save_to_qa, action, mode_override}`).
- `POST /api/auto/discover` — Runs logged-in Kariyer.net or LinkedIn Easy Apply discovery (`{portal, query_url, query_name, query_index, max_jobs, engine, sync}`).

---

## CLI Reference (`cli.py`)
```bash
python3 cli.py harvest [--mode all|TR|NATO|linkedin|ats|public] [--min-score 38]
python3 cli.py top [--limit 20] [--region all|TR|NATO|EMEA] [--track all|cyber|ai|devsecops|software|embedded]
python3 cli.py export

python3 cli.py preflight
python3 cli.py browser-login [--urls https://...]
python3 cli.py discover --portal kariyer|linkedin [--query-index 0] [--url ...] [--max-jobs 15] [--engine playwright_mcp|chrome]
python3 cli.py apply --job-id <ID> [--mode draft_and_pause|auto_submit] [--cv /path/to.pdf] [--engine playwright_mcp|chrome]
python3 cli.py auto-apply [--mode auto_submit|draft_and_pause] [--sources all|linkedin,kariyer,ats,baykar] [--min-score 65] [--max 10] [--shortlisted-only] [--cooldown-min 35] [--cooldown-max 65] [--engine playwright_mcp|chrome]
python3 cli.py runs [--status all|paused|applied|failed] [--limit 20]
python3 cli.py clear-history
```

## Tests
```bash
python3 -m unittest discover -s tests
```
Checks of your own CVs and history are skipped until those exist.

## License
[MIT](LICENSE)
