//! The one thing the job helpers need from an AI engine: a text-only call with no tools.
//!
//! Defined here, not in `giga-engine`, so that `giga-jobs` (prompts, CV reading, NATO texts) does not
//! depend on the engine crate and its tests can use a fake.

use crate::error::Result;

/// `claude_helper._run_claude(prompt, model, timeout)`: one call on the engine chosen in the settings,
/// with no tools at all. `claude_model` is a Claude Code alias (`"sonnet"`); Antigravity maps it.
pub trait TextModel: Send + Sync {
    /// The model's answer, stripped. `Error::Runtime` with Python's message when the call fails.
    fn complete(&self, prompt: &str, claude_model: &str, timeout_secs: u64) -> Result<String>;
}

/// A [`TextModel`] for tests: answers from a closure and records the prompts it was given.
pub struct FakeTextModel<F> {
    pub answer: F,
    pub prompts: std::sync::Mutex<Vec<String>>,
}

impl<F: Fn(&str) -> Result<String> + Send + Sync> FakeTextModel<F> {
    pub fn new(answer: F) -> Self {
        Self { answer, prompts: std::sync::Mutex::new(Vec::new()) }
    }
}

impl<F: Fn(&str) -> Result<String> + Send + Sync> TextModel for FakeTextModel<F> {
    fn complete(&self, prompt: &str, _claude_model: &str, _timeout_secs: u64) -> Result<String> {
        crate::sync::lock_or_recover(&self.prompts).push(prompt.to_string());
        (self.answer)(prompt)
    }
}
