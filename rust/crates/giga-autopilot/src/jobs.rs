//! The job helpers the manager uses from `giga-jobs`, behind two traits.
//!
//! The real ones ([`RealJobs`], [`giga_jobs::career_pages::CareerPageStore`]) are the defaults; the
//! traits exist so the manager's own logic (the queue, the gates, the "never apply twice" rules) can be
//! tested with simple stand-ins, without depending on every prompt byte.

use std::path::Path;

use serde_json::{Map, Value};

use giga_core::Result;
use giga_core::config::Profile;
use giga_core::models::{Job, NewJob, Score};
use giga_core::state::{CareerPage, ProfileChange};
use giga_jobs::career_pages::CareerPageStore;
use giga_jobs::playbooks::ApplyPrompt;
use giga_jobs::profile_sync::Site;

/// The pure job helpers (`playbooks`, `discovery`, `setup`, `career_pages`, `profile_sync`). Every
/// method defaults to the `giga-jobs` function of the same name.
pub trait JobsLib: Send + Sync {
    /// `playbooks.detect_portal(job)`.
    fn detect_portal(&self, job: &Job) -> String {
        giga_jobs::playbooks::detect_job_portal(job).to_string()
    }
    /// `playbooks.build_apply_prompt(...)`.
    fn build_apply_prompt(&self, args: &ApplyPrompt<'_>) -> String {
        giga_jobs::playbooks::build_apply_prompt(args)
    }
    /// `playbooks.build_discover_prompt(...)`.
    fn build_discover_prompt(
        &self,
        portal: &str,
        query_url: &str,
        query_name: &str,
        max_jobs: i64,
        engine: &str,
    ) -> String {
        giga_jobs::playbooks::build_discover_prompt(portal, query_url, query_name, max_jobs, engine)
    }
    /// `discovery.jobs_from_discovery(...)`.
    fn jobs_from_discovery(
        &self,
        raw_jobs: &[Value],
        portal: &str,
        target_url: &str,
        target_name: &str,
        cap: usize,
        profile: &Profile,
    ) -> Vec<NewJob> {
        giga_jobs::discovery::jobs_from_discovery(raw_jobs, portal, target_url, target_name, cap, profile)
    }
    /// `scorer.score_and_route(...)` for a stored job: its score under today's rules.
    fn score(&self, job: &Job, profile: &Profile) -> Score {
        let input = giga_jobs::scorer::ScoreInput {
            title: &job.title,
            location: &job.location,
            description: &job.description,
            company_region: &job.region,
            company_tier: &job.tier,
            ats: &job.ats,
        };
        giga_jobs::scorer::score_and_route(&input, profile)
    }
    /// `setup.unwanted(job, profile)`.
    fn unwanted(&self, job: &Job, profile: &Profile) -> bool {
        giga_jobs::setup::unwanted(job, profile)
    }
    /// `setup.wanted(job, profile)`.
    fn wanted(&self, job: &Job, profile: &Profile) -> bool {
        giga_jobs::setup::wanted(job, profile)
    }
    /// `career_pages.clean_page_url(raw)`.
    fn clean_page_url(&self, raw: &Value) -> Result<String> {
        giga_jobs::career_pages::clean_page_url(raw)
    }
    /// `profile_sync.build_check_prompt(...)`.
    fn build_check_prompt(&self, site: &Site, profile: &Profile, answers: &Map<String, Value>) -> String {
        giga_jobs::profile_sync::build_check_prompt(site, profile, answers)
    }
    /// `profile_sync.build_fill_prompt(...)`.
    fn build_fill_prompt(&self, site: &Site, changes: &[ProfileChange]) -> String {
        giga_jobs::profile_sync::build_fill_prompt(site, changes)
    }
    /// `profile_sync.clean_changes(raw)`.
    fn clean_changes(&self, raw: Option<&Value>) -> Vec<ProfileChange> {
        giga_jobs::profile_sync::clean_changes(raw)
    }
}

/// The real helpers from `giga-jobs`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealJobs;

impl JobsLib for RealJobs {}

/// The saved career pages (`CareerPageStore`).
pub trait PageStore: Send + Sync {
    fn all(&self) -> Vec<CareerPage>;
    fn find(&self, url: &str) -> Option<CareerPage>;
    /// Returns an error message for the user, or "".
    fn save(&self, url: &str, apply_all: bool) -> Result<String>;
    fn change(&self, url: &str, changes: &Map<String, Value>) -> Result<()>;
    fn remove(&self, url: &str) -> Result<()>;
}

impl PageStore for CareerPageStore {
    fn all(&self) -> Vec<CareerPage> {
        CareerPageStore::all(self)
    }
    fn find(&self, url: &str) -> Option<CareerPage> {
        CareerPageStore::find(self, url)
    }
    fn save(&self, url: &str, apply_all: bool) -> Result<String> {
        CareerPageStore::save(self, url, apply_all)
    }
    fn change(&self, url: &str, changes: &Map<String, Value>) -> Result<()> {
        CareerPageStore::change(self, url, changes)
    }
    fn remove(&self, url: &str) -> Result<()> {
        CareerPageStore::remove(self, url)
    }
}

/// The real store on `data/career_pages.json`.
pub fn real_page_store(path: &Path) -> Box<dyn PageStore> {
    Box::new(CareerPageStore::new(path))
}
