//! The environment every program the app starts gets: the AI engines, `npx @playwright/mcp`, the
//! browser, `pdftotext`, `notify-send`, `xdg-open`.
//!
//! Moved from `desktop/src-tauri/src/child_env.rs`. Before the port, the desktop shell cleaned the
//! environment once for the Python server, and Python passed its own environment on. Now the server
//! runs inside the desktop process, so every child is started with a [`ChildEnv`]:
//!
//! * inside an AppImage, every `$APPDIR` entry is taken out of path lists and other variables that
//!   point into `$APPDIR` are dropped (the engine and the browser must see the computer's own
//!   libraries and theme, not the AppImage's);
//! * the desktop secret's variable is never passed on.
//!
//! Tests build a `ChildEnv` from a list, with their own `PATH` and `HOME`, instead of changing the
//! process environment (which is shared by all tests running in parallel).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The variable the Python server read the per-launch secret from. Never passed to a child.
pub const TOKEN_ENV: &str = "APPLICATION_OPTIMIZER_TOKEN";

/// Colon-separated lists from which `$APPDIR` entries are removed (the rest is kept).
const PATH_LISTS: &[&str] = &[
    "PATH",
    "LD_LIBRARY_PATH",
    "XDG_DATA_DIRS",
    "XDG_CONFIG_DIRS",
    "GI_TYPELIB_PATH",
    "GST_PLUGIN_SYSTEM_PATH",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
    "GIO_EXTRA_MODULES",
    "GTK_PATH",
    "PERLLIB",
    "PYTHONPATH",
    "QT_PLUGIN_PATH",
];

/// Set by the AppImage runtime or its GTK hook; meaningless (or harmful) for other programs.
const APPIMAGE_ONLY: &[&str] = &["APPDIR", "APPIMAGE", "ARGV0", "OWD", "GTK_THEME"];

/// The cleaned environment for child programs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChildEnv {
    vars: Vec<(OsString, OsString)>,
}

impl ChildEnv {
    /// From this process's environment, cleaned.
    pub fn from_process() -> Self {
        Self::from_vars(std::env::vars_os())
    }

    /// From a list of variables, cleaned (tests pass their own `PATH` and `HOME`).
    pub fn from_vars(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        Self { vars: clean_env(vars) }
    }

    /// The variables, in order.
    pub fn vars(&self) -> &[(OsString, OsString)] {
        &self.vars
    }

    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&OsStr> {
        lookup(&self.vars, key)
    }

    /// `PATH`.
    pub fn path_var(&self) -> Option<&OsStr> {
        self.get("PATH")
    }

    /// `HOME` (Python's `Path.home()`), or `/` if it is not set.
    pub fn home(&self) -> PathBuf {
        self.get("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
    }

    /// Python's `Path(p).expanduser()`: a leading `~` or `~/` becomes `HOME`.
    pub fn expand_user(&self, path: &str) -> PathBuf {
        if path == "~" {
            self.home()
        } else if let Some(rest) = path.strip_prefix("~/") {
            self.home().join(rest)
        } else {
            PathBuf::from(path)
        }
    }

    /// Python's `shutil.which(program)` on this environment's `PATH`. A program given with a slash is
    /// checked as it is.
    pub fn which(&self, program: &str) -> Option<PathBuf> {
        if program.contains('/') {
            let p = Path::new(program);
            return is_executable(p).then(|| p.to_path_buf());
        }
        which(program, self.path_var())
    }

    /// Replaces the command's environment with this one.
    pub fn apply<'c>(&self, cmd: &'c mut Command) -> &'c mut Command {
        cmd.env_clear().envs(self.vars.iter().map(|(k, v)| (k, v)))
    }

    /// A copy with one variable set (tests use it for `PATH` and `HOME`).
    pub fn with(mut self, key: &str, value: impl Into<OsString>) -> Self {
        self.vars.retain(|(k, _)| k != key);
        self.vars.push((key.into(), value.into()));
        self
    }
}

/// The cleaned environment, from a list of variables (`std::env::vars_os()`).
pub fn clean_env(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    let vars: Vec<(OsString, OsString)> = vars.into_iter().collect();
    let appdir = vars
        .iter()
        .find(|(k, _)| k == "APPDIR")
        .map(|(_, v)| v.to_string_lossy().trim_end_matches('/').to_string())
        .filter(|d| !d.is_empty());

    vars.into_iter()
        .filter(|(k, _)| k != TOKEN_ENV)
        .filter_map(|(k, v)| match &appdir {
            None => Some((k, v)),
            Some(dir) => clean_one(k, v, dir),
        })
        .collect()
}

fn clean_one(key: OsString, value: OsString, appdir: &str) -> Option<(OsString, OsString)> {
    let name = key.to_string_lossy();
    if APPIMAGE_ONLY.contains(&name.as_ref()) {
        return None;
    }
    let text = value.to_string_lossy();
    let inside = |p: &str| p == appdir || p.starts_with(&format!("{appdir}/"));
    if PATH_LISTS.contains(&name.as_ref()) {
        let kept: Vec<&str> = text.split(':').filter(|p| !p.is_empty() && !inside(p)).collect();
        return (!kept.is_empty()).then(|| (key, OsString::from(kept.join(":"))));
    }
    if text.contains(appdir) {
        return None; // e.g. GDK_PIXBUF_MODULE_FILE, GSETTINGS_SCHEMA_DIR, GTK_IM_MODULE_FILE
    }
    Some((key, value))
}

/// Looks a program up on a `PATH` value, like the shell does.
pub fn which(program: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    let path = path?;
    std::env::split_paths(path).map(|dir| dir.join(program)).find(|candidate| is_executable(candidate))
}

/// True for a regular file with an execute bit (Python's `os.access(p, os.X_OK)` on a file).
pub fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// The value of `key` in a list made by [`clean_env`].
pub fn lookup<'a>(env: &'a [(OsString, OsString)], key: &str) -> Option<&'a OsStr> {
    env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_os_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))).collect()
    }

    fn get(list: &[(OsString, OsString)], key: &str) -> Option<String> {
        lookup(list, key).map(|v| v.to_string_lossy().into_owned())
    }

    #[test]
    fn outside_an_appimage_only_the_secret_is_dropped() {
        let out = clean_env(env(&[("PATH", "/usr/bin"), ("GDK_BACKEND", "wayland"), (TOKEN_ENV, "x")]));
        assert_eq!(get(&out, "PATH").as_deref(), Some("/usr/bin"));
        assert_eq!(get(&out, "GDK_BACKEND").as_deref(), Some("wayland"));
        assert_eq!(get(&out, TOKEN_ENV), None);
    }

    #[test]
    fn inside_an_appimage_its_paths_are_removed() {
        let out = clean_env(env(&[
            ("APPDIR", "/tmp/.mount_AppXYZ"),
            ("APPIMAGE", "/home/u/Applications/a.AppImage"),
            ("PATH", "/tmp/.mount_AppXYZ/usr/bin:/usr/local/bin:/usr/bin"),
            ("LD_LIBRARY_PATH", "/tmp/.mount_AppXYZ/usr/lib"),
            ("XDG_DATA_DIRS", "/tmp/.mount_AppXYZ/usr/share:/usr/local/share:/usr/share"),
            ("GDK_PIXBUF_MODULE_FILE", "/tmp/.mount_AppXYZ/usr/lib/gdk-pixbuf/loaders.cache"),
            ("GTK_THEME", "Adwaita:dark"),
            ("GSETTINGS_SCHEMA_DIR", "/tmp/.mount_AppXYZ//usr/share/glib-2.0/schemas"),
            ("GDK_BACKEND", "wayland"),
            ("HOME", "/home/u"),
            ("PYTHONPATH", "/tmp/.mount_AppXYZother/lib"),
        ]));
        assert_eq!(get(&out, "PATH").as_deref(), Some("/usr/local/bin:/usr/bin"));
        assert_eq!(get(&out, "XDG_DATA_DIRS").as_deref(), Some("/usr/local/share:/usr/share"));
        assert_eq!(get(&out, "LD_LIBRARY_PATH"), None);
        assert_eq!(get(&out, "GDK_PIXBUF_MODULE_FILE"), None);
        assert_eq!(get(&out, "GTK_THEME"), None);
        assert_eq!(get(&out, "GSETTINGS_SCHEMA_DIR"), None);
        assert_eq!(get(&out, "GDK_BACKEND").as_deref(), Some("wayland"));
        assert_eq!(get(&out, "APPDIR"), None);
        assert_eq!(get(&out, "APPIMAGE"), None);
        assert_eq!(get(&out, "HOME").as_deref(), Some("/home/u"));
        assert_eq!(get(&out, "PYTHONPATH").as_deref(), Some("/tmp/.mount_AppXYZother/lib"));
    }

    #[test]
    fn which_and_home() {
        let e = ChildEnv::from_vars(env(&[("PATH", "/nonexistent:/bin:/usr/bin"), ("HOME", "/home/u")]));
        assert!(e.which("sh").is_some());
        assert!(e.which("surely-not-a-real-program-xyz").is_none());
        assert_eq!(e.expand_user("~/cv.pdf"), PathBuf::from("/home/u/cv.pdf"));
        assert_eq!(e.expand_user("/abs"), PathBuf::from("/abs"));
        assert!(ChildEnv::default().which("sh").is_none());
    }
}
