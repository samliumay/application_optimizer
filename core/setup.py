"""The user's own details: config files, CV files, and saving the "About you" page."""

from __future__ import annotations

import base64
import binascii
from datetime import datetime, timezone
import json
from pathlib import Path
import re
import shutil
import subprocess
from typing import Any
import unicodedata
from urllib.parse import quote, quote_plus

TIERS = ("general", "global", "nato")
TRACKS = ("ai", "cyber", "devsecops", "software", "embedded")
MAX_CV_BYTES = 10 * 1024 * 1024
MAX_SEARCH_TITLES = 8
WANTED_MIN_SCORE = 40  # for companies the user always wants to apply to
LISTS = ("experience_summary", "embedded_and_systems", "certifications")
# Rules rather than facts about the example person, so a new user keeps them.
GENERIC_ANSWERS = ("eeo_policy", "salary_policy")


def load_config(config_dir: Path, name: str) -> dict[str, Any]:
    """Read a config file. On a new installation it starts as a copy of its example."""
    path = config_dir / name
    if not path.is_file():
        shutil.copyfile(path.with_suffix(".example.json"), path)
    return json.loads(path.read_text(encoding="utf-8"))


def is_example(profile: dict[str, Any]) -> bool:
    """True while the profile is still the example person (no email, or an @example.com one)."""
    email = str((profile.get("identity") or {}).get("email") or "").strip().lower()
    return not email or email.endswith("@example.com")


def _full(path: Any) -> str:
    return str(Path(str(path)).expanduser()) if path else ""


def configured_cvs(profile: dict[str, Any]) -> list[str]:
    """Every CV path the profile names (master CV and the routed ones), without repeats."""
    paths = [profile.get("master_cv")]
    for tracks in (profile.get("cvs") or {}).values():
        paths.extend(tracks.values())
    return list(dict.fromkeys(_full(p) for p in paths if p))


def setup_problem(profile: dict[str, Any]) -> str:
    """Why applications cannot be sent yet, or an empty string."""
    if is_example(profile):
        return "Fill in About you first. Applications are sent with those details."
    if not any(Path(p).is_file() for p in configured_cvs(profile)):
        return "Add your CV under About you first."
    return ""


def list_cvs(profile: dict[str, Any], cv_dir: Path) -> list[str]:
    """Every PDF the user can pick: their CV folder, uploads, and files already in use."""
    found: list[str] = [p for p in configured_cvs(profile) if Path(p).is_file()]
    for root in (Path(_full(profile.get("cv_root")) or cv_dir), cv_dir):
        if root.is_dir():
            found.extend(str(p) for p in sorted(root.rglob("*.pdf"))[:100])
    return list(dict.fromkeys(found))


def store_cv(cv_dir: Path, name: str, data: str) -> Path:
    """Save an uploaded CV (base64 PDF) under `cv_dir` and return its path. ValueError if it is not a PDF or too big."""
    try:
        content = base64.b64decode(data, validate=True)
    except (binascii.Error, ValueError):
        raise ValueError("The file did not arrive correctly. Try again.") from None
    if len(content) > MAX_CV_BYTES:
        raise ValueError("The CV must be smaller than 10 MB.")
    if not content.startswith(b"%PDF-"):
        raise ValueError("The CV must be a PDF file.")
    # Employers see this name.
    stem = re.sub(r"[^\w.-]+", "_", Path(name.replace("\\", "/")).stem).strip("._")[:80] or "CV"
    cv_dir.mkdir(parents=True, exist_ok=True)
    target, n = cv_dir / f"{stem}.pdf", 2
    while target.exists():
        if target.read_bytes() == content:
            return target
        target, n = cv_dir / f"{stem}_{n}.pdf", n + 1
    target.write_bytes(content)
    return target


def cv_text(path: str | Path) -> str:
    """The text of a PDF CV, read with pdftotext. ValueError if nothing could be read."""
    tool = shutil.which("pdftotext")
    if not tool:
        raise ValueError("Reading a CV needs `pdftotext` (package poppler or poppler-utils). You can also type your details in.")
    proc = subprocess.run([tool, "-layout", str(path), "-"], capture_output=True, text=True, timeout=30, check=False)
    text = proc.stdout.strip()
    if proc.returncode != 0 or len(text) < 100:
        raise ValueError("No text could be read from this PDF. It may be a scan. Type your details in instead.")
    return text[:20000]


def about_you(profile: dict[str, Any], qa_bank: dict[str, Any], cv_dir: Path) -> dict[str, Any]:
    """Data for the "About you" page. The example person's facts are never shown as the user's."""
    example = is_example(profile)
    identity = {k: "" if example else v for k, v in (profile.get("identity") or {}).items()}
    known = set(identity.values())
    answers = {
        # Copies of the details above are kept in step by save_about_you, so they are not listed twice.
        "quick_fields": [] if example else [q for q in qa_bank.get("quick_fields") or [] if q["value"] not in known],
        "standard_answers": [] if example else qa_bank.get("standard_answers") or [],
        "auto_answers": {
            k: v for k, v in (qa_bank.get("auto_answers") or {}).items() if not example or k in GENERIC_ANSWERS
        },
        "learned_answers": [] if example else qa_bank.get("learned_answers") or [],
    }
    cvs = profile.get("cvs") or {}
    # A file that cannot be found right now stays chosen: it may be on a drive that is not connected.
    usable = lambda p: "" if example and not Path(_full(p)).is_file() else _full(p)
    return {
        "identity": identity,
        "education": [] if example else profile.get("education") or [],
        **{key: [] if example else profile.get(key) or [] for key in LISTS},
        "guidance": profile.get("guidance") or {},
        "answers": answers,
        "master_cv": usable(profile.get("master_cv")),
        "cvs": {t: {k: usable((cvs.get(t) or {}).get(k)) for k in TRACKS} for t in TIERS},
        "cv_files": list_cvs(profile, cv_dir),
        "problem": setup_problem(profile),
    }


def _text(value: Any, limit: int = 4000) -> str:
    if value is None:
        return ""
    if not isinstance(value, (str, int, float)):
        raise ValueError("Text was expected.")
    return str(value).strip()[:limit]


def _texts(value: Any, limit: int = 60) -> list[str]:
    if not isinstance(value, list):
        raise ValueError("A list was expected.")
    return [t for t in (_text(v) for v in value[:limit]) if t]


def _ascii(name: str) -> str:
    plain = unicodedata.normalize("NFKD", name.replace("ı", "i").replace("ß", "ss").replace("ø", "o").replace("ł", "l"))
    return "".join(c for c in plain if not unicodedata.combining(c))


def save_about_you(
    profile: dict[str, Any], qa_bank: dict[str, Any], sent: dict[str, Any], cv_dir: Path
) -> tuple[dict[str, Any], dict[str, Any]]:
    """Merge the page into new copies of the profile and Q&A bank. Settings it does not show stay as they are."""
    example = is_example(profile)
    old = {} if example else dict(profile.get("identity") or {})
    identity = {**old, **{str(k): _text(v, 300) for k, v in (sent.get("identity") or {}).items()}}
    if not identity.get("full_name"):
        raise ValueError("Enter your full name.")
    if not re.fullmatch(r"[^@\s]+@[^@\s]+\.[^@\s]+", identity.get("email", "")) or is_example({"identity": identity}):
        raise ValueError("Enter your email address.")
    if identity["full_name"] != old.get("full_name"):
        first, _, last = _ascii(identity["full_name"]).rpartition(" ")
        identity.update(ascii_name=_ascii(identity["full_name"]), first_name=first or last, last_name=last if first else "")
    if identity.get("phone") != old.get("phone"):
        identity["phone_digits"] = re.sub(r"\D", "", identity.get("phone", ""))
    if identity.get("location") != old.get("location"):
        parts = [p.strip() for p in identity.get("location", "").split(",") if p.strip()]
        if len(parts) == 1:
            raise ValueError("Enter your city and country, for example: Ankara, Turkey.")
        identity.update(city=parts[0] if parts else "", country=parts[-1] if parts else "")

    new = {**profile, "identity": identity}
    education = sent.get("education") or []
    if not isinstance(education, list) or not all(isinstance(e, dict) for e in education):
        raise ValueError("Education has the wrong format.")
    rows = [{str(k): _text(v) for k, v in e.items()} for e in education[:20]]
    new["education"] = [{k: v for k, v in e.items() if v} for e in rows if any(e.values())]
    for key in LISTS:
        new[key] = _texts(sent.get(key) or [])

    guidance = sent.get("guidance") or {}
    new["guidance"] = {
        "text": _text(guidance.get("text")),
        **{key: _texts(guidance.get(key) or []) for key in ("want_companies", "avoid_companies", "avoid_words", "search_titles")},
    }

    allowed = {*list_cvs(profile, cv_dir), *([] if example else configured_cvs(profile))}

    def pick(path: Any) -> str:
        path = _text(path)
        if path and path not in allowed:
            raise ValueError("Choose a CV from the list.")
        return path

    new["master_cv"] = pick(sent.get("master_cv"))
    chosen = sent.get("cvs") or {}
    new["cvs"] = {t: {k: pick((chosen.get(t) or {}).get(k)) for k in TRACKS} for t in TIERS}
    if not profile.get("cv_root") or (example and not Path(_full(profile["cv_root"])).is_dir()):
        new["cv_root"] = str(cv_dir)

    answers = sent.get("answers") or {}
    pairs = lambda rows, a, b: [
        {a: _text(r.get(a), 1000), b: _text(r.get(b))} for r in rows or [] if _text(r.get(a)) and _text(r.get(b))
    ]
    if example:
        mirrored = [
            {"label": label, "value": identity.get(key, "")}
            for label, key in (("Full Name", "full_name"), ("Full Name (ASCII)", "ascii_name"), ("Email", "email"),
                               ("Phone", "phone"), ("Location", "location"), ("LinkedIn", "linkedin"), ("GitHub", "github"))
        ]
    else:
        mirrored = []
        for q in qa_bank.get("quick_fields") or []:
            same = [k for k, v in old.items() if v and v == q["value"]]  # full_name comes before ascii_name
            if same:
                field = "ascii_name" if "ascii_name" in same and "ascii" in q["label"].casefold() else same[0]
                mirrored.append({**q, "value": identity.get(field, "")})
    learned = pairs(answers.get("learned_answers"), "question", "answer")
    # Answers given to a paused application after the page was opened are not on the page, so they are kept.
    on_page = {x["question"] for x in learned} | set(_texts(answers.get("learned_loaded") or [], 10000))
    if "learned_loaded" in answers and not example:
        learned += [
            {"question": x["question"], "answer": x["answer"]}
            for x in qa_bank.get("learned_answers") or [] if x["question"] not in on_page
        ]
    before = {x["question"]: x for x in qa_bank.get("learned_answers") or []}
    now = datetime.now(timezone.utc).replace(microsecond=0).isoformat()
    new_qa = {
        **qa_bank,
        "quick_fields": [q for q in mirrored if q["value"]] + pairs(answers.get("quick_fields"), "label", "value"),
        "standard_answers": pairs(answers.get("standard_answers"), "label", "value"),
        "auto_answers": {str(k): _text(v) for k, v in (answers.get("auto_answers") or {}).items() if _text(v)},
        "learned_answers": [
            {"portal": "generic", "added_at": now, **before.get(x["question"], {}), **x}
            for x in learned
        ],
    }
    return new, new_qa


def _mentions(text: str, terms: list[str] | None) -> bool:
    text = _ascii(text).casefold()
    return any(
        re.search(rf"(?<!\w){re.escape(_ascii(t).casefold())}(?!\w)", text) for t in terms or [] if t.strip()
    )


def unwanted(job: dict[str, Any], profile: dict[str, Any]) -> bool:
    """True if the user asked never to apply to this company or kind of title. Shortlisting a job overrides it."""
    if job.get("status") == "shortlisted":
        return False
    guidance = profile.get("guidance") or {}
    return _mentions(job["company"], guidance.get("avoid_companies")) or _mentions(
        job["title"], guidance.get("avoid_words")
    )


def wanted(job: dict[str, Any], profile: dict[str, Any]) -> bool:
    """True if the user always wants to apply to this company, even with a lower score."""
    return _mentions(job["company"], (profile.get("guidance") or {}).get("want_companies"))


def with_own_searches(companies: dict[str, Any], profile: dict[str, Any]) -> dict[str, Any]:
    """Add the job titles from "About you" to the configured searches."""
    titles = ((profile.get("guidance") or {}).get("search_titles") or [])[:MAX_SEARCH_TITLES]
    if not titles:
        return companies
    country = (profile.get("identity") or {}).get("country") or "Turkey"
    turkey = _ascii(country).casefold() in ("turkey", "turkiye")
    area = {"region": "TR", "tier": "general"} if turkey else {"region": "Global", "tier": "global"}
    out = dict(companies)
    own = [{"name": f"LinkedIn · {t}", "keywords": t, "location": country, "own": True, **area} for t in titles]
    out["linkedin_queries"] = own + list(companies.get("linkedin_queries") or [])
    out["linkedin_easy_apply_queries"] = [
        {
            "name": f"LinkedIn Easy Apply · {t}",
            "url": f"https://www.linkedin.com/jobs/search/?keywords={quote(t)}&location={quote(country)}"
            "&f_AL=true&f_TPR=r1209600&sortBy=DD",
        }
        for t in titles
    ] + list(companies.get("linkedin_easy_apply_queries") or [])
    if turkey:
        out["kariyer_queries"] = list(companies.get("kariyer_queries") or []) + [
            {"name": f"Kariyer.net · {t}", "url": f"https://www.kariyer.net/is-ilanlari?kw={quote_plus(t)}", **area}
            for t in titles
        ]
    return out
