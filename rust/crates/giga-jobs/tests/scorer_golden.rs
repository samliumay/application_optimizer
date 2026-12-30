//! golden/scorer.json, engineering_role.json and same_title.json: the scorer gives Python's answers.

mod common;

use giga_core::config::Profile;
use giga_jobs::scorer::{ScoreInput, is_engineering_role, same_title, score_and_route};

#[test]
fn engineering_role() {
    for case in common::golden("engineering_role.json").as_array().unwrap() {
        let title = case["title"].as_str().unwrap();
        assert_eq!(is_engineering_role(title), case["is_engineering_role"].as_bool().unwrap(), "{title}");
    }
}

#[test]
fn same_title_golden() {
    for case in common::golden("same_title.json").as_array().unwrap() {
        let (t, w) = (case["title"].as_str().unwrap(), case["wanted"].as_str().unwrap());
        assert_eq!(same_title(t, w), case["same_title"].as_bool().unwrap(), "{t} / {w}");
    }
}

#[test]
fn every_score_and_reason() {
    let g = common::golden("scorer.json");
    let descriptions: Vec<&str> = g["descriptions"].as_array().unwrap().iter().map(|d| d.as_str().unwrap()).collect();
    let cases = g["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 660);
    for case in cases {
        let i = &case["input"];
        let profile = Profile::from_value(g["profiles"][i["profile"].as_str().unwrap()].clone());
        let input = ScoreInput {
            title: i["title"].as_str().unwrap(),
            location: i["location"].as_str().unwrap(),
            description: descriptions[i["description"].as_u64().unwrap() as usize],
            company_region: i["company_region"].as_str().unwrap(),
            company_tier: i["company_tier"].as_str().unwrap(),
            ats: i["ats"].as_str().unwrap(),
        };
        let got = serde_json::to_value(score_and_route(&input, &profile)).unwrap();
        assert_eq!(got, case["output"], "{i}");
    }
}
