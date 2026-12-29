//! Everything the manager asks of the computer, behind one trait so tests can fake it.
//!
//! The Python tests patch these exact functions (`detect_cdp_endpoint`, `is_profile_locked`,
//! `shutil.which`, `find_browser_executable`, `_notify_desktop`, `engine_status`, `preflight_check`,
//! `agy usage`); [`Host`] has one method for each, and [`SystemHost`] is the real one.

use std::path::{Path, PathBuf};

use giga_core::automation_config::AutomationConfig;
use giga_core::config::Profile;
use giga_core::paths::Root;

use crate::agy::GuardCommand;
use crate::choice::LoginCache;
use crate::names::AiEngine;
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
        let _ = (title, message);
        todo!("WP3: AutoApplyManager._notify_desktop (notify-send, detached, never fails)")
    }
    fn limit_reset(&self, text: &str, engine: AiEngine, model: &str) -> Option<f64> {
        let _ = (text, engine, model);
        todo!("WP3: engine.limit_reset with agy_usage_text")
    }
}
