//! The subcommands (`cmd_*` of cli.py). Output lines and exit codes are cli.py's
//! (docs/rust-port/inventory.md, "CLI").

use std::process::ExitCode;

use crate::cli::{Cli, Command};

/// Runs one subcommand. Exit codes as cli.py: 0, 1 (`sys.exit(1)` / an error), 2 (discovery paused).
pub fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    match cli.cmd {
        Command::Serve { .. } => todo!("WP5: giga serve (giga_server::run_until_signal)"),
        Command::Harvest { .. } => todo!("WP5: cmd_harvest"),
        Command::Top { .. } => todo!("WP5: cmd_top"),
        Command::Export => todo!("WP5: cmd_export"),
        Command::Preflight => todo!("WP5: cmd_preflight"),
        Command::Engine { .. } => todo!("WP5: cmd_engine"),
        Command::BrowserLogin { .. } => todo!("WP5: cmd_browser_login"),
        Command::Discover { .. } => todo!("WP5: cmd_discover"),
        Command::Apply { .. } => todo!("WP5: cmd_apply"),
        Command::AutoApply { .. } => todo!("WP5: cmd_auto_apply"),
        Command::Runs { .. } => todo!("WP5: cmd_runs"),
        Command::ClearHistory => todo!("WP5: cmd_clear_history"),
    }
}
