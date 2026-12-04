//! `uninstall`: remove an app, its launcher, and its menu entry.
//!
//! Only removes what this tool created: the app directory must have a
//! manifest, the launcher must be our script for this app directory, and the
//! desktop entry must carry our marker for this app. Anything else found at
//! those paths is left alone with a warning.

use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::cli::UninstallArgs;
use crate::commands::OLD_PREFIX;
use crate::desktop;
use crate::fsutil;
use crate::launcher::{self, LauncherState};
use crate::layout::{Layout, Scope};
use crate::manifest::Manifest;
use crate::name;
use crate::output::{info, warning};

pub fn run(layout: &Layout, dry_run: bool, args: &UninstallArgs) -> Result<()> {
    name::validate(&args.app)?;
    let app_dir = layout.app_dir(&args.app);
    let manifest = match Manifest::read(&app_dir)? {
        Some(manifest) if manifest.name == args.app => manifest,
        Some(_) | None if fsutil::exists_no_follow(&app_dir) => {
            bail!(
                "{} wasn't installed by app_image_installer, so it won't be removed",
                app_dir.display()
            )
        }
        _ => bail!(
            "`{}` isn't installed in {}{}",
            args.app,
            layout.apps_dir.display(),
            if layout.scope == Scope::User {
                " (for a system-wide install, add --system)"
            } else {
                ""
            }
        ),
    };
    if manifest.scope != layout.scope {
        bail!(
            "{} was installed with {} scope; use the same scope to remove it",
            app_dir.display(),
            manifest.scope.as_str()
        );
    }

    let launcher_state = launcher::classify(&manifest.launcher, &manifest.name, &app_dir)?;
    let desktop_file = manifest
        .desktop_file
        .as_deref()
        .filter(|path| fsutil::exists_no_follow(path));

    info!(
        "Removing {}{}:",
        manifest.name,
        manifest
            .version
            .as_deref()
            .map(|v| format!(" ({v})"))
            .unwrap_or_default()
    );
    info!("  {}", app_dir.display());
    if launcher_state == LauncherState::Ours {
        info!("  {}", manifest.launcher.display());
    }
    if let Some(path) = desktop_file {
        info!("  {}", path.display());
    }
    if dry_run {
        return Ok(());
    }
    if !args.yes {
        confirm(&format!("Remove {}?", manifest.name))?;
    }

    let mut removed_desktop = false;
    if let Some(path) = desktop_file {
        if desktop::is_ours(path, &manifest.name) {
            fs::remove_file(path).with_context(|| format!("can't remove {}", path.display()))?;
            removed_desktop = true;
        } else {
            warning!(
                "{} wasn't written by app_image_installer for {}; leaving it",
                path.display(),
                manifest.name
            );
        }
    }

    match launcher_state {
        LauncherState::Ours => fs::remove_file(&manifest.launcher)
            .with_context(|| format!("can't remove {}", manifest.launcher.display()))?,
        LauncherState::Missing => {}
        LauncherState::Foreign(what) => warning!(
            "{} is {what} that app_image_installer didn't create; leaving it",
            manifest.launcher.display()
        ),
        LauncherState::Directory => {
            warning!("{} is a directory; leaving it", manifest.launcher.display())
        }
    }

    // Move the directory aside first, so a failure partway through deleting
    // never leaves a half-deleted app under the real name.
    let old = fsutil::unique_path(&layout.apps_dir, &format!("{OLD_PREFIX}{}-", manifest.name));
    fs::rename(&app_dir, &old).with_context(|| format!("can't remove {}", app_dir.display()))?;
    fsutil::remove_dir_tree(&old).with_context(|| format!("can't delete {}", old.display()))?;

    if removed_desktop && let Some(dir) = desktop_file.and_then(Path::parent) {
        desktop::refresh_database(dir);
    }
    info!("Removed {}.", manifest.name);
    Ok(())
}

fn confirm(question: &str) -> Result<()> {
    if !io::stdin().is_terminal() {
        bail!("input isn't a terminal, so confirmation can't be asked; pass --yes to uninstall");
    }
    eprint!("{question} [y/N] ");
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        bail!("cancelled; nothing was removed")
    }
}
