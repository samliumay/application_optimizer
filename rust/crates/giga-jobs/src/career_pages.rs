//! Career pages the user added (`core/career_pages.py`): the address check and the saved list in
//! `data/career_pages.json`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value;

use giga_core::Result;
use giga_core::state::CareerPage;

/// `CAREER_PAGE`: the `ats` (source) of jobs found on these pages.
pub const CAREER_PAGE: &str = "career_page";
/// `CAREER_PAGE_EVERY`: auto-apply reads each saved page once a day (seconds).
pub const CAREER_PAGE_EVERY: f64 = 24.0 * 3600.0;
pub const MAX_CAREER_PAGES: usize = 50;
/// `_ADDRESS_HELP`: the one error message of [`clean_page_url`].
pub const ADDRESS_HELP: &str = "Enter the web address of a career page, such as https://company.com/careers.";

/// `clean_page_url(raw)`: a public web address, or `Error::Value(ADDRESS_HELP)`. A missing scheme
/// becomes `https://`; refused: other schemes, user names, IP addresses, names without a real
/// top-level domain, `.local`/`.localhost`/`.internal`, whitespace, over 1000 characters. The fragment
/// is kept. `raw` is any JSON value (`str(raw or "")`).
pub fn clean_page_url(raw: &Value) -> Result<String> {
    let _ = raw;
    todo!("WP2: career_pages.clean_page_url (with giga_core::pyurl::urlsplit)")
}

/// `CareerPageStore`: every change reads the file, changes it and writes it back under one lock.
#[derive(Debug)]
pub struct CareerPageStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl CareerPageStore {
    pub fn new(path: &Path) -> Self {
        Self { path: path.to_path_buf(), lock: Mutex::new(()) }
    }

    /// Every saved page that has an address. A broken file reads as no pages.
    pub fn all(&self) -> Vec<CareerPage> {
        let _ = (&self.path, &self.lock);
        todo!("WP2: CareerPageStore.all")
    }

    /// The saved page with exactly this address.
    pub fn find(&self, url: &str) -> Option<CareerPage> {
        let _ = url;
        todo!("WP2: CareerPageStore.find")
    }

    /// Add `url` (already cleaned) or update its `apply_all`. Returns an error message, or "".
    pub fn save(&self, url: &str, apply_all: bool) -> Result<String> {
        let _ = (url, apply_all);
        todo!("WP2: CareerPageStore.save")
    }

    /// Update one saved page (`page.update(changes)`); a page removed meanwhile stays removed.
    pub fn change(&self, url: &str, changes: &serde_json::Map<String, Value>) -> Result<()> {
        let _ = (url, changes);
        todo!("WP2: CareerPageStore.change")
    }

    /// Forget a saved page (no error if it is not saved).
    pub fn remove(&self, url: &str) -> Result<()> {
        let _ = url;
        todo!("WP2: CareerPageStore.remove")
    }
}
