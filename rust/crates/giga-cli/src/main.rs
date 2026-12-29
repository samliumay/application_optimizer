//! `giga`: the one binary of the Rust port.
//!
//! * `giga serve [--host 127.0.0.1] [--port 8787] [--root DIR]` replaces `python3 app.py`;
//! * `giga harvest|top|export|preflight|engine|browser-login|discover|apply|auto-apply|runs|clear-history`
//!   replace `python3 cli.py ...`, with the same options, output and exit codes;
//! * `giga agy-guard browser|none` is the Antigravity PreToolUse hook (run by agy, not by people).

mod cli;
mod commands;

use std::process::ExitCode;

fn main() -> ExitCode {
    // The guard hook first: no logging, no config, nothing else (agy runs it before every tool call).
    let args: Vec<String> = std::env::args().collect();
    if let Some(code) = giga_engine::guard::dispatch_from_args(&args) {
        return ExitCode::from(code.clamp(0, 255) as u8);
    }
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("GIGA_LOG").unwrap_or_else(|_| "warn".into()))
        .with_writer(std::io::stderr)
        .init();
    let cli = <cli::Cli as clap::Parser>::parse();
    match commands::run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("ERROR: {e}");
            ExitCode::from(1)
        }
    }
}
