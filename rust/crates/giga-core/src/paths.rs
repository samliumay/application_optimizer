//! Where the app keeps its files. Every path is relative to one folder, the *root*.
//!
//! The root is the folder that holds `config/` and `data/`. For the owner it is the clone of the
//! repository (as with `python3 app.py`), so switching from Python to Rust needs no migration.
//! See docs/rust-port/architecture.md ("The root folder") for how it is found.

use std::path::{Path, PathBuf};

/// Environment variable naming the root, shared with the desktop shell (`checkout::HOME_ENV`).
pub const HOME_ENV: &str = "APPLICATION_OPTIMIZER_HOME";

/// The root folder and every file the app reads or writes below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    dir: PathBuf,
}

impl Root {
    /// A root at `dir`. The path is made absolute (not canonicalised: Python's `Path.resolve()` is
    /// only applied where the Python code applies it).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let dir =
            if dir.is_absolute() { dir } else { std::env::current_dir().map(|cwd| cwd.join(&dir)).unwrap_or(dir) };
        Self { dir }
    }

    /// True if `dir` looks like a root: it has `config/` (with a profile or its example) or is a
    /// clone of the Python app (`app.py`). Used by the CLI and the desktop shell to pick a folder.
    pub fn looks_like_root(dir: &Path) -> bool {
        dir.join("config/profile.json").is_file()
            || dir.join("config/profile.example.json").is_file()
            || dir.join("app.py").is_file()
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `config/`: profile.json, qa_bank.json, companies.json, automation.json and their examples.
    pub fn config_dir(&self) -> PathBuf {
        self.dir.join("config")
    }

    /// `data/`: the database and everything the app writes as it runs.
    pub fn data_dir(&self) -> PathBuf {
        self.dir.join("data")
    }

    /// `data/applications.db`.
    pub fn db_path(&self) -> PathBuf {
        self.data_dir().join("applications.db")
    }

    /// `data/cvs/`: CVs uploaded on the page (`app.CV_DIR`).
    pub fn cv_upload_dir(&self) -> PathBuf {
        self.data_dir().join("cvs")
    }

    /// `data/screenshots/`: one `run_<id>/` folder per run, plus `discover/` and `profile/`.
    pub fn screenshots_dir(&self) -> PathBuf {
        self.data_dir().join("screenshots")
    }

    /// `data/browser_profile/`: the app's own Brave/Chromium profile (`mcp_config.get_profile_dir`).
    pub fn browser_profile_dir(&self) -> PathBuf {
        self.data_dir().join("browser_profile")
    }

    /// `data/playwright_mcp_config.json`, written before each Claude Code browser run.
    pub fn mcp_config_path(&self) -> PathBuf {
        self.data_dir().join("playwright_mcp_config.json")
    }

    /// `data/automation.lock`: flock(2) on it reserves the browser across processes.
    pub fn automation_lock_path(&self) -> PathBuf {
        self.data_dir().join("automation.lock")
    }

    /// `data/autopilot.json`: the autopilot's settings and bookkeeping.
    pub fn autopilot_path(&self) -> PathBuf {
        self.data_dir().join("autopilot.json")
    }

    /// `data/career_pages.json`: the career pages the user added.
    pub fn career_pages_path(&self) -> PathBuf {
        self.data_dir().join("career_pages.json")
    }

    /// `data/site_profiles.json`: the last LinkedIn / Kariyer.net profile check.
    pub fn site_profiles_path(&self) -> PathBuf {
        self.data_dir().join("site_profiles.json")
    }

    /// `data/applications_export.csv`, written by `giga export`.
    pub fn export_csv_path(&self) -> PathBuf {
        self.data_dir().join("applications_export.csv")
    }

    /// `config/<name>`, for example `config/profile.json`.
    pub fn config_file(&self, name: &str) -> PathBuf {
        self.config_dir().join(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_match_the_python_app() {
        let root = Root::new("/srv/giga");
        assert_eq!(root.db_path(), Path::new("/srv/giga/data/applications.db"));
        assert_eq!(root.cv_upload_dir(), Path::new("/srv/giga/data/cvs"));
        assert_eq!(root.automation_lock_path(), Path::new("/srv/giga/data/automation.lock"));
        assert_eq!(root.config_file("qa_bank.json"), Path::new("/srv/giga/config/qa_bank.json"));
    }
}
