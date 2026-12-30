//! Shared foundations of Unemployment Solver Giga: the folder layout, the config and state files, the
//! SQLite database, and helpers that reproduce Python's behaviour where it matters (JSON formatting,
//! `int()`, string slicing and folding, `urllib.parse`, timestamps).
//!
//! Ported from `core/db.py`, `core/jsonfile.py`, `core/automation_config.py`,
//! `core/autopilot_settings.py` and `setup.load_config`; see docs/rust-port/architecture.md.

pub mod ai;
pub mod automation_config;
pub mod autopilot_settings;
pub mod childenv;
pub mod config;
pub mod db;
pub mod error;
pub mod jsonfile;
pub mod models;
pub mod paths;
pub mod pyjson;
pub mod pyurl;
pub mod state;
pub mod sync;
pub mod text;
pub mod time;

pub use error::{Error, Result};
pub use paths::Root;
