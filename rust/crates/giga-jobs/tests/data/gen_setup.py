#!/usr/bin/env python3
"""Write setup.json: what the Python "About you" code answers (about_you, save_about_you, list_cvs).

    unshare -rn python3 -I rust/crates/giga-jobs/tests/data/gen_setup.py     # from the repository root

Every case runs in a fresh temporary home with the files in `files` (relative to it); paths in the
output are written with `{HOME}` for that folder and the learned-answer time as `{NOW}`, so
tests/setup_golden.rs can replay them in its own folder.
"""

from __future__ import annotations

import copy
import json
import os
from pathlib import Path
import sys
import tempfile

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[4]
# The Python app is no longer in the tree: GIGA_PYTHON_REPO names a folder with its code
# (rust/parity/python-checkout.sh DIR puts the last Python commit there).
PYTHON_REPO = Path(os.environ.get("GIGA_PYTHON_REPO") or REPO)
sys.path.insert(0, str(PYTHON_REPO))

from core import setup  # noqa: E402

EXAMPLE_PROFILE = json.loads((REPO / "config/profile.example.json").read_text(encoding="utf-8"))
EXAMPLE_QA = json.loads((REPO / "config/qa_bank.example.json").read_text(encoding="utf-8"))
REAL = json.loads((REPO / "rust/parity/golden/scorer.json").read_text(encoding="utf-8"))["profiles"]["with_guidance"]
REAL = {**REAL, "master_cv": "~/cvs/a.pdf", "cv_root": "~/cvroot", "cvs": {"general": {"cyber": "{HOME}/cvs/sub/b.pdf", "ai": "/missing.pdf"}}}
QA = {"quick_fields": [{"label": "Full Name", "value": "Deniz Fixture"}, {"label": "Full Name (ASCII)", "value": "Deniz Fixture"},
                       {"label": "Phone", "value": "+900000000001"}, {"label": "Address", "value": "Street 1"}],
      "standard_answers": [{"label": "Bio", "value": "Engineer."}],
      "auto_answers": {"english_proficiency": "Professional", "eeo_policy": "Decline", "salary_policy": "Negotiable"},
      "learned_answers": [{"question": "Notice?", "answer": "One month", "portal": "lever", "added_at": "2026-01-01T00:00:00+00:00"},
                          {"question": "Visa?", "answer": "No", "portal": "generic", "added_at": "2026-01-02T00:00:00+00:00"}],
      "other": {"kept": True}}
FILES = ["cvs/a.pdf", "cvs/sub/b.pdf", "cvs/x.PDF", "cvs/dir.pdf/c.pdf", "cvs/.hidden.pdf", "cvroot/r.pdf", "cvs/a-b.pdf", "cvs/a/z.pdf"]
PAGE = {"identity": {"full_name": "Işıl Güneş Öz", "email": "isil@mail.test", "phone": "+90 555 000", "location": "İzmir, Turkey", "linkedin": 5}}


def edited(page: dict, **changes) -> dict:
    page = copy.deepcopy(page)
    for path, value in changes.items():
        *keys, last = path.split("__")
        target = page
        for k in keys:
            target = target.setdefault(k, {})
        target[last] = value
    return page


def cases(home: str) -> list[dict]:
    real = json.loads(json.dumps(REAL).replace("{HOME}", home))
    shown_real = setup.about_you(real, QA, Path(home) / "cvs")
    shown_example = setup.about_you(EXAMPLE_PROFILE, EXAMPLE_QA, Path(home) / "cvs")
    return [
        {"name": "example_page", "profile": EXAMPLE_PROFILE, "qa": EXAMPLE_QA, "about": True},
        {"name": "real_page", "profile": real, "qa": QA, "about": True},
        {"name": "example_saved", "profile": EXAMPLE_PROFILE, "qa": EXAMPLE_QA, "sent": {**shown_example, **PAGE}},
        {"name": "real_unchanged", "profile": real, "qa": QA, "sent": shown_real},
        {"name": "real_changed", "profile": real, "qa": QA, "sent": edited(
            shown_real, identity__full_name="Deniz Yeni Fixture", identity__phone="+90 (555) 1", identity__location=" Ankara , , Türkiye ",
            education=[{"degree": "BSc", "gpa": 3.5, "x": None}, {"degree": "", "notes": ""}], certifications=["  A ", "", 7],
            guidance={"text": "  short  ", "avoid_words": ["sales", ""], "search_titles": ["Rust"]},
            master_cv=f"{home}/cvs/a.pdf", cvs={"nato": {"ai": f"{home}/cvs/sub/b.pdf"}},
            answers={"quick_fields": [{"label": "Address", "value": "Street 2"}, {"label": "", "value": "x"}],
                     "standard_answers": [{"label": "Bio", "value": "x" * 5000}], "auto_answers": {"a": " 1 ", "b": "", "c": 2},
                     "learned_answers": [{"question": "Notice?", "answer": "Two months"}, {"question": "New?", "answer": "Yes"}],
                     "learned_loaded": ["Notice?"]})},
        {"name": "real_no_name", "profile": real, "qa": QA, "sent": edited(shown_real, identity__full_name="")},
        {"name": "real_bad_email", "profile": real, "qa": QA, "sent": edited(shown_real, identity__email="a@b")},
        {"name": "real_one_place", "profile": real, "qa": QA, "sent": edited(shown_real, identity__location="Berlin")},
        {"name": "real_bad_text", "profile": real, "qa": QA, "sent": edited(shown_real, identity__phone=["x"])},
        {"name": "real_bad_cv", "profile": real, "qa": QA, "sent": edited(shown_real, master_cv="/etc/passwd")},
        {"name": "real_bad_education", "profile": real, "qa": QA, "sent": edited(shown_real, education=[1])},
        {"name": "real_bad_list", "profile": real, "qa": QA, "sent": edited(shown_real, experience_summary="x")},
        {"name": "real_missing_cv_kept", "profile": real, "qa": QA, "sent": edited(shown_real, cvs__general__ai="/missing.pdf")},
    ]


def run() -> list[dict]:
    out = []
    with tempfile.TemporaryDirectory() as home:
        os.environ["HOME"] = home
        for f in FILES:
            p = Path(home) / f
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(b"%PDF-1.4")
        cv_dir = Path(home) / "cvs"
        for case in cases(home):
            entry = {k: v for k, v in case.items()}
            if case.get("about"):
                entry["result"] = {"ok": setup.about_you(case["profile"], case["qa"], cv_dir)}
                entry["list_cvs"] = setup.list_cvs(case["profile"], cv_dir)
                entry["problem"] = setup.setup_problem(case["profile"])
            else:
                try:
                    entry["result"] = {"ok": list(setup.save_about_you(case["profile"], case["qa"], case["sent"], cv_dir))}
                except ValueError as exc:
                    entry["result"] = {"error": str(exc)}
            out.append(entry)
        text = json.dumps(out, ensure_ascii=False).replace(home, "{HOME}")
    data = json.loads(text)
    for entry in data:
        ok = entry["result"].get("ok")
        for qa in ok[1:] if isinstance(ok, list) else []:
            for x in (qa or {}).get("learned_answers", []):
                if x.get("added_at", "").startswith("20") and x["added_at"] not in ("2026-01-01T00:00:00+00:00", "2026-01-02T00:00:00+00:00"):
                    x["added_at"] = "{NOW}"
    return {"files": FILES, "cases": data}


if __name__ == "__main__":
    (HERE / "setup.json").write_text(json.dumps(run(), indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print("wrote setup.json")
