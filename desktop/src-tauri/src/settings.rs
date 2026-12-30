//! The app's own small settings file: only the root folder chosen in the launcher.
//! It lives in the app config folder (`~/.config/io.github.samliumay.unemploymentsolvergiga/`), not
//! the Python-based app's (`io.github.samliumay.applicationoptimizer`), so the two never share it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// The checkout chosen with "Choose folder…".
    #[serde(default)]
    pub checkout: Option<PathBuf>,
}

pub fn path_in(config_dir: &Path) -> PathBuf {
    config_dir.join("settings.json")
}

/// A missing or unreadable file gives the defaults (the launcher then asks again).
pub fn load(path: &Path) -> Settings {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Writes the file atomically (a temporary file, then rename).
pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(
        &tmp,
        serde_json::to_vec_pretty(settings).map_err(io::Error::other)?,
    )?;
    fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let dir = std::env::temp_dir().join(format!("ao-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = path_in(&dir);
        assert_eq!(load(&path), Settings::default());
        let s = Settings {
            checkout: Some("/home/u/application_optimizer".into()),
        };
        save(&path, &s).unwrap();
        assert_eq!(load(&path), s);
        fs::write(&path, "not json").unwrap();
        assert_eq!(load(&path), Settings::default());
    }
}
