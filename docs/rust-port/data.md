# Data: the database, the config files and the state files

The Rust app reads and writes **the same files, in the same places, in the same formats** as the Python
app, so the owner can switch either way without migrating. Everything lives under one folder, the
*root* (`giga_core::Root`): for the owner, the clone of the repository, exactly as with
`python3 app.py`. How the root is found: [architecture.md](architecture.md#the-root-folder).

```
<root>/
  config/
    profile.json            # the user's details (created from profile.example.json)
    qa_bank.json            # answers (created from qa_bank.example.json)
    companies.json          # sources (created from companies.example.json)
    automation.json         # engine choice and overrides (optional; written by the engine picker)
    profile.backup.json     # previous profile, written by every "About you" save
    qa_bank.backup.json     # previous Q&A bank, same
    *.example.json          # in the repository; also built into the Rust binary
  data/
    applications.db         # SQLite: jobs, automation_runs
    autopilot.json          # autopilot settings + bookkeeping
    career_pages.json       # career pages the user added
    site_profiles.json      # last LinkedIn / Kariyer.net profile check
    automation.lock         # flock(2) target: one browser user at a time, across processes
    playwright_mcp_config.json  # written before each Claude Code browser run
    browser_profile/        # the app's own Brave/Chromium profile (logins, cookies)
    cvs/                    # CVs uploaded on the page
    screenshots/run_<id>/   # per run: screenshots, the copied CV/transcript, .agents/ during agy runs
    screenshots/discover/   # discovery runs
    screenshots/profile/    # profile checks (deleted after each run)
    applications_export.csv # written by `cli.py export` / `giga export`
```

## SQLite: `data/applications.db` (`core/db.py`)

Every call opens its own connection (`sqlite3.connect(path)`, default 5 s busy timeout, default
journal mode) and runs inside `with conn:` (one transaction, committed at the end). Rust: a new
`rusqlite::Connection` per call with `busy_timeout(5 s)` and an explicit transaction; no WAL (the
Python app may use the same file at the same time).

### Schema, exactly as `_init_schema` creates it

```sql
CREATE TABLE IF NOT EXISTS jobs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    external_id TEXT UNIQUE NOT NULL,
    company TEXT NOT NULL,
    ats TEXT NOT NULL,
    title TEXT NOT NULL,
    location TEXT NOT NULL,
    region TEXT NOT NULL,
    url TEXT NOT NULL,
    description TEXT NOT NULL,
    score INTEGER NOT NULL,
    track TEXT NOT NULL,
    tier TEXT NOT NULL,
    cv_path TEXT NOT NULL,
    reasons_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'new',
    notes TEXT NOT NULL DEFAULT '',
    claude_analysis TEXT NOT NULL DEFAULT '',
    claude_draft TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    applied_at TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_jobs_score ON jobs(score DESC);
CREATE INDEX IF NOT EXISTS idx_jobs_status ON jobs(status);
CREATE TABLE IF NOT EXISTS automation_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id INTEGER NOT NULL,
    portal TEXT NOT NULL,
    mode TEXT NOT NULL,
    engine TEXT NOT NULL DEFAULT 'playwright_mcp',
    status TEXT NOT NULL DEFAULT 'queued',
    cv_used TEXT NOT NULL DEFAULT '',
    started_at TEXT NOT NULL,
    finished_at TEXT NOT NULL DEFAULT '',
    steps_json TEXT NOT NULL DEFAULT '[]',
    filled_fields_json TEXT NOT NULL DEFAULT '{}',
    screenshots_json TEXT NOT NULL DEFAULT '[]',
    question_needed TEXT NOT NULL DEFAULT '',
    human_answer TEXT NOT NULL DEFAULT '',
    confirmation_text TEXT NOT NULL DEFAULT '',
    error_message TEXT NOT NULL DEFAULT '',
    raw_output TEXT NOT NULL DEFAULT '',
    FOREIGN KEY (job_id) REFERENCES jobs(id)
);
CREATE INDEX IF NOT EXISTS idx_runs_status_started ON automation_runs(status, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_runs_job_id ON automation_runs(job_id);
```
The SQL text is part of the file (`sqlite_master.sql`), so the Rust port uses these statements
**verbatim**, including the whitespace inside the parentheses (copy them from `core/db.py`).

### Upgrades (run on every open, in this order)

1. `PRAGMA table_info(jobs)`; for each of `human_reason`, `human_detail`, `prepared`, `interview_at`,
   `cv_advice` that is missing: `ALTER TABLE jobs ADD COLUMN <col> TEXT NOT NULL DEFAULT ''`.
2. Only if `human_reason` was missing before step 1, back-fill it once from old skip notes:
   ```sql
   UPDATE jobs SET human_reason = ?, human_detail = trim(substr(notes, instr(notes, ?) + ?))
   WHERE status = 'skipped' AND instr(notes, ?) > 0
   -- params: (reason, prefix, len(prefix), prefix) for each OLD_SKIP_REASONS entry, in this order:
   -- paused_captcha  "Skipped: the site showed a CAPTCHA."
   -- paused_login    "Skipped: the site asked for a login."
   -- paused_unverified "Skipped: the worker stopped before confirming, so it may already be sent."
   -- paused_question "Skipped: the form needs answers only you can give."
   ```
   `len(prefix)` is in characters (all four prefixes are ASCII).
3. `PRAGMA table_info(automation_runs)`; if `archived` is missing:
   `ALTER TABLE automation_runs ADD COLUMN archived INTEGER NOT NULL DEFAULT 0`.

Pinned by `TestApplyYourself.test_old_database_is_upgraded_with_reasons`.

### Values

* Job statuses: `new, shortlisted, applied, interview, offer, rejected, skipped`.
* Run statuses: `queued, running, paused_review, paused_captcha, paused_login, paused_question,
  paused_unverified, applied, already_applied, skipped, failed, cancelled`; paused = the five
  `paused_*`; active = `queued, running` + paused.
* Timestamps: `datetime.now(timezone.utc).replace(microsecond=0).isoformat()` →
  `2026-12-30T09:15:02+00:00`. Comparisons are text comparisons against Python `isoformat()` strings,
  some with microseconds (`summary` uses `now - 24h` with microseconds); `giga_core::time` reproduces
  both forms.
* "Today" for the daily limit is the local midnight written in UTC (`_local_midnight_iso`).
* `reasons_json`, `steps_json`, `filled_fields_json`, `screenshots_json`: `json.dumps(...,
  ensure_ascii=False)` (`", "` / `": "` separators): `giga_core::pyjson::to_string`.
* `TURKEY_SQL` / `NATO_SQL` / the EMEA clause: verbatim in `giga_core::db`.
* `external_id`: `lever:<slug>:<id>`, `greenhouse:<slug>:<id>`, `ashby:<slug>:<id>`,
  `linkedin:<6+ digits>`, `kariyer:<5+ digits>`, `nato:<relative url>`, `baykar:<id>`,
  `remotive:<id>`, `arbeitnow:<slug>`, `manual:<time_ns>`, `<portal>:<16 hex of sha1>`.

### Every query

The exact SQL of each method is in `core/db.py`; port it verbatim. Behaviour that is easy to miss:

| Method | Notes |
|---|---|
| `upsert_jobs` | match on `external_id`; insert with status `new`; update title, location, url, description, score, track, tier, cv_path, reasons_json, updated_at only; a stored `[Easy Apply] ` prefix survives a description without it |
| `list_jobs` | see routes.md; the pattern is `%{search.lower()}%` (Python's Unicode lowercase: use `str::to_lowercase`) matched with `LIKE` against SQLite's `lower(col)` (ASCII-only); keep both halves as they are |
| `update_job` | `updated_at` always; `applied_at = CASE WHEN applied_at = '' THEN ? ELSE applied_at END` for `applied`; any status or `human_reason` sets `human_reason = ?, human_detail = ?`; order of SET clauses as Python |
| `list_human_jobs` | `(status='skipped' AND human_reason!='') OR (ats='nato_unjobnet' AND status IN ('new','shortlisted') AND score >= 35)`, `ORDER BY score DESC, id`; NATO rows: `human_reason='nato'`, closed (`closes < today`) dropped |
| `reroute_cvs` | open jobs = `status IN ('new','shortlisted') OR human_reason != ''`; per distinct (tier, track): `cvs[tier][track] or master_cv` |
| `stats` | `high_match`: score ≥ 65 and not skipped/rejected; `tr_count`/`nato_count` exclude skipped; `by_track` excludes skipped; `applied_today`: runs `applied` with `finished_at >= local midnight`; `paused_runs`: all paused runs (archived too) |
| `get_queue_candidates` | the long one: score thresholds (`kariyer_min_score` for ats kariyer, chosen career pages need none, `wanted` lowers to `wanted_min_score`), no active run, fewer than `max(1, max_failures)` failed runs *with steps*, sources expanded with `SOURCE_ATS_MAP` (dedup, order kept), roles already taken (same company+title casefolded) skipped unless the company is hidden (`HIDDEN_EMPLOYER_RE` on the folded name), `max_per_company` over 30 days (`applied_at >= now-30d`) except chosen pages, Python's stable sorts for `turkey_first` / `easy_apply_first` / `wanted` applied in that order, then `skip(job)`, `limit` |
| `handled_by_another_run` | another run of the job, finished at or after this run's `started_at`, status in applied/already_applied/skipped/paused_unverified |
| `recover_interrupted_runs` | jobs of running `auto_submit` runs → skipped; running → `skipped` (auto_submit, "Skipped: the app closed during this application, so it may already be sent.") or `failed` ("The app closed while this application was in progress."); queued → `paused_question` / `paused_review` / `cancelled`; returns the changed row count |
| `clear_runs` | finished statuses (+ paused with `include_paused`), not archived; today's `applied` runs are blanked and archived (the daily limit counts them), the rest deleted; archived rows from before today deleted |
| `export_csv` | Python `csv.writer` (QUOTE_MINIMAL, `\r\n`) |

## Config files (`config/`)

`setup.load_config(config_dir, name)`: if `config/<name>` is not a file, copy `config/<stem>.example.json`
to it first; then `json.loads` (a broken file stops the app at start, as today). The Rust binary also
carries the three examples (`giga_core::config::examples`) for a root without them.

The Python code reads these files with `dict.get(key) or default` everywhere and writes them back
with all unknown keys. The Rust port keeps each file as an ordered JSON object (`Profile`, `QaBank`,
`Companies` are newtypes over `serde_json::Map`) with typed accessors that reproduce those lookups;
see architecture.md ("Config types").

### `profile.json`

| Key | Type | Used by |
|---|---|---|
| `identity` | object, **ordered** (`full_name, ascii_name, first_name, last_name, email, phone, phone_digits, location, city, country, nationality, availability, website, linkedin, github, huggingface, google_scholar, orcid`, any others) | prompts, `about_you`, `is_example` (email), setup |
| `education` | list of objects (`degree, institution, dates, gpa, notes`) | prompts, about_you |
| `experience_summary`, `embedded_and_systems`, `certifications` | lists of strings | prompts |
| `guidance` | `{text, want_companies, avoid_companies, avoid_words, search_titles}` | prompts, wanted/unwanted, own searches (max 8 titles), scorer (`search_titles`) |
| `cv_root` | path string (`~` allowed) | CV list, `/api/cv/view` |
| `master_cv` | path | CV routing fallback |
| `cvs` | `{tier: {track: path}}`, tiers `general, global, nato`, tracks `ai, cyber, devsecops, software, embedded` | CV routing |
| `transcript` | path (optional) | copied into the run folder when it exists |
| `automation` | object, older settings (see below) | `read_automation_config` |

### `qa_bank.json`

`quick_fields: [{label, value}]`, `standard_answers: [{label, value}]`, `auto_answers: {key: text}`
(keys used: `english_proficiency`, `turkish_proficiency`, `eeo_policy`, `salary_policy`, others passed
through), `learned_answers: [{question, answer, portal, added_at}]` (appended by resume; replaced when
the casefolded question is the same). The whole object goes into the apply prompt
(`json.dumps(qa_bank, indent=2)`), so its key order is visible to the model.

### `companies.json`

| Key | Entries | Used by |
|---|---|---|
| `ats_boards` | `{name, ats: lever/greenhouse/ashby, slug, region, tier, focus}` | harvester (`mode` all/TR/ats; TR keeps `region == "TR"`) |
| `linkedin_queries` | `{name, keywords, location, region, tier, own?}` | harvester (public guest search, one page, 2.5 s apart) |
| `tr_direct_feeds` | `{name, type: baykar, max_pages}` | harvester |
| `kariyer_queries` | `{name, url, keywords?, location?, region?, tier?, track?}` | browser discovery presets, autopilot (2 per round, in turn) |
| `nato_feeds` | `{org, pages}` | harvester (min score 25) |
| `public_feeds` | `{name, type: remotive/arbeitnow, region, tier}` | harvester |
| `manual_portals` | `{name, url, tier, track}` | (shown only) |
| `linkedin_easy_apply_queries` | `{name, url}` | autopilot browser discovery |

`with_own_searches` prepends LinkedIn queries and Easy Apply searches for the user's own titles, and
appends Kariyer.net ones when the country is Turkey/Türkiye.

### Automation settings: profile `automation` block + `config/automation.json`

`read_automation_config(profile, config_dir)`: start from the profile's `automation` object (anything
else counts as `{}`), copy the legacy names to the new ones when the new one is not set, then
`automation.json` on top (a broken or non-object file is ignored). No defaults at this point. The
manager adds `DEFAULT_AUTOMATION_CFG` (`with_defaults`).

| Key | Default | Legacy name | Meaning |
|---|---|---|---|
| `model` | `sonnet` | | Claude Code model alias for the worker; mapped for Antigravity |
| `preferred_browser` | `/usr/bin/brave` | `browser_executable` | browser for Playwright and the login browser |
| `headless` | `false` | | Playwright `--headless` |
| `max_per_day` | 50 | | daily auto-submit cap (autopilot's `max_per_day` wins when > 0) |
| `max_per_run` | 50 | | batch size cap |
| `cooldown_min` / `cooldown_max` | 35 / 65 | `cooldown_min_sec` / `cooldown_max_sec` | seconds between jobs (autopilot: at least 5) |
| `apply_timeout_seconds` | 420 | `claude_timeout_sec` | worker timeout |
| `discover_timeout_seconds` | 240 | | discovery timeout (career pages: at least 600) |
| `default_mode` | `draft_and_pause` | | |
| `default_engine` | `playwright_mcp` | | browser engine (`chrome` = Claude in Chrome) |
| `ai_engine` | (unset = automatic) | | `claude`, `antigravity` (aliases `agy`, `gemini`, `claude-code`, `claude_code`) |
| `agy_model` | (unset) | | Antigravity model for the worker (and text calls) |
| `agy_text_model` | (unset) | | Antigravity model for text calls only |
| `agy_keep_conversations` | false | | keep agy's saved conversations |

`save_engine_choice` writes `ai_engine` (normalised, `""` for automatic) and `agy_model` (removed when
empty) into `automation.json`, keeping its other keys, with `atomic_write_json`.

## State files (`data/`)

All JSON state is written with `atomic_write_json`: `json.dumps(payload, indent=2,
ensure_ascii=False) + "\n"` into `.<name>.<random>.tmp` in the same folder (mode 0600), fsync, rename.
Read with `read_json_object` (missing, broken or not an object → `{}`).

### `data/autopilot.json`
| Key | Default | Check (`clean_autopilot_settings`) |
|---|---|---|
| `enabled` | false | (set by on/off, not by settings) |
| `min_score` | 65 | int 0..100 |
| `kariyer_min_score` | 55 | int 0..100 |
| `sources` | `[]` (all) | list of strings → stripped, lowercased, empty ones dropped |
| `only_shortlisted` | false | bool |
| `easy_apply_first` | false | bool |
| `region` | `all` | `all`, `turkey_first`, `turkey` |
| `interval_hours` | 3 | int 1..48 |
| `max_per_day` | 0 (use the automation config) | int 0..100 |
| `max_per_company` | 3 | int 0..50 |
| `discover` | true | bool |
| `prepare_nato` | true | bool |
| `last_harvest_at` | 0.0 | bookkeeping (Unix time); reset to 0.0 when `region` or `easy_apply_first` changes |
| `discover_index` | 0 | bookkeeping |

Ints are checked with Python's `int()` (`"70"`, `70.9` and `true` are accepted as 70, 70, 1). Unknown
keys in the file are ignored on load; the file is rewritten with the full settings dict.

### `data/career_pages.json`
`{"pages": [{"url", "read_at": 0 | unix float, "found", "new", "message", "apply_all"}]}`, at most 50.
New pages are written as `{"url", "read_at": 0, "found": 0, "new": 0, "message": ""}` and then
`apply_all` is set, which is the key order in the file.

### `data/site_profiles.json`
`{"linkedin": {"checked_at", "status", "message", "changes": [{id, section, current, new, reason,
state: open|saved|failed, detail}]}, "kariyer": {...}}`. A broken entry reads as empty.

### Lock file `data/automation.lock`
Opened for append and `flock(LOCK_EX | LOCK_NB)` while a task holds the browser; closing the file
releases it. Python and Rust use the same call, so a Python app and a Rust app on the same root
exclude each other ("... is already running in another window or terminal.").
