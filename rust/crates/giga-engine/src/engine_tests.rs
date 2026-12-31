//! The engine tests of tests/test_engine.py, tests/test_browser_worker.py and the engine parts of
//! test_fixes.py, test_autopilot.py and test_characterisation.py, against fake `claude` and `agy`
//! scripts (src/testkit.rs). Nothing here starts a real engine, browser or `npx`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use giga_core::ai::TextModel;
use giga_core::automation_config::AutomationConfig;
use giga_core::config::Profile;
use giga_core::paths::Root;
use giga_core::sync::Event;

use crate::agy::*;
use crate::browser::*;
use crate::choice::*;
use crate::host::{Host, SystemHost};
use crate::mcp::*;
use crate::names::{AiEngine, ENGINES, normalize};
use crate::process::{CommandSpec, ProcessSlot, Stopped, run_streaming};
use crate::testkit::*;
use crate::text::*;

fn cfg(value: Value) -> AutomationConfig {
    match value {
        Value::Object(map) => AutomationConfig::from_map(map),
        _ => AutomationConfig::default(),
    }
}

fn agy_golden() -> Value {
    serde_json::from_str(include_str!("../../../testdata/golden/agy.json")).expect("golden/agy.json")
}

// ----------------------------------------------------------------------
// golden/agy.json
// ----------------------------------------------------------------------

/// golden/agy.json "settings_with_global_servers_planning_and_a.b-c_d": agy_settings for both modes,
/// with a global mcp_config.json naming planning, playwright, "bad name!" and a.b-c_d.
#[test]
fn golden_settings() {
    let g = agy_golden();
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".gemini/config");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("mcp_config.json"),
        json!({"mcpServers": {"planning": {}, "playwright": {}, "bad name!": {}, "a.b-c_d": {}}}).to_string(),
    )
    .unwrap();
    let want = &g["settings_with_global_servers_planning_and_a.b-c_d"];
    assert_eq!(agy_settings(home.path(), true), want["browser"]);
    assert_eq!(agy_settings(home.path(), false), want["none"]);
    // Key order too (Python dicts): compare the JSON text.
    assert_eq!(
        giga_core::pyjson::to_string(&agy_settings(home.path(), true)).unwrap(),
        giga_core::pyjson::to_string(&want["browser"]).unwrap()
    );
}

/// golden/agy.json "command", "command_420", "stdin".
#[test]
fn golden_command_and_stdin() {
    let g = agy_golden();
    let strs = |v: Vec<std::ffi::OsString>| -> Value {
        Value::Array(v.into_iter().map(|a| Value::String(a.to_string_lossy().into_owned())).collect())
    };
    let cmd =
        agy_command(Path::new("/usr/bin/agy"), "gemini-4-neon-medium", Path::new("/w/.agents/agy_settings.json"), 0);
    assert_eq!(strs(cmd), g["command"]);
    assert_eq!(strs(agy_command(Path::new("/usr/bin/agy"), "m", Path::new("/s.json"), 420)), g["command_420"]);
    assert_eq!(agy_stdin("Hello \"world\" ğ\nline"), g["stdin"].as_str().unwrap());
}

/// golden/agy.json "parse" and "violations".
#[test]
fn golden_parse_and_violations() {
    let g = agy_golden();
    let events = g["violations"].as_array().unwrap();
    // The generator's inputs, rebuilt from the cases (every event appears twice: browser and text).
    let unique: Vec<&Value> = events.iter().step_by(2).map(|c| &c["event"]).collect();
    let lines: Vec<String> = unique.iter().map(|e| giga_core::pyjson::to_string(e).unwrap()).collect();
    let full = format!("{}\nnot json\n[1]\n", lines.join("\n"));
    let deltas = lines[..3].join("\n");
    let envelope = r#"{"status": "ERROR", "error": "quota", "response": ""}"#;
    let as_json = |r: AgyResult| json!({"text": r.text, "status": r.status, "error": r.error, "conversation_id": r.conversation_id, "violations": r.violations});
    let p = &g["parse"];
    assert_eq!(as_json(parse_agy_output(&full, true)), p["full/browser"]);
    assert_eq!(as_json(parse_agy_output(&full, false)), p["full/text"]);
    assert_eq!(as_json(parse_agy_output(&deltas, true)), p["deltas"]);
    assert_eq!(as_json(parse_agy_output(envelope, false)), p["json_envelope"]);
    assert_eq!(as_json(parse_agy_output("", false)), p["empty"]);
    for case in events {
        let browser = case["browser"].as_bool().unwrap();
        assert_eq!(tool_violation(&case["event"], browser), case["violation"].as_str().unwrap(), "{case}");
    }
}

/// golden/agy.json "agy_model" and "normalize".
#[test]
fn golden_models_and_names() {
    let g = agy_golden();
    for case in g["agy_model"].as_array().unwrap() {
        let c = cfg(case["cfg"].clone());
        let got = agy_model(&c, case["claude_model"].as_str().unwrap(), case["text"].as_bool().unwrap());
        assert_eq!(got, case["model"].as_str().unwrap(), "{case}");
    }
    for (name, want) in g["normalize"].as_object().unwrap() {
        assert_eq!(normalize(name).map(AiEngine::as_str).unwrap_or(""), want.as_str().unwrap(), "{name}");
    }
}

// ----------------------------------------------------------------------
// TestEngineSelection
// ----------------------------------------------------------------------

/// TestEngineSelection.test_picked_engine_wins_when_installed
#[test]
fn picked_engine_wins_when_installed() {
    let kit = Kit::new();
    kit.install("agy");
    kit.install("claude");
    let tools = kit.tools();
    assert_eq!(choose(&tools, &cfg(json!({}))), AiEngine::Claude); // nothing picked: as before
    assert_eq!(choose(&tools, &cfg(json!({"ai_engine": "antigravity"}))), AiEngine::Antigravity);
    assert_eq!(choose(&tools, &cfg(json!({"ai_engine": "claude"}))), AiEngine::Claude);
}

/// TestEngineSelection.test_falls_back_to_the_installed_engine
#[test]
fn falls_back_to_the_installed_engine() {
    let kit = Kit::new();
    kit.install("agy");
    let tools = kit.tools();
    assert_eq!(choose(&tools, &cfg(json!({}))), AiEngine::Antigravity);
    assert_eq!(choose(&tools, &cfg(json!({"ai_engine": "claude"}))), AiEngine::Antigravity);
    let status = engine_status(&tools, &LoginCache::default(), &cfg(json!({"ai_engine": "claude"})), false);
    assert_eq!(status.name, "antigravity");
    assert!(status.warnings[0].contains("Claude Code is chosen"), "{:?}", status.warnings);
    kit.install("claude");
    std::fs::remove_file(kit.bin.join("agy")).unwrap();
    assert_eq!(choose(&tools, &cfg(json!({"ai_engine": "antigravity"}))), AiEngine::Claude);
}

/// TestEngineSelection.test_nothing_installed
#[test]
fn nothing_installed() {
    let kit = Kit::new();
    let tools = kit.tools();
    let c = cfg(json!({"ai_engine": "antigravity"}));
    assert_eq!(choose(&tools, &c), AiEngine::Antigravity);
    let status = engine_status(&tools, &LoginCache::default(), &c, true);
    assert!(!status.ok);
    assert!(status.warnings[0].contains("`agy` CLI not found"));
    assert_eq!(choose(&tools, &cfg(json!({}))), AiEngine::Claude);
}

/// TestEngineSelection.test_models
#[test]
fn models() {
    assert_eq!(agy_model(&cfg(json!({})), "sonnet", false), "gemini-4-neon-medium");
    assert_eq!(agy_model(&cfg(json!({})), "opus", false), "gemini-4-neon-high");
    assert_eq!(agy_model(&cfg(json!({})), "haiku", false), "gemini-helium-medium");
    assert_eq!(agy_model(&cfg(json!({"model": "x"})), "gemini-4-carbon-low", false), "gemini-4-carbon-low");
    assert_eq!(agy_model(&cfg(json!({"agy_model": "gemini-helium-high"})), "sonnet", false), "gemini-helium-high");
    let c = cfg(json!({"agy_model": "gemini-4-neon-high", "agy_text_model": "gemini-helium-low"}));
    assert_eq!(agy_model(&c, "sonnet", true), "gemini-helium-low");
    assert_eq!(agy_model(&c, "sonnet", false), "gemini-4-neon-high");
}

/// TestEngineSelection.test_choice_is_saved_with_the_other_settings
#[test]
fn choice_is_saved_with_the_other_settings() {
    let kit = Kit::new();
    let config = kit.root().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let file = config.join("automation.json");
    std::fs::write(&file, r#"{"max_per_day": 7}"#).unwrap();
    let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(&file).unwrap()).unwrap();
    save_engine_choice(&config, Some(&json!("antigravity")), Some(&json!("gemini-4-carbon-medium"))).unwrap();
    assert_eq!(read(), json!({"max_per_day": 7, "ai_engine": "antigravity", "agy_model": "gemini-4-carbon-medium"}));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "{\n  \"max_per_day\": 7,\n  \"ai_engine\": \"antigravity\",\n  \"agy_model\": \"gemini-4-carbon-medium\"\n}\n"
    );
    save_engine_choice(&config, Some(&json!("")), Some(&json!(""))).unwrap();
    assert_eq!(read(), json!({"max_per_day": 7, "ai_engine": ""}));
    for (engine, model) in
        [("gpt", None), ("claude", Some("rm -rf /")), ("claude", Some("--dangerously-skip-permissions"))]
    {
        let model = model.map(|m| json!(m));
        let err = save_engine_choice(&config, Some(&json!(engine)), model.as_ref()).unwrap_err();
        assert!(matches!(err, giga_core::Error::Value(_)), "{engine} {model:?}");
    }
    std::fs::write(&file, "[1]").unwrap();
    assert_eq!(
        save_engine_choice(&config, None, None).unwrap_err().to_string(),
        "automation.json must hold a JSON object."
    );
    std::fs::write(&file, "{broken").unwrap();
    assert_eq!(
        save_engine_choice(&config, None, None).unwrap_err().to_string(),
        "automation.json is not valid JSON; fix or remove it first."
    );
}

// ----------------------------------------------------------------------
// Text calls (TestTextHelper, TestTextCallsHaveNoTools)
// ----------------------------------------------------------------------

fn text_model(kit: &Kit, tools: crate::toolbox::Toolbox, settings: Value) -> EngineTextModel {
    let _ = kit;
    let settings = cfg(settings);
    EngineTextModel { tools, guard: guard(), config: Arc::new(move || settings.clone()) }
}

/// TestTextHelper.test_agy_text_call_has_no_tools_and_reads_the_prompt_from_stdin
#[test]
fn agy_text_call_has_no_tools_and_reads_the_prompt_from_stdin() {
    let kit = Kit::new();
    kit.install("agy");
    kit.install("claude");
    kit.write_out(&[
        init(),
        json!({"event": "step_update", "step_update": {"step_type": "agent_response", "state": "DONE", "text_delta": "BAŞVUR"}}),
        success("BAŞVUR\n"),
    ]);
    let model = text_model(&kit, kit.tools(), json!({"ai_engine": "antigravity"}));
    assert_eq!(model.complete("SECRET PROMPT", "sonnet", 30).unwrap(), "BAŞVUR");
    let calls = kit.calls();
    assert_eq!(calls.len(), 2);
    let (call, clean) = (&calls[0], &calls[1]);
    let argv = &call.argv;
    assert!(!argv.join(" ").contains("SECRET PROMPT")); // other users can read command lines
    assert_eq!(
        serde_json::from_str::<Value>(&call.stdin).unwrap(),
        json!({"event": "user", "message": {"content": "SECRET PROMPT"}})
    );
    assert_eq!(after(argv, "--model"), "gemini-4-neon-medium");
    assert_eq!(after(argv, "--input-format"), "stream-json");
    assert_eq!(after(argv, "--output-format"), "stream-json");
    assert_eq!(after(argv, "--print-timeout"), "90s"); // 30 + 60: agy starts slower
    assert!(argv.contains(&"--sandbox".to_string()));
    assert!(argv.contains(&"--disable-slash-commands".to_string()));
    assert!(!argv.contains(&"--dangerously-skip-permissions".to_string()));
    assert!(!argv.contains(&"-p".to_string()));
    let settings = &call.files["agy_settings.json"];
    assert_eq!(settings["agentMode"], "");
    assert_eq!(settings["toolPermission"], "request-review");
    assert_eq!(settings["enableTerminalSandbox"], true);
    assert_eq!(settings["allowNonWorkspaceAccess"], false);
    assert_eq!(settings["permissions"]["allow"], json!([]));
    assert_eq!(
        settings["permissions"]["deny"],
        json!(["command(*)", "read_file(*)", "write_file(*)", "read_url(*)", "execute_url(*)", "mcp(*)"])
    );
    assert!(!call.files.contains_key("mcp_config.json"));
    let hook = &call.files["hooks.json"]["application-optimizer-guard"]["PreToolUse"][0];
    assert_eq!(hook["matcher"], "*");
    assert_eq!(hook["hooks"][0]["command"], "/opt/giga/giga agy-guard none");
    assert_eq!(hook["hooks"][0]["timeout"], 15);
    // An empty throwaway workspace (ao-agy-*), never the app folder, and gone afterwards.
    assert!(call.cwd.file_name().unwrap().to_string_lossy().starts_with("ao-agy-"));
    assert!(!call.cwd.exists());
    assert_eq!(clean.clean.as_deref(), Some(&["conversations", "clean", "--yes", CONV].map(String::from)[..]));
}

/// TestTextHelper.test_claude_stays_the_default and TestTextCallsHaveNoTools.test_no_mcp_servers_no_tools_nothing_saved
#[test]
fn claude_stays_the_default_with_no_tools() {
    let kit = Kit::new();
    kit.install("agy");
    kit.install("claude");
    let model = text_model(&kit, kit.tools(), json!({}));
    assert_eq!(model.complete("PROMPT", "sonnet", 90).unwrap(), "claude says hi");
    let calls = kit.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].argv,
        [
            "-p",
            "--model",
            "sonnet",
            "--tools",
            "",
            "--strict-mcp-config",
            "--permission-mode",
            "dontAsk",
            "--no-session-persistence"
        ]
    );
    assert_eq!(calls[0].stdin, "PROMPT");
    assert!(!calls[0].argv.contains(&"--mcp-config".to_string()));
    assert!(!calls[0].argv.contains(&"--allowedTools".to_string()));
}

/// TestTextCallsHaveNoTools.test_claude_outside_path_is_found_like_the_browser_worker_finds_it
#[test]
fn claude_outside_path_is_found_like_the_browser_worker_finds_it() {
    let kit = Kit::new();
    let fallback = kit.root().join("elsewhere/claude");
    kit.install_at(&fallback, &std::fs::read_to_string(kit.install("claude")).unwrap());
    std::fs::remove_file(kit.bin.join("claude")).unwrap();
    let mut tools = kit.tools();
    tools.claude_fallbacks = vec![fallback.to_string_lossy().into_owned()];
    assert_eq!(tools.find_engine(AiEngine::Claude), Some(fallback.clone()));
    assert_eq!(run_claude_text(&tools, "P", "sonnet", 30).unwrap(), "claude says hi");
    // `~` in a fallback is the child environment's HOME.
    let in_home = kit.home.join(".local/bin/agy");
    kit.install_at(&in_home, "#!/bin/sh\n");
    tools.agy_fallbacks = vec!["~/.local/bin/agy".into()];
    assert_eq!(tools.find_engine(AiEngine::Antigravity), Some(in_home));
}

/// Claude text errors: Python's message with the first 400 characters, a missing command, a timeout.
#[test]
fn claude_text_errors() {
    let kit = Kit::new();
    assert_eq!(
        run_claude_text(&kit.tools(), "P", "sonnet", 5).unwrap_err().to_string(),
        "`claude` CLI not found in PATH. Install Claude Code or check PATH."
    );
    kit.install("claude");
    let long = "x".repeat(500);
    let tools = kit.tools_with(&[("FAKE_RC", "3"), ("FAKE_CLAUDE_ERR", &format!("  {long}  "))], &[]);
    let err = run_claude_text(&tools, "P", "sonnet", 5).unwrap_err().to_string();
    assert_eq!(err, format!("Claude CLI failed (code 3): {}", &long[..400]));
    let child_pid = kit.root().join("child.pid");
    let tools = kit.tools_with(&[("FAKE_SLEEP", "30"), ("FAKE_CHILD_PID", child_pid.to_str().unwrap())], &[]);
    let started = Instant::now();
    let err = run_claude_text(&tools, "P", "sonnet", 1).unwrap_err().to_string();
    assert!(started.elapsed() < Duration::from_secs(15));
    assert!(err.starts_with("Command '[") && err.ends_with("' timed out after 1 seconds"), "{err}");
    let pid: u32 = std::fs::read_to_string(&child_pid).unwrap().trim().parse().unwrap();
    assert!(gone_within_5s(pid), "the text call's grandchild outlived the timeout");
}

/// TestTextHelper.test_agy_errors_are_raised
#[test]
fn agy_errors_are_raised() {
    let kit = Kit::new();
    kit.install("agy");
    kit.write_out(&[json!({"event": "result", "result": {"status": "ERROR", "error": "invalid model selection"}})]);
    let model = text_model(&kit, kit.tools_with(&[("FAKE_RC", "1")], &[]), json!({}));
    let err = model.complete("PROMPT", "sonnet", 30).unwrap_err().to_string();
    assert_eq!(err, "Antigravity failed (code 1, ERROR): invalid model selection");
    let none = Kit::new();
    let model = text_model(&none, none.tools(), json!({"ai_engine": "antigravity"}));
    assert_eq!(
        model.complete("P", "sonnet", 30).unwrap_err().to_string(),
        "`agy` CLI not found in PATH. Install Antigravity or check PATH."
    );
}

/// TestTextHelper.test_a_tool_that_ran_stops_the_text_call
#[test]
fn a_tool_that_ran_stops_the_text_call() {
    let kit = Kit::new();
    kit.install("agy");
    kit.write_out(&[init(), tool_step("run_command", "DONE", json!({"CommandLine": "id"})), success("uid=1000")]);
    let model = text_model(&kit, kit.tools_with(&[("FAKE_SLEEP", "30")], &[]), json!({}));
    let started = Instant::now();
    let err = model.complete("PROMPT", "sonnet", 30).unwrap_err().to_string();
    assert!(started.elapsed() < Duration::from_secs(20), "the tripwire did not stop the text call");
    assert_eq!(err, "Antigravity used a tool it is not allowed to use (run_command); stopped.");
    // Even a Playwright tool is forbidden in a text call.
    kit.write_out(&[tool_step(
        "call_mcp_tool",
        "DONE",
        json!({"ServerName": "playwright", "ToolName": "browser_navigate"}),
    )]);
    let err = model.complete("PROMPT", "sonnet", 30).unwrap_err().to_string();
    assert!(err.contains("call_mcp_tool playwright/browser_navigate"), "{err}");
}

// ----------------------------------------------------------------------
// The browser worker on Antigravity (TestBrowserWorker)
// ----------------------------------------------------------------------

struct Worker {
    kit: Kit,
    root: Root,
    shots: PathBuf,
    slot: Arc<ProcessSlot>,
    stop: Arc<Event>,
}

impl Worker {
    fn new() -> Self {
        let kit = Kit::new();
        kit.install("agy");
        kit.install("claude");
        let root = Root::new(kit.root());
        std::fs::create_dir_all(root.data_dir()).unwrap();
        let shots = root.screenshots_dir().join("run_1");
        let stop = Arc::new(Event::new());
        Self { slot: Arc::new(ProcessSlot::new(stop.clone())), kit, root, shots, stop }
    }

    fn target() -> PlaywrightTarget {
        Arc::new(|_cfg: &AutomationConfig| Ok((Some("/usr/bin/brave".to_string()), None)))
    }

    fn agy(&self, tools: crate::toolbox::Toolbox) -> AntigravityRunner {
        AntigravityRunner {
            root: self.root.clone(),
            tools,
            slot: self.slot.clone(),
            target: Self::target(),
            guard: guard(),
        }
    }

    fn claude(&self, tools: crate::toolbox::Toolbox) -> ClaudeCodeRunner {
        ClaudeCodeRunner {
            root: self.root.clone(),
            tools,
            slot: self.slot.clone(),
            target: Self::target(),
            guard: None,
        }
    }

    fn settings(&self) -> AutomationConfig {
        cfg(json!({"ai_engine": "antigravity", "apply_timeout_seconds": 60}))
    }
}

/// TestBrowserWorker.test_agy_browser_command_and_lockdown
#[test]
fn agy_browser_command_and_lockdown() {
    let w = Worker::new();
    let gemini = w.kit.home.join(".gemini/config");
    std::fs::create_dir_all(&gemini).unwrap();
    std::fs::write(gemini.join("mcp_config.json"), r#"{"mcpServers": {"planning": {"command": "x"}}}"#).unwrap();
    w.kit.write_out(&[
        init(),
        tool_step("call_mcp_tool", "DONE", json!({"ServerName": "playwright", "ToolName": "browser_navigate"})),
        success("done <<RESULT>>"),
    ]);
    let res = w.agy(w.kit.tools()).run("APPLY PROMPT", &w.shots, "playwright_mcp", None, &w.settings()).unwrap();
    assert_eq!((res.code, res.stdout.as_str()), (0, "done <<RESULT>>"));
    let calls = w.kit.calls();
    assert_eq!(calls.len(), 2);
    let (call, clean) = (&calls[0], &calls[1]);
    let argv = &call.argv;
    assert_eq!(call.cwd, real(&w.shots));
    assert!(!argv.join(" ").contains("APPLY PROMPT"));
    let content =
        serde_json::from_str::<Value>(&call.stdin).unwrap()["message"]["content"].as_str().unwrap().to_string();
    assert!(content.starts_with(AGY_BROWSER_PREAMBLE) && content.ends_with("APPLY PROMPT"));
    assert_eq!(
        argv[..],
        [
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--model",
            "gemini-4-neon-medium",
            "--sandbox",
            "--disable-slash-commands",
            "--settings",
            &w.shots.join(".agents/agy_settings.json").to_string_lossy(),
            "--print-timeout",
            "60s",
        ]
    );
    let server = &call.files["mcp_config.json"]["mcpServers"]["playwright"];
    assert_eq!(server["command"], "npx");
    let args: Vec<&str> = server["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    assert!(args.contains(&"@playwright/mcp@latest"));
    assert!(!args.contains(&"--snapshot-boxes"));
    let output_dir = args[args.iter().position(|a| *a == "--output-dir").unwrap() + 1];
    assert_eq!(Path::new(output_dir), real(&w.shots));
    let perms = &call.files["agy_settings.json"]["permissions"];
    assert_eq!(perms["allow"], json!(["mcp(playwright/*)", "execute_url(*)"]));
    assert_eq!(perms["ask"], json!([]));
    assert_eq!(
        perms["deny"],
        json!([
            "command(*)",
            "read_file(*)",
            "write_file(*)",
            "read_url(*)",
            "mcp(playwright/browser_run_code_unsafe)",
            "mcp(planning/*)"
        ])
    );
    assert_eq!(call.files["agy_settings.json"]["agentMode"], "");
    assert_eq!(
        call.files["hooks.json"],
        json!({"application-optimizer-guard": {"PreToolUse": [{"matcher": "*", "hooks": [
            {"type": "command", "command": "/opt/giga/giga agy-guard browser", "timeout": 15}]}]}})
    );
    assert!(!w.shots.join(".agents").exists()); // removed after the run
    assert_eq!(clean.clean.as_deref(), Some(&["conversations", "clean", "--yes", CONV].map(String::from)[..]));
    assert_eq!(w.slot.current_pid(), None);
}

/// TestBrowserWorker.test_model_comes_from_the_settings (and `agy_keep_conversations`)
#[test]
fn model_comes_from_the_settings() {
    let w = Worker::new();
    let settings = cfg(json!({"agy_model": "gemini-helium-high", "agy_keep_conversations": true}));
    w.agy(w.kit.tools()).run("P", &w.shots, "playwright_mcp", Some(9), &settings).unwrap();
    let calls = w.kit.calls();
    assert_eq!(calls.len(), 1, "the conversation was kept, so no clean call");
    assert_eq!(after(&calls[0].argv, "--model"), "gemini-helium-high");
    assert_eq!(after(&calls[0].argv, "--print-timeout"), "9s");
}

/// TestBrowserWorker.test_chrome_engine_needs_claude
#[test]
fn chrome_engine_needs_claude() {
    let w = Worker::new();
    let err = w.agy(w.kit.tools()).run("P", &w.shots, "chrome", None, &w.settings()).unwrap_err();
    assert!(err.to_string().contains("needs Claude Code"));
    assert!(w.kit.calls().is_empty());
}

/// TestBrowserWorker.test_forbidden_tool_stops_the_worker, and the tripwire kills the whole
/// process group: the fake agy's own child `sleep` (same group) is gone too.
#[test]
fn forbidden_tool_stops_the_worker_and_its_group() {
    let w = Worker::new();
    let child_pid = w.kit.root().join("child.pid");
    w.kit.write_out(&[init(), tool_step("run_command", "DONE", json!({"CommandLine": "id"}))]);
    let tools = w.kit.tools_with(&[("FAKE_SLEEP", "30"), ("FAKE_CHILD_PID", child_pid.to_str().unwrap())], &[]);
    let started = Instant::now();
    let res = w.agy(tools).run("P", &w.shots, "playwright_mcp", None, &w.settings()).unwrap();
    assert!(started.elapsed() < Duration::from_secs(20), "the tripwire did not stop the worker");
    assert_eq!((res.code, res.stdout.as_str()), (SECURITY_STOP_EXIT, ""));
    assert!(
        res.stderr.contains("SECURITY STOP: the worker used a tool it is not allowed to use (run_command)."),
        "{}",
        res.stderr
    );
    let pid: u32 = std::fs::read_to_string(&child_pid).unwrap().trim().parse().unwrap();
    assert!(gone_within_5s(pid), "a grandchild in the worker's group survived the SECURITY STOP");
    assert!(!w.shots.join(".agents").exists());
}

/// Every kind of forbidden tool trips the wire in a browser session, not only the terminal.
#[test]
fn every_other_tool_trips_the_wire() {
    for (name, params, shown) in [
        (
            "call_mcp_tool",
            json!({"ServerName": "planning", "ToolName": "get_today"}),
            "call_mcp_tool planning/get_today",
        ),
        (
            "call_mcp_tool",
            json!({"ServerName": "playwright", "ToolName": "browser_run_code_unsafe"}),
            "call_mcp_tool playwright/browser_run_code_unsafe",
        ),
        ("write_to_file", json!({"Path": "/tmp/x"}), "write_to_file"),
        ("read_url_content", json!({"Url": "https://x"}), "read_url_content"),
        ("browser_subagent", json!({}), "browser_subagent"),
    ] {
        let w = Worker::new();
        w.kit.write_out(&[init(), tool_step(name, "DONE", params), success("x")]);
        let res = w.agy(w.kit.tools()).run("P", &w.shots, "playwright_mcp", None, &w.settings()).unwrap();
        assert_eq!(res.code, SECURITY_STOP_EXIT, "{name}");
        assert!(res.stderr.contains(&format!("({shown})")), "{}", res.stderr);
    }
}

/// TestBrowserWorker.test_denied_attempts_are_not_violations
#[test]
fn denied_attempts_are_not_violations() {
    let w = Worker::new();
    let mut denied = tool_step("run_command", "ERROR", json!({"CommandLine": "id"}));
    denied["step_update"]["tool_info"]["error"] = json!({"type": "TOOL_ERROR", "message": "denied by pre-tool hook"});
    let mut done_but_denied = tool_step("run_command", "DONE", json!({"CommandLine": "id"}));
    done_but_denied["step_update"]["tool_info"]["error"] = json!("denied");
    w.kit.write_out(&[init(), denied, done_but_denied, success("could not run it")]);
    let res = w.agy(w.kit.tools()).run("P", &w.shots, "playwright_mcp", None, &w.settings()).unwrap();
    assert_eq!((res.code, res.stdout.as_str()), (0, "could not run it"));
}

/// TestBrowserWorker.test_timeout_kills_the_process_group (the runner's own wall clock: T + 30 s).
#[test]
fn agy_timeout_kills_the_process_group() {
    let w = Worker::new();
    let child_pid = w.kit.root().join("child.pid");
    let tools = w.kit.tools_with(&[("FAKE_SLEEP", "120"), ("FAKE_CHILD_PID", child_pid.to_str().unwrap())], &[]);
    let res = w.agy(tools).run("P", &w.shots, "playwright_mcp", Some(1), &w.settings()).unwrap();
    assert_eq!(res.code, TIMEOUT_EXIT);
    assert!(res.stderr.contains("Timed out after 1s waiting for the Antigravity browser worker."), "{}", res.stderr);
    let pid: u32 = std::fs::read_to_string(&child_pid).unwrap().trim().parse().unwrap();
    assert!(gone_within_5s(pid), "the worker's child process outlived the timeout");
}

/// run_streaming: a timeout kills the whole group (grandchildren too) and reports -SIGTERM.
#[test]
fn run_streaming_timeout_kills_the_group() {
    let kit = Kit::new();
    let agy = kit.install("agy");
    let child_pid = kit.root().join("child.pid");
    let tools = kit.tools_with(&[("FAKE_SLEEP", "60"), ("FAKE_CHILD_PID", child_pid.to_str().unwrap())], &[]);
    let spec = CommandSpec { program: agy, args: vec!["run".into()], env: tools.env.clone() };
    let started = Instant::now();
    let out = run_streaming(&spec, "x", kit.root(), Duration::from_secs(2), None, None).unwrap();
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(out.stopped, Stopped::Timeout);
    assert_eq!(out.code, -15);
    assert!(out.stdout.contains("\"init\""), "output before the timeout is kept");
    let pid: u32 = std::fs::read_to_string(&child_pid).unwrap().trim().parse().unwrap();
    assert!(gone_within_5s(pid));
}

/// TestBrowserWorker.test_quota_error_pauses_with_the_reset_time (the engine half: the error reaches
/// stderr and its reset time is read).
#[test]
fn quota_error_reaches_stderr_with_the_reset_time() {
    let w = Worker::new();
    w.kit.write_out(&[json!({"event": "result", "result": {
        "status": "ERROR", "error": "You've reached your quota limit. Resets 2027-01-02T11:30:40Z."}})]);
    let res = w
        .agy(w.kit.tools_with(&[("FAKE_RC", "1")], &[]))
        .run("P", &w.shots, "playwright_mcp", None, &w.settings())
        .unwrap();
    assert_eq!(res.stdout, "");
    assert!(res.stderr.contains("[Antigravity ERROR] You've reached your quota limit."), "{}", res.stderr);
    assert!(res.stderr.ends_with("agy exited with code 1."), "{}", res.stderr);
    let now = jiff::ZonedDateTime::now();
    let reset =
        crate::limits::limit_reset(&format!("{}\n{}", res.stdout, res.stderr), AiEngine::Antigravity, "", &now, None);
    let expected = jiff::civil::DateTime::new(2027, 1, 2, 11, 30, 40, 0)
        .unwrap()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .unwrap();
    // Within 8 days of the real clock only; otherwise the 30-minute fallback applies.
    let ahead = expected.timestamp().as_second() as f64 - crate::limits::LIMIT_RETRY_SECONDS;
    if (ahead - now.timestamp().as_second() as f64).abs() < 7.0 * 86400.0 {
        assert_eq!(reset, Some(expected.timestamp().as_second() as f64 + 60.0));
    } else {
        assert!(reset.is_some());
    }
}

/// TestSnapshotBoxes: --snapshot-boxes by default, dropped for Antigravity, kept for Claude Code.
#[test]
fn snapshot_boxes() {
    let w = Worker::new();
    let with = playwright_mcp_server(&w.root, None, &w.root.dir().join("s"), false, None, true).unwrap();
    let without = playwright_mcp_server(&w.root, None, &w.root.dir().join("s"), false, None, false).unwrap();
    assert!(with["args"].as_array().unwrap().contains(&json!("--snapshot-boxes")));
    let args = without["args"].as_array().unwrap();
    assert!(!args.contains(&json!("--snapshot-boxes")));
    assert_eq!(args[..4], [json!("-y"), json!("@playwright/mcp@latest"), json!("--caps"), json!("vision")]);
    w.claude(w.kit.tools()).run("P", &w.shots, "playwright_mcp", Some(5), &AutomationConfig::default()).unwrap();
    let config = std::fs::read_to_string(w.root.mcp_config_path()).unwrap();
    assert!(config.contains("--snapshot-boxes"));
    assert!(AGY_BROWSER_PREAMBLE.contains("browser_evaluate"));
    assert!(AGY_BROWSER_PREAMBLE.contains("do NOT try `read_file`"));
}

/// The MCP server entry: profile folder, executable, headless, or the live login browser.
#[test]
fn playwright_server_entry() {
    let w = Worker::new();
    let shots = w.root.dir().join("data/screenshots/run_7");
    let launch = playwright_mcp_server(&w.root, None, &shots, true, None, true).unwrap();
    let profile = real(&w.root.browser_profile_dir()).to_string_lossy().into_owned();
    assert_eq!(
        launch,
        json!({"command": "npx", "args": ["-y", "@playwright/mcp@latest", "--caps", "vision", "--snapshot-boxes",
            "--output-dir", real(&shots).to_string_lossy(), "--viewport-size", "1366x900", "--image-responses", "allow",
            "--user-data-dir", profile, "--headless"]})
    );
    assert!(w.root.browser_profile_dir().is_dir() && shots.is_dir());
    let attach =
        playwright_mcp_server(&w.root, Some("/usr/bin/brave"), &shots, true, Some("http://127.0.0.1:9333"), false)
            .unwrap();
    let args = attach["args"].as_array().unwrap();
    assert_eq!(args[args.len() - 2..], [json!("--cdp-endpoint"), json!("http://127.0.0.1:9333")]);
    assert!(!args.contains(&json!("--headless")) && !args.contains(&json!("--user-data-dir")));
}

// ----------------------------------------------------------------------
// The browser worker on Claude Code
// ----------------------------------------------------------------------

/// TestClaudeCommand.test_playwright / test_chrome / test_never_bypasses_permissions
#[test]
fn claude_command() {
    let s = |v: Vec<std::ffi::OsString>| v.into_iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
    assert_eq!(
        s(claude_browser_command(Path::new("/bin/claude"), "opus", Some(Path::new("/x/mcp.json")))),
        [
            "/bin/claude",
            "-p",
            "--model",
            "opus",
            "--mcp-config",
            "/x/mcp.json",
            "--strict-mcp-config",
            "--tools",
            "",
            "--allowedTools",
            "mcp__playwright__*",
            "--permission-mode",
            "dontAsk",
            "--no-session-persistence"
        ]
    );
    assert_eq!(
        s(claude_browser_command(Path::new("/bin/claude"), "sonnet", None)),
        [
            "/bin/claude",
            "-p",
            "--model",
            "sonnet",
            "--chrome",
            "--strict-mcp-config",
            "--tools",
            "",
            "--allowedTools",
            "mcp__claude-in-chrome__*",
            "--permission-mode",
            "dontAsk",
            "--no-session-persistence"
        ]
    );
    for mcp in [None, Some(Path::new("/x"))] {
        let cmd = s(claude_browser_command(Path::new("c"), "m", mcp));
        assert!(!cmd.iter().any(|a| a.contains("bypassPermissions") || a == "--dangerously-skip-permissions"));
    }
}

/// TestWorkerCommandsToday.test_playwright_worker and TestWorkerSandbox.test_worker_has_no_built_in_tools_and_sees_only_its_folder
#[test]
fn claude_playwright_worker() {
    let w = Worker::new();
    std::fs::create_dir_all(&w.shots).unwrap();
    let tools = w.kit.tools_with(&[("FAKE_CLAUDE_OUT", "out"), ("FAKE_CLAUDE_ERR", "err")], &[]);
    let res = w.claude(tools).run("PROMPT", &w.shots, "playwright_mcp", None, &AutomationConfig::default()).unwrap();
    assert_eq!(res, WorkerResult { code: 0, stdout: "out".into(), stderr: "err".into() });
    let calls = w.kit.calls();
    let mcp = crate::mcp::mcp_config_path(&w.root).to_string_lossy().into_owned();
    assert_eq!(
        calls[0].argv,
        [
            "-p",
            "--model",
            "sonnet",
            "--mcp-config",
            &mcp,
            "--strict-mcp-config",
            "--tools",
            "",
            "--allowedTools",
            "mcp__playwright__*",
            "--permission-mode",
            "dontAsk",
            "--no-session-persistence"
        ]
    );
    assert_eq!(calls[0].stdin, "PROMPT"); // other users can read command lines
    assert!(!calls[0].argv.iter().any(|a| a.contains("PROMPT")));
    assert_eq!(calls[0].cwd, real(&w.shots));
    let config = std::fs::read_to_string(w.root.mcp_config_path()).unwrap();
    assert!(!config.contains("unrestricted"));
    let parsed: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(parsed["mcpServers"].as_object().unwrap().keys().collect::<Vec<_>>(), ["playwright"]);
    assert_eq!(w.slot.current_pid(), None);
}

/// TestWorkerCommandsToday.test_chrome_worker_keeps_dont_ask_and_no_built_in_tools and
/// TestChromeWorkerHasNoOtherMcpServers.test_strict_mcp_config
#[test]
fn claude_chrome_worker() {
    let w = Worker::new();
    std::fs::create_dir_all(&w.shots).unwrap();
    let settings = cfg(json!({"model": "opus"}));
    w.claude(w.kit.tools()).run("PROMPT", &w.shots, "chrome", None, &settings).unwrap();
    let argv = &w.kit.calls()[0].argv;
    assert_eq!(after(argv, "--tools"), "");
    assert_eq!(after(argv, "--allowedTools"), "mcp__claude-in-chrome__*");
    assert_eq!(after(argv, "--permission-mode"), "dontAsk");
    assert_eq!(after(argv, "--model"), "opus");
    assert!(argv.contains(&"--chrome".to_string()) && argv.contains(&"--strict-mcp-config".to_string()));
    assert!(argv.contains(&"--no-session-persistence".to_string()));
    assert!(!argv.contains(&"--mcp-config".to_string()));
    assert!(!w.root.mcp_config_path().exists());
}

/// TestWorkerCommandsToday.test_timeout: exit code 124 and the note; the whole group is ended.
#[test]
fn claude_worker_timeout() {
    let w = Worker::new();
    std::fs::create_dir_all(&w.shots).unwrap();
    let child_pid = w.kit.root().join("child.pid");
    let tools = w.kit.tools_with(&[("FAKE_SLEEP", "60"), ("FAKE_CHILD_PID", child_pid.to_str().unwrap())], &[]);
    let res = w.claude(tools).run("PROMPT", &w.shots, "playwright_mcp", Some(1), &AutomationConfig::default()).unwrap();
    assert_eq!((res.code, res.stdout.as_str()), (TIMEOUT_EXIT, "claude says hi\n"));
    assert!(res.stderr.ends_with("\nTimed out after 1s waiting for Claude browser worker."), "{}", res.stderr);
    let pid: u32 = std::fs::read_to_string(&child_pid).unwrap().trim().parse().unwrap();
    assert!(gone_within_5s(pid));
}

/// Stop pressed while a worker runs: ProcessSlot::terminate ends its whole group.
#[test]
fn stop_ends_a_running_worker() {
    let w = Worker::new();
    std::fs::create_dir_all(&w.shots).unwrap();
    let tools = w.kit.tools_with(&[("FAKE_SLEEP", "60")], &[]);
    let runner = w.claude(tools);
    let slot = w.slot.clone();
    let stopper = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while slot.current_pid().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(300));
        slot.terminate()
    });
    let started = Instant::now();
    let res = runner.run("P", &w.shots, "chrome", Some(120), &AutomationConfig::default()).unwrap();
    assert!(stopper.join().unwrap());
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(res.code, -15);
    let _ = &w.stop;
}

/// A missing engine is a RuntimeError with Python's text.
#[test]
fn missing_engines() {
    let w = Worker::new();
    let tools = Kit::new().tools();
    let err = w.claude(tools.clone()).run("P", &w.shots, "chrome", None, &AutomationConfig::default()).unwrap_err();
    assert_eq!(err.to_string(), "`claude` CLI not found in PATH.");
    let err = w.agy(tools).run("P", &w.shots, "playwright_mcp", None, &AutomationConfig::default()).unwrap_err();
    assert_eq!(err.to_string(), "`agy` CLI not found in PATH.");
}

/// TestRunnerChoice.test_one_runner_per_engine
#[test]
fn one_runner_per_engine() {
    let w = Worker::new();
    let runners = make_runners(&w.root, &w.kit.tools(), w.slot.clone(), Worker::target(), guard());
    assert_eq!(runners.len(), ENGINES.len());
    for engine in ENGINES {
        assert!(runners.contains_key(&engine));
    }
}

/// TestOddAgyEventsDoNotCrash.test_skipped
#[test]
fn odd_agy_events_are_skipped() {
    let out = [
        json!({"event": "step_update", "step_update": "x"}),
        json!({"event": "step_update", "step_update": null}),
        json!({"event": "result", "result": ["no"]}),
        json!({"event": "result", "result": {"status": "SUCCESS", "response": "done"}}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    let res = parse_agy_output(&out, true);
    assert_eq!((res.status.as_str(), res.text.as_str(), res.violations.len()), ("SUCCESS", "done", 0));
}

/// TestOutputParsing (all four).
#[test]
fn output_parsing() {
    let res = parse_agy_output(&stream(&[init(), success("hello\n")]), false);
    assert!(res.ok());
    assert_eq!((res.text.as_str(), res.conversation_id.as_str()), ("hello\n", CONV));
    let part = |t: &str| json!({"event": "step_update", "step_update": {"step_type": "agent_response", "state": "ACTIVE", "text_delta": t}});
    let res = parse_agy_output(&(stream(&[init(), part("a"), part("b")]) + "not json\n"), false);
    assert_eq!((res.text.as_str(), res.status.as_str()), ("ab", ""));
    assert!(!res.ok());
    let res = parse_agy_output(
        &json!({"conversation_id": "", "status": "ERROR", "response": "", "error": "authentication failed or timed out"}).to_string(),
        false,
    );
    assert_eq!((res.status.as_str(), res.error.as_str()), ("ERROR", "authentication failed or timed out"));
    let ok = tool_step("call_mcp_tool", "DONE", json!({"ServerName": "playwright", "ToolName": "browser_click"}));
    assert_eq!(tool_violation(&ok, true), "");
    assert_eq!(tool_violation(&ok, false), "call_mcp_tool playwright/browser_click");
    let planning = tool_step("call_mcp_tool", "DONE", json!({"ServerName": "planning", "ToolName": "get_today"}));
    assert_eq!(tool_violation(&planning, true), "call_mcp_tool planning/get_today");
    let unsafe_code =
        tool_step("call_mcp_tool", "DONE", json!({"ServerName": "playwright", "ToolName": "browser_run_code_unsafe"}));
    assert_eq!(tool_violation(&unsafe_code, true), "call_mcp_tool playwright/browser_run_code_unsafe");
    assert_eq!(tool_violation(&tool_step("search_web", "DONE", json!({"query": "x"})), true), "search_web");
    assert_eq!(tool_violation(&tool_step("run_command", "ACTIVE", json!({})), true), ""); // not finished yet
    let res = parse_agy_output(&stream(&[tool_step("write_to_file", "DONE", json!({})), success("x")]), true);
    assert_eq!(res.violations, ["write_to_file"]);
}

// ----------------------------------------------------------------------
// The guard hook and its command line
// ----------------------------------------------------------------------

fn hook(mode: &str, raw: &str) -> Value {
    let mut out = Vec::new();
    assert_eq!(crate::guard::run(&[mode.to_string()], &mut raw.as_bytes(), &mut out), 0);
    serde_json::from_slice(&out).unwrap()
}

/// The guard's decisions: Playwright tools pass in browser mode; every other tool, every tool in
/// text mode and anything unparseable is refused.
#[test]
fn guard_hook_decisions() {
    let mcp = |server: &str, tool: &str| {
        json!({"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": server, "ToolName": tool}}}).to_string()
    };
    assert_eq!(hook("browser", &mcp("playwright", "browser_navigate")), json!({"decision": "allow"}));
    for refused in [
        mcp("playwright", "browser_run_code_unsafe"),
        mcp("planning", "get_today"),
        json!({"toolCall": {"name": "run_command", "args": {"CommandLine": "id"}}}).to_string(),
        json!({"toolCall": {"name": "browser_navigate", "args": {"Url": "https://x"}}}).to_string(),
        "{\"toolCall\": ".to_string(),
        "\u{0}garbage".to_string(),
        "null".to_string(),
    ] {
        assert_eq!(hook("browser", &refused)["decision"], "deny", "{refused}");
    }
    assert_eq!(hook("none", &mcp("playwright", "browser_navigate"))["decision"], "deny");
    assert_eq!(hook("", &mcp("playwright", "browser_navigate"))["decision"], "deny");
}

/// hooks.json's command reaches the binary with exactly `agy-guard <mode>`, also from a folder
/// whose name needs quoting (shlex.quote).
#[test]
fn guard_command_line_survives_the_shell() {
    let kit = Kit::new();
    let odd = kit.root().join("it's a $dir");
    let program = kit.install_at(&odd.join("giga"), "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$FAKE_LOG/args\"\n");
    let guard = GuardCommand { program, args: vec!["agy-guard".into()] };
    let line = guard.command_line(true);
    assert!(line.starts_with('\'') && line.ends_with(" agy-guard browser"), "{line}");
    let mut child = {
        let _guard = giga_core::sync::lock_or_recover_read(&crate::process::SPAWN_LOCK);
        std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&line)
            .env_clear()
            .env("FAKE_LOG", &kit.log)
            .spawn()
            .unwrap()
    };
    let status = child.wait().unwrap();
    assert!(status.success());
    assert_eq!(std::fs::read_to_string(kit.log.join("args")).unwrap(), "agy-guard\nbrowser\n");
}

/// Python's shlex.quote.
#[test]
fn shlex_quote_is_pythons() {
    assert_eq!(shlex_quote(""), "''");
    assert_eq!(shlex_quote("/usr/bin/giga_2"), "/usr/bin/giga_2");
    assert_eq!(shlex_quote("a b"), "'a b'");
    assert_eq!(shlex_quote("it's"), "'it'\"'\"'s'");
    assert_eq!(shlex_quote("ç"), "'ç'");
    assert_eq!(shlex_quote("@%+=:,./-"), "@%+=:,./-");
}

/// In test builds no real program can start (only the fakes in a temporary folder).
#[test]
#[should_panic(expected = "a test tried to start a real program")]
fn a_real_engine_is_refused() {
    let spec = CommandSpec { program: "/usr/bin/claude".into(), args: vec![], env: Default::default() };
    let _ = run_streaming(&spec, "", Path::new("/"), Duration::from_secs(1), None, None);
}

// ----------------------------------------------------------------------
// Readiness (TestReadiness), the profile lock, the login browser, the CDP probe
// ----------------------------------------------------------------------

struct Ready {
    kit: Kit,
    root: Root,
    profile: Profile,
}

impl Ready {
    fn new() -> Self {
        let kit = Kit::new();
        let cv = kit.root().join("cv.pdf");
        std::fs::write(&cv, b"%PDF").unwrap();
        kit.install("npx");
        let profile = Profile::from_value(json!({"master_cv": cv.to_string_lossy()}));
        Self { root: Root::new(kit.root()), kit, profile }
    }

    fn check(&self, tools: &crate::toolbox::Toolbox, logins: &LoginCache, settings: Value) -> crate::status::Preflight {
        let c = cfg(settings);
        let engine = engine_status(tools, logins, &c, true);
        let no_cdp = || None;
        let brave = |_: &str| Some("/usr/bin/brave".to_string());
        preflight_check_with(tools, engine, &self.root, &self.profile, "/usr/bin/brave", &c, &no_cdp, &brave)
    }
}

/// TestReadiness.test_signed_in_antigravity_is_ready
#[test]
fn signed_in_antigravity_is_ready() {
    let r = Ready::new();
    r.kit.install("agy");
    let pf = r.check(&r.kit.tools(), &LoginCache::default(), json!({"ai_engine": "antigravity"}));
    assert!(pf.ready, "{:?}", pf.warnings);
    assert_eq!(
        (pf.engine.name.as_str(), pf.engine.signed_in, pf.engine.model.as_str()),
        ("antigravity", Some(true), "gemini-4-neon-medium")
    );
    assert_eq!(pf.engine.quota[1].remaining, 0);
    assert!(!pf.claude.ok);
    assert_eq!(pf.cvs, crate::status::CvCheck { ok: true, total: 1, existing: 1, missing: vec![] });
}

/// TestReadiness.test_signed_out_antigravity_is_not_ready
#[test]
fn signed_out_antigravity_is_not_ready() {
    let r = Ready::new();
    r.kit.install("agy");
    let pf =
        r.check(&r.kit.tools_with(&[], &["FAKE_USAGE"]), &LoginCache::default(), json!({"ai_engine": "antigravity"}));
    assert!(!pf.ready);
    assert_eq!(pf.engine.signed_in, Some(false));
    assert!(pf.warnings.iter().any(|w| w.contains("not signed in")), "{:?}", pf.warnings);
}

/// TestReadiness.test_sign_in_check_is_cached
#[test]
fn sign_in_check_is_cached() {
    let r = Ready::new();
    r.kit.install("agy");
    let logins = LoginCache::default();
    r.check(&r.kit.tools(), &logins, json!({"ai_engine": "antigravity"}));
    let pf = r.check(&r.kit.tools_with(&[], &["FAKE_USAGE"]), &logins, json!({"ai_engine": "antigravity"}));
    assert_eq!(pf.engine.signed_in, Some(true));
    // A refresh runs `agy usage` again.
    let agy = r.kit.bin.join("agy");
    let (ok, _, _) = logins.agy_signed_in(&r.kit.tools_with(&[], &["FAKE_USAGE"]), &agy, true);
    assert_eq!(ok, Some(false));
}

/// TestReadiness.test_claude
#[test]
fn claude_is_ready() {
    let r = Ready::new();
    r.kit.install("claude");
    let pf = r.check(&r.kit.tools(), &LoginCache::default(), json!({}));
    assert!(pf.ready, "{:?}", pf.warnings);
    assert_eq!(pf.engine.name, "claude");
    assert_eq!(pf.engine.signed_in, None);
    assert!(pf.claude.ok && pf.engine.chrome_engine);
    assert!(r.kit.calls().is_empty(), "the readiness check must not run claude");
}

/// TestReadiness.test_missing_engine, plus the other warnings and the shape of the answer.
#[test]
fn missing_engine_and_warnings() {
    let r = Ready::new();
    std::fs::remove_file(r.kit.bin.join("npx")).unwrap();
    let pf = r.check(&r.kit.tools(), &LoginCache::default(), json!({"ai_engine": "antigravity"}));
    assert!(!pf.ready);
    assert!(pf.warnings.contains(&"`agy` CLI not found in PATH (needed for Antigravity).".to_string()));
    assert!(pf.warnings.contains(&"`npx` binary not found in PATH (required for @playwright/mcp).".to_string()));
    assert!(
        pf.warnings.iter().any(|w| w.starts_with("Persistent browser profile has no saved session cookies yet — "))
    );
    let value = serde_json::to_value(&pf).unwrap();
    let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["ready", "engine", "claude", "npx", "browser", "cdp", "browser_profile", "cvs", "warnings"]);
    let engine_keys: Vec<&String> = value["engine"].as_object().unwrap().keys().collect();
    assert_eq!(
        engine_keys,
        [
            "name",
            "label",
            "chosen",
            "ok",
            "path",
            "signed_in",
            "model",
            "agy_model",
            "agy_model_set",
            "installed",
            "quota",
            "chrome_engine",
            "warnings"
        ]
    );
}

/// The profile lock: live pid, dead pid, foreign target, regular file.
#[test]
fn profile_lock() {
    let kit = Kit::new();
    let dir = kit.root().join("profile");
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(is_profile_locked(&dir), (false, String::new()));
    let lock = dir.join("SingletonLock");
    let me = std::process::id();
    std::os::unix::fs::symlink(format!("host-{me}"), &lock).unwrap();
    assert_eq!(
        is_profile_locked(&dir),
        (true, format!("Browser profile is currently held by active PID {me} (host-{me})."))
    );
    std::fs::remove_file(&lock).unwrap();
    std::os::unix::fs::symlink("host-2147483646", &lock).unwrap();
    assert_eq!(is_profile_locked(&dir), (false, String::new()));
    std::fs::remove_file(&lock).unwrap();
    std::os::unix::fs::symlink("strange", &lock).unwrap();
    assert_eq!(is_profile_locked(&dir), (true, "Browser profile lockfile exists (strange).".to_string()));
    std::fs::remove_file(&lock).unwrap();
    std::fs::write(&lock, "x").unwrap();
    assert_eq!(is_profile_locked(&dir), (true, "Browser profile SingletonLock is present.".to_string()));
}

/// TestLoginBrowserTakesOnlyWebAddresses.test_switches_and_other_schemes_are_dropped
#[test]
fn login_browser_takes_only_web_addresses() {
    let kit = Kit::new();
    let browser = kit.install("fake-browser");
    let root = Root::new(kit.root());
    let urls = [
        json!("--gpu-launcher=/bin/sh"),
        json!(" https://www.linkedin.com/login "),
        json!("file:///etc/passwd"),
        json!(7),
        json!("javascript:alert(1)"),
        json!("HTTP://x.com"),
    ];
    let res = launch_login_browser(&kit.tools(), &root, &browser.to_string_lossy(), Some(&urls));
    assert_eq!(res["ok"], true, "{res:?}");
    assert_eq!(res["urls"], json!(["https://www.linkedin.com/login", "HTTP://x.com"]));
    assert_eq!(res["browser"], real(&browser).to_string_lossy().as_ref());
    let keys: Vec<&String> = res.keys().collect();
    assert_eq!(keys, ["ok", "locked", "pid", "browser", "profile_dir", "urls"]);
    let calls = kit.wait_for_calls(1);
    let profile = real(&root.browser_profile_dir()).to_string_lossy().into_owned();
    assert_eq!(
        calls[0].argv,
        [
            format!("--user-data-dir={profile}"),
            "--remote-debugging-port=9333".into(),
            "--remote-debugging-address=127.0.0.1".into(),
            "--remote-allow-origins=*".into(),
            "--no-first-run".into(),
            "--no-default-browser-check".into(),
            "https://www.linkedin.com/login".into(),
            "HTTP://x.com".into()
        ]
    );
    let res = launch_login_browser(&kit.tools(), &root, &browser.to_string_lossy(), Some(&[json!("--only-a-switch")]));
    assert_eq!(res["urls"], json!(DEFAULT_LOGIN_URLS));
    // A locked profile: nothing starts.
    std::fs::write(root.browser_profile_dir().join("SingletonLock"), "x").unwrap();
    let res = launch_login_browser(&kit.tools(), &root, &browser.to_string_lossy(), None);
    assert_eq!(res["locked"], true);
    assert_eq!(
        res["error"],
        "Browser profile SingletonLock is present. Close the existing browser/automation session before opening the login browser."
    );
}

/// The preferred browser is used when it exists, resolved.
#[test]
fn preferred_browser_is_found() {
    let kit = Kit::new();
    let browser = kit.install("my-brave");
    let link = kit.root().join("brave-link");
    std::os::unix::fs::symlink(&browser, &link).unwrap();
    let tools = kit.tools();
    assert_eq!(
        find_browser_executable(&tools, &link.to_string_lossy()),
        Some(real(&browser).to_string_lossy().into_owned())
    );
    assert_eq!(find_browser_executable(&tools, "my-brave"), Some(real(&browser).to_string_lossy().into_owned()));
}

/// Playwright's cached Chromium, newest first, when no other browser exists on this computer.
#[test]
fn playwright_chromium_is_the_last_resort() {
    let kit = Kit::new();
    let tools = kit.tools();
    let defaults = default_browser_candidates(&kit.home);
    if defaults.iter().any(|d| giga_core::childenv::is_executable(Path::new(d))) {
        return; // a real browser is installed here; the cache is never reached
    }
    assert_eq!(find_browser_executable(&tools, ""), None);
    for rev in ["chromium-1100/chrome-linux", "chromium-1200/chrome-linux64"] {
        kit.install_at(&kit.home.join(".cache/ms-playwright").join(rev).join("chrome"), "#!/bin/sh\n");
    }
    let found = find_browser_executable(&tools, "").unwrap();
    assert!(found.ends_with("chromium-1200/chrome-linux64/chrome"), "{found}");
}

/// A tiny HTTP server on a random loopback port (never the login browser's 9333).
fn serve_once(answer: &'static str) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    assert_ne!(port, DEFAULT_CDP_PORT);
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut conn, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let _ = conn.read(&mut buf);
            let _ = conn.write_all(answer.as_bytes());
        }
    });
    port
}

/// detect_cdp_endpoint against a fake endpoint on another port.
#[test]
fn cdp_probe() {
    let port = serve_once(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 49\r\n\r\n{\"webSocketDebuggerUrl\": \"ws://127.0.0.1/x\"}     ",
    );
    assert_eq!(detect_cdp_endpoint(port), Some(format!("http://127.0.0.1:{port}")));
    let port = serve_once(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2C\r\n{\"webSocketDebuggerUrl\": \"ws://127.0.0.1/x\"}\r\n0\r\n\r\n",
    );
    assert_eq!(detect_cdp_endpoint(port), Some(format!("http://127.0.0.1:{port}")));
    let port = serve_once("HTTP/1.0 200 OK\r\n\r\n{\"Browser\": \"x\"}");
    assert_eq!(detect_cdp_endpoint(port), None);
    let port = serve_once("HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\n\r\n{}");
    assert_eq!(detect_cdp_endpoint(port), None);
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    assert_eq!(detect_cdp_endpoint(closed), None);
}

// ----------------------------------------------------------------------
// SystemHost
// ----------------------------------------------------------------------

/// `_notify_desktop`: notify-send -a "Application Optimizer" <title[:120]> <message[:400]>, detached.
#[test]
fn notify_send() {
    let kit = Kit::new();
    let host = SystemHost::new(kit.tools(), guard());
    host.notify("nothing installed", "no error either");
    kit.install("notify-send");
    let title = "T".repeat(130);
    let message = "ü".repeat(450);
    host.notify(&title, &message);
    let calls = kit.wait_for_calls(1);
    assert_eq!(calls[0].argv, ["-a".to_string(), "Application Optimizer".into(), "T".repeat(120), "ü".repeat(400)]);
}

/// SystemHost::limit_reset reads `agy usage` for an Antigravity quota without a time.
#[test]
fn host_limit_reset_reads_agy_usage() {
    let kit = Kit::new();
    kit.install("agy");
    let now = jiff::Timestamp::now().as_second();
    let reset = jiff::Timestamp::from_second(now + 7200).unwrap();
    let usage = format!("Gemini Models\tFive Hour Limit Remaining\t0%\t{}\n", giga_core::time::utc_iso(reset));
    let host = SystemHost::new(kit.tools_with(&[("FAKE_USAGE", &usage)], &[]), guard());
    let got = host.limit_reset("Model quota exhausted", AiEngine::Antigravity, "gemini-4-neon-medium").unwrap();
    assert_eq!(got, (now + 7200 + 60) as f64);
    assert_eq!(host.limit_reset("everything is fine", AiEngine::Antigravity, ""), None);
    assert_eq!(host.which("agy"), Some(kit.bin.join("agy")));
}

/// A Claude worker that may open Gmail gets the hook that keeps it out of Gmail's settings; without
/// `email_codes`, without the guard, or on Claude in Chrome, the command is as before.
#[test]
fn claude_worker_gets_the_gmail_hook() {
    let w = Worker::new();
    std::fs::create_dir_all(&w.shots).unwrap();
    let guard = GuardCommand { program: PathBuf::from("/opt/giga app/giga"), args: vec!["agy-guard".into()] };
    let mut runner = w.claude(w.kit.tools());
    runner.guard = Some(guard.clone());
    runner.run("PROMPT", &w.shots, "playwright_mcp", None, &cfg(json!({}))).unwrap();
    let argv = &w.kit.calls()[0].argv;
    let settings: Value = serde_json::from_str(after(argv, "--settings")).unwrap();
    let hook = &settings["hooks"]["PreToolUse"][0];
    assert_eq!(hook["matcher"], "mcp__playwright__browser_navigate|mcp__playwright__browser_tabs");
    assert_eq!(hook["hooks"][0]["command"], "'/opt/giga app/giga' agy-guard claude");
    assert_eq!(after(argv, "--permission-mode"), "dontAsk", "still locked down");

    runner.run("PROMPT", &w.shots, "playwright_mcp", None, &cfg(json!({"email_codes": false}))).unwrap();
    runner.run("PROMPT", &w.shots, "chrome", None, &cfg(json!({}))).unwrap();
    runner.guard = None;
    runner.run("PROMPT", &w.shots, "playwright_mcp", None, &cfg(json!({}))).unwrap();
    for call in &w.kit.calls()[1..] {
        assert!(!call.argv.contains(&"--settings".to_string()), "{:?}", call.argv);
    }
}
