//! Command-line interface definition.
//!
//! Every subcommand agrees on the on-disk layout through [`crate::layout`]; the
//! global options here only choose which layout to use.

use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "app_image_installer",
    version,
    about = "Extract AppImages and install them as regular applications.",
    long_about = "Extract AppImages and install them as regular applications.\n\n\
        Each app is unpacked once into its own directory, gets a command in your bin \
        directory, and (unless --no-desktop is used) an entry in the application menu.\n\n\
        Per user (default):  ~/.local/share/appimages/{app}, ~/.local/bin/{app}\n\
        System (--system):   /opt/appimages/{app}, /usr/local/bin/{app}"
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Args)]
pub struct GlobalArgs {
    /// Install for all users into /opt/appimages and /usr/local/bin. Needs root.
    #[arg(long, global = true)]
    pub system: bool,

    /// Directory that holds one subdirectory per installed app.
    /// Default: ~/.local/share/appimages, or /opt/appimages with --system.
    #[arg(long, global = true, value_name = "DIR")]
    pub apps_dir: Option<PathBuf>,

    /// Directory for the command that starts each app.
    /// Default: ~/.local/bin, or /usr/local/bin with --system.
    #[arg(long, global = true, value_name = "DIR")]
    pub bin_dir: Option<PathBuf>,

    /// Directory for application-menu (.desktop) entries.
    /// Default: ~/.local/share/applications, or /usr/local/share/applications with --system.
    #[arg(long, global = true, value_name = "DIR")]
    pub applications_dir: Option<PathBuf>,

    /// Print what would be done without changing anything.
    #[arg(long, global = true)]
    pub dry_run: bool,

    /// Print more detail. Repeat for more (-vv).
    #[arg(short, long, global = true, action = ArgAction::Count, conflicts_with = "quiet")]
    pub verbose: u8,

    /// Print only errors.
    #[arg(short, long, global = true)]
    pub quiet: bool,
}

impl GlobalArgs {
    /// True when any directory override is given.
    pub fn has_dir_overrides(&self) -> bool {
        self.apps_dir.is_some() || self.bin_dir.is_some() || self.applications_dir.is_some()
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Extract an AppImage and install it.
    Install(InstallArgs),
    /// Replace an installed app with a newer AppImage.
    Update(UpdateArgs),
    /// Remove an installed app, its command, and its menu entry.
    Uninstall(UninstallArgs),
    /// List the apps installed by this tool.
    List(ListArgs),
}

#[derive(Debug, Args)]
pub struct InstallArgs {
    /// Path to the .AppImage file to install.
    #[arg(value_name = "APPIMAGE")]
    pub appimage: PathBuf,

    /// Name for the install directory and the command. Defaults to a name derived
    /// from the file name, e.g. MyApp-1.2.3-x86_64.AppImage -> myapp.
    #[arg(short, long, value_name = "NAME")]
    pub name: Option<String>,

    /// Replace an existing install of the same name, or an existing file at the
    /// command's path that this tool didn't create.
    #[arg(short, long)]
    pub force: bool,

    /// Don't add an entry to the application menu.
    #[arg(long)]
    pub no_desktop: bool,

    /// Delete the .AppImage file after a successful install.
    #[arg(long)]
    pub remove_source: bool,

    /// Allow running the AppImage to extract it (`--appimage-extract`) when running
    /// as root. Only needed for AppImages this tool can't read itself.
    #[arg(long)]
    pub allow_exec: bool,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Name of the installed app.
    #[arg(value_name = "APP")]
    pub app: String,

    /// Path to the new .AppImage file.
    #[arg(value_name = "APPIMAGE")]
    pub appimage: PathBuf,

    /// Delete the new .AppImage file after a successful update.
    #[arg(long)]
    pub remove_source: bool,

    /// Allow running the AppImage to extract it when running as root.
    #[arg(long)]
    pub allow_exec: bool,
}

#[derive(Debug, Args)]
pub struct UninstallArgs {
    /// Name of the installed app.
    #[arg(value_name = "APP")]
    pub app: String,

    /// Don't ask for confirmation.
    #[arg(short, long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// List both per-user and system-wide installs.
    #[arg(long)]
    pub all: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn global_flags_work_after_the_subcommand() {
        let cli = Cli::try_parse_from(["aii", "install", "x.AppImage", "--system", "-vv"]).unwrap();
        assert!(cli.global.system);
        assert_eq!(cli.global.verbose, 2);
    }

    #[test]
    fn quiet_conflicts_with_verbose() {
        assert!(Cli::try_parse_from(["aii", "-q", "-v", "list"]).is_err());
    }
}
