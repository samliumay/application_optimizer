"""Deterministic job relevance scorer and CV auto-router."""

from __future__ import annotations

import re
from typing import Any

# Non-engineering roles to reject immediately during harvest
NON_ENG_TITLE_PATTERNS = re.compile(
    r"\b("
    r"account executive|sales|bdr|sdr|business development|marketing|growth manager|"
    r"recruiter|recruiting|talent acquisition|people partner|hr |human resources|"
    r"legal|counsel|attorney|paralegal|finance|accountant|accounting|payroll|tax|"
    r"customer success|support specialist|office manager|workplace|facilities|"
    r"executive assistant|communications|public relations|brand|copywriter|"
    r"product designer|ux designer|ui designer|graphic designer|event manager|"
    r"procurement|deal desk|revenue operations|revops|channel manager|partner manager|"
    r"solutions consultant|field marketing|social media|payroll|controller|treasury|"
    r"investor relations|corporate development|supply chain manager|logistics|"
    r"technical writer|curriculum|enablement|commercial|enterprise account"
    r")\b",
    re.I,
)

# Must contain at least one engineering/technical title cue
ENG_TITLE_CUES = re.compile(
    r"\b("
    r"engineer|developer|security|cyber|red team|threat|detection|soc\b|siem|edr|"
    r"pentest|appsec|secops|devsecops|secdevops|devops|cloud|infrastructure|sre|reliability|"
    r"research|scientist|machine learning|ml\b|ai\b|llm|agent|nlp|vision|"
    r"backend|back-end|full[- ]?stack|frontend|systems|distributed|platform|"
    r"embedded|firmware|hardware|kernel|linux|rust|c\+\+|iot|robotics|uav|drone|"
    r"network|architect|cryptograph|trust|safety|evaluation|alignment|intern|graduate|"
    r"mühendis|yazılım|siber|güvenlik|yapay zeka|gömülü|geliştirici|veri bilim|otonom"
    r")",
    re.I,
)

SENIORITY_HEAVY = re.compile(
    r"\b(principal|distinguished|fellow|vp\b|vice president|director|head of|"
    r"chief|staff\b|sr\.?\s*staff|lead\s+architect|manager\b|architect\b)\b",
    re.I,
)

SENIORITY_SENIOR = re.compile(r"\b(senior|sr\.?)\b", re.I)
SENIORITY_FIT = re.compile(
    r"\b(junior|associate|mid[- ]?level|early career|new grad|graduate|entry|"
    r"ii\b|i\b|level\s*[123]|engineer\b)\b",
    re.I,
)

LOCATION_STRONG = re.compile(
    r"\b(turkey|türkiye|ankara|istanbul|izmir|emea|europe|eu\b|remote|"
    r"belgium|brussels|mons|netherlands|amsterdam|hague|germany|berlin|munich|"
    r"united kingdom|london|uk\b|ireland|dublin|portugal|lisbon|spain|madrid|"
    r"france|paris|switzerland|zurich|poland|warsaw|romania|bucharest|austria|vienna|"
    r"estonia|tallinn|sweden|stockholm|czech|prague|distributed|anywhere|global)\b",
    re.I,
)

LOCATION_NON_EMEA = re.compile(
    r"\b(united states|usa|\bus\b|san francisco|new york|seattle|austin|"
    r"washington,?\s*dc|boston|california|texas|virginia|colorado|los angeles|"
    r"chicago|atlanta|denver|mountain view|palo alto|menlo park|redmond|"
    r"costa mesa|el segundo|arlington|reston|sunnyvale|san jose|santa clara|"
    r"canada|toronto|vancouver|montreal|costa rica|brazil|mexico|latam|"
    r"malaysia|vietnam|singapore|japan|tokyo|korea|australia|sydney|india|bengaluru|bangalore|apac)\b",
    re.I,
)

LOCATION_EMEA_EXPLICIT = re.compile(
    r"\b(turkey|türkiye|ankara|istanbul|izmir|emea|europe|eu\b|"
    r"belgium|brussels|mons|netherlands|amsterdam|hague|germany|berlin|munich|"
    r"united kingdom|london|uk\b|ireland|dublin|portugal|lisbon|spain|madrid|"
    r"france|paris|switzerland|zurich|poland|warsaw|romania|bucharest|austria|vienna|"
    r"estonia|tallinn|sweden|stockholm|czech|prague|global|anywhere|worldwide)\b",
    re.I,
)

TRACK_KEYWORDS: dict[str, list[tuple[str, int]]] = {
    "cyber": [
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
    "devsecops": [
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
    "ai": [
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
    "software": [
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
    "embedded": [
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
}


def is_engineering_role(title: str) -> bool:
    """True if the title looks like an engineering job and not one of the excluded kinds (sales, HR, ...)."""
    if NON_ENG_TITLE_PATTERNS.search(title):
        return False
    return bool(ENG_TITLE_CUES.search(title))


OWN_TITLE_SCORE = 60  # a job title the user asked for is a match, whatever its keywords


def _words(text: str) -> set[str]:
    return set(re.findall(r"\w+", text.replace("İ", "i").replace("I", "i").replace("ı", "i").casefold()))


def same_title(title: str, wanted: str) -> bool:
    """True when the job title has every word of the title the user asked for."""
    words = _words(wanted)
    return bool(words) and words <= _words(title)


def matches_own_title(title: str, profile: dict[str, Any]) -> bool:
    """True if the title is one of the job titles the user listed under About you."""
    return any(same_title(title, t) for t in (profile.get("guidance") or {}).get("search_titles") or [])


def score_and_route(
    title: str,
    location: str,
    description: str,
    company_region: str,
    company_tier: str,
    profile: dict[str, Any],
    ats: str = "",
) -> dict[str, Any]:
    """Compute 0-100 relevance score, best track, recommended CV path, and match reasons."""
    title_low = title.lower()
    desc_low = (description or "")[:6000].lower()
    loc_low = (location or "").lower()
    ats_low = (ats or "").strip().lower()

    # Score each track separately (title matches count 1.7x)
    track_scores: dict[str, int] = {}
    matched_hits: dict[str, list[str]] = {}
    for track, kws in TRACK_KEYWORDS.items():
        t_score = 0
        hits: list[str] = []
        for kw, weight in kws:
            in_title = kw in title_low
            in_desc = kw in desc_low
            if in_title:
                t_score += int(weight * 1.7)
                hits.append(kw)
            elif in_desc:
                t_score += weight
                hits.append(kw)
        track_scores[track] = t_score
        matched_hits[track] = hits[:6]

    best_track = max(track_scores, key=lambda k: track_scores[k])
    raw_skill_score = min(46, int(track_scores[best_track] * 0.72))

    # Cross-domain bonus: AI + Security, or Rust + engineering
    reasons: list[str] = []
    score = 18 + raw_skill_score
    if matched_hits[best_track]:
        reasons.append(f"Track {best_track.upper()}: {', '.join(matched_hits[best_track][:4])}")

    if track_scores["ai"] >= 18 and (track_scores["cyber"] >= 18 or track_scores["devsecops"] >= 18):
        score += 10
        reasons.append("+10 AI+Security sweet spot")
    if "rust" in (title_low + " " + desc_low) and best_track in ("cyber", "devsecops", "software", "embedded"):
        score += 4
        reasons.append("+4 Rust match")

    # Location & region scoring (trust actual job location over company HQ)
    is_kariyer = (
        ats_low in ("kariyer", "kariyer.net")
        or "kariyer.net" in loc_low
        or "kariyer.net" in desc_low
    )
    has_tr_loc = bool(
        re.search(
            r"turkey|türkiye|ankara|istanbul|i̇stanbul|izmir|kocaeli|gebze|bursa|eskişehir|eskisehir",
            loc_low,
        )
    )
    is_tr = has_tr_loc or is_kariyer or (company_region == "TR" and not loc_low.strip())
    has_emea = bool(LOCATION_EMEA_EXPLICIT.search(loc_low))
    has_non_emea = bool(LOCATION_NON_EMEA.search(loc_low))
    is_pure_remote = "remote" in loc_low and not has_non_emea

    if is_tr:
        score += 18
        reasons.append("+18 Turkey (Kariyer.net)" if (is_kariyer and not has_tr_loc) else "+18 Turkey (Ankara/Istanbul)")
    elif has_emea:
        score += 12
        reasons.append("+12 EMEA / EU / UK")
    elif is_pure_remote:
        score += 10
        reasons.append("+10 Open Remote")
    elif has_non_emea:
        score -= 24
        reasons.append("-24 Non-EMEA (US/APAC/Americas)")

    # Seniority calibration (2-3 yrs experience + MSc 4.00)
    if SENIORITY_HEAVY.search(title):
        score -= 28
        reasons.append("-28 Staff/Principal/Director seniority")
    elif SENIORITY_SENIOR.search(title):
        score -= 8
        reasons.append("-8 Senior title (stretch)")
    elif SENIORITY_FIT.search(title):
        score += 6
        reasons.append("+6 Good seniority fit")

    # Years-of-experience check in JD
    yrs = [int(m) for m in re.findall(r"(\d+)\+?\s*(?:years?|yrs?)\s+(?:of\s+)?(?:experience|exp)", desc_low)]
    if yrs:
        min_req = min(yrs)
        if min_req >= 8:
            score -= 18
            reasons.append(f"-18 Asks {min_req}+ yrs")
        elif min_req >= 5:
            score -= 6
            reasons.append(f"-6 Asks {min_req}+ yrs")
        elif min_req <= 3:
            score += 5
            reasons.append(f"+5 Asks {min_req} yrs (ideal)")

    if matches_own_title(title, profile) and not has_non_emea and not SENIORITY_HEAVY.search(title):
        if score < OWN_TITLE_SCORE:
            score = OWN_TITLE_SCORE
            reasons.append("A job title you asked for")

    # Clamp to 0..100
    score = max(0, min(100, score))

    # Tier & CV routing
    tier = company_tier if company_tier in ("general", "global", "nato") else ("general" if is_tr else "global")
    if re.search(r"\bnato\b", title_low):
        tier = "nato"
    cv_path = profile.get("cvs", {}).get(tier, {}).get(best_track) or profile.get("master_cv") or ""

    return {
        "score": score,
        "track": best_track,
        "tier": tier,
        "cv_path": cv_path,
        "reasons": reasons,
    }
