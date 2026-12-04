//! `update`: replace an installed app with a newer AppImage.
//!
//! An update is an install in [`Mode::Replace`]: the new version is fully
//! extracted and prepared before the old one is touched, so a failed update
//! leaves the old version working. The app keeps its name, and keeps a menu
//! entry only if it had one.

use anyhow::{Result, anyhow};

use crate::cli::UpdateArgs;
use crate::commands::install::{self, Mode, Request};
use crate::layout::Layout;
use crate::manifest::Manifest;
use crate::name;

pub fn run(layout: &Layout, dry_run: bool, args: &UpdateArgs) -> Result<()> {
    name::validate(&args.app)?;
    let manifest = Manifest::read(&layout.app_dir(&args.app))?.ok_or_else(|| {
        anyhow!(
            "`{}` isn't installed by app_image_installer in {} (see `list`)",
            args.app,
            layout.apps_dir.display()
        )
    })?;
    install::run(
        layout,
        dry_run,
        Request {
            appimage: &args.appimage,
            name: Some(&args.app),
            mode: Mode::Replace,
            force: false,
            desktop: manifest.desktop_file.is_some(),
            remove_source: args.remove_source,
            allow_exec: args.allow_exec,
        },
    )
}
