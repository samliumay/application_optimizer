//! Which Application Optimizer folder (a clone of the repository) the app runs.
//!
//! The Python code is not built into the app. It runs the checkout found, in this order:
//! 1. `APPLICATION_OPTIMIZER_HOME`, if set (an error if it is not a checkout: no silent fallback);
//! 2. the folder the app sits in, or one above it: a build inside the clone
//!    (`desktop/src-tauri/target/release/`) or an AppImage saved inside the clone. Only a folder
//!    that is yours (or root's) and that other accounts cannot write to counts: an AppImage started
//!    from `/tmp/x/` must not run an `app.py` someone else put in `/tmp`;
//! 3. the folder chosen before, remembered in the app's settings;
//! 4. otherwise the launcher asks for it ("Choose folder…") and remembers the answer.

use std::path::{Path, PathBuf};

pub const HOME_ENV: &str = "APPLICATION_OPTIMIZER_HOME";

/// How many folders above the app are searched (target/release → desktop/src-tauri → clone).
const MAX_LEVELS_UP: usize = 6;

/// Where the checkout came from (shown in the log; "chosen" ones are remembered).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Env,
    NextToApp,
    Remembered,
}

#[derive(Debug, PartialEq, Eq)]
pub enum NotFound {
    /// `APPLICATION_OPTIMIZER_HOME` points somewhere that is not a checkout.
    BadEnv(PathBuf),
    /// Nothing found: ask the person.
    Ask,
}

/// True if `dir` holds the server and its page (`app.py`, `core/`, `static/index.html`).
pub fn is_checkout(dir: &Path) -> bool {
    dir.join("app.py").is_file()
        && dir.join("core").is_dir()
        && dir.join("static/index.html").is_file()
}

/// Where to look "next to the app": the AppImage file's folder (`$APPIMAGE`) and the binary's.
pub fn app_locations() -> Vec<PathBuf> {
    let mut places = Vec::new();
    if let Some(image) = std::env::var_os("APPIMAGE") {
        places.extend(PathBuf::from(image).parent().map(Path::to_path_buf));
    }
    if let Ok(exe) = std::env::current_exe() {
        places.extend(exe.parent().map(Path::to_path_buf));
    }
    places
}

/// Applies the order described at the top of this file.
pub fn find(
    env_home: Option<PathBuf>,
    app_locations: &[PathBuf],
    remembered: Option<PathBuf>,
) -> Result<(PathBuf, Source), NotFound> {
    if let Some(home) = env_home.filter(|h| !h.as_os_str().is_empty()) {
        return if is_checkout(&home) {
            Ok((canonical(&home), Source::Env))
        } else {
            Err(NotFound::BadEnv(home))
        };
    }
    for place in app_locations {
        if let Some(found) = place
            .ancestors()
            .take(MAX_LEVELS_UP + 1)
            .find(|dir| is_checkout(dir) && only_mine(dir))
        {
            return Ok((canonical(found), Source::NextToApp));
        }
    }
    match remembered {
        Some(dir) if is_checkout(&dir) => Ok((canonical(&dir), Source::Remembered)),
        _ => Err(NotFound::Ask),
    }
}

/// True if `dir` and its `app.py` belong to this user or root and others cannot write to them.
#[cfg(unix)]
fn only_mine(dir: &Path) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    // SAFETY: getuid has no preconditions and cannot fail.
    let me = unsafe { libc::getuid() };
    [dir.to_path_buf(), dir.join("app.py")].iter().all(|p| {
        p.metadata()
            .is_ok_and(|m| (m.uid() == me || m.uid() == 0) && m.permissions().mode() & 0o002 == 0)
    })
}

#[cfg(not(unix))]
fn only_mine(_dir: &Path) -> bool {
    true
}

fn canonical(dir: &Path) -> PathBuf {
    dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    /// Makes a minimal fake checkout under a fresh scratch folder.
    pub(crate) fn fake_checkout(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ao-checkout-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("core")).unwrap();
        fs::create_dir_all(root.join("static")).unwrap();
        fs::create_dir_all(root.join("desktop/src-tauri/target/release")).unwrap();
        fs::write(root.join("app.py"), "").unwrap();
        fs::write(root.join("static/index.html"), "").unwrap();
        root.canonicalize().unwrap()
    }

    #[test]
    fn env_wins_and_must_be_a_checkout() {
        let repo = fake_checkout("env");
        assert_eq!(
            find(Some(repo.clone()), &[], None),
            Ok((repo.clone(), Source::Env))
        );
        let not = repo.join("core");
        assert_eq!(
            find(Some(not.clone()), std::slice::from_ref(&repo), None),
            Err(NotFound::BadEnv(not))
        );
    }

    #[test]
    fn a_build_inside_the_clone_finds_it() {
        let repo = fake_checkout("inside");
        let exe_dir = repo.join("desktop/src-tauri/target/release");
        assert_eq!(find(None, &[exe_dir], None), Ok((repo, Source::NextToApp)));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_others_can_write_to_is_not_used_next_to_the_app() {
        use std::os::unix::fs::PermissionsExt;
        let repo = fake_checkout("shared");
        let exe_dir = repo.join("desktop/src-tauri/target/release");
        let mode = |m| fs::set_permissions(&repo, fs::Permissions::from_mode(m)).unwrap();
        mode(0o777); // like /tmp: anyone could have put app.py there
        assert_eq!(
            find(None, std::slice::from_ref(&exe_dir), None),
            Err(NotFound::Ask)
        );
        mode(0o755);
        fs::set_permissions(repo.join("app.py"), fs::Permissions::from_mode(0o666)).unwrap();
        assert_eq!(
            find(None, std::slice::from_ref(&exe_dir), None),
            Err(NotFound::Ask)
        );
        fs::set_permissions(repo.join("app.py"), fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(find(None, &[exe_dir], None), Ok((repo, Source::NextToApp)));
    }

    #[test]
    fn remembered_folder_is_used_when_nothing_else_fits() {
        let repo = fake_checkout("remembered");
        let elsewhere = std::env::temp_dir();
        assert_eq!(
            find(None, std::slice::from_ref(&elsewhere), Some(repo.clone())),
            Ok((repo, Source::Remembered))
        );
        // A remembered folder that is gone (or was never a checkout) means: ask.
        assert_eq!(
            find(
                None,
                std::slice::from_ref(&elsewhere),
                Some(elsewhere.join("gone"))
            ),
            Err(NotFound::Ask)
        );
        assert_eq!(find(None, &[], None), Err(NotFound::Ask));
    }
}
