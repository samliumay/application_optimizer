//! The deterministic relevance score and CV router (`core/scorer.py`). Every pattern, keyword and
//! weight is Python's, verbatim (generated from core/scorer.py); golden/scorer.json pins the results.
//!
//! Matching gotcha: Python's `re.IGNORECASE` treats `i`, `I`, `ı` and `İ` as equal (and `s`/`ſ`,
//! `k`/`K`/Kelvin sign); Rust's `(?i)` does not. Titles like "YAZILIM MÜHENDİSİ" must match the
//! Turkish cues as in Python: compile these patterns with `py_ignorecase` (WP2), not plain `(?i)`.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use giga_core::config::Profile;
use giga_core::models::Score;
use giga_core::pyjson::py_str;
use giga_core::text::{casefold, py_strip, take_chars};

use crate::pyre::py_ignorecase;

/// `OWN_TITLE_SCORE`: a job title the user asked for is a match, whatever its keywords.
pub const OWN_TITLE_SCORE: i64 = 60;

/// `scorer.NON_ENG_TITLE_PATTERNS` (verbatim, `re.I` as `(?i)`).
pub const NON_ENG_TITLE_PATTERN: &str = r#"(?i)\b(account executive|sales|bdr|sdr|business development|marketing|growth manager|recruiter|recruiting|talent acquisition|people partner|hr |human resources|legal|counsel|attorney|paralegal|finance|accountant|accounting|payroll|tax|customer success|support specialist|office manager|workplace|facilities|executive assistant|communications|public relations|brand|copywriter|product designer|ux designer|ui designer|graphic designer|event manager|procurement|deal desk|revenue operations|revops|channel manager|partner manager|solutions consultant|field marketing|social media|payroll|controller|treasury|investor relations|corporate development|supply chain manager|logistics|technical writer|curriculum|enablement|commercial|enterprise account)\b"#;
/// `scorer.ENG_TITLE_CUES` (verbatim, `re.I` as `(?i)`).
pub const ENG_TITLE_CUES_PATTERN: &str = r#"(?i)\b(engineer|developer|security|cyber|red team|threat|detection|soc\b|siem|edr|pentest|appsec|secops|devsecops|secdevops|devops|cloud|infrastructure|sre|reliability|research|scientist|machine learning|ml\b|ai\b|llm|agent|nlp|vision|backend|back-end|full[- ]?stack|frontend|systems|distributed|platform|embedded|firmware|hardware|kernel|linux|rust|c\+\+|iot|robotics|uav|drone|network|architect|cryptograph|trust|safety|evaluation|alignment|intern|graduate|mühendis|yazılım|siber|güvenlik|yapay zeka|gömülü|geliştirici|veri bilim|otonom)"#;
/// `scorer.SENIORITY_HEAVY` (verbatim, `re.I` as `(?i)`).
pub const SENIORITY_HEAVY_PATTERN: &str = r#"(?i)\b(principal|distinguished|fellow|vp\b|vice president|director|head of|chief|staff\b|sr\.?\s*staff|lead\s+architect|manager\b|architect\b)\b"#;
/// `scorer.SENIORITY_SENIOR` (verbatim, `re.I` as `(?i)`).
pub const SENIORITY_SENIOR_PATTERN: &str = r#"(?i)\b(senior|sr\.?)\b"#;
/// `scorer.SENIORITY_FIT` (verbatim, `re.I` as `(?i)`).
pub const SENIORITY_FIT_PATTERN: &str = r#"(?i)\b(junior|associate|mid[- ]?level|early career|new grad|graduate|entry|ii\b|i\b|level\s*[123]|engineer\b)\b"#;
/// `scorer.LOCATION_STRONG` (verbatim, `re.I` as `(?i)`).
pub const LOCATION_STRONG_PATTERN: &str = r#"(?i)\b(turkey|türkiye|ankara|istanbul|izmir|emea|europe|eu\b|remote|belgium|brussels|mons|netherlands|amsterdam|hague|germany|berlin|munich|united kingdom|london|uk\b|ireland|dublin|portugal|lisbon|spain|madrid|france|paris|switzerland|zurich|poland|warsaw|romania|bucharest|austria|vienna|estonia|tallinn|sweden|stockholm|czech|prague|distributed|anywhere|global)\b"#;
/// `scorer.LOCATION_NON_EMEA` (verbatim, `re.I` as `(?i)`).
pub const LOCATION_NON_EMEA_PATTERN: &str = r#"(?i)\b(united states|usa|\bus\b|san francisco|new york|seattle|austin|washington,?\s*dc|boston|california|texas|virginia|colorado|los angeles|chicago|atlanta|denver|mountain view|palo alto|menlo park|redmond|costa mesa|el segundo|arlington|reston|sunnyvale|san jose|santa clara|canada|toronto|vancouver|montreal|costa rica|brazil|mexico|latam|malaysia|vietnam|singapore|japan|tokyo|korea|australia|sydney|india|bengaluru|bangalore|apac)\b"#;
/// `scorer.LOCATION_EMEA_EXPLICIT` (verbatim, `re.I` as `(?i)`).
pub const LOCATION_EMEA_EXPLICIT_PATTERN: &str = r#"(?i)\b(turkey|türkiye|ankara|istanbul|izmir|emea|europe|eu\b|belgium|brussels|mons|netherlands|amsterdam|hague|germany|berlin|munich|united kingdom|london|uk\b|ireland|dublin|portugal|lisbon|spain|madrid|france|paris|switzerland|zurich|poland|warsaw|romania|bucharest|austria|vienna|estonia|tallinn|sweden|stockholm|czech|prague|global|anywhere|worldwide)\b"#;

/// `TRACK_KEYWORDS`, in Python's order (the first track with the best score wins ties; the first
/// six hits of a track are kept).
pub const TRACK_KEYWORDS: [(&str, &[(&str, i64)]); 5] = [
    (
        "cyber",
        &[
            ("ai security", 16),
            ("red team", 14),
            ("breach and attack", 16),
            ("atomic red team", 16),
            ("detection engineer", 14),
            ("cloud security", 12),
            ("zero trust", 12),
            ("siem", 10),
            ("edr", 10),
            ("threat intelligence", 10),
            ("threat research", 10),
            ("appsec", 10),
            ("application security", 10),
            ("product security", 10),
            ("security engineer", 12),
            ("cyber", 10),
            ("pentest", 10),
            ("penetration test", 10),
            ("vulnerability", 8),
            ("mitre att&ck", 10),
            ("nist", 8),
            ("iso 27001", 8),
            ("siber güvenlik", 12),
            ("siber", 10),
            ("sızma testi", 10),
            ("güvenlik", 6),
            ("security", 6),
        ],
    ),
    (
        "devsecops",
        &[
            ("devsecops", 20),
            ("secdevops", 18),
            ("ci/cd security", 16),
            ("cicd security", 16),
            ("pipeline security", 14),
            ("kubernetes security", 16),
            ("k8s security", 16),
            ("container security", 14),
            ("docker security", 14),
            ("cloud security posture", 16),
            ("cspm", 14),
            ("supply chain security", 14),
            ("sbom", 12),
            ("sast/dast", 14),
            ("static application security", 12),
            ("dynamic application security", 12),
            ("iac security", 14),
            ("infrastructure as code", 10),
            ("infrastructure security", 12),
            ("platform security", 12),
            ("terraform", 10),
            ("github actions", 10),
            ("gitlab ci", 10),
            ("ci/cd", 8),
            ("helm chart", 8),
            ("argocd", 10),
            ("shift left", 10),
            ("shift-left", 10),
            ("secrets management", 10),
            ("hashicorp vault", 10),
            ("trivy", 12),
            ("semgrep", 10),
            ("checkov", 10),
            ("open policy agent", 10),
            ("cloud security", 8),
            ("kubernetes", 6),
            ("docker", 5),
            ("aws", 4),
        ],
    ),
    (
        "ai",
        &[
            ("llm", 14),
            ("agentic", 14),
            ("ai agent", 14),
            ("evaluation", 10),
            ("alignment", 12),
            ("model safety", 12),
            ("ai safety", 12),
            ("fine-tuning", 10),
            ("fine tuning", 10),
            ("post-training", 12),
            ("lora", 10),
            ("vllm", 10),
            ("langchain", 10),
            ("mcp", 10),
            ("model context protocol", 12),
            ("rag", 8),
            ("pytorch", 8),
            ("generative ai", 8),
            ("ai engineer", 12),
            ("machine learning", 8),
            ("ml engineer", 10),
            ("nlp", 6),
            ("yapay zeka", 10),
            ("derin öğrenme", 8),
            ("artificial intelligence", 6),
        ],
    ),
    (
        "software",
        &[
            ("rust", 12),
            ("spring boot", 12),
            ("java", 8),
            ("python", 8),
            ("fastapi", 10),
            ("typescript", 8),
            ("react", 6),
            ("next.js", 6),
            ("postgresql", 8),
            ("docker", 6),
            ("kubernetes", 6),
            ("backend", 10),
            ("full stack", 10),
            ("full-stack", 10),
            ("distributed", 8),
            ("microservice", 8),
            ("software engineer", 10),
            ("systems engineer", 10),
            ("platform engineer", 8),
            ("yazılım mühendisi", 10),
            ("yazılım geliştirici", 10),
            ("aws", 6),
        ],
    ),
    (
        "embedded",
        &[
            ("embedded", 16),
            ("firmware", 16),
            ("stm32", 16),
            ("arm cortex", 14),
            ("bare-metal", 14),
            ("bare metal", 14),
            ("esp32", 14),
            ("avr", 12),
            ("microcontroller", 12),
            ("rtos", 10),
            ("uart", 10),
            ("spi", 8),
            ("i2c", 8),
            ("ble", 10),
            ("bluetooth", 8),
            ("hardware security", 14),
            ("iot", 10),
            ("iiot", 12),
            ("plc", 10),
            ("drone", 12),
            ("uav", 12),
            ("autonomous", 8),
            ("linux kernel", 12),
            ("gömülü", 16),
            ("otonom", 10),
            ("low-level", 10),
        ],
    ),
];

/// The arguments of `score_and_route`.
#[derive(Debug, Clone, Copy)]
pub struct ScoreInput<'a> {
    pub title: &'a str,
    pub location: &'a str,
    pub description: &'a str,
    pub company_region: &'a str,
    pub company_tier: &'a str,
    pub ats: &'a str,
}

/// The patterns, compiled once, with Python's `re.I` letter equivalences (see [`crate::pyre`]).
struct Patterns {
    non_eng: Regex,
    eng_cues: Regex,
    heavy: Regex,
    senior: Regex,
    fit: Regex,
    non_emea: Regex,
    emea: Regex,
    tr_loc: Regex,
    years: Regex,
    nato: Regex,
    words: Regex,
}

static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| Patterns {
    non_eng: py_ignorecase(NON_ENG_TITLE_PATTERN),
    eng_cues: py_ignorecase(ENG_TITLE_CUES_PATTERN),
    heavy: py_ignorecase(SENIORITY_HEAVY_PATTERN),
    senior: py_ignorecase(SENIORITY_SENIOR_PATTERN),
    fit: py_ignorecase(SENIORITY_FIT_PATTERN),
    non_emea: py_ignorecase(LOCATION_NON_EMEA_PATTERN),
    emea: py_ignorecase(LOCATION_EMEA_EXPLICIT_PATTERN),
    tr_loc: compile(r"turkey|türkiye|ankara|istanbul|i\u{307}stanbul|izmir|kocaeli|gebze|bursa|eskişehir|eskisehir"),
    years: compile(r"(\d+)\+?\s*(?:years?|yrs?)\s+(?:of\s+)?(?:experience|exp)"),
    nato: compile(r"\bnato\b"),
    words: compile(r"\w+"),
});

/// A constant pattern without flags.
fn compile(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(re) => re,
        Err(err) => panic!("bad constant pattern {pattern:?}: {err}"),
    }
}

/// `is_engineering_role(title)`: an engineering title and none of the excluded kinds (sales, HR, ...).
pub fn is_engineering_role(title: &str) -> bool {
    let p = &*PATTERNS;
    !p.non_eng.is_match(title) && p.eng_cues.is_match(title)
}

/// `_words(text)`: the set of `\w+` words, with every kind of `i` made a plain `i` and casefolded.
fn words(text: &str) -> HashSet<String> {
    let plain = casefold(&text.replace(['İ', 'I', 'ı'], "i"));
    PATTERNS.words.find_iter(&plain).map(|m| m.as_str().to_string()).collect()
}

/// `same_title(title, wanted)`: the job title has every word of the title the user asked for.
pub fn same_title(title: &str, wanted: &str) -> bool {
    let want = words(wanted);
    !want.is_empty() && want.is_subset(&words(title))
}

/// `matches_own_title(title, profile)`: the title is one of the user's `guidance.search_titles`.
pub fn matches_own_title(title: &str, profile: &Profile) -> bool {
    profile.guidance_list("search_titles").iter().any(|t| same_title(title, &py_str(t)))
}

/// A whole number written in decimal digits, as Python's `int()` gives it, compared without limits:
/// leading zeros dropped, then shorter is smaller.
fn digits_value(digits: &str) -> String {
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() { "0".into() } else { trimmed.into() }
}

fn digits_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// `min_req >= n` for a number kept as its digits.
fn at_least(digits: &str, n: u32) -> bool {
    digits_cmp(digits, &n.to_string()) != std::cmp::Ordering::Less
}

/// `score_and_route(...)`: 0-100 score, best track, tier, CV path and the reasons.
pub fn score_and_route(input: &ScoreInput<'_>, profile: &Profile) -> Score {
    let p = &*PATTERNS;
    let title_low = input.title.to_lowercase();
    let desc_low = take_chars(input.description, 6000).to_lowercase();
    let loc_low = input.location.to_lowercase();
    let ats_low = py_strip(input.ats).to_lowercase();

    // Each track separately (title matches count 1.7x).
    let mut track_scores: Vec<(&str, i64)> = Vec::with_capacity(TRACK_KEYWORDS.len());
    let mut matched_hits: Vec<Vec<&str>> = Vec::with_capacity(TRACK_KEYWORDS.len());
    for (track, kws) in TRACK_KEYWORDS.iter() {
        let mut t_score = 0;
        let mut hits: Vec<&str> = Vec::new();
        for (kw, weight) in kws.iter() {
            if title_low.contains(kw) {
                t_score += (*weight as f64 * 1.7) as i64;
                hits.push(kw);
            } else if desc_low.contains(kw) {
                t_score += weight;
                hits.push(kw);
            }
        }
        track_scores.push((track, t_score));
        hits.truncate(6);
        matched_hits.push(hits);
    }
    // `max(..., key=...)`: the first track with the best score.
    let mut best = 0;
    for (i, (_, s)) in track_scores.iter().enumerate() {
        if *s > track_scores[best].1 {
            best = i;
        }
    }
    let best_track = track_scores[best].0;
    let track_score = |name: &str| track_scores.iter().find(|(t, _)| *t == name).map_or(0, |(_, s)| *s);
    let raw_skill_score = 46.min((track_scores[best].1 as f64 * 0.72) as i64);

    let mut reasons: Vec<String> = Vec::new();
    let mut score = 18 + raw_skill_score;
    if !matched_hits[best].is_empty() {
        let shown: Vec<&str> = matched_hits[best].iter().take(4).copied().collect();
        reasons.push(format!("Track {}: {}", best_track.to_uppercase(), shown.join(", ")));
    }
    if track_score("ai") >= 18 && (track_score("cyber") >= 18 || track_score("devsecops") >= 18) {
        score += 10;
        reasons.push("+10 AI+Security sweet spot".into());
    }
    if format!("{title_low} {desc_low}").contains("rust")
        && matches!(best_track, "cyber" | "devsecops" | "software" | "embedded")
    {
        score += 4;
        reasons.push("+4 Rust match".into());
    }

    // Location and region (the job's own location over the company's).
    let is_kariyer = matches!(ats_low.as_str(), "kariyer" | "kariyer.net")
        || loc_low.contains("kariyer.net")
        || desc_low.contains("kariyer.net");
    let has_tr_loc = p.tr_loc.is_match(&loc_low);
    let is_tr = has_tr_loc || is_kariyer || (input.company_region == "TR" && py_strip(&loc_low).is_empty());
    let has_emea = p.emea.is_match(&loc_low);
    let has_non_emea = p.non_emea.is_match(&loc_low);
    let is_pure_remote = loc_low.contains("remote") && !has_non_emea;

    if is_tr {
        score += 18;
        reasons.push(
            if is_kariyer && !has_tr_loc { "+18 Turkey (Kariyer.net)" } else { "+18 Turkey (Ankara/Istanbul)" }.into(),
        );
    } else if has_emea {
        score += 12;
        reasons.push("+12 EMEA / EU / UK".into());
    } else if is_pure_remote {
        score += 10;
        reasons.push("+10 Open Remote".into());
    } else if has_non_emea {
        score -= 24;
        reasons.push("-24 Non-EMEA (US/APAC/Americas)".into());
    }

    // Seniority.
    let heavy = p.heavy.is_match(input.title);
    if heavy {
        score -= 28;
        reasons.push("-28 Staff/Principal/Director seniority".into());
    } else if p.senior.is_match(input.title) {
        score -= 8;
        reasons.push("-8 Senior title (stretch)".into());
    } else if p.fit.is_match(input.title) {
        score += 6;
        reasons.push("+6 Good seniority fit".into());
    }

    // Years of experience in the description. Python's `\d` also matches other scripts' digits,
    // which `int()` reads; those (never seen in job texts) are skipped here.
    let min_req = p
        .years
        .captures_iter(&desc_low)
        .filter_map(|c| c.get(1).map(|m| m.as_str()))
        .filter(|d| d.chars().all(|c| c.is_ascii_digit()))
        .map(digits_value)
        .min_by(|a, b| digits_cmp(a, b));
    if let Some(min_req) = min_req {
        if at_least(&min_req, 8) {
            score -= 18;
            reasons.push(format!("-18 Asks {min_req}+ yrs"));
        } else if at_least(&min_req, 5) {
            score -= 6;
            reasons.push(format!("-6 Asks {min_req}+ yrs"));
        } else if !at_least(&min_req, 4) {
            score += 5;
            reasons.push(format!("+5 Asks {min_req} yrs (ideal)"));
        }
    }

    if matches_own_title(input.title, profile) && !has_non_emea && !heavy && score < OWN_TITLE_SCORE {
        score = OWN_TITLE_SCORE;
        reasons.push("A job title you asked for".into());
    }

    let score = score.clamp(0, 100);

    let mut tier = if matches!(input.company_tier, "general" | "global" | "nato") {
        input.company_tier.to_string()
    } else if is_tr {
        "general".into()
    } else {
        "global".into()
    };
    if p.nato.is_match(&title_low) {
        tier = "nato".into();
    }
    let cv_path = profile.routed_cv(&tier, best_track).unwrap_or_else(|| profile.master_cv());

    Score { score, track: best_track.to_string(), tier, cv_path, reasons }
}
