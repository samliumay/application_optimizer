# Parity fixture (fake data only)

A made-up user ("Deniz Fixture", `deniz@giga-fixture.invalid`) and a small job database, used by the
parity harness to run the Python and the Rust server on identical copies. Nothing here is real.

* `config/*.json`: the profile, Q&A bank, companies (no sources, so `/api/harvest` reaches no site)
  and automation settings (`ai_engine: claude`, so no `agy usage` call). `{ROOT}` is replaced by the
  copy's folder when the harness prepares it.
* `data/autopilot.json`: the autopilot is off.
* `data/cvs/Fixture_CV.pdf` is written by the harness (a fake PDF: it only has to start with `%PDF-`;
  `*.pdf` is ignored by git).
* `seed.sql`: jobs and runs, inserted after the schema is created. Dates relative to "now" are computed
  by SQLite when seeding, once, before the database is copied to both servers.
