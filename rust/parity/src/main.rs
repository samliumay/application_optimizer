//! `giga-parity [--python-only] [--record DIR]`: see `rust/parity/run.sh`.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = giga_parity::Options {
        python_only: args.iter().any(|a| a == "--python-only"),
        record: args.iter().position(|a| a == "--record").and_then(|i| args.get(i + 1)).map(Into::into),
        sandboxed: std::env::var_os("GIGA_PARITY_SANDBOXED").is_some(),
    };
    match giga_parity::run(&options) {
        Ok(report) => {
            print!("{}", report.render());
            if report.failed() { ExitCode::from(1) } else { ExitCode::SUCCESS }
        }
        Err(e) => {
            eprintln!("giga-parity: {e:#}");
            ExitCode::from(2)
        }
    }
}
