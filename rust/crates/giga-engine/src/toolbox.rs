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

/// Test-only switch: `GIGA_NO_TOOL_FALLBACKS=1` in the environment turns the fallbacks above off, so
/// `find_engine` only looks on PATH. This machine may have a real `/usr/bin/claude` or `/usr/bin/agy`;
/// the giga-cli tests and the parity harness set it so their PATH without the engines really means
/// "no engine". Not meant for normal use (the fallbacks exist for desktop launchers with a short PATH).
pub const NO_FALLBACKS_ENV: &str = "GIGA_NO_TOOL_FALLBACKS";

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

    /// The standard fallbacks, unless `env` has [`NO_FALLBACKS_ENV`]`=1`.
    pub fn new(env: ChildEnv) -> Self {
        let off = env.get(NO_FALLBACKS_ENV).is_some_and(|v| v == "1");
        let list = |all: &[&str]| if off { Vec::new() } else { all.iter().map(|s| s.to_string()).collect() };
        Self { claude_fallbacks: list(&CLAUDE_FALLBACKS), agy_fallbacks: list(&AGY_FALLBACKS), env }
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
        fallbacks.iter().map(|cand| self.env.expand_user(cand)).find(|path| giga_core::childenv::is_executable(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(vars: &[(&str, &str)]) -> ChildEnv {
        ChildEnv::from_vars(vars.iter().map(|(k, v)| ((*k).into(), (*v).into())))
    }

    /// With the switch on, a PATH without the engines finds none, even where a fallback exists.
    #[test]
    fn the_switch_turns_the_fallbacks_off() {
        let home = tempfile::tempdir().unwrap();
        let home_s = home.path().to_str().unwrap();
        // A fallback that exists: ~/.local/bin/agy in this HOME (and /usr/bin/claude on this machine).
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("agy"), "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(bin.join("agy"), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let with = Toolbox::new(env(&[("PATH", "/nonexistent"), ("HOME", home_s)]));
        assert_eq!(with.find_engine(AiEngine::Antigravity), Some(bin.join("agy")));
        let claude_installed = std::path::Path::new(CLAUDE_FALLBACKS[0]).is_file();
        assert_eq!(with.find_engine(AiEngine::Claude).is_some(), claude_installed);

        let without = Toolbox::new(env(&[("PATH", "/nonexistent"), ("HOME", home_s), (NO_FALLBACKS_ENV, "1")]));
        assert!(without.claude_fallbacks.is_empty() && without.agy_fallbacks.is_empty());
        assert_eq!(without.find_engine(AiEngine::Antigravity), None);
        assert_eq!(without.find_engine(AiEngine::Claude), None);
        // Only "1" turns them off.
        let other = Toolbox::new(env(&[("PATH", "/nonexistent"), ("HOME", home_s), (NO_FALLBACKS_ENV, "0")]));
        assert_eq!(other.find_engine(AiEngine::Antigravity), Some(bin.join("agy")));
    }
}
