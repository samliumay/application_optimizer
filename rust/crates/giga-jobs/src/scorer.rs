//! The deterministic relevance score and CV router (`core/scorer.py`). Every pattern, keyword and
//! weight is Python's, verbatim (generated from core/scorer.py); golden/scorer.json pins the results.
//!
//! Matching gotcha: Python's `re.IGNORECASE` treats `i`, `I`, `ı` and `İ` as equal (and `s`/`ſ`,
//! `k`/`K`/Kelvin sign); Rust's `(?i)` does not. Titles like "YAZILIM MÜHENDİSİ" must match the
//! Turkish cues as in Python: compile these patterns with `py_ignorecase` (WP2), not plain `(?i)`.

use giga_core::config::Profile;
use giga_core::models::Score;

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

/// `is_engineering_role(title)`: an engineering title and none of the excluded kinds (sales, HR, ...).
pub fn is_engineering_role(title: &str) -> bool {
    let _ = title;
    todo!("WP2: scorer.is_engineering_role")
}

/// `same_title(title, wanted)`: the job title has every word of the title the user asked for.
pub fn same_title(title: &str, wanted: &str) -> bool {
    let _ = (title, wanted);
    todo!("WP2: scorer.same_title")
}

/// `matches_own_title(title, profile)`: the title is one of the user's `guidance.search_titles`.
pub fn matches_own_title(title: &str, profile: &Profile) -> bool {
    let _ = (title, profile);
    todo!("WP2: scorer.matches_own_title")
}

/// `score_and_route(...)`: 0-100 score, best track, tier, CV path and the reasons.
pub fn score_and_route(input: &ScoreInput<'_>, profile: &Profile) -> Score {
    let _ = (input, profile);
    todo!("WP2: scorer.score_and_route")
}
