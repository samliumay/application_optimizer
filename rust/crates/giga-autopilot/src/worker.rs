//! The seam between the manager and the engines: "run the browser worker with this prompt".
//!
//! Python's tests replace `AutoApplyManager._run_claude_browser` (or `subprocess.Popen`) with fakes
//! that print a canned answer and write screenshots. Here the manager calls a [`Worker`]; the real one
//! is [`EngineWorker`] (the runner of the engine `choose(cfg)` picks), tests pass their own.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use giga_core::Result;
use giga_core::automation_config::AutomationConfig;
use giga_engine::AiEngine;
use giga_engine::browser::{BrowserRunner, WorkerResult};
use giga_engine::host::Host;

/// One call of the browser worker (`_run_claude_browser(prompt, screenshot_dir, engine, timeout)`).
#[derive(Debug, Clone, Copy)]
pub struct WorkerCall<'a> {
    pub prompt: &'a str,
    pub screenshot_dir: &'a Path,
    /// "playwright_mcp" or "chrome".
    pub browser_engine: &'a str,
    pub timeout_secs: Option<u64>,
    /// The automation settings with defaults.
    pub cfg: &'a AutomationConfig,
}

pub trait Worker: Send + Sync {
    /// Run the worker; `Error::Runtime` if it cannot start.
    fn run(&self, call: &WorkerCall<'_>) -> Result<WorkerResult>;
}

/// The real worker: the runner of the engine the settings choose.
pub struct EngineWorker {
    pub runners: HashMap<AiEngine, Arc<dyn BrowserRunner>>,
    pub host: Arc<dyn Host>,
}

impl Worker for EngineWorker {
    fn run(&self, call: &WorkerCall<'_>) -> Result<WorkerResult> {
        let engine = self.host.choose_engine(call.cfg);
        let runner = self
            .runners
            .get(&engine)
            .ok_or_else(|| giga_core::Error::runtime(format!("No runner for {}", engine.as_str())))?;
        runner.run(call.prompt, call.screenshot_dir, call.browser_engine, call.timeout_secs, call.cfg)
    }
}

/// A [`Worker`] from a closure (tests).
pub struct FnWorker<F>(pub F);

impl<F: Fn(&WorkerCall<'_>) -> Result<WorkerResult> + Send + Sync> Worker for FnWorker<F> {
    fn run(&self, call: &WorkerCall<'_>) -> Result<WorkerResult> {
        (self.0)(call)
    }
}
