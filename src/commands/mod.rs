//! Subcommand dispatch.

use anyhow::{Result, bail};

use crate::cli::{Cli, Command};
use crate::layout::{Env, Layout, Overrides, Scope};

pub fn run(cli: Cli) -> Result<()> {
    let scope = if cli.global.system { Scope::System } else { Scope::User };
    let layout = Layout::resolve(scope, &Overrides::from(&cli.global), &Env::from_process())?;
    let name = match cli.command {
        Command::Install(_) => "install",
        Command::Update(_) => "update",
        Command::Uninstall(_) => "uninstall",
        Command::List(_) => "list",
    };
    let _ = layout;
    bail!("`{name}` isn't implemented yet")
}
