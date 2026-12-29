//! The app's small JSON files (settings, saved state, session files), as `core/jsonfile.py`.
//!
//! Writes go to a temporary file in the same folder and then replace the real file in one step, so a
//! crash or a full disk never leaves a half-written file. The format is Python's
//! `json.dumps(payload, indent=2, ensure_ascii=False) + "\n"`, so files written by the Python app
//! and by this one look the same.

use std::fs;
use std::io::Write;
use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::error::Result;
use crate::pyjson;

/// Write `payload` as pretty JSON to `path`, all at once. The folder is created if needed.
pub fn atomic_write_json<T: Serialize + ?Sized>(path: &Path, payload: &T) -> Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let content = pyjson::to_string_pretty(payload)? + "\n";
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // Same naming as Python's tempfile.mkstemp(prefix=".<name>.", suffix=".tmp").
    let mut tmp = tempfile_in(dir, &name)?;
    let result = (|| -> Result<()> {
        tmp.1.write_all(content.as_bytes())?;
        tmp.1.flush()?;
        tmp.1.sync_all()?;
        fs::rename(&tmp.0, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp.0);
    }
    result
}

/// Creates `.<name>.<random>.tmp` in `dir` with mode 0600 (like mkstemp).
fn tempfile_in(dir: &Path, name: &str) -> Result<(std::path::PathBuf, fs::File)> {
    let mut last_err = None;
    for _ in 0..16 {
        let mut bytes = [0u8; 6];
        getrandom::fill(&mut bytes).map_err(|e| crate::Error::Internal(e.to_string()))?;
        let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let candidate = dir.join(format!(".{name}.{suffix}.tmp"));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last_err = Some(e),
            Err(e) => return Err(e.into()),
        }
    }
    Err(last_err.map(Into::into).unwrap_or_else(|| crate::Error::Internal("no temporary file name".into())))
}

/// The JSON object stored in `path`, or an empty map if the file is missing, broken or holds
/// something else (`read_json_object`).
pub fn read_json_object(path: &Path) -> Map<String, Value> {
    let Ok(text) = fs::read_to_string(path) else {
        return Map::new();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writes_python_format_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/state.json");
        atomic_write_json(&path, &json!({"pages": [], "n": 1.0})).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\n  \"pages\": [],\n  \"n\": 1.0\n}\n");
        assert_eq!(read_json_object(&path)["n"], json!(1.0));
        fs::write(&path, "[1]").unwrap();
        assert!(read_json_object(&path).is_empty());
        assert!(read_json_object(&dir.path().join("missing.json")).is_empty());
        let leftovers: Vec<_> = fs::read_dir(dir.path().join("sub")).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "no temporary file is left behind");
    }
}
