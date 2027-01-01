//! The location and seniority rules added after the port: Ankara or remote, abroad only with a visa,
//! and no senior, lead, intern or IT support jobs, whatever title the user asked for.

use giga_core::config::Profile;
use giga_core::models::Score;
use giga_jobs::scorer::{OUT_OF_SCOPE_CAP, ScoreInput, score_and_route};
use serde_json::json;

const DESCRIPTION: &str =
    "You will do detection engineering: SIEM, EDR, threat intelligence and cloud security, in Rust and Python.";

fn profile() -> Profile {
    Profile::from_value(json!({"guidance": {"search_titles": [
        "Security Engineer", "Software Engineer", "Yazılım Mühendisi", "Siber Güvenlik Uzmanı"
    ]}}))
}

fn score(title: &str, location: &str, description: &str, ats: &str, region: &str) -> Score {
    let input = ScoreInput { title, location, description, company_region: region, company_tier: "", ats };
    score_and_route(&input, &profile())
}

fn at(title: &str, location: &str) -> Score {
    score(title, location, DESCRIPTION, "", "")
}

#[test]
fn senior_lead_intern_and_support_titles_stay_below_every_threshold() {
    for title in [
        "Senior Security Engineer",
        "Sr. Software Engineer",
        "Lead Security Engineer",
        "Tech Lead",
        "Team Lead - Backend Software Engineer",
        "Staff Software Engineer",
        "Principal AI Engineer",
        "Head of Security",
        "Kıdemli Yazılım Mühendisi",
        "KIDEMLİ SİBER GÜVENLİK UZMANI",
        "Yazılım Takım Lideri",
        "Security Engineer Intern",
        "Software Engineering Internship",
        "Yapay Zeka Stajyeri",
        "Uzun Dönem Stajyer - Yazılım Mühendisi",
        "Werkstudent Software Engineer",
        "Working Student Security Engineer",
        "Bilgi İşlem Destek Elemanı",
        "BİLGİ İŞLEM UZMANI",
        "Teknik Destek Uzmanı",
        "Destek Uzmanı (Yazılım)",
        "IT Support Engineer",
        "Help Desk Specialist",
    ] {
        let s = at(title, "Ankara, Türkiye");
        assert!(s.score <= OUT_OF_SCOPE_CAP, "{title}: {} {:?}", s.score, s.reasons);
        assert!(s.reasons.iter().any(|r| r.starts_with("At most")), "{title}: {:?}", s.reasons);
        assert!(!s.reasons.iter().any(|r| r == "A job title you asked for"), "{title}: {:?}", s.reasons);
    }
}

#[test]
fn plain_uzman_and_words_that_only_look_alike_are_not_capped() {
    for title in [
        "Siber Güvenlik Uzmanı",
        "Yazılım Uzmanı",
        "Security Engineer",
        "Internal Tools Software Engineer",
        "Software Engineer, Lead Generation Platform",
        "Leading-edge AI Engineer",
    ] {
        let s = at(title, "Ankara, Türkiye");
        assert!(s.score >= 60, "{title}: {} {:?}", s.score, s.reasons);
        assert!(!s.reasons.iter().any(|r| r.starts_with("At most")), "{title}: {:?}", s.reasons);
    }
}

#[test]
fn ankara_and_remote_from_turkiye_are_the_places_that_count() {
    for place in
        ["Ankara, Türkiye", "Ankara (Hibrit)", "Çankaya, Ankara, Türkiye (Hybrid)", "İstanbul / Ankara, Turkey"]
    {
        let s = at("Security Engineer", place);
        assert!(s.reasons.contains(&"+18 Ankara".to_string()), "{place}: {:?}", s.reasons);
        assert!(s.score >= 80, "{place}: {}", s.score);
    }
    for place in ["Uzaktan", "Türkiye (Remote)", "Istanbul, Türkiye (Remote)", "Remote - EMEA", "Anywhere"] {
        let s = at("Security Engineer", place);
        assert!(s.reasons.contains(&"+15 Remote, open from Türkiye".to_string()), "{place}: {:?}", s.reasons);
        assert!(s.score >= 80, "{place}: {}", s.score);
    }
    // Plain "Remote" (in the place or the title) names no country: no plus, no penalty.
    for (title, place) in [("Security Engineer", "Remote"), ("Security Engineer (Remote)", "")] {
        let s = at(title, place);
        assert!(s.reasons.contains(&"Remote, country not given".to_string()), "{title} {place}: {:?}", s.reasons);
    }
    // "Remote" in the title of a Turkish company's job counts.
    let s = score("Security Engineer (Remote)", "", DESCRIPTION, "", "TR");
    assert!(s.reasons.contains(&"+15 Remote, open from Türkiye".to_string()), "{:?}", s.reasons);
}

#[test]
fn other_turkish_cities_on_site_fall_below_the_threshold() {
    for (place, ats) in [
        ("İstanbul, Türkiye", ""),
        ("İSTANBUL", ""),
        ("İstanbul, Turkey (Hybrid)", "kariyer"),
        ("İzmir, Turkey (On-site)", "kariyer"),
        ("Yozgat", "kariyer"),
        ("Pendik, Istanbul, Türkiye", "linkedin"),
    ] {
        // "Siber Güvenlik Uzmanı" is one of the user's own titles: the floor must not lift it.
        let s = score("Siber Güvenlik Uzmanı", place, DESCRIPTION, ats, "");
        assert!(s.reasons.contains(&"-40 On-site outside Ankara".to_string()), "{place}: {:?}", s.reasons);
        assert!(s.score < 50, "{place}: {} {:?}", s.score, s.reasons);
    }
    // Kariyer.net no longer means "+18 Turkey" by itself: no city is a small plus, not Ankara's.
    for place in ["", "Türkiye", "Turkey (+62 cities, On-site)"] {
        let s = score("Siber Güvenlik Uzmanı", place, DESCRIPTION, "kariyer", "");
        assert!(s.reasons.contains(&"+8 Turkey (no city given)".to_string()), "{place:?}: {:?}", s.reasons);
    }
}

#[test]
fn abroad_counts_only_with_visa_sponsorship() {
    let without = at("Security Engineer", "Berlin, Germany");
    assert!(without.reasons.contains(&"-40 Abroad without visa sponsorship".to_string()), "{:?}", without.reasons);
    assert!(without.score < 50, "{}", without.score);

    let offered = format!("{DESCRIPTION} We offer visa sponsorship and relocation support.");
    let with = score("Security Engineer", "Berlin, Germany", &offered, "", "EU");
    assert!(with.reasons.contains(&"+12 EMEA with visa sponsorship".to_string()), "{:?}", with.reasons);
    assert!(with.score >= 80, "{}", with.score);
    let blue_card = format!("{DESCRIPTION} We help with the EU Blue Card.");
    assert!(score("Security Engineer", "Munich", &blue_card, "", "EU").score >= 80);

    let refused = format!("{DESCRIPTION} Relocation support is great, but we do not offer visa sponsorship.");
    assert!(score("Security Engineer", "Berlin, Germany", &refused, "", "EU").score < 50);
    // Remote, but only from another country, is abroad too.
    assert!(at("Security Engineer", "Remote - Germany").score < 50);
    assert!(at("Security Engineer", "New York, NY").score < 50);
    // NATO posts need no visa: they keep the EMEA plus.
    let nato = score("Cyber Security Officer", "Mons, Belgium", DESCRIPTION, "", "NATO");
    assert!(nato.reasons.contains(&"+12 NATO post in EMEA".to_string()), "{:?}", nato.reasons);
}

/// Places the place lists do not know are still abroad; jobs for citizens or cleared people only get
/// no visa credit; remote counts as open from Türkiye only when the ad says so.
#[test]
fn unknown_places_citizens_only_and_unclear_remote() {
    for place in
        ["Bremen", "Leerdam, NL", "Woerden, Utrecht, Nederland", "Toulouse, Occitanie", "Zürich", "Washington, D.C."]
    {
        let s = at("Security Engineer", place);
        assert!(s.reasons.contains(&"-40 Abroad without visa sponsorship".to_string()), "{place}: {:?}", s.reasons);
        assert!(s.score < 50, "{place}: {}", s.score);
    }
    let gov = format!("{DESCRIPTION} We sponsor visas for many roles. U.S. citizenship is required for this role.");
    assert!(score("Security Engineer", "Washington, D.C.", &gov, "", "").score < 50);
    let cleared = format!("{DESCRIPTION} Visa sponsorship available. Active TS/SCI clearance required.");
    assert!(score("Security Engineer", "Remote - US", &cleared, "", "").score < 50);

    let unclear = score("Security Engineer", "Homeoffice (Remote)", DESCRIPTION, "", "EU");
    assert!(unclear.reasons.contains(&"Remote, country not given".to_string()), "{:?}", unclear.reasons);
    for open in ["Home based - Worldwide", "Remote (EMEA)", "Remote, Europe", "Türkiye (Remote)", "Anywhere"] {
        let s = at("Security Engineer", open);
        assert!(s.reasons.contains(&"+15 Remote, open from Türkiye".to_string()), "{open}: {:?}", s.reasons);
    }
    // A Turkish company's job with only a work mode as its place is in Türkiye.
    let hybrid = score("Security Engineer", "Hybrid", DESCRIPTION, "", "TR");
    assert!(hybrid.reasons.contains(&"+8 Turkey (no city given)".to_string()), "{:?}", hybrid.reasons);
    let remote_tr = score("Security Engineer", "Remote", DESCRIPTION, "", "TR");
    assert!(remote_tr.reasons.contains(&"+15 Remote, open from Türkiye".to_string()), "{:?}", remote_tr.reasons);
}
