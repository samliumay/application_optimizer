//! The subcommands (`cmd_*` of cli.py). Output lines and exit codes are cli.py's: what Python prints
//! to stdout goes to `out`, what it prints to `sys.stderr` goes to `err`, `sys.exit(1)` / `sys.exit(2)`
//! are the exit codes 1 and 2 (an uncaught error is 1 too, as a Python traceback would be).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde_json::Value;

use giga_autopilot::manager::{ApplyRequest, AutoApplyManager, DiscoverRequest, ManagerDeps, QueueRequest};
use giga_autopilot::worker::Worker;
use giga_core::automation_config::{AutomationConfig, read_automation_config};
use giga_core::childenv::ChildEnv;
use giga_core::config::{Companies, Profile, QaBank, load_config};
use giga_core::db::JobDb;
use giga_core::models::{Run, VALID_RUN_STATUSES};
use giga_core::paths::{HOME_ENV, Root};
use giga_core::pyjson::{py_repr, py_str, truthy};
use giga_core::text::{py_strip, take_chars};
use giga_engine::agy::GuardCommand;
use giga_engine::choice::save_engine_choice;
use giga_engine::host::{Host, SystemHost};
use giga_engine::{Toolbox, normalize};
use giga_jobs::harvester::{Fetch, HttpFetch, harvest_all};
use giga_jobs::setup::{setup_problem, with_own_searches};

use crate::cli::{BrowserEngine, Cli, Command, EngineChoice, Mode};

/// What the commands use from the outside, so tests can run them on a temporary root with fakes.
pub struct Ctx {
    pub root: Root,
    pub env: ChildEnv,
    pub tools: Toolbox,
    pub host: Arc<dyn Host>,
    pub fetch: Arc<dyn Fetch>,
    pub guard: GuardCommand,
    /// `None`: the real engines. Tests give a fake worker.
    pub worker: Option<Arc<dyn Worker>>,
    /// Ctrl+C presses seen so far (Python's `KeyboardInterrupt`); only `apply` and `auto-apply` listen.
    pub interrupts: Arc<AtomicUsize>,
    /// Install the Ctrl+C listener (off in tests).
    pub listen_for_ctrl_c: bool,
}

impl Ctx {
    /// The real computer, for a root.
    pub fn system(root: Root) -> anyhow::Result<Self> {
        let env = ChildEnv::from_process();
        let tools = Toolbox::new(env.clone());
        let guard = GuardCommand::current_exe()?;
        let host = Arc::new(SystemHost::new(tools.clone(), guard.clone()));
        Ok(Self {
            root,
            env,
            tools,
            host,
            fetch: Arc::new(HttpFetch),
            guard,
            worker: None,
            interrupts: Arc::new(AtomicUsize::new(0)),
            listen_for_ctrl_c: true,
        })
    }

    /// `load_json(name)`: a config file (created from its example on a new installation).
    fn load(&self, name: &str) -> anyhow::Result<Value> {
        Ok(load_config(&self.root.config_dir(), name)?)
    }

    fn profile(&self) -> anyhow::Result<Profile> {
        Ok(Profile::from_value(self.load("profile.json")?))
    }

    /// `get_automation_cfg(profile)`.
    fn automation_cfg(&self, profile: &Profile) -> AutomationConfig {
        read_automation_config(profile, &self.root.config_dir())
    }

    fn db(&self) -> anyhow::Result<JobDb> {
        Ok(JobDb::open(&self.root.db_path())?)
    }

    /// `build_auto_manager(db)`: the manager, reading the config files again on every use (no
    /// autopilot steps from the web app).
    fn manager(&self, db: &JobDb) -> anyhow::Result<Arc<AutoApplyManager>> {
        let profile_of = |dir: PathBuf| {
            move || {
                load_config(&dir, "profile.json").map(Profile::from_value).unwrap_or_else(|e| {
                    tracing::warn!("profile.json: {e}");
                    Profile::default()
                })
            }
        };
        let dir = self.root.config_dir();
        let profile = profile_of(dir.clone());
        let cfg_profile = profile_of(dir.clone());
        let qa_dir = dir.clone();
        let deps = ManagerDeps {
            root: self.root.clone(),
            db: db.clone(),
            profile: Arc::new(profile),
            qa_bank: Arc::new(move || {
                load_config(&qa_dir, "qa_bank.json").map(QaBank::from_value).unwrap_or_else(|e| {
                    tracing::warn!("qa_bank.json: {e}");
                    QaBank::default()
                })
            }),
            automation_cfg: Arc::new(move || read_automation_config(&cfg_profile(), &dir)),
            qa_bank_path: self.root.config_file("qa_bank.json"),
            harvester: None,
            discover_queries: None,
            nato_preparer: None,
            setup_check: None,
            host: self.host.clone(),
            worker: self.worker.clone(),
            tools: self.tools.clone(),
            guard: self.guard.clone(),
            uniform: Arc::new(uniform),
        };
        Ok(AutoApplyManager::new(deps)?)
    }

    /// Waits `secs`, returning early on a new Ctrl+C (Python's `time.sleep` is interrupted at once).
    fn sleep(&self, secs: f64, seen: usize) {
        let end = Instant::now() + Duration::from_secs_f64(secs);
        while Instant::now() < end && self.interrupts.load(Ordering::SeqCst) == seen {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Counts Ctrl+C presses from now on instead of ending the process.
    fn listen(&self) {
        if !self.listen_for_ctrl_c {
            return;
        }
        let counter = self.interrupts.clone();
        let started = std::thread::Builder::new().name("giga-ctrl-c".into()).spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            runtime.block_on(async move {
                while tokio::signal::ctrl_c().await.is_ok() {
                    counter.fetch_add(1, Ordering::SeqCst);
                }
            });
        });
        if let Err(e) = started {
            tracing::warn!("Ctrl+C listener: {e}");
        }
    }
}

/// `random.uniform(a, b)` from the system's random source (the cool-downs between applications).
fn uniform(a: f64, b: f64) -> f64 {
    let mut bytes = [0u8; 8];
    let fraction = match getrandom::fill(&mut bytes) {
        Ok(()) => (u64::from_le_bytes(bytes) >> 11) as f64 / (1u64 << 53) as f64,
        Err(_) => 0.5,
    };
    a + (b - a) * fraction
}

/// The root folder: `--root`, else `APPLICATION_OPTIMIZER_HOME`, else the current folder if it looks
/// like one, else the checkout the binary was built in (`rust/target/...` inside a clone).
pub fn find_root(given: Option<PathBuf>) -> anyhow::Result<Root> {
    if let Some(dir) = given {
        return Ok(Root::new(dir));
    }
    if let Some(dir) = std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()) {
        return Ok(Root::new(PathBuf::from(dir)));
    }
    if let Ok(cwd) = std::env::current_dir()
        && Root::looks_like_root(&cwd)
    {
        return Ok(Root::new(cwd));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(found) = exe.ancestors().skip(1).find(|d| Root::looks_like_root(d))
    {
        return Ok(Root::new(found));
    }
    bail!(
        "no app folder found (one with config/ and data/). Run giga in that folder, set {HOME_ENV}, or pass --root DIR."
    )
}

/// The secret from `APPLICATION_OPTIMIZER_TOKEN`, trimmed; `None` when it is unset or blank
/// (`environ.pop(ENV_VAR, "").strip()`). A secret that is too short is refused when the server starts.
pub fn desktop_token_from_env(value: Option<std::ffi::OsString>) -> Option<String> {
    let token = value?.to_string_lossy().trim().to_string();
    (!token.is_empty()).then_some(token)
}

/// Runs one subcommand of the real command line.
pub fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let root = find_root(cli.root)?;
    if let Command::Serve { host, port, static_dir } = cli.cmd {
        let mut config = giga_server::ServerConfig::new(root);
        config.host = host;
        config.port = port;
        config.static_dir = static_dir;
        // `DesktopAuth.from_env()`: a launcher that starts the server with a secret in
        // APPLICATION_OPTIMIZER_TOKEN gets it checked, as with `python3 app.py`. Children never see
        // the variable (ChildEnv drops it).
        config.desktop_token = desktop_token_from_env(std::env::var_os(giga_core::childenv::TOKEN_ENV));
        giga_server::run_until_signal(config)?;
        return Ok(ExitCode::SUCCESS);
    }
    let ctx = Ctx::system(root)?;
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    let code = run_with(cli.cmd, &ctx, &mut out, &mut err)?;
    Ok(ExitCode::from(code))
}

/// Runs a subcommand (not `serve`) and returns its exit code.
pub fn run_with(cmd: Command, ctx: &Ctx, out: &mut dyn Write, err: &mut dyn Write) -> anyhow::Result<u8> {
    match cmd {
        Command::Serve { .. } => bail!("serve is started by run()"),
        Command::Engine { choice, model } => cmd_engine(ctx, choice, model, out, err),
        other => {
            let db = ctx.db()?;
            match other {
                Command::Harvest { min_score, mode } => cmd_harvest(ctx, &db, &mode, min_score, out),
                Command::Top { limit, region, track } => cmd_top(&db, limit, &region, &track, out),
                Command::Export => cmd_export(ctx, &db, out),
                Command::Preflight => cmd_preflight(ctx, &db, out),
                Command::BrowserLogin { urls } => cmd_browser_login(ctx, urls, out, err),
                Command::Discover { portal, query_index, url, name, max_jobs, engine } => {
                    let portal = match portal {
                        crate::cli::Portal::Kariyer => "kariyer",
                        crate::cli::Portal::Linkedin => "linkedin",
                    };
                    let search = Search { portal, query_index, url, name, max_jobs, engine: engine_name(engine) };
                    cmd_discover(ctx, &db, &search, out, err)
                }
                Command::Apply { job_id, mode, cv, engine } => {
                    cmd_apply(ctx, &db, job_id, mode_name(mode), &cv, engine_name(engine), out, err)
                }
                Command::AutoApply {
                    mode,
                    sources,
                    min_score,
                    max_count,
                    shortlisted_only,
                    cooldown_min,
                    cooldown_max,
                    engine,
                    cv,
                } => {
                    let request = QueueRequest {
                        mode: mode_name(mode).into(),
                        sources: None,
                        min_score,
                        max_count,
                        only_shortlisted: shortlisted_only,
                        cooldown_min: Some(cooldown_min),
                        cooldown_max: Some(cooldown_max),
                        engine: engine_name(engine).into(),
                        cv_override: cv,
                    };
                    cmd_auto_apply(ctx, &db, request, &sources, out, err)
                }
                Command::Runs { status, limit } => cmd_runs(&db, &status, limit, out, err),
                Command::ClearHistory => {
                    writeln!(out, "Removed {} run record(s).", ctx.manager(&db)?.clear_history(false))?;
                    Ok(0)
                }
                Command::ImportHistory { old_db } => cmd_import_history(&db, &old_db, out, err),
                Command::QueuePreview { limit } => cmd_queue_preview(ctx, &db, limit, out),
                Command::Serve { .. } | Command::Engine { .. } => unreachable!("handled above"),
            }
        }
    }
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::DraftAndPause => "draft_and_pause",
        Mode::AutoSubmit => "auto_submit",
    }
}

fn engine_name(engine: BrowserEngine) -> &'static str {
    match engine {
        BrowserEngine::PlaywrightMcp => "playwright_mcp",
        BrowserEngine::Chrome => "chrome",
    }
}

/// `str(d.get(key))`: Python prints `None` for a missing key.
fn get_str(map: &serde_json::Map<String, Value>, key: &str) -> String {
    map.get(key).map(py_str).unwrap_or_else(|| "None".into())
}

/// `Path(p).name if p else "-"`.
fn cv_name(path: &str) -> String {
    if path.is_empty() {
        "-".into()
    } else {
        Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

/// `_print_runs_table(runs)`.
pub fn print_runs_table(runs: &[Run], out: &mut dyn Write) -> std::io::Result<()> {
    if runs.is_empty() {
        return writeln!(out, "No automation runs found.");
    }
    let hdr = format!(
        "{:>4}  {:<15}  {:<10}  {:<15}  {:<18}  {:<32}  {}",
        "ID", "STATUS", "PORTAL", "MODE", "COMPANY", "TITLE", "INFO"
    );
    writeln!(out, "{hdr}")?;
    writeln!(out, "{}", "-".repeat(hdr.chars().count()))?;
    for r in runs {
        let mut info = if !r.question_needed.is_empty() {
            format!("Q: {}", take_chars(&r.question_needed, 60))
        } else if !r.confirmation_text.is_empty() {
            format!("OK: {}", take_chars(&r.confirmation_text, 60))
        } else if !r.error_message.is_empty() {
            format!("ERR: {}", take_chars(&r.error_message, 60))
        } else {
            String::new()
        };
        if !r.screenshots.is_empty() {
            info = py_strip(&format!("{info} [{} shot(s)]", r.screenshots.len())).to_string();
        }
        let company = r.company.clone().unwrap_or_default();
        let title = r.title.clone().unwrap_or_default();
        writeln!(
            out,
            "{:>4}  {:<15}  {:<10}  {:<15}  {:<18}  {:<32}  {info}",
            r.id,
            r.status,
            r.portal,
            r.mode,
            take_chars(&company, 18),
            take_chars(&title, 32),
        )?;
    }
    Ok(())
}

/// `cmd_engine`: show the AI engine, or choose it (and the Antigravity model) and then show it.
fn cmd_engine(
    ctx: &Ctx,
    choice: Option<EngineChoice>,
    model: Option<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> anyhow::Result<u8> {
    if choice.is_some() || model.is_some() {
        let chosen = match choice {
            None => {
                let cfg = ctx.automation_cfg(&ctx.profile()?);
                cfg.get("ai_engine").filter(|v| truthy(v)).map(py_str).unwrap_or_default()
            }
            Some(EngineChoice::Auto) => String::new(),
            Some(EngineChoice::Claude) => "claude".into(),
            Some(EngineChoice::Antigravity) => "antigravity".into(),
        };
        let model = model.map(Value::String);
        match save_engine_choice(&ctx.root.config_dir(), Some(&Value::String(chosen)), model.as_ref()) {
            Ok(_) => {}
            Err(giga_core::Error::Value(message)) => {
                writeln!(err, "{message}")?; // sys.exit(str(exc))
                return Ok(1);
            }
            Err(other) => return Err(other.into()),
        }
    }
    let status = ctx.host.engine_status(&ctx.automation_cfg(&ctx.profile()?), true);
    let path = if status.path.is_empty() { "not found in PATH" } else { status.path.as_str() };
    writeln!(out, "AI engine : {} ({path})", status.label)?;
    let installed: Vec<String> = status
        .installed
        .iter()
        .map(|(e, ok)| {
            let label = normalize(e).map(|x| x.label().to_string()).unwrap_or_else(|| e.clone());
            format!("{label} {}", if *ok { "yes" } else { "no" })
        })
        .collect();
    let chosen = if status.chosen.is_empty() { "automatic" } else { status.chosen.as_str() };
    writeln!(out, "Chosen    : {chosen}  installed: {}", installed.join(", "))?;
    writeln!(out, "Model     : {}", status.model)?;
    if status.name == "antigravity" {
        let signed = match status.signed_in {
            Some(true) => "yes",
            Some(false) => "no",
            None => "unknown",
        };
        writeln!(out, "Signed in : {signed}")?;
    }
    for w in &status.warnings {
        writeln!(out, "  - {w}")?;
    }
    Ok(0)
}

fn badge(ok: bool, warn: bool) -> &'static str {
    if ok {
        "[  OK  ]"
    } else if warn {
        "[ WARN ]"
    } else {
        "[ FAIL ]"
    }
}

/// `cmd_preflight`: check everything the browser worker needs. Exit 1 if something is missing.
fn cmd_preflight(ctx: &Ctx, db: &JobDb, out: &mut dyn Write) -> anyhow::Result<u8> {
    let profile = ctx.profile()?;
    let cfg = ctx.automation_cfg(&profile);
    let preferred = cfg.text_or("preferred_browser", "/usr/bin/brave");
    let max_per_day = ctx.manager(db)?.daily_cap(); // the limit auto-apply really uses
    let pf = ctx.host.preflight(&ctx.root, &profile, &preferred, &cfg);
    let applied_today = db.count_automated_applied_today()?;
    let paused = db.list_paused_runs()?;
    let (bp, cvs, eng) = (&pf.browser_profile, &pf.cvs, &pf.engine);

    writeln!(out, "=== Application Optimizer · Auto-Applier Preflight ===")?;
    let login = match eng.signed_in {
        Some(true) => ", signed in",
        Some(false) => ", NOT signed in",
        None => "",
    };
    let eng_path = if eng.path.is_empty() { "not found in PATH" } else { eng.path.as_str() };
    writeln!(
        out,
        "{} AI engine         : {} ({eng_path}{login}), model {}",
        badge(eng.ok, false),
        eng.label,
        eng.model
    )?;
    let npx = if pf.npx.path.is_empty() { "Not found in PATH" } else { pf.npx.path.as_str() };
    writeln!(out, "{} npx (Playwright)  : {npx}", badge(pf.npx.ok, false))?;
    let browser = if pf.browser.path.is_empty() { "No Brave/Chromium found" } else { pf.browser.path.as_str() };
    writeln!(out, "{} Browser Binary    : {browser}", badge(pf.browser.ok, false))?;
    let cookie_state = if bp.has_cookies { "cookies saved" } else { "no cookies yet (run browser-login)" };
    let lock_state = if bp.locked { format!("LOCKED ({})", bp.lock_reason) } else { "unlocked".into() };
    writeln!(out, "{} Browser Profile   : {cookie_state} | {lock_state}", badge(bp.has_cookies && !bp.locked, true))?;
    writeln!(out, "         Profile Dir       : {}", bp.path)?;
    writeln!(out, "{} CV PDFs           : {}/{} present", badge(cvs.ok, false), cvs.existing, cvs.total)?;
    for m in &cvs.missing {
        writeln!(out, "         Missing CV        : {m}")?;
    }
    let cap_ok = applied_today < max_per_day;
    writeln!(out, "{} Daily Auto Cap    : {applied_today} / {max_per_day} applied today", badge(cap_ok, !cap_ok))?;
    writeln!(out, "{} Paused Runs       : {} waiting for attention", badge(paused.is_empty(), true), paused.len())?;
    if !pf.warnings.is_empty() {
        writeln!(out, "\nWarnings:")?;
        for w in &pf.warnings {
            writeln!(out, "  - {w}")?;
        }
    }
    let overall = if pf.ready { "READY" } else { "NOT READY (resolve FAIL items above)" };
    writeln!(out, "\nOverall Status: {overall}")?;
    Ok(if pf.ready { 0 } else { 1 })
}

/// `cmd_browser_login`: open the app's own browser profile so the user can sign in once.
fn cmd_browser_login(
    ctx: &Ctx,
    urls: Option<Vec<String>>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> anyhow::Result<u8> {
    let cfg = ctx.automation_cfg(&ctx.profile()?);
    let preferred = cfg.text_or("preferred_browser", "/usr/bin/brave");
    let urls: Option<Vec<Value>> = urls.filter(|u| !u.is_empty()).map(|chunks| {
        chunks
            .iter()
            .flat_map(|chunk| chunk.split(','))
            .map(py_strip)
            .filter(|u| !u.is_empty())
            .map(|u| Value::String(u.to_string()))
            .collect()
    });
    let res = giga_engine::mcp::launch_login_browser(&ctx.tools, &ctx.root, &preferred, urls.as_deref());
    if !res.get("ok").is_some_and(truthy) {
        writeln!(err, "ERROR: {}", get_str(&res, "error"))?;
        return Ok(1);
    }
    let opened: Vec<String> =
        res.get("urls").and_then(Value::as_array).map(|l| l.iter().map(py_str).collect()).unwrap_or_default();
    writeln!(out, "Launched persistent Login Browser:")?;
    writeln!(out, "  Browser     : {}", get_str(&res, "browser"))?;
    writeln!(out, "  PID         : {}", get_str(&res, "pid"))?;
    writeln!(out, "  Profile Dir : {}", get_str(&res, "profile_dir"))?;
    writeln!(out, "  URLs        : {}", opened.join(", "))?;
    writeln!(out, "\nNext steps:")?;
    writeln!(out, "  1. Sign in to LinkedIn and Kariyer.net inside the opened window.")?;
    writeln!(out, "  2. Close that browser window completely before running `discover`, `apply`, or `auto-apply`.")?;
    Ok(0)
}

/// The arguments of `discover`.
pub struct Search {
    pub portal: &'static str,
    pub query_index: i64,
    pub url: String,
    pub name: String,
    pub max_jobs: i64,
    pub engine: &'static str,
}

/// `cmd_discover`: search LinkedIn or Kariyer.net in the signed-in browser and store what it finds.
fn cmd_discover(ctx: &Ctx, db: &JobDb, s: &Search, out: &mut dyn Write, err: &mut dyn Write) -> anyhow::Result<u8> {
    let companies = Companies::from_value(ctx.load("companies.json")?);
    let mgr = ctx.manager(db)?;
    let mut query_url = py_strip(&s.url).to_string();
    let mut query_name = py_strip(&s.name).to_string();
    if s.portal == "kariyer" && query_url.is_empty() {
        let presets = companies.sources("kariyer_queries");
        if !presets.is_empty() {
            let idx = s.query_index;
            if idx < 0 || idx >= presets.len() as i64 {
                writeln!(
                    err,
                    "ERROR: --query-index {idx} out of range (0..{}). Available presets:",
                    presets.len() as i64 - 1
                )?;
                for (i, p) in presets.iter().enumerate() {
                    let field = |k: &str| p.get(k).map(py_str).unwrap_or_else(|| "None".into());
                    writeln!(err, "  [{i}] {} -> {}", field("name"), field("url"))?;
                }
                return Ok(1);
            }
            let chosen = &presets[idx as usize];
            query_url = giga_core::pyjson::str_or_empty(chosen.get("url"));
            if query_name.is_empty() {
                query_name = giga_core::pyjson::str_or_empty(chosen.get("name"));
            }
        }
    }
    writeln!(out, "Starting {} discovery via {} (max_jobs={})...", s.portal, s.engine, s.max_jobs)?;
    if !query_name.is_empty() {
        writeln!(out, "  Query : {query_name}")?;
    }
    if !query_url.is_empty() {
        writeln!(out, "  URL   : {query_url}")?;
    }
    out.flush()?;
    let res = mgr.discover_portal_sync(&DiscoverRequest {
        portal: s.portal.into(),
        query_url,
        query_name,
        max_jobs: s.max_jobs,
        engine: s.engine.into(),
    });
    let status = res.get("status").map(py_str).unwrap_or_else(|| "failed".into());
    if status == "paused_login" || status == "paused_captcha" {
        writeln!(out, "\n[PAUSED: {status}] {}", get_str(&res, "error"))?;
        if status == "paused_login" {
            writeln!(out, "Action: Run `giga browser-login`, sign in, close the window, then re-run `discover`.")?;
        } else {
            writeln!(out, "Action: Complete the CAPTCHA/verification manually in the browser, then retry later.")?;
        }
        return Ok(2);
    }
    if !res.get("ok").is_some_and(truthy) {
        writeln!(err, "\nERROR ({status}): {}", get_str(&res, "error"))?;
        return Ok(1);
    }
    let jobs: Vec<Value> = res.get("jobs").and_then(Value::as_array).cloned().unwrap_or_default();
    let count = |k: &str| res.get(k).map(py_str).context(format!("the discovery answer has no {k:?}"));
    writeln!(
        out,
        "\nDiscovery complete: {} engineering roles | inserted={} updated={}",
        jobs.len(),
        count("inserted")?,
        count("updated")?
    )?;
    for j in &jobs {
        let text = |k: &str| j.get(k).map(py_str).unwrap_or_default();
        let score = j.get("score").and_then(Value::as_i64).unwrap_or(0);
        let cv = j.get("cv_path").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        writeln!(
            out,
            "  [{score:>3}] ({:<9}) {:<18} | {:<42} | {}",
            text("track"),
            take_chars(&text("company"), 18),
            take_chars(&text("title"), 42),
            cv_name(&cv)
        )?;
    }
    Ok(0)
}

/// `cmd_apply`: apply to one job and follow it until it ends. Ctrl+C stops the worker.
#[allow(clippy::too_many_arguments)] // the options of `apply`, plus where to print
fn cmd_apply(
    ctx: &Ctx,
    db: &JobDb,
    job_id: i64,
    mode: &str,
    cv: &str,
    engine: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> anyhow::Result<u8> {
    let problem = setup_problem(&ctx.env, &ctx.profile()?);
    if !problem.is_empty() {
        writeln!(err, "ERROR: {problem} Run `giga serve` and open the page.")?;
        return Ok(1);
    }
    let mgr = ctx.manager(db)?;
    let Some(job) = db.get_job(job_id)? else {
        writeln!(err, "ERROR: Job ID {job_id} not found.")?;
        return Ok(1);
    };
    writeln!(out, "Launching Claude Computer-Use Auto-Apply for Job #{}: {} — {}", job.id, job.company, job.title)?;
    writeln!(out, "  Mode   : {mode}")?;
    writeln!(out, "  Engine : {engine}")?;
    if !cv.is_empty() {
        writeln!(out, "  CV     : {cv}")?;
    }
    ctx.listen();
    let res = mgr.apply_single_async(&ApplyRequest {
        job_id,
        mode: mode.into(),
        cv_override: cv.into(),
        engine: engine.into(),
        human_answer: None,
        existing_run_id: None,
    });
    if !res.get("ok").is_some_and(truthy) {
        writeln!(err, "ERROR: {}", get_str(&res, "error"))?;
        return Ok(1);
    }
    let run_id = giga_core::pyjson::py_int(res.get("run_id").unwrap_or(&Value::Null))?;
    writeln!(out, "  Run ID : #{run_id} (CV: {})", get_str(&res, "cv_used"))?;

    let mut last_event = String::new();
    loop {
        let seen = ctx.interrupts.load(Ordering::SeqCst);
        if seen > 0 {
            writeln!(out, "\nInterrupted! Stopping active browser worker...")?;
            out.flush()?;
            mgr.stop_queue(true);
            std::thread::sleep(Duration::from_secs(1));
            break;
        }
        let st = mgr.get_status();
        if st.last_event != last_event {
            writeln!(out, "  {}", st.last_event)?;
            out.flush()?;
            last_event = st.last_event.clone();
        }
        if !st.apply_running {
            break;
        }
        ctx.sleep(1.5, seen);
    }

    let Some(run) = db.get_run(run_id)? else {
        writeln!(out, "Run #{run_id} finished.")?;
        return Ok(0);
    };
    writeln!(out, "\n=== Run Summary ===")?;
    writeln!(out, "  Run ID : #{}", run.id)?;
    writeln!(out, "  Status : {}", run.status)?;
    writeln!(out, "  Portal : {}", run.portal)?;
    writeln!(out, "  CV Used: {}", run.cv_used)?;
    if !run.confirmation_text.is_empty() {
        writeln!(out, "  Confirm: {}", run.confirmation_text)?;
    }
    if !run.error_message.is_empty() {
        writeln!(out, "  Error  : {}", run.error_message)?;
    }
    if !run.question_needed.is_empty() {
        writeln!(out, "  Question Needed:\n    {}", run.question_needed)?;
        writeln!(out, "  -> Answer & resume via the Web Dashboard (`http://127.0.0.1:8787` -> Auto-Apply).")?;
    }
    if !run.screenshots.is_empty() {
        writeln!(out, "  Screenshots ({}):", run.screenshots.len())?;
        for s in &run.screenshots {
            writeln!(out, "    - {}", py_str(s))?;
        }
    }
    Ok(0)
}

/// `cmd_auto_apply`: apply to the best matching jobs one after another. Ctrl+C once stops after the
/// current job, twice at once.
fn cmd_auto_apply(
    ctx: &Ctx,
    db: &JobDb,
    mut request: QueueRequest,
    sources: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> anyhow::Result<u8> {
    let problem = setup_problem(&ctx.env, &ctx.profile()?);
    if !problem.is_empty() {
        writeln!(err, "ERROR: {problem} Run `giga serve` and open the page.")?;
        return Ok(1);
    }
    let mgr = ctx.manager(db)?;
    let raw = py_strip(if sources.is_empty() { "all" } else { sources }).to_lowercase();
    request.sources = if raw.is_empty() || raw == "all" {
        None
    } else {
        Some(raw.split(',').map(py_strip).filter(|s| !s.is_empty()).map(String::from).collect())
    };
    let before_max_id = db.list_runs("", 1)?.first().map(|r| r.id).unwrap_or(0);
    ctx.listen();
    let res = mgr.start_queue(&request);
    if !res.get("ok").is_some_and(truthy) {
        writeln!(err, "ERROR: {}", get_str(&res, "error"))?;
        return Ok(1);
    }
    writeln!(
        out,
        "Autopilot queue started: {} job(s) | mode={} | engine={} | min_score={}",
        get_str(&res, "queued"),
        get_str(&res, "mode"),
        get_str(&res, "engine"),
        request.min_score
    )?;
    writeln!(out, "Press Ctrl+C once for graceful stop (finishes active step), twice to force-kill.\n")?;
    out.flush()?;

    let mut last_event = String::new();
    let mut handled = 0;
    loop {
        let seen = ctx.interrupts.load(Ordering::SeqCst);
        if seen > handled {
            handled = seen;
            if seen == 1 {
                writeln!(out, "\n[Ctrl+C] Graceful stop requested (press Ctrl+C again to force stop)...")?;
                out.flush()?;
                mgr.stop_queue(false);
            } else {
                writeln!(out, "\n[Ctrl+C] Force stopping active browser worker...")?;
                out.flush()?;
                mgr.stop_queue(true);
                std::thread::sleep(Duration::from_secs(1));
                break;
            }
        }
        let st = mgr.get_status();
        if st.last_event != last_event {
            writeln!(out, "[{}/{}] {}", st.processed_in_batch, st.max_in_batch, st.last_event)?;
            out.flush()?;
            last_event = st.last_event.clone();
        }
        if !st.apply_running {
            break;
        }
        ctx.sleep(2.0, seen);
    }

    let mut batch: Vec<Run> =
        db.list_runs("", (request.max_count + 10).max(50))?.into_iter().filter(|r| r.id > before_max_id).collect();
    batch.reverse();
    writeln!(out, "\n=== Autopilot Batch Summary ===")?;
    print_runs_table(&batch, out)?;
    let st = mgr.get_status();
    writeln!(
        out,
        "\nApplied today: {} / {} | Paused runs: {}",
        st.applied_today,
        st.max_per_day,
        st.paused_runs.len()
    )?;
    Ok(0)
}

/// `cmd_runs`: list recent runs.
fn cmd_runs(db: &JobDb, status: &str, limit: i64, out: &mut dyn Write, err: &mut dyn Write) -> anyhow::Result<u8> {
    let filter = py_strip(if status.is_empty() { "all" } else { status }).to_lowercase();
    let runs = if filter == "paused" {
        let paused = db.list_paused_runs()?;
        // `[:limit]`, also for a negative limit.
        let n = if limit < 0 { (paused.len() as i64 + limit).max(0) } else { limit } as usize;
        paused.into_iter().take(n).collect()
    } else {
        if filter != "all" && !VALID_RUN_STATUSES.contains(&filter.as_str()) {
            writeln!(
                err,
                "ERROR: Invalid status '{filter}'. Use 'all', 'paused', or one of: {}",
                VALID_RUN_STATUSES.join(", ")
            )?;
            return Ok(1);
        }
        db.list_runs(if filter == "all" { "" } else { &filter }, limit)?
    };
    print_runs_table(&runs, out)?;
    Ok(0)
}

/// `cmd_harvest`: search every configured source (no browser needed) and store the matches.
fn cmd_harvest(ctx: &Ctx, db: &JobDb, mode: &str, min_score: i64, out: &mut dyn Write) -> anyhow::Result<u8> {
    let profile = ctx.profile()?;
    let companies = with_own_searches(&Companies::from_value(ctx.load("companies.json")?), &profile);
    let res = harvest_all(ctx.fetch.as_ref(), &companies, &profile, mode, min_score, 8);
    let up = db.upsert_jobs(&res.jobs)?;
    writeln!(out, "Harvested {} matching jobs | inserted={} updated={}", res.count, up.inserted, up.updated)?;
    if !res.errors.is_empty() {
        writeln!(out, "Errors: {}", py_repr(&serde_json::to_value(&res.errors)?))?;
    }
    writeln!(out, "Stats: {}", py_repr(&serde_json::to_value(db.stats()?)?))?;
    Ok(0)
}

/// `cmd_top`: print the best-scoring jobs.
fn cmd_top(db: &JobDb, limit: i64, region: &str, track: &str, out: &mut dyn Write) -> anyhow::Result<u8> {
    for j in db.list_jobs("", track, region, 0, "", limit)? {
        writeln!(
            out,
            "#{:>4} [{:>3}] ({:<9}) {:<16} | {:<44} | {:<22} | {}",
            j.id,
            j.score,
            j.track,
            take_chars(&j.company, 16),
            take_chars(&j.title, 44),
            take_chars(&j.location, 22),
            cv_name(&j.cv_path)
        )?;
    }
    Ok(0)
}

/// `import-history`: the sent jobs of an older database, into this one.
fn cmd_import_history(db: &JobDb, old_db: &Path, out: &mut dyn Write, err: &mut dyn Write) -> anyhow::Result<u8> {
    match db.import_history(old_db) {
        Ok(c) => {
            writeln!(
                out,
                "Imported from {}: {} sent job(s) found, {} added, {} marked as sent, {} given the earlier date, {} already here.",
                old_db.display(),
                c.found,
                c.inserted,
                c.marked,
                c.dated,
                c.unchanged
            )?;
            Ok(0)
        }
        Err(e) => {
            writeln!(err, "ERROR: {e}")?;
            Ok(1)
        }
    }
}

/// `queue-preview`: what the next Auto-Apply round would pick, with today's scores and why.
fn cmd_queue_preview(ctx: &Ctx, db: &JobDb, limit: usize, out: &mut dyn Write) -> anyhow::Result<u8> {
    let jobs = ctx.manager(db)?.preview_queue(limit)?;
    if jobs.is_empty() {
        writeln!(out, "No job would be picked now under the saved Auto-Apply settings.")?;
        return Ok(0);
    }
    writeln!(
        out,
        "The next {} job(s) Auto-Apply would pick (scored with today's rules; nothing is sent):",
        jobs.len()
    )?;
    for j in &jobs {
        writeln!(
            out,
            "#{:>4} [{:>3}] {:<20} | {:<44} | {}",
            j.id,
            j.score,
            take_chars(&j.company, 20),
            take_chars(&j.title, 44),
            take_chars(&j.location, 30)
        )?;
        let reasons: Vec<String> = j.reasons.as_array().into_iter().flatten().map(py_str).collect();
        writeln!(out, "        {}", reasons.join("; "))?;
    }
    Ok(0)
}

/// `cmd_export`: write the job tracker to data/applications_export.csv.
fn cmd_export(ctx: &Ctx, db: &JobDb, out: &mut dyn Write) -> anyhow::Result<u8> {
    let path = ctx.root.data_dir().join("applications_export.csv");
    std::fs::write(&path, db.export_csv()?)?;
    writeln!(out, "Exported to {}", path.display())?;
    Ok(0)
}
