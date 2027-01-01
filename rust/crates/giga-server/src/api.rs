//! What the routes need from the auto-applier, as a trait, so route tests can use a mock (the Python
//! tests replace `STATE.auto` with a `mock.Mock`). [`AutoApplyManager`] is the real one.

use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use giga_autopilot::manager::{ApplyRequest, AutoApplyManager, DiscoverRequest, QueueRequest, Reply};
use giga_core::models::Job;

/// The manager's methods that `app.py` calls, with the same arguments. Lists and status come back as
/// JSON so a mock can return partial shapes (as the Python mocks do).
pub trait AutoApi: Send + Sync {
    fn recover(&self) -> i64;
    fn resume_autopilot_if_enabled(&self) -> bool;
    fn shutdown(&self);
    /// `get_status()` as JSON.
    fn get_status(&self) -> Map<String, Value>;
    /// `career_pages()` as JSON.
    fn career_pages(&self) -> Vec<Value>;
    /// `site_profiles()` as JSON.
    fn site_profiles(&self) -> Map<String, Value>;
    fn add_career_page(&self, url: &Value, apply_all: bool) -> Reply;
    fn remove_career_page(&self, url: &str) -> Reply;
    fn read_career_page_async(&self, url: &str) -> Reply;
    fn profile_task_async(&self, site: &str, approved: Option<&[Value]>) -> Reply;
    fn configure_autopilot(&self, settings: &Map<String, Value>) -> Reply;
    fn start_autopilot(&self) -> Reply;
    fn stop_queue(&self, force: bool) -> Reply;
    fn autopilot_state(&self) -> Map<String, Value>;
    fn clear_history(&self, include_paused: bool) -> i64;
    fn apply_single_async(&self, request: &ApplyRequest) -> Reply;
    fn start_queue(&self, request: &QueueRequest) -> Reply;
    fn resume_run(&self, run_id: i64, human_answer: &str, save_to_qa: bool, action: &str, mode_override: &str)
    -> Reply;
    fn discover_portal_sync(&self, request: &DiscoverRequest) -> Reply;
    fn discover_portal_async(&self, request: &DiscoverRequest) -> Reply;
    fn resolve_cv_path(&self, job: &Job, cv_override: &str) -> Option<String>;
    /// `preview_queue(limit)`: the jobs the next round would pick, scored again; nothing is sent.
    fn preview_queue(&self, limit: usize) -> giga_core::Result<Vec<Job>>;
    /// `answer_skipped(job_id, answer)`: save the user's answer to a skipped job's questions and put it
    /// back in the queue.
    fn answer_skipped(&self, job_id: i64, answer: &str) -> Reply;
    /// Held while qa_bank.json is written ("About you" save and learned answers).
    fn qa_file_lock(&self) -> &Mutex<()>;
}

fn to_json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

impl AutoApi for Arc<AutoApplyManager> {
    fn recover(&self) -> i64 {
        AutoApplyManager::recover(self)
    }
    fn resume_autopilot_if_enabled(&self) -> bool {
        AutoApplyManager::resume_autopilot_if_enabled(self)
    }
    fn shutdown(&self) {
        AutoApplyManager::shutdown(self)
    }
    fn get_status(&self) -> Map<String, Value> {
        match to_json(&AutoApplyManager::get_status(self)) {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }
    fn career_pages(&self) -> Vec<Value> {
        AutoApplyManager::career_pages(self).iter().map(to_json).collect()
    }
    fn site_profiles(&self) -> Map<String, Value> {
        AutoApplyManager::site_profiles(self).iter().map(|(k, v)| (k.clone(), to_json(v))).collect()
    }
    fn add_career_page(&self, url: &Value, apply_all: bool) -> Reply {
        AutoApplyManager::add_career_page(self, url, apply_all)
    }
    fn remove_career_page(&self, url: &str) -> Reply {
        AutoApplyManager::remove_career_page(self, url)
    }
    fn read_career_page_async(&self, url: &str) -> Reply {
        AutoApplyManager::read_career_page_async(self, url)
    }
    fn profile_task_async(&self, site: &str, approved: Option<&[Value]>) -> Reply {
        AutoApplyManager::profile_task_async(self, site, approved)
    }
    fn configure_autopilot(&self, settings: &Map<String, Value>) -> Reply {
        AutoApplyManager::configure_autopilot(self, settings)
    }
    fn start_autopilot(&self) -> Reply {
        AutoApplyManager::start_autopilot(self)
    }
    fn stop_queue(&self, force: bool) -> Reply {
        AutoApplyManager::stop_queue(self, force)
    }
    fn autopilot_state(&self) -> Map<String, Value> {
        AutoApplyManager::autopilot_state(self)
    }
    fn clear_history(&self, include_paused: bool) -> i64 {
        AutoApplyManager::clear_history(self, include_paused)
    }
    fn apply_single_async(&self, request: &ApplyRequest) -> Reply {
        AutoApplyManager::apply_single_async(self, request)
    }
    fn start_queue(&self, request: &QueueRequest) -> Reply {
        AutoApplyManager::start_queue(self, request)
    }
    fn resume_run(
        &self,
        run_id: i64,
        human_answer: &str,
        save_to_qa: bool,
        action: &str,
        mode_override: &str,
    ) -> Reply {
        AutoApplyManager::resume_run(self, run_id, human_answer, save_to_qa, action, mode_override)
    }
    fn discover_portal_sync(&self, request: &DiscoverRequest) -> Reply {
        AutoApplyManager::discover_portal_sync(self, request)
    }
    fn answer_skipped(&self, job_id: i64, answer: &str) -> Reply {
        AutoApplyManager::answer_skipped(self, job_id, answer)
    }
    fn discover_portal_async(&self, request: &DiscoverRequest) -> Reply {
        AutoApplyManager::discover_portal_async(self, request)
    }
    fn resolve_cv_path(&self, job: &Job, cv_override: &str) -> Option<String> {
        AutoApplyManager::resolve_cv_path(self, job, cv_override)
    }
    fn preview_queue(&self, limit: usize) -> giga_core::Result<Vec<Job>> {
        AutoApplyManager::preview_queue(self, limit)
    }
    fn qa_file_lock(&self) -> &Mutex<()> {
        AutoApplyManager::qa_file_lock(self)
    }
}
