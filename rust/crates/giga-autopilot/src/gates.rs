//! When to stop visiting a site during one round (`core/gates.py`).

use indexmap::IndexMap;

use giga_core::models::Job;

use crate::outcome::ApplyOutcome;

/// On these portals every job shares one signed-in account: one login wall blocks the whole portal.
pub const SINGLE_SESSION_PORTALS: [(&str, &str); 2] = [("linkedin", "linkedin.com"), ("kariyer", "kariyer.net")];
/// Already applied, closed or failed in a row on one portal, then use the others.
pub const MAX_DEAD_ENDS: i64 = 3;
/// The same, also counting skipped jobs.
pub const MAX_WITHOUT_SENDING: i64 = 5;
/// Workers that died without an answer, in a row, on any portal.
pub const MAX_CONSECUTIVE_FAILURES: i64 = 3;

/// `SKIP_REASONS`: why an unattended application was skipped instead of waiting for the user.
pub const SKIP_REASONS: [(&str, &str); 6] = [
    ("paused_question", "the form needs answers only you can give"),
    ("paused_login", "the site asked for a login"),
    ("paused_captcha", "the site showed a CAPTCHA"),
    ("closed", "the job no longer accepts applications"),
    ("not_wanted", "your instructions rule it out"),
    ("paused_unverified", "the worker stopped before confirming, so it may already be sent"),
];

/// The reason text for a gate, if it is one of [`SKIP_REASONS`].
pub fn skip_reason(gate: &str) -> Option<&'static str> {
    SKIP_REASONS.iter().find(|(g, _)| *g == gate).map(|(_, r)| *r)
}

/// The home domain of a single-session portal.
pub fn single_session_home(portal: &str) -> Option<&'static str> {
    SINGLE_SESSION_PORTALS.iter().find(|(p, _)| *p == portal).map(|(_, h)| *h)
}

/// `site_key(job)`: the site whose login wall or robot test counts for this job; each company's own
/// site stands alone (its host name).
pub fn site_key(job: &Job) -> String {
    let _ = job;
    todo!("WP4: gates.site_key")
}

/// `GateTracker`: for one round, which sites to leave alone and whether the round should stop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateTracker {
    pub gates: IndexMap<String, i64>,
    /// site → "paused_login", "paused_captcha" or "no_progress".
    pub blocked: IndexMap<String, String>,
    pub dead_ends: IndexMap<String, i64>,
    pub unsent: IndexMap<String, i64>,
    pub failures: i64,
    pub last_error: String,
    pub limit: String,
}

impl GateTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Count one run's result against `portal` (a site key).
    pub fn record(&mut self, portal: &str, result: &ApplyOutcome) {
        let _ = (portal, result);
        todo!("WP4: GateTracker.record (+ _count_gate, _count_progress, _count_failure)")
    }

    /// True when the round should stop: a used-up limit, or the worker keeps dying.
    pub fn broken(&self) -> bool {
        !self.limit.is_empty() || self.failures >= MAX_CONSECUTIVE_FAILURES
    }
}
