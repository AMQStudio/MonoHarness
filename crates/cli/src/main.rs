//! `monoharness` CLI binary entrypoint.

#![forbid(unsafe_code)]

use std::io;
use std::process::ExitCode;

use clap::Parser;
use monoharness_cli::{Cli, Commands, execute_cli};

fn main() -> ExitCode {
    monoharness_gateway::supervisor::forbid_library_telemetry();
    let cli = Cli::parse();
    if let Some(Commands::BuiltinWorkspace { args }) = cli.command {
        monoharness_cli::run_builtin_workspace(&args);
        return ExitCode::SUCCESS;
    }
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let outcome = execute_cli(cli, &mut stdout, &mut stderr);
    ExitCode::from(outcome.exit_code)
}
