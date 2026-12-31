# Test fixture (fake data only)

A made-up user ("Deniz Fixture", `deniz@giga-fixture.invalid`) and a small job database, used by the
`giga-cli` and `giga-server` tests. Nothing here is real.

* `config/*.json`: the profile, Q&A bank, companies (no sources, so `/api/harvest` reaches no site)
  and automation settings (`ai_engine: claude`, so no `agy usage` call). `{ROOT}` is replaced by the
  copy's folder when a test prepares it.
* `data/autopilot.json`: the autopilot is off.
* `data/cvs/Fixture_CV.pdf` is written by the tests (a fake PDF: it only has to start with `%PDF-`;
  `*.pdf` is ignored by git).
* `seed.sql`: jobs and runs, inserted after the schema is created. Dates relative to "now" are computed
  by SQLite when seeding.

`../golden/` holds the expected answers of many unit tests (prompts, scoring, URLs, gates, ...).
