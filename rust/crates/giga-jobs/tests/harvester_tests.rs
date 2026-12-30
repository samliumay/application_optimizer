//! The harvester with a fake `Fetch` (canned Lever / Greenhouse / Ashby JSON, LinkedIn and UNjobnet
//! HTML, Baykar pages, a 429): nothing here reaches the network. Also golden/text.json `strip_html`
//! and `ascii`, and TestSearches.

mod common;

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{Value, json};

use giga_core::config::{Companies, Profile};
use giga_core::text::ascii_fold;
use giga_jobs::harvester::{Fetch, FetchError, fetch_nato_posting, harvest_all, harvest_board, strip_html};
use giga_jobs::scorer::{ScoreInput, matches_own_title, score_and_route};

/// Canned pages by address prefix; records every address asked for and every pause.
#[derive(Default)]
struct FakeFetch {
    pages: Vec<(String, Result<String, FetchError>)>,
    asked: Mutex<Vec<String>>,
    pauses: Mutex<Vec<f64>>,
}

impl FakeFetch {
    fn page(mut self, prefix: &str, body: impl Into<String>) -> Self {
        self.pages.push((prefix.into(), Ok(body.into())));
        self
    }

    fn fail(mut self, prefix: &str, status: Option<u16>, message: &str) -> Self {
        self.pages.push((prefix.into(), Err(FetchError { status, message: message.into() })));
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
        // The longest matching prefix wins.
        let found = self.pages.iter().filter(|(p, _)| url.starts_with(p.as_str())).max_by_key(|(p, _)| p.len());
        match found {
            Some((_, r)) => r.clone(),
            None => Err(FetchError { status: Some(404), message: "HTTP Error 404: Not Found".into() }),
        }
    }

    fn pause(&self, seconds: f64) {
        self.pauses.lock().unwrap().push(seconds);
    }
}

fn companies(v: Value) -> Companies {
    Companies::from_value(v)
}

#[test]
fn strip_html_and_ascii_golden() {
    let g = common::golden("text.json");
    for case in g["strip_html"].as_array().unwrap() {
        assert_eq!(strip_html(case["raw"].as_str().unwrap()), case["text"].as_str().unwrap(), "{case}");
    }
    for case in g["ascii"].as_array().unwrap() {
        assert_eq!(ascii_fold(case["name"].as_str().unwrap()), case["ascii"].as_str().unwrap(), "{case}");
    }
}

#[test]
fn boards_lever_greenhouse_ashby() {
    let profile = common::profile("plain");
    let fetch = FakeFetch::default()
        .page(
            "https://api.lever.co/v0/postings/acme?mode=json",
            json!([
                {"id": "l1", "text": "Security Engineer", "categories": {"location": ["Berlin", "Remote"]},
                 "descriptionPlain": "SIEM &amp; EDR", "lists": [{"text": "You", "content": "<li>Rust</li>"}], "hostedUrl": "https://jobs.lever.co/acme/l1"},
                {"id": "l2", "text": "Account Executive"},
                {"id": "l3", "text": ""}
            ])
            .to_string(),
        )
        .page(
            "https://boards-api.greenhouse.io/v1/boards/gh/jobs?content=true",
            json!({"jobs": [{"id": 7, "title": "Backend Developer", "location": {"name": "London"}, "content": "&lt;p&gt;Python&lt;/p&gt;", "absolute_url": "https://boards.greenhouse.io/gh/jobs/7"}]}).to_string(),
        )
        .page(
            "https://api.ashbyhq.com/posting-api/job-board/ash",
            json!({"jobs": [{"id": "a1", "title": "ML Engineer", "location": "Amsterdam", "isRemote": true, "descriptionHtml": "<b>LLM</b>", "jobUrl": "https://jobs.ashbyhq.com/ash/a1"}]}).to_string(),
        );
    let board = |v: Value| v.as_object().cloned().unwrap();
    let (name, jobs, err) = harvest_board(
        &fetch,
        &board(json!({"name": "Acme", "ats": "lever", "slug": "acme", "region": "EU", "tier": "global"})),
        &profile,
        0,
    );
    assert_eq!((name.as_str(), err), ("Acme", None));
    assert_eq!(jobs.len(), 1);
    let j = &jobs[0];
    assert_eq!(
        (j.external_id.as_str(), j.location.as_str(), j.url.as_str()),
        ("lever:acme:l1", "Berlin, Remote", "https://jobs.lever.co/acme/l1")
    );
    assert_eq!(j.description, "SIEM & EDR You Rust");
    assert_eq!(j.extra["company_tier"], "global");
    assert_eq!(j.region, "EU");

    let (_, jobs, err) =
        harvest_board(&fetch, &board(json!({"name": "GH", "ats": "greenhouse", "slug": "gh"})), &profile, 0);
    assert_eq!(err, None);
    assert_eq!(
        (jobs[0].external_id.as_str(), jobs[0].location.as_str(), jobs[0].region.as_str()),
        ("greenhouse:gh:7", "London", "Global")
    );
    assert_eq!(jobs[0].description, "Python");

    let (_, jobs, _) =
        harvest_board(&fetch, &board(json!({"name": "Ash", "ats": "ashby", "slug": "ash"})), &profile, 0);
    assert_eq!((jobs[0].location.as_str(), jobs[0].description.as_str()), ("Amsterdam (Remote)", "LLM"));

    let (_, jobs, err) =
        harvest_board(&fetch, &board(json!({"name": "W", "ats": "workday", "slug": "x"})), &profile, 0);
    assert_eq!((jobs.len(), err.as_deref()), (0, Some("Unsupported ATS: workday")));
    let (_, _, err) = harvest_board(&fetch, &board(json!({"name": "N", "ats": "lever"})), &profile, 0);
    assert_eq!(err.as_deref(), Some("'slug'"));
    let (_, _, err) =
        harvest_board(&fetch, &board(json!({"name": "Gone", "ats": "lever", "slug": "gone"})), &profile, 0);
    assert_eq!(err.as_deref(), Some("HTTP Error 404: Not Found"));
}

fn linkedin_card(id: u64, title: &str, company: &str, location: &str) -> String {
    format!(
        r#"<li><div class="base-card"><a class="base-card__full-link" href="https://tr.linkedin.com/jobs/view/x-{id}?refId=a&amp;trk=b"></a>
<h3 class="base-search-card__title">
  {title}
</h3><h4 class="base-search-card__subtitle"><a>{company}</a></h4>
<span class="job-search-card__location">
  {location}
</span></div></li>"#
    )
}

#[test]
fn linkedin_queries_run_one_after_another_and_stop_on_429() {
    let profile = common::profile("plain");
    let page = format!(
        "<ul>{}{}{}</ul>",
        linkedin_card(4100000001, "Security Engineer", "Firm &amp; Co", "Ankara, Türkiye"),
        linkedin_card(4100000002, "Sales Manager", "Firm", "Ankara"),
        linkedin_card(4100000001, "Security Engineer", "Firm", "Ankara")
    );
    let fetch = FakeFetch::default()
        .page("https://www.linkedin.com/jobs-guest/jobs/api/seeMoreJobPostings/search?keywords=security+engineer", page)
        .fail(
            "https://www.linkedin.com/jobs-guest/jobs/api/seeMoreJobPostings/search?keywords=slow",
            Some(429),
            "HTTP Error 429: Too Many Requests",
        );
    let cfg = companies(json!({"linkedin_queries": [
        {"name": "a", "keywords": "security engineer", "location": "Turkey", "region": "TR"},
        {"name": "b", "keywords": "slow", "location": "Turkey", "region": "TR"},
        {"name": "c", "keywords": "never asked", "location": "Turkey", "region": "TR"},
        {"name": "eu", "keywords": "x", "location": "Germany", "region": "EU"}
    ]}));
    let res = harvest_all(&fetch, &cfg, &profile, "TR", 0, 8);
    assert_eq!(res.count, 1);
    let j = &res.jobs[0];
    assert_eq!(
        (j.external_id.as_str(), j.company.as_str(), j.location.as_str()),
        ("linkedin:4100000001", "Firm & Co", "Ankara, Türkiye")
    );
    assert_eq!(j.url, "https://tr.linkedin.com/jobs/view/x-4100000001");
    assert!(
        j.description.starts_with("LinkedIn public listing matched by query 'security engineer' in Ankara, Türkiye.")
    );
    assert_eq!(res.per_company["LinkedIn (Public)"], 1);
    assert_eq!(res.errors.len(), 1);
    assert_eq!(res.errors[0].error, "b: HTTP Error 429: Too Many Requests");
    // The third query was not asked after the 429; one pause of 2.5 s between the first two.
    assert_eq!(fetch.asked().len(), 2);
    assert_eq!(*fetch.pauses.lock().unwrap(), vec![2.5]);
    assert!(fetch.asked()[0].ends_with("?keywords=security+engineer&location=Turkey&start=0"));
}

/// TestSearches.test_one_failed_search_keeps_the_results_of_the_others.
#[test]
fn one_failed_search_keeps_the_results_of_the_others() {
    let fetch = FakeFetch::default()
        .page(
            "https://www.linkedin.com/jobs-guest/jobs/api/seeMoreJobPostings/search?keywords=a",
            linkedin_card(4100000009, "Backend Engineer", "A", "Ankara"),
        )
        .fail(
            "https://www.linkedin.com/jobs-guest/jobs/api/seeMoreJobPostings/search?keywords=b",
            None,
            "<urlopen error 429>",
        );
    let cfg = companies(
        json!({"linkedin_queries": [{"name": "a", "keywords": "a", "location": "Ankara", "region": "TR"}, {"name": "b", "keywords": "b", "location": "Ankara", "region": "TR"}]}),
    );
    let res = harvest_all(&fetch, &cfg, &Profile::default(), "TR", 0, 8);
    assert_eq!((res.jobs.len(), res.errors.len()), (1, 1));
}

/// TestSearches.test_own_job_titles_count_as_a_match.
#[test]
fn own_job_titles_count_as_a_match() {
    let profile = Profile::from_value(json!({"guidance": {"search_titles": ["Data Analyst", "İş Analisti"]}}));
    let score = |title: &str, place: &str| {
        score_and_route(
            &ScoreInput {
                title,
                location: place,
                description: "",
                company_region: "TR",
                company_tier: "general",
                ats: "",
            },
            &profile,
        )
        .score
    };
    assert!(score("Junior Data Analyst", "Ankara") >= 60);
    assert!(matches_own_title("Kıdemli iş analisti", &profile));
    assert!(!matches_own_title("Data Engineer", &profile));
    assert!(score("Data Analyst", "New York, United States") < 60);
}

const NATO_LIST: &str = r#"<div><a href="/jobs/detail/111" class="t">Cyber Security Engineer</a>
<a href="/countries/be">Mons (Belgium)</a> NATO Grade G13 Closes 05 Jan 2099</div>
<div><a href="/jobs/detail/222">Temporary Network Analyst</a><span>NATO Grade G19</span></div>
<div><a href="/jobs/detail/333">Civil Engineer, Software</a></div>
<div><a href="/jobs/detail/444">Nurse</a></div>
<div><a href="/jobs/detail/111">Cyber Security Engineer</a></div>"#;

#[test]
fn nato_posts_are_scored_by_grade() {
    let profile = common::profile("plain");
    let fetch = FakeFetch::default()
        .page("https://www.unjobnet.org/jobs?organizations%5B0%5D=NATO&page=1", NATO_LIST)
        .page("https://www.unjobnet.org/jobs?organizations%5B0%5D=NATO&page=2", "<p>no more</p>");
    let res = harvest_all(
        &fetch,
        &companies(json!({"nato_feeds": [{"org": "NATO", "pages": "3"}]})),
        &profile,
        "NATO",
        99,
        8,
    );
    assert_eq!(res.errors, vec![]);
    let titles: Vec<&str> = res.jobs.iter().map(|j| j.title.as_str()).collect();
    // NATO posts need 25 points whatever `min_score` is; the temporary one has fewer (as in Python).
    assert_eq!(titles, ["Cyber Security Engineer [NATO G13]"]);
    let first = &res.jobs[0];
    assert_eq!(first.location, "Mons (Belgium)");
    assert_eq!(first.tier, "nato");
    assert_eq!(first.cv_path, "/cv/nato_cyber.pdf");
    assert!(first.description.contains("Grade: NATO G13. Closing: 05 Jan 2099. Staff / Project post."));
    assert!(first.reasons.contains(&"+16 Ideal NATO grade (G13)".to_string()));
    assert_eq!(first.extra["is_temp"], false);
    assert_eq!(first.extra["nato_grade"], "G13");
    // Python's key order for the keys that are not columns.
    assert_eq!(first.extra.keys().map(String::as_str).collect::<Vec<_>>(), ["company_tier", "nato_grade", "is_temp"]);
    assert_eq!(res.per_company["NATO (NATO)"], 1);
    // Page 3 is not asked for: page 2 had no posts.
    assert_eq!(fetch.asked().len(), 2);
}

#[test]
fn baykar_pages_and_public_feeds() {
    let profile = common::profile("plain");
    let page1 = json!({"results": [
        {"id": 1, "text": "Embedded Software Engineer", "category": {"text": "Avionics"}, "slug": "/en/embedded-sw/", "description": ""},
        {"id": 2, "text": "CNC Machining Engineer", "category": {"text": "Production"}},
        {"id": 1, "text": "Embedded Software Engineer"}
    ], "next": "x"});
    let page2 = json!({"results": [{"id": 3, "text": "Yazılım Mühendisi", "category": {"text": "Yazılım"}, "description": "<p>C++</p>"}], "next": null});
    let fetch = FakeFetch::default()
        .page("https://kariyer.baykartech.com/en/application/serializerProgram/?page=1&type=1", page1.to_string())
        .page("https://kariyer.baykartech.com/en/application/serializerProgram/?page=2&type=1", page2.to_string())
        .page("https://remotive.com/api/remote-jobs", json!({"jobs": [{"id": 5, "title": "DevOps Engineer", "candidate_required_location": "Europe", "company_name": "R"}]}).to_string())
        .page("https://www.arbeitnow.com/api/job-board-api", "not json");
    let cfg = companies(json!({
        "tr_direct_feeds": [{"name": "Baykar", "type": "baykar"}],
        "public_feeds": [{"name": "Remotive", "type": "remotive"}, {"name": "Arbeitnow", "type": "arbeitnow"}]
    }));
    let res = harvest_all(&fetch, &cfg, &profile, "all", 0, 8);
    let ids: Vec<&str> = {
        let mut ids: Vec<&str> = res.jobs.iter().map(|j| j.external_id.as_str()).collect();
        ids.sort();
        ids
    };
    assert_eq!(ids, ["baykar:1", "baykar:3", "remotive:5"]);
    let b1 = res.jobs.iter().find(|j| j.external_id == "baykar:1").unwrap();
    assert_eq!(b1.url, "https://kariyer.baykartech.com/en/open-positions/detail/embedded-sw/");
    assert!(b1.description.starts_with("[Avionics] Baykar Tech (Avionics) full-time engineering role"));
    let b3 = res.jobs.iter().find(|j| j.external_id == "baykar:3").unwrap();
    assert_eq!(
        (b3.description.as_str(), b3.url.as_str()),
        ("[Yazılım] C++", "https://kariyer.baykartech.com/en/open-positions/detail/3/")
    );
    let r = res.jobs.iter().find(|j| j.external_id == "remotive:5").unwrap();
    assert_eq!(r.location, "Remote (Europe)");
    assert_eq!(res.errors.len(), 1);
    assert_eq!(res.errors[0].company, "Arbeitnow");
    assert!(!res.per_company.contains_key("Arbeitnow"));
    assert_eq!(res.per_company["Baykar"], 2);
    // Best first.
    assert!(res.jobs.windows(2).all(|w| w[0].score >= w[1].score));
}

#[test]
fn many_sources_on_the_pool() {
    let mut fetch = FakeFetch::default();
    let mut boards = Vec::new();
    for i in 0..20 {
        let body =
            json!([{"id": i, "text": "Security Engineer", "hostedUrl": format!("https://jobs.lever.co/b{i}/1")}])
                .to_string();
        fetch = fetch.page(&format!("https://api.lever.co/v0/postings/b{i}?mode=json"), body);
        boards.push(json!({"name": format!("B{i}"), "ats": "lever", "slug": format!("b{i}"), "region": if i % 2 == 0 { "TR" } else { "EU" }}));
    }
    let cfg = companies(json!({"ats_boards": boards}));
    let res = harvest_all(&fetch, &cfg, &Profile::default(), "ats", 0, 8);
    assert_eq!((res.count, res.per_company.len()), (20, 20));
    let tr = harvest_all(&fetch, &cfg, &Profile::default(), "TR", 0, 3);
    assert_eq!(tr.count, 10);
    let none = harvest_all(&fetch, &cfg, &Profile::default(), "public", 0, 8);
    assert_eq!((none.count, none.errors.len()), (0, 0));
}

#[test]
fn nato_posting_text() {
    let page = "<html><head><style>body{}</style><SCRIPT>var x = '</div>';</SCRIPT></head><body>NATO Vacancy Posted 01 Dec 2026 \
        <h2>Job Description</h2> <p>Duties: SOC &amp; CIS work.</p> Before you apply We review applications Similar Jobs x</body></html>";
    let fetch = FakeFetch::default()
        .page("https://www.unjobnet.org/jobs/detail/111", page)
        .page("https://www.unjobnet.org/jobs/detail/222", "<p>nothing here</p>");
    assert_eq!(
        fetch_nato_posting(&fetch, "https://www.unjobnet.org/jobs/detail/111").unwrap(),
        "Duties: SOC & CIS work. "
    );
    assert_eq!(fetch_nato_posting(&fetch, "https://www.unjobnet.org/jobs/detail/222").unwrap(), "");
    assert!(fetch_nato_posting(&fetch, "https://www.unjobnet.org/jobs/detail/333").is_err());
}

#[test]
fn fetch_trait_is_object_safe() {
    let f: Box<dyn Fetch> = Box::new(FakeFetch::default());
    let _ = HashMap::<String, String>::new();
    assert!(f.text("https://x.example/", 1, "*/*").is_err());
}
