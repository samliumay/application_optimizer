//! golden/prompts.json `apply/*` and `discover/*`: the browser worker's prompts, byte for byte, and
//! TestPlaybooksAndSafetyContract.

mod common;

use std::path::Path;

use serde_json::{Value, json};

use giga_core::config::QaBank;
use giga_jobs::playbooks::{
    ApplyPrompt, build_apply_prompt, build_apply_prompt_for, build_discover_prompt, detect_portal,
};

const SHOT_DIR: &str = "/tmp/giga-golden/run_7";

fn check(key: &str, got: &str) {
    let golden = common::golden("prompts.json");
    let want = golden[key].as_str().unwrap_or_else(|| panic!("no golden {key}"));
    assert!(got == want, "{key}: {}", common::first_difference(got, want));
}

#[test]
fn apply_prompts() {
    let golden = common::golden("prompts.json");
    let profile = common::profile("with_guidance");
    let qa = QaBank::from_value(common::qa());
    let portals = [
        ("linkedin", "linkedin", "https://www.linkedin.com/jobs/view/1/"),
        ("kariyer", "kariyer", "https://www.kariyer.net/is-ilani/x-1234567"),
        ("greenhouse", "", "https://boards.greenhouse.io/x/jobs/1"),
        ("lever", "lever", "https://jobs.lever.co/x/1"),
        ("ashby", "ashby", "https://jobs.ashbyhq.com/x/1"),
        ("baykar", "baykar", "https://kariyer.baykartech.com/en/x/"),
        ("workday", "", "https://x.wd3.myworkdayjobs.com/en-US/jobs/1"),
        ("generic", "career_page", "https://firm.example/careers#/jobs"),
    ];
    let mut checked = 0;
    for (name, ats, url) in portals {
        for mode in ["draft_and_pause", "auto_submit", "nonsense"] {
            for engine in ["playwright_mcp", "chrome"] {
                let key = format!("apply/{name}/{mode}/{engine}");
                if golden.get(&key).is_none() {
                    continue;
                }
                let mut job = common::prompt_job();
                job["ats"] = json!(ats);
                job["url"] = json!(url);
                let job = common::job(&job);
                let prompt = build_apply_prompt(&ApplyPrompt {
                    job: &job,
                    profile: &profile,
                    qa_bank: &qa,
                    cv_path: "/tmp/giga-golden/run_7/CV_20261230-0900.pdf",
                    mode,
                    run_screenshot_dir: Path::new(SHOT_DIR),
                    human_answer: None,
                    engine,
                    transcript_path: "",
                    captcha_wait_secs: 0,
                    email_codes: false,
                    application_emails: &[],
                });
                check(&key, &prompt);
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 24);

    let job = common::job(&common::prompt_job());
    let plain = common::profile("plain");
    let prompt = build_apply_prompt(&ApplyPrompt {
        job: &job,
        profile: &plain,
        qa_bank: &qa,
        cv_path: "/tmp/cv.pdf",
        mode: "auto_submit",
        run_screenshot_dir: Path::new(SHOT_DIR),
        human_answer: Some("  50000 TRY net  "),
        engine: "playwright_mcp",
        transcript_path: "/tmp/giga-golden/run_7/transcript.pdf",
        captcha_wait_secs: 0,
        email_codes: false,
        application_emails: &[],
    });
    check("apply/with_human_answer_transcript_no_guidance", &prompt);

    let empty = common::profile("empty");
    let no_qa = QaBank::default();
    let partial = json!({"id": null});
    let prompt = build_apply_prompt_for(
        partial.as_object().unwrap(),
        &ApplyPrompt {
            job: &job,
            profile: &empty,
            qa_bank: &no_qa,
            cv_path: "",
            mode: "draft_and_pause",
            run_screenshot_dir: Path::new(SHOT_DIR),
            human_answer: Some("   "),
            engine: "playwright_mcp",
            transcript_path: "",
            captcha_wait_secs: 0,
            email_codes: false,
            application_emails: &[],
        },
    );
    check("apply/empty_profile", &prompt);
}

#[test]
fn discover_prompts() {
    let mut checked = 0;
    for portal in ["kariyer", "linkedin", "career_page", "", "  LinkedIn "] {
        for engine in ["playwright_mcp", "chrome", ""] {
            for max_jobs in [15, 0, 99] {
                let name = if max_jobs == 15 { "Kariyer.net · Siber \"Güvenlik\"" } else { "" };
                let prompt = build_discover_prompt(
                    portal,
                    "https://www.kariyer.net/is-ilanlari?kw=siber",
                    name,
                    max_jobs,
                    engine,
                );
                let p = portal.trim();
                let key = format!(
                    "discover/{}/{}/{max_jobs}",
                    if p.is_empty() { "none" } else { p },
                    if engine.is_empty() { "none" } else { engine }
                );
                check(&key, &prompt);
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 45);
}

/// TestPlaybooksAndSafetyContract.test_detect_portal_all_portals.
#[test]
fn detect_portal_all_portals() {
    for (ats, url, want) in [
        ("linkedin", "", "linkedin"),
        ("", "https://www.linkedin.com/jobs/view/123/", "linkedin"),
        ("kariyer", "", "kariyer"),
        ("", "https://www.kariyer.net/is-ilani/x-1", "kariyer"),
        ("greenhouse", "", "greenhouse"),
        ("", "https://boards.greenhouse.io/acme/jobs/1", "greenhouse"),
        ("", "https://acme.com/careers?gh_jid=55", "greenhouse"),
        ("", "https://jobs.lever.co/acme/1", "lever"),
        ("", "https://jobs.ashbyhq.com/acme/1", "ashby"),
        ("baykar", "", "baykar"),
        ("", "https://acme.wd5.myworkdayjobs.com/x", "workday"),
        ("", "https://acme.example/jobs", "generic"),
        ("", "", "generic"),
        // TestPlaybooksAndSafetyContract.test_detect_portal_all_portals, verbatim.
        ("linkedin", "https://example.com/1", "linkedin"),
        ("manual", "https://www.linkedin.com/jobs/view/4123456789/", "linkedin"),
        ("kariyer", "https://www.kariyer.net/is-ilani/test-12345", "kariyer"),
        ("kariyer_net", "https://example.com/job", "kariyer"),
        ("manual", "https://www.kariyer.net/is-ilanlari?kw=siber", "kariyer"),
        ("greenhouse", "https://boards.greenhouse.io/cloudflare/jobs/123", "greenhouse"),
        ("manual", "https://company.com/careers?gh_jid=98765", "greenhouse"),
        ("lever", "https://jobs.lever.co/picus/abcd-1234", "lever"),
        ("manual", "https://jobs.lever.co/trendyol/5555", "lever"),
        ("ashby", "https://jobs.ashbyhq.com/snyk/1111", "ashby"),
        ("manual", "https://jobs.ashbyhq.com/openai/2222", "ashby"),
        ("baykar", "https://kariyer.baykartech.com/tr/ilan/123", "baykar"),
        ("manual", "https://kariyer.baykartech.com/en/open-positions", "baykar"),
        ("workday", "https://crowdstrike.wd5.myworkdayjobs.com/crowdstrikecareers/job/1", "workday"),
        ("manual", "https://acme.wd1.myworkdayjobs.com/en-US/careers/job/42", "workday"),
        ("manual", "https://careers.example-startup.io/roles/sec-eng", "generic"),
    ] {
        assert_eq!(detect_portal(ats, url), want, "{ats} {url}");
    }
}

/// TestPlaybooksAndSafetyContract: the safety contract, both modes and the human answer.
#[test]
fn apply_prompt_safety_and_modes() {
    let job = common::job(&common::prompt_job());
    let profile = common::profile("plain");
    let qa = QaBank::from_value(common::qa());
    let make = |mode: &str, human: Option<&str>| {
        build_apply_prompt(&ApplyPrompt {
            job: &job,
            profile: &profile,
            qa_bank: &qa,
            cv_path: "/cv/x.pdf",
            mode,
            run_screenshot_dir: Path::new(SHOT_DIR),
            human_answer: human,
            engine: "playwright_mcp",
            transcript_path: "",
            captcha_wait_secs: 0,
            email_codes: false,
            application_emails: &[],
        })
    };
    let draft = make("draft_and_pause", None);
    assert!(draft.contains("NEVER attempt to solve, click through, wait out, compute, or bypass ANY CAPTCHA"));
    assert!(draft.contains("NEVER fabricate skills"));
    assert!(draft.contains("HARD STOP — DO NOT CLICK THE FINAL SUBMIT"));
    assert!(draft.contains("/tmp/giga-golden/run_7/paused_captcha.png"));
    assert!(draft.contains("<<<APPLY_RESULT_JSON>>>") && draft.contains("<<<END_APPLY_RESULT_JSON>>>"));
    assert!(!draft.contains("HUMAN-PROVIDED ANSWER FOR PREVIOUSLY PAUSED QUESTION"));
    let auto = make("auto_submit", Some("Yes, I can relocate"));
    assert!(auto.contains("EXECUTION MODE — `auto_submit`"));
    assert!(auto.contains("HUMAN-PROVIDED ANSWER FOR PREVIOUSLY PAUSED QUESTION"));
    assert!(auto.contains("Yes, I can relocate"));
    // Anything else than the two modes is the safe one.
    assert!(make("submit_everything", None).contains("HARD STOP"));
    let value: Value = serde_json::to_value(&job).unwrap();
    assert_eq!(value["title"], "Security Engineer");
}
