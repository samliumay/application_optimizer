//! The page and its files, built into the binary from `static/` and `assets/` (unchanged).
//!
//! `STATIC_FILES` and `IMAGE_FILES` of app.py: fixed paths only; nothing in the request picks a file.
//! For UI work, `ServerConfig::static_dir` serves the same three files from a folder instead.

use std::path::{Path, PathBuf};

const INDEX_HTML: &[u8] = include_bytes!("../../../../static/index.html");
const APP_CSS: &[u8] = include_bytes!("../../../../static/app.css");
const APP_JS: &[u8] = include_bytes!("../../../../static/app.js");
const GIGA_JPG: &[u8] = include_bytes!("../../../../assets/giga.jpg");

/// Where the page's files come from.
#[derive(Debug, Clone, Default)]
pub struct StaticFiles {
    /// `None`: the built-in copies. `Some(dir)`: `dir/index.html`, `dir/app.css`, `dir/app.js`, and
    /// `dir/../assets/giga.jpg` (a checkout's `static/`).
    pub dir: Option<PathBuf>,
}

impl StaticFiles {
    /// The file and its content type for a request path, or `None` (then the route is 404).
    /// `/` and `/index.html` are the page.
    pub fn get(&self, path: &str) -> Option<(Vec<u8>, &'static str)> {
        let (name, built_in, ctype): (&str, &[u8], &'static str) = match path {
            "/" | "/index.html" => ("index.html", INDEX_HTML, "text/html; charset=utf-8"),
            "/static/app.css" => ("app.css", APP_CSS, "text/css; charset=utf-8"),
            "/static/app.js" => ("app.js", APP_JS, "text/javascript; charset=utf-8"),
            "/static/giga.jpg" => ("../assets/giga.jpg", GIGA_JPG, "image/jpeg"),
            _ => return None,
        };
        match &self.dir {
            None => Some((built_in.to_vec(), ctype)),
            Some(dir) => read(dir, name).map(|data| (data, ctype)),
        }
    }
}

fn read(dir: &Path, name: &str) -> Option<Vec<u8>> {
    std::fs::read(dir.join(name)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// tests/test_autopilot.py TestServerSecurity.test_static_files
    #[test]
    fn only_the_fixed_files() {
        let files = StaticFiles::default();
        for path in ["/", "/index.html", "/static/app.css", "/static/app.js", "/static/giga.jpg"] {
            assert!(files.get(path).is_some(), "{path}");
        }
        assert!(files.get("/static/../app.py").is_none());
        assert!(files.get("/static/other.jpg").is_none());
        assert_eq!(files.get("/").unwrap().1, "text/html; charset=utf-8");
    }
}
