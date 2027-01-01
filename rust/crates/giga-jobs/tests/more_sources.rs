//! The newer sources with a fake `Fetch`, so nothing reaches the network: the company boards
//! Workable, SmartRecruiters, Recruitee, Personio and Teamtailor, the remote boards Remote OK,
//! Himalayas and We Work Remotely, and the portals they and the sign-in sites map to.
//! The canned bodies copy the shape of each site's real answer (checked on 2026-12-31).

mod common;

use std::sync::Mutex;

use serde_json::{Map, Value, json};

use giga_core::config::Companies;
use giga_jobs::harvester::{Fetch, FetchError, harvest_all, harvest_board};
use giga_jobs::playbooks::{ApplyPrompt, build_apply_prompt, build_discover_prompt, detect_portal};

#[derive(Default)]
struct FakeFetch {
    pages: Vec<(String, Result<String, FetchError>)>,
    asked: Mutex<Vec<String>>,
}

impl FakeFetch {
    fn page(mut self, prefix: &str, body: impl Into<String>) -> Self {
        self.pages.push((prefix.into(), Ok(body.into())));
        self
    }

    fn fail(mut self, prefix: &str) -> Self {
        self.pages.push((prefix.into(), Err(FetchError { status: Some(500), message: "HTTP Error 500: x".into() })));
        self
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Fetch for FakeFetch {
    fn text(&self, url: &str, _timeout_secs: u64, _accept: &str) -> Result<String, FetchError> {
        assert!(url.starts_with("https://"), "only https job sites: {url}");
        self.asked.lock().unwrap().push(url.to_string());
        let found = self.pages.iter().filter(|(p, _)| url.starts_with(p.as_str())).max_by_key(|(p, _)| p.len());
        match found {
            Some((_, r)) => r.clone(),
            None => Err(FetchError { status: Some(404), message: "HTTP Error 404: Not Found".into() }),
        }
    }

    fn pause(&self, _seconds: f64) {}
}

fn board(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

#[test]
fn workable() {
    let fetch = FakeFetch::default().page(
        "https://apply.workable.com/api/v1/widget/accounts/acme?details=true",
        json!({"name": "Acme", "description": null, "jobs": [
            {"title": "Security Engineer", "shortcode": "AB12", "telecommuting": true, "city": "Istanbul",
             "country": "Turkey", "url": "https://apply.workable.com/j/AB12", "description": "<p>SIEM &amp; EDR</p>"},
            {"title": "Office Manager", "shortcode": "CD34", "url": "https://apply.workable.com/j/CD34"}
        ]})
        .to_string(),
    );
    let (name, jobs, err) = harvest_board(
        &fetch,
        &board(json!({"name": "Acme", "ats": "workable", "slug": "acme", "region": "TR", "tier": "general"})),
        &common::profile("plain"),
        0,
    );
    assert_eq!((name.as_str(), err), ("Acme", None));
    assert_eq!(jobs.len(), 1);
    let j = &jobs[0];
    assert_eq!(j.external_id, "workable:acme:AB12");
    assert_eq!(j.ats, "workable");
    assert_eq!(j.location, "Istanbul, Turkey (Remote)");
    assert_eq!(j.url, "https://apply.workable.com/j/AB12");
    assert_eq!(j.description, "SIEM & EDR");
    assert_eq!(j.region, "TR");
}

#[test]
fn smartrecruiters_reads_details_and_survives_a_failed_one() {
    let fetch = FakeFetch::default()
        .page(
            "https://api.smartrecruiters.com/v1/companies/acme/postings?limit=100",
            json!({"offset": 0, "limit": 100, "totalFound": 3, "content": [
                {"id": "111", "name": "Backend Engineer", "location": {"city": "Berlin", "country": "de", "remote": false, "hybrid": true, "fullLocation": "Berlin, Germany"}},
                {"id": "222", "name": "Cloud Security Engineer", "location": {"city": "Paris", "country": "fr", "remote": true}},
                {"id": "333", "name": "Sales Manager", "location": {}}
            ]})
            .to_string(),
        )
        .page(
            "https://api.smartrecruiters.com/v1/companies/acme/postings/111",
            json!({"postingUrl": "https://jobs.smartrecruiters.com/acme/111-backend-engineer",
                   "jobAd": {"sections": {"jobDescription": {"title": "Job", "text": "<p>Rust services</p>"},
                                          "qualifications": {"title": "You", "text": "<ul><li>Kafka</li></ul>"}}}})
            .to_string(),
        )
        .fail("https://api.smartrecruiters.com/v1/companies/acme/postings/222");
    let (_, jobs, err) = harvest_board(
        &fetch,
        &board(json!({"name": "Acme", "ats": "smartrecruiters", "slug": "acme"})),
        &common::profile("plain"),
        0,
    );
    assert_eq!(err, None);
    let by_id = |id: &str| jobs.iter().find(|j| j.external_id == id).unwrap();
    let a = by_id("smartrecruiters:acme:111");
    assert_eq!(
        (a.location.as_str(), a.url.as_str()),
        ("Berlin, Germany (Hybrid)", "https://jobs.smartrecruiters.com/acme/111-backend-engineer")
    );
    assert_eq!(a.description, "Rust services Kafka");
    let b = by_id("smartrecruiters:acme:222");
    assert_eq!(
        (b.location.as_str(), b.url.as_str()),
        ("Paris, FR (Remote)", "https://jobs.smartrecruiters.com/acme/222")
    );
    assert_eq!(jobs.len(), 2);
    assert!(!fetch.asked().iter().any(|u| u.ends_with("/333")), "no details for jobs that are not wanted");
}

#[test]
fn recruitee_on_its_own_or_a_company_host() {
    let body = json!({"offers": [
        {"id": 9, "title": "Platform Engineer", "status": "published", "location": "İstanbul, Türkiye", "remote": false,
         "hybrid": true, "careers_url": "https://careers.firm.example/o/platform-engineer", "description": "<p>K8s</p>", "requirements": "<p>Go</p>"},
        {"id": 10, "title": "DevOps Engineer", "status": "closed", "careers_url": "https://x"}
    ]})
    .to_string();
    let fetch = FakeFetch::default()
        .page("https://firm.recruitee.com/api/offers/", body.clone())
        .page("https://careers.firm.example/api/offers/", body);
    for slug in ["firm", "careers.firm.example"] {
        let (_, jobs, err) = harvest_board(
            &fetch,
            &board(json!({"name": "Firm", "ats": "recruitee", "slug": slug})),
            &common::profile("plain"),
            0,
        );
        assert_eq!(err, None, "{slug}");
        assert_eq!(jobs.len(), 1, "closed offers are left out");
        assert_eq!(jobs[0].location, "İstanbul, Türkiye (Hybrid)");
        assert_eq!(jobs[0].description, "K8s Go");
        assert_eq!(jobs[0].external_id, format!("recruitee:{slug}:9"));
    }
}

#[test]
fn personio_xml() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<workzag-jobs>
  <position>
    <id>42</id>
    <office>Munich</office>
    <additionalOffices><office>Berlin</office></additionalOffices>
    <name>Software Engineer (m/f/d)</name>
    <jobDescriptions>
      <jobDescription><name>Your tasks</name><value><![CDATA[<p>Build &amp; run</p>]]></value></jobDescription>
    </jobDescriptions>
  </position>
  <position><id>43</id><office>Munich</office><name>Account Manager</name><jobDescriptions></jobDescriptions></position>
</workzag-jobs>"#;
    let fetch = FakeFetch::default().page("https://acme.jobs.personio.de/xml?language=en", xml);
    let (_, jobs, err) = harvest_board(
        &fetch,
        &board(json!({"name": "Acme", "ats": "personio", "slug": "acme"})),
        &common::profile("plain"),
        0,
    );
    assert_eq!(err, None);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].location, "Munich, Berlin");
    assert_eq!(jobs[0].url, "https://acme.jobs.personio.de/job/42");
    assert_eq!(jobs[0].description, "Your tasks Build & run");

    // A feed with a DTD is refused, so no entity is ever expanded.
    let evil = r#"<?xml version="1.0"?><!DOCTYPE x [<!ENTITY a "aaaa">]><workzag-jobs><position><name>&a;</name></position></workzag-jobs>"#;
    let fetch = FakeFetch::default().page("https://evil.jobs.personio.de/xml", evil);
    let (_, jobs, err) = harvest_board(
        &fetch,
        &board(json!({"name": "E", "ats": "personio", "slug": "evil"})),
        &common::profile("plain"),
        0,
    );
    assert!(jobs.is_empty());
    assert!(err.unwrap().starts_with("Not a valid feed"));
}

#[test]
fn teamtailor_rss() {
    let rss = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:tt="https://teamtailor.com/locations">
  <channel>
    <title>Jobs</title>
    <item>
      <title>Security Engineer</title>
      <description>&lt;p&gt;Threat &amp;amp; detection&lt;/p&gt;</description>
      <link>https://acme.teamtailor.com/jobs/1-security-engineer</link>
      <remoteStatus>fully</remoteStatus>
      <guid>abc-1</guid>
      <tt:locations><tt:location><tt:city>Stockholm</tt:city><tt:country>Sweden</tt:country></tt:location></tt:locations>
    </item>
    <item><title>Recruiter</title><link>https://acme.teamtailor.com/jobs/2</link><guid>abc-2</guid></item>
  </channel>
</rss>"#;
    let fetch = FakeFetch::default().page("https://acme.teamtailor.com/jobs.rss", rss);
    let (_, jobs, err) = harvest_board(
        &fetch,
        &board(json!({"name": "Acme", "ats": "teamtailor", "slug": "acme"})),
        &common::profile("plain"),
        0,
    );
    assert_eq!(err, None);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].external_id, "teamtailor:acme:abc-1");
    assert_eq!(jobs[0].location, "Stockholm, Sweden (Remote)");
    assert_eq!(jobs[0].description, "Threat & detection");
}

#[test]
fn a_slug_cannot_change_the_address() {
    let fetch = FakeFetch::default();
    for slug in ["acme/../x", "acme?x=1", "a b", "", ".acme", "evil.example/@x"] {
        let (_, jobs, err) = harvest_board(
            &fetch,
            &board(json!({"name": "A", "ats": "workable", "slug": slug})),
            &common::profile("plain"),
            0,
        );
        assert!(jobs.is_empty());
        assert!(err.unwrap().starts_with("Bad slug"), "{slug}");
    }
    assert!(fetch.asked().is_empty());
}

#[test]
fn remote_boards() {
    let fetch = FakeFetch::default()
        .page(
            "https://remoteok.com/api",
            json!([
                {"last_updated": 1, "legal": "API Terms of Service"},
                {"id": "77", "position": "Senior Rust Engineer", "company": "Crab", "location": "", "url": "https://remoteOK.com/remote-jobs/77", "description": "<p>Tokio</p>"},
                {"id": "78", "position": "Sales Director", "company": "Big", "url": "https://remoteOK.com/remote-jobs/78"}
            ])
            .to_string(),
        )
        .page(
            "https://himalayas.app/jobs/api?limit=100",
            json!({"offset": 0, "jobs": [
                {"title": "Backend Engineer", "companyName": "Peak", "locationRestrictions": ["United States"],
                 "applicationLink": "https://himalayas.app/companies/peak/jobs/backend-engineer-9?utm_source=api",
                 "guid": "https://himalayas.app/companies/peak/jobs/backend-engineer-9", "description": "<p>Go</p>"}
            ]})
            .to_string(),
        )
        .page(
            "https://weworkremotely.com/remote-jobs.rss",
            r#"<?xml version="1.0" encoding="UTF-8"?><rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/"><channel>
<item><title>Crab Co: DevOps Engineer</title><region>Anywhere in the World</region><description>&lt;p&gt;Terraform&lt;/p&gt;</description>
<guid>https://weworkremotely.com/remote-jobs/crab-co-devops-engineer</guid><link>https://weworkremotely.com/remote-jobs/crab-co-devops-engineer?utm_source=rss</link></item>
<item><title>Crab Co: Copywriter</title><guid>https://weworkremotely.com/remote-jobs/crab-co-copywriter</guid></item>
</channel></rss>"#,
        );
    let companies = Companies::from_value(json!({"public_feeds": [
        {"name": "Remote OK", "type": "remoteok"}, {"name": "Himalayas", "type": "himalayas"},
        {"name": "We Work Remotely", "type": "weworkremotely"}
    ]}));
    let result = harvest_all(&fetch, &companies, &common::profile("plain"), "public", 0, 3);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let by_ats = |ats: &str| result.jobs.iter().filter(|j| j.ats == ats).collect::<Vec<_>>();
    let rok = by_ats("remoteok");
    assert_eq!(rok.len(), 1);
    assert_eq!((rok[0].external_id.as_str(), rok[0].location.as_str()), ("remoteok:77", "Remote (Worldwide)"));
    let him = by_ats("himalayas");
    assert_eq!(him[0].url, "https://himalayas.app/companies/peak/jobs/backend-engineer-9");
    assert_eq!(him[0].external_id, "himalayas:backend-engineer-9");
    assert_eq!(him[0].location, "Remote (United States)");
    let wwr = by_ats("weworkremotely");
    assert_eq!(wwr.len(), 1);
    assert_eq!((wwr[0].company.as_str(), wwr[0].title.as_str()), ("Crab Co", "DevOps Engineer"));
    assert_eq!(wwr[0].url, "https://weworkremotely.com/remote-jobs/crab-co-devops-engineer");
    assert_eq!(wwr[0].location, "Remote (Anywhere in the World)");
    assert_eq!(wwr[0].description, "Terraform");
}

#[test]
fn portals_and_playbooks() {
    for (ats, url, want) in [
        ("workable", "", "workable"),
        ("", "https://apply.workable.com/acme/j/AB12/", "workable"),
        ("", "https://jobs.smartrecruiters.com/acme/111", "smartrecruiters"),
        ("", "https://acme.recruitee.com/o/x", "recruitee"),
        ("recruitee", "https://careers.firm.example/o/x", "recruitee"),
        ("", "https://acme.jobs.personio.de/job/42", "personio"),
        ("", "https://acme.teamtailor.com/jobs/1", "teamtailor"),
        ("remoteok", "", "remote_board"),
        ("", "https://weworkremotely.com/remote-jobs/x", "remote_board"),
        ("", "https://himalayas.app/companies/x/jobs/y", "remote_board"),
        ("", "https://www.yenibiris.com/is-ilani/x", "yenibiris"),
        ("", "https://www.secretcv.com/is-ilani/x", "secretcv"),
        ("", "https://www.youthall.com/tr/x", "youthall"),
        ("", "https://www.xing.com/jobs/x", "xing"),
        ("", "https://www.stepstone.de/stellenangebote--x", "stepstone"),
        ("wttj", "", "wttj"),
        ("", "https://www.welcometothejungle.com/en/companies/x/jobs/y", "wttj"),
        ("", "https://wellfound.com/jobs/1", "wellfound"),
        ("", "https://tr.indeed.com/viewjob?jk=1", "indeed"),
        ("", "https://notworkable.com/x", "generic"),
        ("", "https://xing.com.evil.example/x", "generic"),
    ] {
        assert_eq!(detect_portal(ats, url), want, "{ats} {url}");
    }

    let prompt = |ats: &str, url: &str| {
        let mut raw = common::prompt_job();
        raw["ats"] = json!(ats);
        raw["url"] = json!(url);
        let job = common::job(&raw);
        let profile = common::profile("plain");
        let qa = giga_core::config::QaBank::from_value(common::qa());
        build_apply_prompt(&ApplyPrompt {
            job: &job,
            profile: &profile,
            qa_bank: &qa,
            cv_path: "/cv/x.pdf",
            mode: "draft_and_pause",
            run_screenshot_dir: std::path::Path::new("/tmp/x"),
            human_answer: None,
            engine: "playwright_mcp",
            transcript_path: "",
            captcha_wait_secs: 0,
            email_codes: false,
            application_emails: &[],
        })
    };
    for (ats, title) in [
        ("workable", "WORKABLE"),
        ("smartrecruiters", "SMARTRECRUITERS"),
        ("recruitee", "RECRUITEE"),
        ("personio", "PERSONIO"),
        ("teamtailor", "TEAMTAILOR"),
        ("himalayas", "REMOTE JOB BOARD"),
        ("yenibiris", "YENİBİRİŞ"),
        ("xing", "XING"),
        ("wellfound", "WELLFOUND"),
    ] {
        let p = prompt(ats, "");
        assert!(p.contains(&format!("PLATFORM PLAYBOOK — {title}")), "{ats}");
        assert!(!p.contains("PLATFORM PLAYBOOK — GENERIC"), "{ats}");
    }
    // The sign-in portals end with the shared steps.
    let p = prompt("stepstone", "");
    assert!(p.contains("PLATFORM PLAYBOOK — STEPSTONE:\n1. "));
    assert!(p.contains("\n3. Then:\n- If the site asks to sign in"));

    let d =
        build_discover_prompt("xing", "https://www.xing.com/jobs/search?keywords=x", "XING · x", 15, "playwright_mcp");
    assert!(d.contains("PORTAL EXTRACTION HINTS — JOB SITE SEARCH RESULTS:"));
    assert!(!d.contains("PORTAL EXTRACTION HINTS — LINKEDIN"));
}
