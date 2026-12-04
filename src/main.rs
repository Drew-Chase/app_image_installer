//! App Image Installer: extracts AppImages and installs them as regular
//! applications, per user or system-wide. See README.md for the CLI and
//! AGENTS.md for the design notes.

mod appimage;
mod cli;
mod commands;
mod desktop;
mod extract;
#[cfg(test)]
mod fixture;
mod fsutil;
mod launcher;
mod layout;
mod manifest;
mod name;
mod output;
mod platform;

use std::process::ExitCode;

use clap::Parser;

use crate::cli::Cli;

fn main() -> ExitCode {
    // Usage errors exit with code 2 from clap.
    let cli = Cli::parse();
    output::set_level(cli.global.quiet, cli.global.verbose);

    if !platform::SUPPORTED {
        eprintln!("error: app_image_installer only runs on Linux.");
        return ExitCode::FAILURE;
    }

    match commands::run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            for cause in error.chain().skip(1) {
                eprintln!("  caused by: {cause}");
            }
            ExitCode::FAILURE
        }
    }
}
