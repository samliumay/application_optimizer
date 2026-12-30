# Routes (the HTTP API contract)

Source: `app.py` (`OptimizerHandler`, `GET_ROUTES`, `POST_ROUTES`) and `desktop_auth.py`. The Rust server
(`giga-server`) must answer every request below with the same status, the same `Content-Type`, and the
same JSON after parsing (key order is kept too, but JavaScript does not depend on it). The parity
harness (`rust/parity/`, 96 cases) checks this against the running Python app.

Conventions used below:

* **qs** is `parse_qs(urlparse(path).query)`: blank values are dropped (`?status=` is the same as no
  `status`), `+` is a space, the first value wins. `int(x)` errors are Python's
  `invalid literal for int() with base 10: 'x'` and become **400** (a `ValueError`).
* **body** is the JSON object sent with POST. No `Content-Length` or `0` → `{}`. Over 16 MiB → **400**
  `{"error": "The file is too large."}` and the connection is closed without reading the body. Invalid
  JSON → **400** `{"error": "<json error>"}` (the text differs between Python and Rust; only the
  status is compared). A JSON value that is not an object → **400**
  `{"error": "The request body must be a JSON object."}`. `body.get(k)` semantics: missing = `null`.
* `str(x or default)` means Python's truthiness: `0`, `""`, `[]`, `{}`, `false` and `null` all take the
  default; `str(5)` is `"5"`, `str(true)` is `"True"`.
* Every JSON answer: `Content-Type: application/json; charset=utf-8`, body `json.dumps(payload,
  ensure_ascii=False)`.
* **Errors**: a `ValueError` raised in a route → **400** `{"error": str(exc)}`; any other exception →
  **500** `{"error": str(exc)}`. Unknown path → **404** `{"error": "Not found"}`.
* **"result"**: `_send_result(res)`: **200** if `res["ok"]`, else **409** if the lowercased error
  contains `already running`, `lock` or `held by`, else **400**. The body is `res` unchanged.
* `stats` is always `JobDB.stats()` (see the example under `GET /api/stats`).

## Who may ask (every method, every path)

Checked in this order:

1. A method other than GET and POST (HEAD, PUT, DELETE, OPTIONS, PATCH, ...) → **501** with Python's
   HTML error page (`Unsupported method ('PUT')`), even without the desktop secret. HEAD gets no body.
2. `_is_local_request()`, else **403** `{"error": "Forbidden"}`:
   * the client address is loopback (127.0.0.0/8, ::1, ::ffff:127.x.x.x);
   * `urlparse("//" + Host.strip().lower()).hostname` is `127.0.0.1`, `localhost`, `::1` or the bind
     address (`--host`); a missing Host is refused;
   * an `Origin` header, if present, equals `"http://" + <lowercased Host>` (`null` is refused).
3. With the desktop secret (desktop app only, `desktop_auth.guard`):
   * `GET /desktop/session?token=<secret>`: right secret → **303**, `Location: /`,
     `Set-Cookie: ao_desktop=<secret>; Path=/; HttpOnly; SameSite=Strict`; wrong or missing → **403**.
     Both: empty body, `Content-Type: text/plain; charset=utf-8`, `Cache-Control: no-store`,
     `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff`. (Before the secret check of 4.)
   * every other request needs `X-Desktop-Token: <secret>` or the `ao_desktop` cookie (constant-time
     compare), else **403** `{"error": "Forbidden"}`.
   * In Python the secret arrived in `APPLICATION_OPTIMIZER_TOKEN` and was removed from the
     environment at start. In Rust the desktop passes it in memory (`ServerConfig::desktop_token`); it
     never enters the environment. `giga serve` still takes it from `APPLICATION_OPTIMIZER_TOKEN`
     (trimmed; under 32 characters stops the server), like `python3 app.py`, for launchers that start
     the server as a separate program; `ChildEnv` never passes the variable on.

## Static files (GET)

| Path | Content-Type | Notes |
|---|---|---|
| `/`, `/index.html` | `text/html; charset=utf-8` | `static/index.html` (routes `get_index`) |
| `/static/app.css` | `text/css; charset=utf-8` | |
| `/static/app.js` | `text/javascript; charset=utf-8` | |
| `/static/giga.jpg` | `image/jpeg` | `assets/giga.jpg` |

Byte answers (`_send_bytes`) add `X-Content-Type-Options: nosniff`. Any other `/static/...` → 404 JSON.
Nothing in the request picks a file. The Rust server builds these four files into the binary
(`include_bytes!`); `giga serve --static-dir DIR` reads them from a folder instead.

## GET routes

### `GET /api/meta`
No inputs. Answer:
```json
{"profile": {...profile.json...}, "qa_bank": {...}, "companies": {...},
 "claude_available": true,
 "ai_engine": {"name": "claude", "label": "Claude Code", "chosen": "claude", "ok": true, "path": "/usr/bin/claude",
               "signed_in": null, "model": "sonnet", "agy_model": "gemini-4-neon-medium", "agy_model_set": "",
               "installed": {"claude": true, "antigravity": true}, "quota": [], "chrome_engine": true, "warnings": []},
 "stats": {...}}
```
`ai_engine` is `engine_status(cfg, check_login=False)` (never runs `agy usage`). `claude_available` is
`find_binary("claude") is not None`. The in-memory profile, Q&A bank and companies, as read last.

### `GET /api/profile`
`about_you(profile, qa_bank, CV_DIR)`:
```json
{"identity": {"full_name": "...", ...}, "education": [...], "experience_summary": [...],
 "embedded_and_systems": [...], "certifications": [...], "guidance": {...},
 "answers": {"quick_fields": [...], "standard_answers": [...], "auto_answers": {...}, "learned_answers": [...]},
 "master_cv": "/abs/cv.pdf", "cvs": {"general": {"ai": "", "cyber": "...", ...}, "global": {...}, "nato": {...}},
 "cv_files": ["/abs/a.pdf", ...], "problem": ""}
```
While the profile is the example person (no email or `@example.com`), every identity value is `""`,
the lists are `[]`, answers keep only `eeo_policy`/`salary_policy`, and CVs that do not exist are `""`.
`quick_fields` leaves out entries whose value equals an identity value. `problem` is `setup_problem`.

### `GET /api/career-pages`
`{"pages": [<data/career_pages.json pages with a url>], "reading": "<url being read or ''>"}`.

### `GET /api/profile/sites`
`{"sites": {"linkedin": {"checked_at", "status", "message", "changes": [...]}, "kariyer": {...}},
"running": "<site name being checked or ''>"}`. A site never checked is
`{"checked_at": "", "status": "", "message": "", "changes": []}`.

### `GET /api/summary`
```json
{"runs": {"failed": 1}, "sent": [{"company": "...", "title": "..."}], "human": 2,
 "closing": [{"title": "...", "closes": "2027-01-05"}],
 "interviews": [{"company": "...", "title": "...", "at": "2027-01-01T10:00"}], "quiet": 1}
```
`runs`: runs finished in the last 24 h by status; `sent`: applied runs in the last 24 h, newest first;
`human`: size of the "Apply yourself" list; `closing`: NATO deadlines today..today+7 (local dates);
`interviews`: `status = 'interview'` with `interview_at[:10]` in today..today+7, sorted; `quiet`: applied
more than 14 days ago and still `applied`.

### `GET /api/applications`
`{"jobs": [{"id", "company", "title", "location", "url", "status", "applied_at", "interview_at", "notes",
"cv_path", "quiet": bool}]}`: statuses applied/interview/offer, and rejected with an `applied_at`; newest
`applied_at` first, then id desc.

### `GET /api/stats`
```json
{"total": 8, "high_match": 4, "tr_count": 2, "nato_count": 1,
 "by_status": {"applied": 1, "interview": 2, "new": 3, "skipped": 2},
 "by_track": {"ai": 1, "cyber": 2, "devsecops": 1, "software": 2},
 "applied_today": 0, "paused_runs": 0}
```
Also the desktop app's readiness probe (with `X-Desktop-Token`).

### `GET /api/jobs`
qs: `status` (default `""`: hides skipped; `all`: everything; else that status), `track` (`all`),
`region` (`all`, `TR` (TURKEY_SQL), `NATO` (NATO_SQL), `EMEA`, else `region = ?`), `min_score`
(`int(... or 0)`), `search` (lowercased LIKE on title, company, location, description), `limit`
(`int(... or 250)`). Answer `{"jobs": [...], "stats": {...}}`; each job is the full row **without**
`description`, `claude_analysis`, `claude_draft`, `prepared`, `cv_advice`. Order: interview,
shortlisted, new, applied, others; then score desc, updated_at desc. `min_score=abc` → 400.

### `GET /api/jobs/<id>`
Only when the last segment is all digits (`str.isdigit`). `{"job": {...full row with reasons...}}`, or
**404** `{"error": "Job not found"}`. `/api/jobs/abc` → 404 `Not found`.

Job row shape (`_row_to_dict`): `id, external_id, company, ats, title, location, region, url,
description, score, track, tier, cv_path, status, notes, claude_analysis, claude_draft, created_at,
updated_at, applied_at, human_reason, human_detail, prepared, interview_at, cv_advice, reasons`.

### `GET /api/export.csv`
`text/csv; charset=utf-8`, `Content-Disposition: attachment; filename="applications_export.csv"`. Header
`ID,Status,Score,Track,Tier,Company,Title,Location,CV,URL,AppliedAt,Notes`, Python `csv.writer`
(`\r\n` line ends, quotes only when needed), skipped jobs left out, score desc.

### `GET /api/cv/view?path=...`
Missing `path` → **400** `{"error": "Missing path parameter"}`. The path is `expanduser().resolve()`d;
allowed if it is inside the profile's `cv_root` (resolved at load), inside `data/cvs/`, or equal to the
resolved master CV; it must be a file ending in `.pdf` (case-insensitive). Else **404** `{"error": "CV
file not found or outside allowed CV paths"}`. Answer: the bytes, `application/pdf`,
`Content-Disposition: inline; filename*=UTF-8''<quote(name)>` (Turkish letters work).

### `GET /api/auto/status`
`AutoApplyManager.get_status()` plus `stats`, `setup_problem` (string) and `human_count`:
`running, apply_running, discover_running, stop_requested, mode, engine, current_job (null or {id,
company, title, portal, url}), current_run_id, processed_in_batch, max_in_batch, last_event,
profile_task, reading_page, last_discover_result, applied_today, max_per_day, preflight, paused_runs,
autopilot, stats, setup_problem, human_count`. `preflight` is `preflight_check(...)` (runs
`engine_status(check_login=True)`, which may run `agy usage`, probes the CDP port 9333, reads the
browser profile lock). `autopilot` is `autopilot_state()`: the settings without `last_harvest_at` /
`discover_index`, plus `enabled, phase, next_cycle_at, blocked_portals`. Polled every 5 s by the tray.

### `GET /api/human`
`{"jobs": [...]}`: `list_human_jobs()` without `description`; each job has `closes` (`YYYY-MM-DD` or
`""`), NATO jobs get `human_reason: "nato"`, closed NATO vacancies are left out.

### `GET /api/auto/runs`
qs: `status` (stripped, lowercased; `paused` = the paused list), `limit` (`max(1, min(int(... or 50),
200))`). Answer `{"runs": [...], "paused_runs": [...]}`. An unknown status → **400**
`{"error": "Invalid run status: x"}`. Run shape (lists leave out `raw_output`): `id, job_id, portal,
mode, engine, status, cv_used, started_at, finished_at, question_needed, human_answer,
confirmation_text, error_message, [raw_output,] archived, company, title, url, location, ats, steps,
filled_fields, screenshots`.

### `GET /api/auto/screenshot?path=...`
Missing → **400** `Missing path parameter`. A relative path is taken from `data/screenshots/`; the
resolved path must be inside it and a file, else **404** `{"error": "Screenshot not found or outside
screenshots directory"}`; extension not png/jpg/jpeg/webp → **400** `{"error": "Unsupported screenshot
file type"}`. Answer: the image with `Cache-Control: no-cache`.

## POST routes

Before any POST route: if the path is one of `/api/auto/apply-one`, `/api/auto/start-queue`,
`/api/auto/resume`, or it is `/api/auto/autopilot` with `body.enabled === true`, and
`str(body.get("action") or "resume") == "resume"`, and `setup_problem(profile)` is not empty → **400**
`{"ok": false, "error": "<problem>"}`. (So resume with `action: "skip"` and turning the autopilot off
always work.) Then the route table, then `/api/jobs/<id>/<action>` (exactly 4 segments), else 404.

| Route | Body (defaults) | Answer and status | Side effects |
|---|---|---|---|
| `/api/profile` | the "About you" page | `{"ok": true, ...about_you...}`; 400 with `save_about_you`'s messages (`Enter your full name.`, `Enter your email address.`, `Enter your city and country, for example: Ankara, Turkey.`, `Education has the wrong format.`, `Text was expected.`, `A list was expected.`, `Choose a CV from the list.`) | Under `qa_file_lock`: writes `config/profile.backup.json`, `config/qa_bank.backup.json` (the previous contents), then `profile.json`, `qa_bank.json`; reloads; `reroute_cvs` if `cvs`/`master_cv` changed |
| `/api/profile/cv` | `name`, `data` (base64 PDF) | `{"ok": true, "path": "/abs/data/cvs/<Name>.pdf", "cv_files": [...]}`; 400 `The file did not arrive correctly. Try again.`, `The CV must be smaller than 10 MB.`, `The CV must be a PDF file.` | Writes `data/cvs/<stem>.pdf` (`[^\w.-]+` → `_`, ≤ 80 chars, `_2`, `_3` … if taken by a different file) |
| `/api/profile/read-cv` | `path` (must be in `list_cvs`) | `{"ok": true, "found": {identity, education, experience_summary, embedded_and_systems, certifications}}`; 400 `Choose a CV from the list.`; 400 from `cv_text` (`pdftotext` missing, too little text); 500 `The CV could not be read. ...` or an engine error | Runs `pdftotext`, then one text call (150 s) |
| `/api/profile/sites/check` | `site` | `{"ok": true, "started": true}` or 400 `{"ok": false, "error"}` (`setup_problem`, `Choose LinkedIn or Kariyer.net.`, `_browser_problem`, busy) | Background profile check |
| `/api/profile/sites/fill` | `site`, `changes` (a list of `{id, new}`) | as check; 400 `Select at least one change.` when `changes` is not a list or nothing matches an unsaved change | Background fill |
| `/api/career-pages` | `url`, `apply_all` (`=== true`) | `{"ok": true, "started": bool, "note": ""}` or 400 `{"ok": false, "error"}` (`Enter the web address of a career page, ...`, `You can save up to 50 career pages.`) | Saves to `data/career_pages.json`, then tries to read it now |
| `/api/career-pages/read` | `url` | `{"ok": true, "started": true}` or 400 (`This career page is not saved.`, browser problem, busy) | Background read |
| `/api/career-pages/remove` | `url` | `{"ok": true}` (always) | Removes it from the file |
| `/api/harvest` | `mode` (or `region`, default `all`), `min_score` (`int(body.get("min_score", 38))`) | `{"harvested", "inserted", "updated", "per_company", "errors", "stats"}` | Network (all configured sources), upsert, maybe `reroute_cvs` |
| `/api/jobs/manual` | `company`, `title` (required, stripped), `location` (`Ankara, Turkey`), `url`, `description`, `region` (`TR`), `tier` (`general` if region TR else `global`) | `{"ok": true, "job": {external_id "manual:<time_ns>", company, ats "manual", title, location, region, url, description, score, track, tier, cv_path, reasons}, "stats"}`; 400 `Company and title are required`, `The job link must start with http:// or https://` | Upsert |
| `/api/settings/engine` | `ai_engine`, `agy_model` | `{"ok": true, "engine": engine_status(cfg)}`; 400 `{"ok": false, "error"}`: `ai_engine must be claude, antigravity or empty.`, `The Antigravity model must be a model name from \`agy models\`, such as gemini-4-neon-medium.`, `automation.json is not valid JSON; fix or remove it first.`, `automation.json must hold a JSON object.` | Writes `config/automation.json` (other keys kept; empty model removes `agy_model`). `engine_status` here uses `check_login=True` |
| `/api/auto/login-browser` | `preferred_browser` (else cfg, else `/usr/bin/brave`), `urls` (a list or absent) | 200 `{"ok": true, "locked": false, "pid", "browser", "profile_dir", "urls"}`; 409 when `locked`; 400 otherwise (`urls must be a list of URL strings`, no browser, launch failed) | Starts a detached browser |
| `/api/auto/autopilot` | `settings` (object), `enabled` (`true`/`false`), `force` | `{"ok": true, "autopilot": autopilot_state()}`; 400 `settings must be an object` or `{"ok": false, "error": <check message>}` | Saves settings (`data/autopilot.json`), starts or stops the loop |
| `/api/auto/clear-history` | `include_paused` (`=== true`) | `{"ok": true, "removed": n, "stats"}` | Deletes finished runs and their `data/screenshots/run_<id>/` |
| `/api/auto/apply-one` | `job_id` (int), `mode` (cfg `default_mode`), `cv_override`, `engine` (cfg `default_engine`) | result: `{"ok": true, "run_id", "job_id", "portal", "mode", "engine", "cv_used"}` or queued `{"ok": true, "queued": true, "run_id", "job_id", "mode"}`; 400 `Valid integer job_id is required`, `Job <id> not found` | Starts a worker thread |
| `/api/auto/start-queue` | `mode`, `sources` (list, or comma string; `all`/empty = every source), `min_score` (65), `max_count` (cfg `max_per_run`, 10), `only_shortlisted`, `cooldown_min`/`cooldown_max` (cfg, 35/65), `engine`, `cv_override` | result: `{"ok": true, "queued": n, "mode", "engine", "max_in_batch"}`; `{"ok": false, "error": "No eligible jobs matched the queue filters.", "queued": 0}` (400) | Batch thread |
| `/api/auto/stop-queue` | `force` (`bool(...)`) | 200 `{"ok": true, "stop_requested": true, "force", "terminated_process"}` | Stops everything; force kills the worker group |
| `/api/auto/resume` | `run_id` (int), `human_answer`, `save_to_qa` (default true), `action` (`resume`/`mark_applied`/`skip`), `mode_override` | result plus `stats`: e.g. `{"ok": true, "action": "skip", "run_id", "job_id", "stats"}`; 400 `Valid integer run_id is required`, `Run <id> not found.`, `This application was already sent.`, `Unsupported resume action: <a>`; 409 `Run <id> is already running or queued.` | Updates run and job; resume starts a worker; a saved answer is appended to `qa_bank.json` (then reloaded) |
| `/api/auto/discover` | `portal` (`kariyer`), `query_url`, `query_name`, `query_index`, `max_jobs` (15), `engine`, `sync` | async: result `{"ok": true, "started": true, "portal", "query_name"}`; sync: `discover_portal_sync` + `stats`, 200 if ok else 400 | Kariyer without `query_url`: preset by `query_index` (int, in range), else by `query_name`, else the first |

### `POST /api/jobs/<id>/<action>`
`<id>` is `int(...)` (`abc` → 400 `invalid literal ...`); unknown job → **404** `{"error": "Job not
found"}`; unknown action → **404** `Not found`.

| Action | Body | Answer | Notes |
|---|---|---|---|
| `update` | `status`, `notes`, `interview_at` (each `None` = unchanged) | `{"job": {...}, "stats"}` | 400 `Invalid status: x`; `interview_at` must pass `datetime.fromisoformat` (400 `Invalid isoformat string: 'x'`); any status clears `human_reason`/`human_detail`; `applied` sets `applied_at` once |
| `analyze` | | `{"job": {...}, "analysis": "..."}` | text call (90 s); 500 `'education'`-style KeyError if the profile lacks a fact |
| `cv-advice` | `cv` (optional, must be in `list_cvs`) | `{"job": {...}}` (`cv_advice` set) | 400 `Choose a CV from the list.`, `Add your CV under About you first.`; `pdftotext` + text call (150 s) |
| `prepare` | | `{"job": {...}}` (`prepared` set) | only `ats == "nato_unjobnet"`, else 400 `Only NATO jobs can be prepared`; fetches the vacancy page; text call (180 s) |
| `draft` | `question` (default: `Write a concise 3-4 sentence cover note explaining why I am a strong fit for this role.`), `language` (`English`) | `{"job": {...}, "draft": "..."}` | text call (90 s) |

## Start-up and shutdown (`app.main`)

* `python3 app.py [--host 127.0.0.1] [--port 8787]` → `giga serve [--host] [--port] [--root]`.
* Prints `Application Optimizer running at http://<host>:<port>` and
  `AI engine: <label> (<path or 'not found'>), model <model>`.
* `STATE.auto.recover()` (settles crashed runs, only when no other process holds the browser lock),
  then `resume_autopilot_if_enabled()` (prints `Autopilot is on and continuing.`).
* SIGTERM → like Ctrl+C: prints `\nShutting down.`, `STATE.auto.shutdown()`, closes the socket.
* Requests are not logged (`log_message` is silenced).
