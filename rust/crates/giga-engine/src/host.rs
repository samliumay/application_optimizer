//! Everything the manager asks of the computer, behind one trait so tests can fake it.
//!
//! The Python tests patch these exact functions (`detect_cdp_endpoint`, `is_profile_locked`,
//! `shutil.which`, `find_browser_executable`, `_notify_desktop`, `engine_status`, `preflight_check`,
//! `agy usage`); [`Host`] has one method for each, and [`SystemHost`] is the real one.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use giga_core::text::take_chars;

use giga_core::automation_config::AutomationConfig;
use giga_core::config::Profile;
use giga_core::paths::Root;

use crate::agy::GuardCommand;
use crate::choice::LoginCache;
use crate::names::AiEngine;
use crate::process::{CommandSpec, run_capture, spawn_detached};
use crate::status::{EngineStatus, Preflight};
use crate::toolbox::Toolbox;

pub trait Host: Send + Sync {
    /// `shutil.which(program)`.
    fn which(&self, program: &str) -> Option<PathBuf>;
    /// `engine.choose(cfg)`.
    fn choose_engine(&self, cfg: &AutomationConfig) -> AiEngine;
    /// `engine.engine_status(cfg, check_login)`.
    fn engine_status(&self, cfg: &AutomationConfig, check_login: bool) -> EngineStatus;
    /// `detect_cdp_endpoint()`.
    fn cdp_endpoint(&self) -> Option<String>;
    /// `is_profile_locked(dir)`.
    fn profile_lock(&self, profile_dir: &Path) -> (bool, String);
    /// `find_browser_executable(preferred)`.
    fn find_browser(&self, preferred: &str) -> Option<String>;
    /// `preflight_check(root, profile, preferred_browser, cfg)`.
    fn preflight(&self, root: &Root, profile: &Profile, preferred_browser: &str, cfg: &AutomationConfig) -> Preflight;
    /// `_notify_desktop(title, message)`: `notify-send -a "Application Optimizer" <title[:120]> <message[:400]>`,
    /// detached, errors ignored.
    fn notify(&self, title: &str, message: &str);
    /// `engine.limit_reset(text, engine, model)` with the real `agy usage`.
    fn limit_reset(&self, text: &str, engine: AiEngine, model: &str) -> Option<f64>;
}

/// The real computer.
pub struct SystemHost {
    pub tools: Toolbox,
    pub logins: LoginCache,
    pub guard: GuardCommand,
}

impl Host for SystemHost {
    fn which(&self, program: &str) -> Option<PathBuf> {
        self.tools.which(program)
    }
    fn choose_engine(&self, cfg: &AutomationConfig) -> AiEngine {
        crate::choice::choose(&self.tools, cfg)
    }
    fn engine_status(&self, cfg: &AutomationConfig, check_login: bool) -> EngineStatus {
        crate::choice::engine_status(&self.tools, &self.logins, cfg, check_login)
    }
    fn cdp_endpoint(&self) -> Option<String> {
        crate::mcp::detect_cdp_endpoint(crate::mcp::DEFAULT_CDP_PORT)
    }
    fn profile_lock(&self, profile_dir: &Path) -> (bool, String) {
        crate::mcp::is_profile_locked(profile_dir)
    }
    fn find_browser(&self, preferred: &str) -> Option<String> {
        crate::mcp::find_browser_executable(&self.tools, preferred)
    }
    fn preflight(&self, root: &Root, profile: &Profile, preferred_browser: &str, cfg: &AutomationConfig) -> Preflight {
        let engine = self.engine_status(cfg, true);
        crate::mcp::preflight_check(&self.tools, engine, root, profile, preferred_browser, cfg)
    }
    fn notify(&self, title: &str, message: &str) {
        let Some(notify_bin) = self.tools.which("notify-send") else {
            return;
        };
        let argv: Vec<OsString> = vec![
            notify_bin.into(),
            "-a".into(),
            "Application Optimizer".into(),
            take_chars(title, 120).into(),
            take_chars(message, 400).into(),
        ];
        let _ = spawn_detached(&CommandSpec::from_argv(argv, self.tools.env.clone()));
    }
    fn limit_reset(&self, text: &str, engine: AiEngine, model: &str) -> Option<f64> {
        let now = jiff::ZonedDateTime::now();
        let usage = || agy_usage_text(&self.tools);
        crate::limits::limit_reset(text, engine, model, &now, Some(&usage))
    }
}

impl SystemHost {
    /// The real computer, with this process's cleaned environment and a fresh sign-in cache.
    pub fn new(tools: Toolbox, guard: GuardCommand) -> Self {
        Self { tools, logins: LoginCache::default(), guard }
    }
}

/// `agy_usage_text(agy_bin, timeout=20)`: the output of `agy usage`, or "" if it cannot be read.
pub fn agy_usage_text(tools: &Toolbox) -> String {
    let Some(agy_bin) = tools.find_engine(AiEngine::Antigravity) else {
        return String::new();
    };
    let spec = CommandSpec::from_argv(vec![agy_bin.into(), "usage".into()], tools.env.clone());
    match run_capture(&spec, Duration::from_secs(20)) {
        Ok((0, stdout, _)) => stdout,
        _ => String::new(),
    }
}
