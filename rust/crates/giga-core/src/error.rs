//! The error type shared by every crate.
//!
//! Python's routes turn a `ValueError` into HTTP 400 with its message and anything else into 500.
//! [`Error::Value`] is that `ValueError`: its message is shown to the user, so it must be the same
//! text as in Python. Everything else becomes a 500.

use std::io;

/// One error type for the whole app. `Value` maps to HTTP 400, everything else to 500.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Python's `ValueError`: bad input. The message is shown on the page as it is.
    #[error("{0}")]
    Value(String),
    /// Python's `RuntimeError`: something the app could not do (an AI call failed, a tool is missing).
    #[error("{0}")]
    Runtime(String),
    /// Python's `KeyError` and other programming-level failures that the routes report as 500.
    #[error("{0}")]
    Internal(String),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Db(#[from] rusqlite::Error),
}

impl Error {
    /// A `ValueError` with this message (HTTP 400).
    pub fn value(msg: impl Into<String>) -> Self {
        Self::Value(msg.into())
    }

    /// A `RuntimeError` with this message (HTTP 500).
    pub fn runtime(msg: impl Into<String>) -> Self {
        Self::Runtime(msg.into())
    }

    /// The HTTP status Python's routes give this error: 400 for a `ValueError`, else 500.
    ///
    /// A JSON syntax error in a request body is a `ValueError` in Python too (`JSONDecodeError`), so
    /// the server wraps those in [`Error::Value`] before they get here.
    pub fn http_status(&self) -> u16 {
        match self {
            Self::Value(_) => 400,
            _ => 500,
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
