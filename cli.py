#!/usr/bin/env python3
"""The command line: search for jobs, run the browser worker (Claude Code or Antigravity) and look at runs.

    python3 cli.py --help

It uses the same files as the web app (config/, data/) and the same AutoApplyManager. A lock file keeps
the CLI and the web app from using the browser at the same time.
"""

from __future__ import annotations

import argparse
from pathlib import Path
import sys
import time
from typing import Any, Callable

from core import engine as ai
from core.auto_applier import AutoApplyManager
from core.automation_config import read_automation_config
from core.db import JobDB, VALID_RUN_STATUSES
from core.harvester import harvest_all
from core.mcp_config import launch_login_browser, preflight_check
from core.setup import load_config, setup_problem, with_own_searches

ROOT_DIR = Path(__file__).resolve().parent
CONFIG_DIR = ROOT_DIR / "config"
DB_PATH = ROOT_DIR / "data" / "applications.db"


def load_json(name: str) -> dict[str, Any]:
    """A config file from config/ (created from its .example.json on a new installation)."""
    return load_config(CONFIG_DIR, name)


def get_automation_cfg(profile: dict[str, Any]) -> dict[str, Any]:
    """The automation settings: the profile's `automation` block, then config/automation.json."""
    return read_automation_config(profile, CONFIG_DIR)


def build_auto_manager(db: JobDB) -> AutoApplyManager:
    """The manager, reading the config files again on every use (no autopilot steps from the web app)."""
    return AutoApplyManager(
        root_dir=ROOT_DIR,
        db=db,
        profile_loader=lambda: load_json("profile.json"),
        qa_bank_loader=lambda: load_json("qa_bank.json"),
        automation_cfg_loader=lambda: get_automation_cfg(load_json("profile.json")),
        qa_bank_path=CONFIG_DIR / "qa_bank.json",
    )


def _print_runs_table(runs: list[dict[str, Any]]) -> None:
    if not runs:
        print("No automation runs found.")
        return
    hdr = f"{'ID':>4s}  {'STATUS':15s}  {'PORTAL':10s}  {'MODE':15s}  {'COMPANY':18s}  {'TITLE':32s}  {'INFO'}"
    print(hdr)
    print("-" * len(hdr))
    for r in runs:
        info = ""
        if r.get("question_needed"):
            info = f"Q: {r['question_needed'][:60]}"
        elif r.get("confirmation_text"):
            info = f"OK: {r['confirmation_text'][:60]}"
        elif r.get("error_message"):
            info = f"ERR: {r['error_message'][:60]}"
        shots = r.get("screenshots") or []
        if shots:
            info = f"{info} [{len(shots)} shot(s)]".strip()
        print(
            f"{int(r['id']):4d}  "
            f"{str(r.get('status') or ''):15s}  "
            f"{str(r.get('portal') or ''):10s}  "
            f"{str(r.get('mode') or ''):15s}  "
            f"{str(r.get('company') or '')[:18]:18s}  "
            f"{str(r.get('title') or '')[:32]:32s}  "
            f"{info}"
        )


def cmd_engine(args: argparse.Namespace) -> None:
    """Show the AI engine, or choose it (and the Antigravity model) and then show it."""
    if args.choice is not None or args.model is not None:
        choice = "" if args.choice in (None, "auto") else args.choice
        if args.choice is None:
            choice = str(get_automation_cfg(load_json("profile.json")).get("ai_engine") or "")
        try:
            ai.save_engine_choice(CONFIG_DIR, choice, args.model)
        except ValueError as exc:
            sys.exit(str(exc))
    status = ai.engine_status(get_automation_cfg(load_json("profile.json")))
    print(f"AI engine : {status['label']} ({status['path'] or 'not found in PATH'})")
    print(f"Chosen    : {status['chosen'] or 'automatic'}  installed: "
          + ", ".join(f"{ai.LABELS[e]} {'yes' if ok else 'no'}" for e, ok in status["installed"].items()))
    print(f"Model     : {status['model']}")
    if status["name"] == ai.ANTIGRAVITY:
        print(f"Signed in : {({True: 'yes', False: 'no', None: 'unknown'})[status['signed_in']]}")
    for w in status["warnings"]:
        print(f"  - {w}")


def cmd_preflight(db: JobDB) -> None:
    """Check everything the browser worker needs. Exits with 1 if something is missing."""
    profile = load_json("profile.json")
    cfg = get_automation_cfg(profile)
    preferred = str(cfg.get("preferred_browser") or "/usr/bin/brave")
    max_per_day = build_auto_manager(db).daily_cap()  # the limit auto-apply really uses
    pf = preflight_check(ROOT_DIR, profile, preferred_browser=preferred, automation_cfg=cfg)
    applied_today = db.count_automated_applied_today()
    paused = db.list_paused_runs()

    def _badge(ok: bool, warn: bool = False) -> str:
        if ok:
            return "[  OK  ]"
        return "[ WARN ]" if warn else "[ FAIL ]"

    bp = pf["browser_profile"]
    cvs = pf["cvs"]

    print("=== Application Optimizer · Auto-Applier Preflight ===")
    eng = pf["engine"]
    login = {True: ", signed in", False: ", NOT signed in", None: ""}[eng["signed_in"]]
    print(f"{_badge(eng['ok'])} AI engine         : {eng['label']} ({eng['path'] or 'not found in PATH'}{login}), model {eng['model']}")
    print(f"{_badge(pf['npx']['ok'])} npx (Playwright)  : {pf['npx']['path'] or 'Not found in PATH'}")
    print(f"{_badge(pf['browser']['ok'])} Browser Binary    : {pf['browser']['path'] or 'No Brave/Chromium found'}")
    cookie_state = "cookies saved" if bp["has_cookies"] else "no cookies yet (run browser-login)"
    lock_state = f"LOCKED ({bp['lock_reason']})" if bp["locked"] else "unlocked"
    print(f"{_badge(bp['has_cookies'] and not bp['locked'], warn=True)} Browser Profile   : {cookie_state} | {lock_state}")
    print(f"         Profile Dir       : {bp['path']}")
    print(f"{_badge(cvs['ok'])} CV PDFs           : {cvs['existing']}/{cvs['total']} present")
    if cvs["missing"]:
        for m in cvs["missing"]:
            print(f"         Missing CV        : {m}")
    cap_ok = applied_today < max_per_day
    print(f"{_badge(cap_ok, warn=not cap_ok)} Daily Auto Cap    : {applied_today} / {max_per_day} applied today")
    print(f"{_badge(len(paused) == 0, warn=True)} Paused Runs       : {len(paused)} waiting for attention")

    if pf["warnings"]:
        print("\nWarnings:")
        for w in pf["warnings"]:
            print(f"  - {w}")

    print("\nOverall Status:", "READY" if pf["ready"] else "NOT READY (resolve FAIL items above)")
    if not pf["ready"]:
        sys.exit(1)


def cmd_browser_login(args: argparse.Namespace) -> None:
    """Open the app's own browser profile so the user can sign in to the job sites once."""
    profile = load_json("profile.json")
    cfg = get_automation_cfg(profile)
    preferred = str(cfg.get("preferred_browser") or "/usr/bin/brave")
    urls = None
    if args.urls:
        urls = [u.strip() for chunk in args.urls for u in chunk.split(",") if u.strip()]
    res = launch_login_browser(ROOT_DIR, preferred_browser=preferred, urls=urls)
    if not res.get("ok"):
        print(f"ERROR: {res.get('error')}", file=sys.stderr)
        sys.exit(1)
    print("Launched persistent Login Browser:")
    print(f"  Browser     : {res.get('browser')}")
    print(f"  PID         : {res.get('pid')}")
    print(f"  Profile Dir : {res.get('profile_dir')}")
    print(f"  URLs        : {', '.join(res.get('urls') or [])}")
    print("\nNext steps:")
    print("  1. Sign in to LinkedIn and Kariyer.net inside the opened window.")
    print("  2. Close that browser window completely before running `discover`, `apply`, or `auto-apply`.")


def cmd_discover(args: argparse.Namespace, db: JobDB) -> None:
    """Search LinkedIn or Kariyer.net in the signed-in browser and store what it finds."""
    companies = load_json("companies.json")
    mgr = build_auto_manager(db)
    portal = args.portal.strip().lower()
    query_url = (args.url or "").strip()
    query_name = (args.name or "").strip()

    if portal == "kariyer" and not query_url:
        presets = companies.get("kariyer_queries") or []
        if presets:
            idx = args.query_index
            if idx < 0 or idx >= len(presets):
                print(
                    f"ERROR: --query-index {idx} out of range (0..{len(presets) - 1}). Available presets:",
                    file=sys.stderr,
                )
                for i, p in enumerate(presets):
                    print(f"  [{i}] {p.get('name')} -> {p.get('url')}", file=sys.stderr)
                sys.exit(1)
            chosen = presets[idx]
            query_url = str(chosen.get("url") or "")
            if not query_name:
                query_name = str(chosen.get("name") or "")

    print(f"Starting {portal} discovery via {args.engine} (max_jobs={args.max_jobs})...")
    if query_name:
        print(f"  Query : {query_name}")
    if query_url:
        print(f"  URL   : {query_url}")

    res = mgr.discover_portal_sync(
        portal=portal,
        query_url=query_url,
        query_name=query_name,
        max_jobs=args.max_jobs,
        engine=args.engine,
    )

    status = res.get("status", "failed")
    if status in ("paused_login", "paused_captcha"):
        print(f"\n[PAUSED: {status}] {res.get('error')}")
        if status == "paused_login":
            print("Action: Run `python3 cli.py browser-login`, sign in, close the window, then re-run `discover`.")
        else:
            print("Action: Complete the CAPTCHA/verification manually in the browser, then retry later.")
        sys.exit(2)

    if not res.get("ok"):
        print(f"\nERROR ({status}): {res.get('error')}", file=sys.stderr)
        sys.exit(1)

    jobs = res.get("jobs") or []
    print(f"\nDiscovery complete: {len(jobs)} engineering roles | inserted={res['inserted']} updated={res['updated']}")
    for j in jobs:
        cv_name = Path(j["cv_path"]).name if j.get("cv_path") else "-"
        print(f"  [{j['score']:3d}] ({j['track']:9s}) {j['company'][:18]:18s} | {j['title'][:42]:42s} | {cv_name}")


def cmd_apply(args: argparse.Namespace, db: JobDB) -> None:
    """Apply to one job and follow it until it ends. Ctrl+C stops the worker."""
    problem = setup_problem(load_json("profile.json"))
    if problem:
        print(f"ERROR: {problem} Run `python3 app.py` and open the page.", file=sys.stderr)
        sys.exit(1)
    mgr = build_auto_manager(db)
    job = db.get_job(args.job_id)
    if not job:
        print(f"ERROR: Job ID {args.job_id} not found.", file=sys.stderr)
        sys.exit(1)

    print(f"Launching Claude Computer-Use Auto-Apply for Job #{job['id']}: {job['company']} — {job['title']}")
    print(f"  Mode   : {args.mode}")
    print(f"  Engine : {args.engine}")
    if args.cv:
        print(f"  CV     : {args.cv}")

    res = mgr.apply_single_async(
        job_id=args.job_id,
        mode=args.mode,
        cv_override=args.cv,
        engine=args.engine,
    )
    if not res.get("ok"):
        print(f"ERROR: {res.get('error')}", file=sys.stderr)
        sys.exit(1)

    run_id = int(res["run_id"])
    print(f"  Run ID : #{run_id} (CV: {res.get('cv_used')})")

    last_event = ""
    try:
        while True:
            st = mgr.get_status()
            ev = st.get("last_event") or ""
            if ev != last_event:
                print(f"  {ev}", flush=True)
                last_event = ev
            if not st.get("apply_running"):
                break
            time.sleep(1.5)
    except KeyboardInterrupt:
        print("\nInterrupted! Stopping active browser worker...", flush=True)
        mgr.stop_queue(force=True)
        time.sleep(1.0)

    run = db.get_run(run_id)
    if not run:
        print(f"Run #{run_id} finished.")
        return

    print("\n=== Run Summary ===")
    print(f"  Run ID : #{run['id']}")
    print(f"  Status : {run['status']}")
    print(f"  Portal : {run['portal']}")
    print(f"  CV Used: {run['cv_used']}")
    if run.get("confirmation_text"):
        print(f"  Confirm: {run['confirmation_text']}")
    if run.get("error_message"):
        print(f"  Error  : {run['error_message']}")
    if run.get("question_needed"):
        print(f"  Question Needed:\n    {run['question_needed']}")
        print("  -> Answer & resume via the Web Dashboard (`http://127.0.0.1:8787` -> Auto-Apply).")
    shots = run.get("screenshots") or []
    if shots:
        print(f"  Screenshots ({len(shots)}):")
        for s in shots:
            print(f"    - {s}")


def cmd_auto_apply(args: argparse.Namespace, db: JobDB) -> None:
    """Apply to the best matching jobs one after another. Ctrl+C once stops after the current job, twice at once."""
    problem = setup_problem(load_json("profile.json"))
    if problem:
        print(f"ERROR: {problem} Run `python3 app.py` and open the page.", file=sys.stderr)
        sys.exit(1)
    mgr = build_auto_manager(db)
    raw_sources = (args.sources or "all").strip().lower()
    sources = None if raw_sources in ("", "all") else [s.strip() for s in raw_sources.split(",") if s.strip()]

    existing_runs = db.list_runs(limit=1)
    before_max_id = int(existing_runs[0]["id"]) if existing_runs else 0

    res = mgr.start_queue(
        mode=args.mode,
        sources=sources,
        min_score=args.min_score,
        max_count=args.max_count,
        only_shortlisted=args.shortlisted_only,
        cooldown_min=args.cooldown_min,
        cooldown_max=args.cooldown_max,
        engine=args.engine,
        cv_override=args.cv,
    )
    if not res.get("ok"):
        print(f"ERROR: {res.get('error')}", file=sys.stderr)
        sys.exit(1)

    print(
        f"Autopilot queue started: {res['queued']} job(s) | mode={res['mode']} | "
        f"engine={res['engine']} | min_score={args.min_score}"
    )
    print("Press Ctrl+C once for graceful stop (finishes active step), twice to force-kill.\n")

    last_event = ""
    sigint_count = 0
    while True:
        try:
            st = mgr.get_status()
            ev = st.get("last_event") or ""
            if ev != last_event:
                progress = f"[{st.get('processed_in_batch', 0)}/{st.get('max_in_batch', 0)}]"
                print(f"{progress} {ev}", flush=True)
                last_event = ev
            if not st.get("apply_running"):
                break
            time.sleep(2.0)
        except KeyboardInterrupt:
            sigint_count += 1
            if sigint_count == 1:
                print("\n[Ctrl+C] Graceful stop requested (press Ctrl+C again to force stop)...", flush=True)
                mgr.stop_queue(force=False)
            else:
                print("\n[Ctrl+C] Force stopping active browser worker...", flush=True)
                mgr.stop_queue(force=True)
                time.sleep(1.0)
                break

    batch_runs = [r for r in db.list_runs(limit=max(50, args.max_count + 10)) if int(r["id"]) > before_max_id]
    batch_runs.reverse()
    print("\n=== Autopilot Batch Summary ===")
    _print_runs_table(batch_runs)
    st_final = mgr.get_status()
    print(f"\nApplied today: {st_final['applied_today']} / {st_final['max_per_day']} | Paused runs: {len(st_final['paused_runs'])}")


def cmd_runs(args: argparse.Namespace, db: JobDB) -> None:
    """List recent runs."""
    st_filter = (args.status or "all").strip().lower()
    if st_filter == "paused":
        runs = db.list_paused_runs()[: args.limit]
    else:
        if st_filter != "all" and st_filter not in VALID_RUN_STATUSES:
            print(
                f"ERROR: Invalid status '{st_filter}'. Use 'all', 'paused', or one of: {', '.join(VALID_RUN_STATUSES)}",
                file=sys.stderr,
            )
            sys.exit(1)
        runs = db.list_runs(status="" if st_filter == "all" else st_filter, limit=args.limit)
    _print_runs_table(runs)


def cmd_harvest(args: argparse.Namespace, db: JobDB) -> None:
    """Search every configured source (no browser needed) and store the matches."""
    profile = load_json("profile.json")
    companies = with_own_searches(load_json("companies.json"), profile)
    res = harvest_all(companies, profile, mode=args.mode, min_score=args.min_score)
    up = db.upsert_jobs(res["jobs"])
    print(f"Harvested {res['count']} matching jobs | inserted={up['inserted']} updated={up['updated']}")
    if res["errors"]:
        print("Errors:", res["errors"])
    print("Stats:", db.stats())


def cmd_top(args: argparse.Namespace, db: JobDB) -> None:
    """Print the best-scoring jobs."""
    for j in db.list_jobs(region=args.region, track=args.track, limit=args.limit):
        cv_name = Path(j["cv_path"]).name if j["cv_path"] else "-"
        print(f"#{j['id']:4d} [{j['score']:3d}] ({j['track']:9s}) {j['company'][:16]:16s} | {j['title'][:44]:44s} | {j['location'][:22]:22s} | {cv_name}")


def cmd_export(args: argparse.Namespace, db: JobDB) -> None:
    """Write the job tracker to data/applications_export.csv."""
    out = ROOT_DIR / "data" / "applications_export.csv"
    out.write_text(db.export_csv(), encoding="utf-8")
    print(f"Exported to {out}")


def cmd_clear_history(args: argparse.Namespace, db: JobDB) -> None:
    """Delete finished run records and their screenshots."""
    print(f"Removed {build_auto_manager(db).clear_history()} run record(s).")


# Every command except `engine`, which needs no database.
COMMANDS: dict[str, Callable[[argparse.Namespace, JobDB], None]] = {
    "harvest": cmd_harvest,
    "top": cmd_top,
    "export": cmd_export,
    "preflight": lambda args, db: cmd_preflight(db),
    "browser-login": lambda args, db: cmd_browser_login(args),
    "discover": cmd_discover,
    "apply": cmd_apply,
    "auto-apply": cmd_auto_apply,
    "runs": cmd_runs,
    "clear-history": cmd_clear_history,
}


def main() -> None:
    """Parse the command line and run the command."""
    parser = argparse.ArgumentParser(description="Application Optimizer CLI")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_harv = sub.add_parser("harvest", help="Harvest open roles (all, TR, NATO, linkedin, ats, public)")
    p_harv.add_argument("--min-score", type=int, default=38)
    p_harv.add_argument("--mode", default="all", help="all, TR, NATO, linkedin, ats, public")

    p_top = sub.add_parser("top", help="Show top scored jobs")
    p_top.add_argument("--limit", type=int, default=20)
    p_top.add_argument("--region", default="all")
    p_top.add_argument("--track", default="all")

    sub.add_parser("export", help="Export tracker to data/applications_export.csv")

    sub.add_parser("preflight", help="Check the AI engine, npx, browser, profile cookies, CVs, and daily cap")

    p_engine = sub.add_parser("engine", help="Show or choose the AI engine: claude, antigravity or auto")
    p_engine.add_argument("choice", nargs="?", choices=["claude", "antigravity", "auto"])
    p_engine.add_argument("--model", default=None, help="Antigravity model (from `agy models`); empty for the default")

    p_login = sub.add_parser("browser-login", help="Launch persistent Brave/Chromium window to log into portals once")
    p_login.add_argument("--urls", nargs="*", help="Optional custom URLs (defaults to LinkedIn + Kariyer.net)")

    p_disc = sub.add_parser("discover", help="Discover jobs via the logged-in browser session (Kariyer.net / LinkedIn)")
    p_disc.add_argument("--portal", choices=["kariyer", "linkedin"], default="kariyer")
    p_disc.add_argument("--query-index", type=int, default=0, help="Preset index from config/companies.json kariyer_queries")
    p_disc.add_argument("--url", default="", help="Custom search results URL")
    p_disc.add_argument("--name", default="", help="Custom label for the discovery query")
    p_disc.add_argument("--max-jobs", type=int, default=15)
    p_disc.add_argument("--engine", choices=["playwright_mcp", "chrome"], default="playwright_mcp")

    p_apply = sub.add_parser("apply", help="Apply to a single job through the browser worker")
    p_apply.add_argument("--job-id", type=int, required=True)
    p_apply.add_argument("--mode", choices=["draft_and_pause", "auto_submit"], default="draft_and_pause")
    p_apply.add_argument("--cv", default="", help="Optional path to specific CV PDF override")
    p_apply.add_argument("--engine", choices=["playwright_mcp", "chrome"], default="playwright_mcp")

    p_auto = sub.add_parser("auto-apply", help="Run background autopilot queue across matching jobs")
    p_auto.add_argument("--mode", choices=["draft_and_pause", "auto_submit"], default="auto_submit")
    p_auto.add_argument("--sources", default="all", help="all or comma-separated: linkedin,kariyer,ats,baykar")
    p_auto.add_argument("--min-score", type=int, default=65)
    p_auto.add_argument("--max", dest="max_count", type=int, default=10, help="Max jobs in this batch")
    p_auto.add_argument("--shortlisted-only", action="store_true")
    p_auto.add_argument("--cooldown-min", type=int, default=35)
    p_auto.add_argument("--cooldown-max", type=int, default=65)
    p_auto.add_argument("--engine", choices=["playwright_mcp", "chrome"], default="playwright_mcp")
    p_auto.add_argument("--cv", default="", help="Optional CV PDF override for all queued jobs")

    p_runs = sub.add_parser("runs", help="List recent automation runs")
    p_runs.add_argument("--status", default="all", help="all, paused, or a specific run status")
    p_runs.add_argument("--limit", type=int, default=20)

    sub.add_parser("clear-history", help="Delete finished run records and their screenshots")

    args = parser.parse_args()
    ai.set_config_source(lambda: get_automation_cfg(load_json("profile.json")))
    if args.cmd == "engine":
        cmd_engine(args)
        return
    db = JobDB(DB_PATH)

    COMMANDS[args.cmd](args, db)


if __name__ == "__main__":
    main()
