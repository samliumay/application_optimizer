//! The environment the app's child programs get (the Python server, `xdg-open`).
//!
//! Inside an AppImage the launcher points library and data paths into the AppImage's own mount
//! (`$APPDIR`), and the GTK hook forces `GTK_THEME=Adwaita:…`. The Python server starts the AI
//! engine and a real browser, which must see the computer's own libraries and theme, not the
//! AppImage's. So every `$APPDIR` entry is taken out of path lists, and other variables that point
//! into `$APPDIR` are dropped. Outside an AppImage the environment is passed on as it is, minus the
//! secret.

use std::ffi::{OsStr, OsString};

/// The variable the server reads the per-launch secret from (`desktop_auth.ENV_VAR`). Only the
/// server is given it, on purpose; it is never inherited.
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
/// (`GTK_THEME` is overwritten by the hook, so the person's own value is gone anyway.)
const APPIMAGE_ONLY: &[&str] = &["APPDIR", "APPIMAGE", "ARGV0", "OWD", "GTK_THEME"];

/// The cleaned environment, from the app's own (`std::env::vars_os()`).
pub fn clean_env(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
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
        let kept: Vec<&str> = text
            .split(':')
            .filter(|p| !p.is_empty() && !inside(p))
            .collect();
        return (!kept.is_empty()).then(|| (key, OsString::from(kept.join(":"))));
    }
    if text.contains(appdir) {
        return None; // e.g. GDK_PIXBUF_MODULE_FILE, GSETTINGS_SCHEMA_DIR, GTK_IM_MODULE_FILE
    }
    Some((key, value))
}

/// Looks a program up on a `PATH` value (the cleaned one), like the shell does.
pub fn which(program: &str, path: Option<&OsStr>) -> Option<std::path::PathBuf> {
    let path = path?;
    std::env::split_paths(path)
        .map(|dir| dir.join(program))
        .find(|candidate| is_executable(candidate))
}

pub fn is_executable(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// The value of `key` in a list made by [`clean_env`].
pub fn lookup<'a>(env: &'a [(OsString, OsString)], key: &str) -> Option<&'a OsStr> {
    env.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_os_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    fn get(list: &[(OsString, OsString)], key: &str) -> Option<String> {
        lookup(list, key).map(|v| v.to_string_lossy().into_owned())
    }

    #[test]
    fn outside_an_appimage_only_the_secret_is_dropped() {
        let out = clean_env(env(&[
            ("PATH", "/usr/bin"),
            ("GDK_BACKEND", "wayland"),
            (TOKEN_ENV, "x"),
        ]));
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
            (
                "XDG_DATA_DIRS",
                "/tmp/.mount_AppXYZ/usr/share:/usr/local/share:/usr/share",
            ),
            (
                "GDK_PIXBUF_MODULE_FILE",
                "/tmp/.mount_AppXYZ/usr/lib/gdk-pixbuf/loaders.cache",
            ),
            ("GTK_THEME", "Adwaita:dark"),
            (
                "GSETTINGS_SCHEMA_DIR",
                "/tmp/.mount_AppXYZ//usr/share/glib-2.0/schemas",
            ),
            ("GDK_BACKEND", "wayland"),
            ("HOME", "/home/u"),
            // A sibling folder whose name starts the same way is not inside the AppImage.
            ("PYTHONPATH", "/tmp/.mount_AppXYZother/lib"),
        ]));
        assert_eq!(
            get(&out, "PATH").as_deref(),
            Some("/usr/local/bin:/usr/bin")
        );
        assert_eq!(
            get(&out, "XDG_DATA_DIRS").as_deref(),
            Some("/usr/local/share:/usr/share")
        );
        assert_eq!(get(&out, "LD_LIBRARY_PATH"), None);
        assert_eq!(get(&out, "GDK_PIXBUF_MODULE_FILE"), None);
        assert_eq!(get(&out, "GTK_THEME"), None);
        assert_eq!(get(&out, "GSETTINGS_SCHEMA_DIR"), None);
        // The person's own choice, not set by the AppImage hook: kept.
        assert_eq!(get(&out, "GDK_BACKEND").as_deref(), Some("wayland"));
        assert_eq!(get(&out, "APPDIR"), None);
        assert_eq!(get(&out, "APPIMAGE"), None);
        assert_eq!(get(&out, "HOME").as_deref(), Some("/home/u"));
        assert_eq!(
            get(&out, "PYTHONPATH").as_deref(),
            Some("/tmp/.mount_AppXYZother/lib")
        );
    }

    #[test]
    fn which_finds_executables_on_path() {
        let path = OsString::from("/nonexistent:/bin:/usr/bin");
        assert!(which("sh", Some(&path)).is_some());
        assert!(which("surely-not-a-real-program-xyz", Some(&path)).is_none());
        assert!(which("sh", None).is_none());
    }
}
