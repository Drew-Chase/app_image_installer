//! Subcommand dispatch.

pub mod install;
pub mod list;
pub mod uninstall;
pub mod update;

use anyhow::Result;

use crate::cli::{Cli, Command};
use crate::layout::{Env, Layout, Overrides, Scope};
use crate::output::{info, warning};
use crate::platform;

/// Prefix of the temporary directory an install extracts into, inside the
/// apps directory.
pub const STAGING_PREFIX: &str = ".aii-staging-";
/// Prefix a replaced or uninstalled app directory is renamed to before it's
/// deleted.
pub const OLD_PREFIX: &str = ".aii-old-";

pub fn run(cli: Cli) -> Result<()> {
    let global = &cli.global;
    let scope = if global.system {
        Scope::System
    } else {
        Scope::User
    };
    let overrides = Overrides::from(global);
    let env = Env::from_process();

    if let Command::List(args) = &cli.command {
        return list::run(global, args, scope, &overrides, &env);
    }

    let layout = Layout::resolve(scope, &overrides, &env)?;
    if global.dry_run {
        info!("Dry run: nothing will be changed.");
    } else {
        layout.require_write_access()?;
    }
    if scope == Scope::User && platform::is_root() {
        warning!(
            "running as root without --system: this uses root's own directories ({}). \
             Use --system to install for all users.",
            layout.apps_dir.display()
        );
    }

    match &cli.command {
        Command::Install(args) => install::run(
            &layout,
            global.dry_run,
            install::Request {
                appimage: &args.appimage,
                name: args.name.as_deref(),
                mode: install::Mode::Fresh,
                force: args.force,
                desktop: !args.no_desktop,
                remove_source: args.remove_source,
                allow_exec: args.allow_exec,
            },
        ),
        Command::Update(args) => update::run(&layout, global.dry_run, args),
        Command::Uninstall(args) => uninstall::run(&layout, global.dry_run, args),
        Command::List(_) => unreachable!("handled above"),
    }
}
