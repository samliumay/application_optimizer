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

/// The home domain of a single-session portal: LinkedIn, Kariyer.net, or one of the sign-in portals
/// (Indeed, XING, ...), where every job also shares one signed-in account.
pub fn single_session_home(portal: &str) -> Option<&'static str> {
    SINGLE_SESSION_PORTALS
        .iter()
        .find(|(p, _)| *p == portal)
        .map(|(_, h)| *h)
        .or_else(|| giga_jobs::portals::sign_in_portal(portal).map(|p| p.home))
}

/// `site_key(job)`: the site whose login wall or robot test counts for this job; each company's own
/// site stands alone (its host name).
pub fn site_key(job: &Job) -> String {
    site_key_for(giga_jobs::playbooks::detect_job_portal(job), &job.url)
}

/// Portals where each company (or, on a remote board, each employer it links to) is a site of its
/// own: a login wall or CAPTCHA at one says nothing about the others.
pub const PER_COMPANY_PORTALS: [&str; 6] =
    ["workable", "smartrecruiters", "recruitee", "personio", "teamtailor", "remote_board"];

/// `site_key` once the portal is known: the portal itself, or for "generic" the host name of the job's
/// address (lowercased), or "generic" when it has none. On the [`PER_COMPANY_PORTALS`] it is the host
/// and the first part of the path (`apply.workable.com/acme`), so each company counts on its own.
///
/// Python lets the `ValueError` of a malformed address (`http://[x`) escape and end the round; here
/// such an address counts as "generic", like an address without a host.
pub fn site_key_for(portal: &str, url: &str) -> String {
    if PER_COMPANY_PORTALS.contains(&portal) {
        let Some(parts) = giga_core::pyurl::urlsplit(url).ok() else { return portal.to_string() };
        let Some(host) = parts.hostname().filter(|h| !h.is_empty()) else { return portal.to_string() };
        let first = parts.path.trim_start_matches('/').split('/').next().unwrap_or("").to_lowercase();
        return if first.is_empty() { host } else { format!("{host}/{first}") };
    }
    if portal != "generic" {
        return portal.to_string();
    }
    giga_core::pyurl::urlsplit(url)
        .ok()
        .and_then(|u| u.hostname())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| portal.to_string())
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
        if result.has_limit() {
            let limit = result.limit.clone().unwrap_or_default();
            self.last_error = limit.clone();
            self.limit = limit;
            return;
        }
        let gate = result.gate.as_deref().filter(|g| !g.is_empty());
        if gate == Some("not_wanted") {
            return; // the user's choice, so it says nothing about the portal
        }
        let status = gate.unwrap_or(&result.status).to_string();
        self.count_gate(portal, &status, &result.gate_site.as_deref().unwrap_or("").to_lowercase());
        self.count_progress(portal, &status);
        self.count_failure(&status, result);
    }

    /// `_count_gate`: LinkedIn often links to an employer's own site; a login there says nothing about
    /// LinkedIn.
    fn count_gate(&mut self, portal: &str, status: &str, gate_site: &str) {
        let home = single_session_home(portal);
        let elsewhere = home.is_some_and(|h| !gate_site.is_empty() && !gate_site.contains(h));
        // A remote board's jobs lead to many employers: a wall at one of them is not the board's.
        let board = giga_jobs::playbooks::REMOTE_BOARD_HOSTS.iter().find(|h| portal.starts_with(*h));
        let elsewhere = elsewhere || board.is_some_and(|h| !gate_site.is_empty() && !gate_site.contains(h));
        if matches!(status, "paused_login" | "paused_captcha") && !elsewhere {
            let count = self.gates.entry(portal.to_string()).or_insert(0);
            *count += 1;
            if home.is_some() || *count >= 2 {
                self.blocked.insert(portal.to_string(), status.to_string());
            }
        }
    }

    /// `_count_progress`: dead ends and jobs that were not sent, in a row, per portal.
    fn count_progress(&mut self, portal: &str, status: &str) {
        let dead_end = matches!(status, "already_applied" | "closed" | "failed");
        let dead = if dead_end { self.dead_ends.get(portal).copied().unwrap_or(0) + 1 } else { 0 };
        self.dead_ends.insert(portal.to_string(), dead);
        let unsent = if status == "applied" { 0 } else { self.unsent.get(portal).copied().unwrap_or(0) + 1 };
        self.unsent.insert(portal.to_string(), unsent);
        if dead >= MAX_DEAD_ENDS || unsent >= MAX_WITHOUT_SENDING {
            self.blocked.entry(portal.to_string()).or_insert_with(|| "no_progress".to_string());
        }
    }

    /// `_count_failure`: only a worker that died without an answer (no "steps") points to a broken
    /// setup.
    fn count_failure(&mut self, status: &str, result: &ApplyOutcome) {
        if status == "paused_unverified" || (status == "failed" && result.steps.is_none()) {
            self.failures += 1;
            let error = result.error_message.as_deref().filter(|e| !e.is_empty()).unwrap_or("unknown error");
            self.last_error = giga_core::text::take_chars(error, 160).to_string();
        } else {
            self.failures = 0;
        }
    }

    /// True when the round should stop: a used-up limit, or the worker keeps dying.
    pub fn broken(&self) -> bool {
        !self.limit.is_empty() || self.failures >= MAX_CONSECUTIVE_FAILURES
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn rec(t: &mut GateTracker, portal: &str, result: Value) {
        t.record(portal, &ApplyOutcome::from_map(result.as_object().unwrap()));
    }

    fn keys(map: &IndexMap<String, impl Sized>) -> Vec<&str> {
        map.keys().map(String::as_str).collect()
    }

    fn obj_keys(v: &Value) -> Vec<&str> {
        v.as_object().unwrap().keys().map(String::as_str).collect()
    }

    /// golden/gates.json: every record sequence and the tracker's state afterwards, in key order.
    #[test]
    fn gates_golden() {
        let golden: Value = serde_json::from_str(include_str!("../../../testdata/golden/gates.json")).unwrap();
        for (name, case) in golden.as_object().unwrap() {
            let mut t = GateTracker::new();
            for pair in case["records"].as_array().unwrap() {
                rec(&mut t, pair[0].as_str().unwrap(), pair[1].clone());
            }
            assert_eq!(serde_json::to_value(&t.gates).unwrap(), case["gates"], "{name} gates");
            assert_eq!(serde_json::to_value(&t.blocked).unwrap(), case["blocked"], "{name} blocked");
            assert_eq!(serde_json::to_value(&t.dead_ends).unwrap(), case["dead_ends"], "{name} dead_ends");
            assert_eq!(serde_json::to_value(&t.unsent).unwrap(), case["unsent"], "{name} unsent");
            assert_eq!(keys(&t.blocked), obj_keys(&case["blocked"]), "{name} blocked order");
            assert_eq!(keys(&t.unsent), obj_keys(&case["unsent"]), "{name} unsent order");
            assert_eq!(json!(t.failures), case["failures"], "{name}");
            assert_eq!(json!(t.last_error), case["last_error"], "{name}");
            assert_eq!(json!(t.limit), case["limit"], "{name}");
            assert_eq!(json!(t.broken()), case["broken"], "{name}");
        }
    }

    /// golden/detect_portal.json `site_key`, from the portal the golden file gives (WP2 owns
    /// `detect_portal` itself; the full `site_key` is checked in `site_key_golden_with_detect_portal`).
    #[test]
    fn site_key_golden_from_portal() {
        let golden: Value = serde_json::from_str(include_str!("../../../testdata/golden/detect_portal.json")).unwrap();
        for case in golden.as_array().unwrap() {
            let url = case["job"]["url"].as_str().unwrap_or("");
            assert_eq!(
                site_key_for(case["portal"].as_str().unwrap(), url),
                case["site_key"].as_str().unwrap(),
                "{case}"
            );
        }
        assert_eq!(site_key_for("generic", "http://[broken"), "generic");
    }

    #[test]
    fn site_key_golden_with_detect_portal() {
        let golden: Value = serde_json::from_str(include_str!("../../../testdata/golden/detect_portal.json")).unwrap();
        for case in golden.as_array().unwrap() {
            let job = job(case["job"]["ats"].as_str().unwrap_or(""), case["job"]["url"].as_str().unwrap_or(""));
            assert_eq!(site_key(&job), case["site_key"].as_str().unwrap(), "{case}");
        }
    }

    fn job(ats: &str, url: &str) -> Job {
        let mut v = json!({"id": 1, "external_id": "x", "company": "C", "ats": ats, "title": "T", "location": "",
            "region": "", "url": url, "description": "", "score": 0, "track": "", "tier": "", "cv_path": "",
            "status": "new", "notes": "", "claude_analysis": "", "claude_draft": "", "created_at": "",
            "updated_at": "", "applied_at": "", "human_reason": "", "human_detail": "", "prepared": "",
            "interview_at": "", "cv_advice": "", "reasons": []});
        v["ats"] = json!(ats);
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn each_company_on_a_shared_ats_or_remote_board_stands_alone() {
        assert_eq!(site_key_for("workable", "https://apply.workable.com/acme/j/AB12/"), "apply.workable.com/acme");
        assert_eq!(
            site_key_for("smartrecruiters", "https://jobs.smartrecruiters.com/Acme/1"),
            "jobs.smartrecruiters.com/acme"
        );
        assert_eq!(site_key_for("recruitee", "https://careers.firm.example/o/x"), "careers.firm.example/o");
        assert_eq!(site_key_for("personio", "not a url"), "personio");
        assert_eq!(site_key_for("greenhouse", "https://boards.greenhouse.io/x/jobs/1"), "greenhouse", "as before");

        // Two walls at different employers linked from Himalayas do not block Himalayas.
        let himalayas = site_key_for("remote_board", "https://himalayas.app/companies/peak/jobs/x");
        assert_eq!(himalayas, "himalayas.app/companies");
        let mut t = GateTracker::new();
        for site in ["acme.myworkdayjobs.com", "jobs.lever.co"] {
            rec(&mut t, &himalayas, json!({"status": "skipped", "gate": "paused_login", "gate_site": site}));
        }
        assert!(!t.blocked.contains_key(&himalayas), "{:?}", t.blocked);
        // On the board itself they do.
        for _ in 0..2 {
            rec(
                &mut t,
                &himalayas,
                json!({"status": "skipped", "gate": "paused_captcha", "gate_site": "himalayas.app"}),
            );
        }
        assert_eq!(t.blocked[&himalayas], "paused_captcha");
    }

    #[test]
    fn sign_in_portals_share_one_session() {
        let mut t = GateTracker::new();
        rec(&mut t, "indeed", json!({"status": "paused_captcha"}));
        assert_eq!(t.blocked["indeed"], "paused_captcha", "one wall blocks the whole site");
        let mut t = GateTracker::new();
        rec(&mut t, "xing", json!({"status": "skipped", "gate": "paused_login", "gate_site": "jobs.firm.example"}));
        assert!(!t.blocked.contains_key("xing"), "the employer's site says nothing about XING");
        rec(&mut t, "xing", json!({"status": "skipped", "gate": "paused_login", "gate_site": "www.xing.com"}));
        assert_eq!(t.blocked["xing"], "paused_login");
        assert_eq!(single_session_home("wttj"), Some("welcometothejungle.com"));
        assert_eq!(single_session_home("lever"), None);
    }

    // TestGateTrackerToday.
    #[test]
    fn gate_tracker_today() {
        let mut t = GateTracker::new();
        rec(&mut t, "linkedin", json!({"status": "paused_login"}));
        assert_eq!(keys(&t.blocked), ["linkedin"]);

        let mut t = GateTracker::new();
        rec(&mut t, "linkedin", json!({"status": "skipped", "gate": "paused_login", "gate_site": "jobs.firm.com"}));
        assert!(t.gates.is_empty() && !t.blocked.contains_key("linkedin"));

        let mut t = GateTracker::new();
        rec(&mut t, "firm.com", json!({"status": "paused_captcha"}));
        assert!(t.blocked.is_empty());
        rec(&mut t, "firm.com", json!({"status": "paused_captcha"}));
        assert_eq!(t.blocked["firm.com"], "paused_captcha");

        let mut t = GateTracker::new();
        for _ in 0..3 {
            rec(&mut t, "lever", json!({"status": "already_applied", "steps": []}));
        }
        assert_eq!(t.blocked["lever"], "no_progress");
        let mut t = GateTracker::new();
        for _ in 0..4 {
            rec(&mut t, "ashby", json!({"status": "skipped", "gate": "paused_question", "steps": []}));
        }
        assert!(t.blocked.is_empty());
        rec(&mut t, "ashby", json!({"status": "skipped", "gate": "paused_question"}));
        assert_eq!(t.blocked["ashby"], "no_progress");

        let mut t = GateTracker::new();
        for status in ["skipped", "skipped", "skipped", "skipped", "applied", "skipped"] {
            rec(&mut t, "lever", json!({"status": status, "steps": []}));
        }
        assert_eq!(t.unsent["lever"], 1);

        let mut t = GateTracker::new();
        rec(&mut t, "lever", json!({"status": "skipped", "gate": "not_wanted"}));
        assert!(t.dead_ends.is_empty() && t.unsent.is_empty() && t.failures == 0);

        let mut t = GateTracker::new();
        rec(&mut t, "lever", json!({"status": "failed", "steps": ["x"]}));
        assert_eq!(t.failures, 0);
        rec(&mut t, "lever", json!({"status": "failed", "error_message": "boom"}));
        rec(&mut t, "lever", json!({"status": "paused_unverified", "error_message": "lost"}));
        assert_eq!((t.failures, t.last_error.as_str(), t.broken()), (2, "lost", false));
        rec(&mut t, "lever", json!({"status": "failed"}));
        assert!(t.broken());
        rec(&mut t, "lever", json!({"status": "applied"}));
        assert_eq!(t.failures, 0);

        let mut t = GateTracker::new();
        rec(&mut t, "lever", json!({"status": "cancelled", "limit": "The Claude limit is used up."}));
        assert!(t.broken());
        assert_eq!(
            (t.limit.as_str(), t.last_error.as_str()),
            ("The Claude limit is used up.", "The Claude limit is used up.")
        );
    }
}
