//! Finding and judging jobs, and everything about the user's own details.
//!
//! Ported from `core/scorer.py`, `core/harvester.py`, `core/discovery.py`, `core/career_pages.py`,
//! `core/playbooks.py`, `core/profile_sync.py`, `core/setup.py` and the prompts of
//! `core/claude_helper.py`. Prompts and scoring weights are behaviour: they are ported verbatim and
//! pinned by the golden files in `rust/testdata/golden/` (generated from the Python code).

pub mod advice;
pub mod career_pages;
pub mod discovery;
pub mod harvester;
pub mod playbooks;
pub mod portals;
pub mod profile_sync;
pub mod pyre;
pub mod scorer;
pub mod setup;
