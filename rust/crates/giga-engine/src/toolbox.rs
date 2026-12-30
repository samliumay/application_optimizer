//! Finding the programs the app runs (`engine.find_binary`, `shutil.which`), in the child environment.

use std::path::PathBuf;

use giga_core::childenv::ChildEnv;

use crate::names::AiEngine;

/// Where Claude Code lives when PATH does not have it (a desktop launcher may start the app with a
/// short PATH): `CLAUDE_FALLBACKS`.
pub const CLAUDE_FALLBACKS: [&str; 1] = ["/usr/bin/claude"];
/// `AGY_FALLBACKS` (`~` is the child environment's HOME).
pub const AGY_FALLBACKS: [&str; 5] =
    ["~/.local/bin/agy", "~/.agy/bin/agy", "/usr/local/bin/agy", "/usr/bin/agy", "/opt/homebrew/bin/agy"];

/// The environment programs are looked up in and started with. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Toolbox {
    pub env: ChildEnv,
    /// Overrides [`CLAUDE_FALLBACKS`] / [`AGY_FALLBACKS`] (tests set them to nothing).
    pub claude_fallbacks: Vec<String>,
    pub agy_fallbacks: Vec<String>,
}

impl Toolbox {
    /// The real toolbox: this process's cleaned environment and the standard fallbacks.
    pub fn from_process() -> Self {
        Self::new(ChildEnv::from_process())
    }

    pub fn new(env: ChildEnv) -> Self {
        Self {
            env,
            claude_fallbacks: CLAUDE_FALLBACKS.iter().map(|s| s.to_string()).collect(),
            agy_fallbacks: AGY_FALLBACKS.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// `shutil.which(program)` on the child environment's PATH.
    pub fn which(&self, program: &str) -> Option<PathBuf> {
        self.env.which(program)
    }

    /// `find_binary(engine)`: the engine's command on PATH, else the first executable fallback.
    pub fn find_engine(&self, engine: AiEngine) -> Option<PathBuf> {
        if let Some(found) = self.which(engine.command()) {
            return Some(found);
        }
        let fallbacks = match engine {
            AiEngine::Claude => &self.claude_fallbacks,
            AiEngine::Antigravity => &self.agy_fallbacks,
        };
        fallbacks
            .iter()
            .map(|cand| self.env.expand_user(cand))
            .find(|path| giga_core::childenv::is_executable(path))
    }
}
