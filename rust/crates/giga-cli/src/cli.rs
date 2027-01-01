//! The command line, with cli.py's subcommands, options and defaults.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(name = "giga", about = "Application Optimizer CLI")]
pub struct Cli {
    /// The folder with config/ and data/ (default: APPLICATION_OPTIMIZER_HOME, else the current
    /// folder if it has config/, else the folder of the binary's checkout).
    #[arg(long, global = true)]
    pub root: Option<PathBuf>,
    #[command(subcommand)]
    pub cmd: Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum EngineChoice {
    Claude,
    Antigravity,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Portal {
    Kariyer,
    Linkedin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum BrowserEngine {
    PlaywrightMcp,
    Chrome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum Mode {
    DraftAndPause,
    AutoSubmit,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the web app (replaces `python3 app.py`).
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8787, allow_negative_numbers = true)]
        port: u16,
        /// Serve the page from this folder instead of the built-in copy.
        #[arg(long)]
        static_dir: Option<PathBuf>,
    },
    /// Harvest open roles (all, TR, NATO, linkedin, ats, public)
    Harvest {
        #[arg(long, default_value_t = 38, allow_negative_numbers = true)]
        min_score: i64,
        /// all, TR, NATO, linkedin, ats, public
        #[arg(long, default_value = "all")]
        mode: String,
    },
    /// Show top scored jobs
    Top {
        #[arg(long, default_value_t = 20, allow_negative_numbers = true)]
        limit: i64,
        #[arg(long, default_value = "all")]
        region: String,
        #[arg(long, default_value = "all")]
        track: String,
    },
    /// Export tracker to data/applications_export.csv
    Export,
    /// Check the AI engine, npx, browser, profile cookies, CVs, and daily cap
    Preflight,
    /// Show or choose the AI engine: claude, antigravity or auto
    Engine {
        choice: Option<EngineChoice>,
        /// Antigravity model (from `agy models`); empty for the default
        #[arg(long)]
        model: Option<String>,
    },
    /// Launch persistent Brave/Chromium window to log into portals once
    BrowserLogin {
        /// Optional custom URLs (defaults to LinkedIn + Kariyer.net)
        #[arg(long, num_args = 0..)]
        urls: Option<Vec<String>>,
    },
    /// Discover jobs via the logged-in browser session (Kariyer.net / LinkedIn)
    Discover {
        #[arg(long, value_enum, default_value = "kariyer")]
        portal: Portal,
        /// Preset index from config/companies.json kariyer_queries
        #[arg(long, default_value_t = 0, allow_negative_numbers = true)]
        query_index: i64,
        /// Custom search results URL
        #[arg(long, default_value = "")]
        url: String,
        /// Custom label for the discovery query
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long, default_value_t = 15, allow_negative_numbers = true)]
        max_jobs: i64,
        #[arg(long, value_enum, default_value = "playwright_mcp")]
        engine: BrowserEngine,
    },
    /// Apply to a single job through the browser worker
    Apply {
        #[arg(long, allow_negative_numbers = true)]
        job_id: i64,
        #[arg(long, value_enum, default_value = "draft_and_pause")]
        mode: Mode,
        /// Optional path to specific CV PDF override
        #[arg(long, default_value = "")]
        cv: String,
        #[arg(long, value_enum, default_value = "playwright_mcp")]
        engine: BrowserEngine,
    },
    /// Run background autopilot queue across matching jobs
    AutoApply {
        #[arg(long, value_enum, default_value = "auto_submit")]
        mode: Mode,
        /// all or comma-separated: linkedin,kariyer,ats,baykar
        #[arg(long, default_value = "all")]
        sources: String,
        #[arg(long, default_value_t = 65, allow_negative_numbers = true)]
        min_score: i64,
        /// Max jobs in this batch
        #[arg(long = "max", default_value_t = 10, allow_negative_numbers = true)]
        max_count: i64,
        #[arg(long)]
        shortlisted_only: bool,
        #[arg(long, default_value_t = 35, allow_negative_numbers = true)]
        cooldown_min: i64,
        #[arg(long, default_value_t = 65, allow_negative_numbers = true)]
        cooldown_max: i64,
        #[arg(long, value_enum, default_value = "playwright_mcp")]
        engine: BrowserEngine,
        /// Optional CV PDF override for all queued jobs
        #[arg(long, default_value = "")]
        cv: String,
    },
    /// List recent automation runs
    Runs {
        /// all, paused, or a specific run status
        #[arg(long, default_value = "all")]
        status: String,
        #[arg(long, default_value_t = 20, allow_negative_numbers = true)]
        limit: i64,
    },
    /// Delete finished run records and their screenshots
    ClearHistory,
    /// Bring the sent jobs of an older applications.db (a backup from before the database was
    /// replaced) into this one, so no role is applied to twice; the older file is only read
    ImportHistory {
        /// The older database file
        old_db: PathBuf,
    },
    /// Show the next jobs Auto-Apply would pick under the saved settings, scored with today's rules
    /// (nothing is saved or sent)
    QueuePreview {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_subcommands_of_cli_py_parse() {
        for args in [
            vec!["giga", "harvest", "--min-score", "40", "--mode", "TR"],
            vec!["giga", "top", "--limit", "5"],
            vec!["giga", "engine", "antigravity", "--model", ""],
            vec!["giga", "browser-login", "--urls", "https://a.com,https://b.com"],
            vec!["giga", "discover", "--portal", "linkedin", "--engine", "chrome"],
            vec!["giga", "apply", "--job-id", "3", "--mode", "auto_submit"],
            vec!["giga", "auto-apply", "--max", "2", "--shortlisted-only", "--sources", "linkedin,ats"],
            vec!["giga", "runs", "--status", "paused"],
            vec!["giga", "clear-history"],
            vec!["giga", "import-history", "data/backup/applications.db"],
            vec!["giga", "queue-preview", "--limit", "5"],
            vec!["giga", "export"],
            vec!["giga", "preflight"],
            vec!["giga", "--root", "/tmp/x", "serve", "--port", "0"],
            // argparse takes negative numbers for `type=int` options.
            vec!["giga", "runs", "--limit", "-1"],
            vec!["giga", "top", "--limit", "-2"],
            vec!["giga", "auto-apply", "--min-score", "-5", "--max", "-1"],
            vec!["giga", "apply", "--job-id", "-3"],
        ] {
            Cli::try_parse_from(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        }
    }
}
