# Prompts (behaviour: port verbatim)

Every string the models see is behaviour. The Rust port copies them **character for character**, and
`rust/parity/golden/prompts.json` (written by `rust/parity/gen_golden.py` from the Python code) pins
the assembled prompts for many inputs: each Rust prompt builder has a test that rebuilds every golden
case and compares the whole string. Line numbers are those of `origin/main` at 31741da.

| Prompt | Python location | Rust home | Golden keys |
|---|---|---|---|
| Antigravity session rules (before every agy browser prompt) | `core/engine.py:59-65` `AGY_BROWSER_PREAMBLE` | `giga_engine::agy::AGY_BROWSER_PREAMBLE` (done, tested) | `agy_browser_preamble` |
| Apply: tool header (Playwright / Chrome) | `core/playbooks.py:194-198` | `giga_jobs::playbooks` | `apply/*` |
| Apply: portal playbooks (linkedin, kariyer, greenhouse, lever, ashby, baykar, workday, generic) | `core/playbooks.py:58-145` `_portal_playbook` | same | `apply/<portal>/...` |
| Apply: mode rules (`auto_submit`, `draft_and_pause`; anything else is draft) | `core/playbooks.py:148-177` `_mode_rules` | same | `apply/*/auto_submit/*`, `apply/*/draft_and_pause/*`, `apply/*/nonsense/*` |
| Apply: transcript, human answer, candidate's instructions sections | `core/playbooks.py:228-253` | same | `apply/with_human_answer_transcript_no_guidance`, `apply/empty_profile` |
| Apply: the whole template (safety contract, question policy, target job JSON, paths, profile JSON, Q&A JSON, output protocol) | `core/playbooks.py:255-336` | same | `apply/*` |
| Discover: header, portal hints (kariyer, career_page, linkedin), template | `core/playbooks.py:339-424` | same | `discover/<portal>/<engine>/<max_jobs>` |
| Profile check / fill: `SITES` texts, `_RULES`, both templates | `core/profile_sync.py:15-98` | `giga_jobs::profile_sync` (SITES done) | `profile_check/*`, `profile_fill/*` |
| Read a CV | `core/claude_helper.py:94-119` | `giga_jobs::advice::read_cv_prompt` | `text/read_cv` |
| CV advice | `core/claude_helper.py:122-158` | `advice::cv_advice_prompt` | `text/cv_advice/*` |
| Fit analysis (Turkish answer) | `core/claude_helper.py:161-187` | `advice::analyze_fit_prompt` | `text/analyze_fit/*` |
| NATO application (with and without the no-AI rule), `NO_AI_NOTICE` | `core/claude_helper.py:190-231` | `advice::nato_prompt` | `text/nato`, `text/nato_no_ai`, `.../result` |
| Draft answer | `core/claude_helper.py:234-262` | `advice::draft_prompt` | `text/draft_answer/*` |
| The candidate's instructions line (`_wishes`) | `core/claude_helper.py:85-88` | `advice` | in every `text/*` with guidance |
| Default draft question | `app.py:704` | `giga_jobs::advice::DEFAULT_DRAFT_QUESTION` (done) | |

The `text/*` golden entries start with a line `[model=<alias> timeout=<seconds>]`: they pin the model
alias and timeout each helper passes to the text call, then the prompt.

## How to port a prompt without changing it

* Build the text with `push_str` / `concat!` from raw string constants copied from the Python source,
  not with `format!` over a large template (Python's `{{`/`}}` escapes and Rust's would both have to be
  translated, which is where mistakes creep in). Python f-string pieces become explicit insertions.
* JSON inside prompts is `json.dumps(x, indent=2, ensure_ascii=False)` or, in the text helpers,
  `json.dumps(x, ensure_ascii=False)`: use `giga_core::pyjson::to_string_pretty` / `to_string`, which
  match byte for byte (floats included; tested against golden/text.json).
* Paths are printed as Python prints `Path`: `shot_dir / "pre_submit.png"` is
  `<resolved run folder>/pre_submit.png`. The run folder is `Path(run_screenshot_dir).resolve()`.
* Slices are by character: `(job.get("description") or "")[:3000]` → `giga_core::text::take_chars`.
* `query_name` in the discovery output example is `json.dumps(query_name or portal_norm,
  ensure_ascii=False)` (quoted, escaped); `max_jobs` is `max(1, min(int(max_jobs or 15), 40))`.
* A missing profile key prints as Python prints its default: `profile.get("identity", {})` → `{}`;
  the text helpers use `profile[key]` and raise `KeyError` (→ HTTP 500 `'education'`) when a fact is
  missing; reproduce with `Error::Internal("'education'")`.

## Parsing what the worker answers

| Marker | Value | Parsed by |
|---|---|---|
| `<<<APPLY_RESULT_JSON>>>` / `<<<END_APPLY_RESULT_JSON>>>` | apply result | `worker_output.parse_tagged_json` (golden/parse_tagged_json.json) |
| `<<<DISCOVER_RESULT_JSON>>>` / `<<<END_DISCOVER_RESULT_JSON>>>` | discovery result | same |
| `===PROFILE_RESULT_START===` / `===PROFILE_RESULT_END===` | profile check / fill result | same |
| first `{` … last `}` of the reply | `read_cv` | `json.loads(reply[reply.index("{"): reply.rindex("}") + 1])` |
