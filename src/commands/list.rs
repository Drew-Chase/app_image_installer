//! `list`: show the apps installed by this tool.
//!
//! An app is listed if its directory in the apps directory has a manifest.
//! The list is data, so it's printed even with `-q`.

use std::fs;
use std::io;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use crate::cli::{GlobalArgs, ListArgs};
use crate::commands::{OLD_PREFIX, STAGING_PREFIX};
use crate::fsutil;
use crate::launcher::{self, LauncherState};
use crate::layout::{Env, Layout, Overrides, Scope};
use crate::manifest::Manifest;
use crate::output::{self, warning};

pub fn run(
    global: &GlobalArgs,
    args: &ListArgs,
    scope: Scope,
    overrides: &Overrides,
    env: &Env,
) -> Result<()> {
    if args.all && (global.system || global.has_dir_overrides()) {
        bail!("--all can't be combined with --system or the directory options");
    }
    let scopes = if args.all {
        vec![Scope::User, Scope::System]
    } else {
        vec![scope]
    };
    for (i, scope) in scopes.into_iter().enumerate() {
        let layout = match Layout::resolve(scope, overrides, env) {
            Ok(layout) => layout,
            Err(error) if args.all => {
                warning!("skipping {} installs: {error:#}", scope.as_str());
                continue;
            }
            Err(error) => return Err(error),
        };
        if i > 0 {
            println!();
        }
        print_scope(&layout)?;
    }
    Ok(())
}

struct Row {
    name: String,
    version: String,
    notes: Vec<String>,
    details: Vec<String>,
}

fn print_scope(layout: &Layout) -> Result<()> {
    let (rows, leftovers) = scan(layout)?;
    let label = match layout.scope {
        Scope::User => "Per-user apps",
        Scope::System => "System-wide apps",
    };
    if rows.is_empty() {
        println!("{label}: none installed in {}", layout.apps_dir.display());
    } else {
        println!("{label} in {}:", layout.apps_dir.display());
        let name_width = rows.iter().map(|row| row.name.len()).max().unwrap_or(0);
        let version_width = rows.iter().map(|row| row.version.len()).max().unwrap_or(0);
        for row in &rows {
            let notes = if row.notes.is_empty() {
                String::new()
            } else {
                format!("  ({})", row.notes.join(", "))
            };
            println!(
                "  {:name_width$}  {:version_width$}{notes}",
                row.name, row.version
            );
            if output::level() >= 2 {
                for detail in &row.details {
                    println!("      {detail}");
                }
            }
        }
    }
    if output::level() >= 2 {
        for leftover in leftovers {
            println!("  leftover from an interrupted run: {}", leftover.display());
        }
    }
    Ok(())
}

fn scan(layout: &Layout) -> Result<(Vec<Row>, Vec<PathBuf>)> {
    let entries = match fs::read_dir(&layout.apps_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((Vec::new(), Vec::new()));
        }
        Err(error) => {
            return Err(error).with_context(|| format!("can't read {}", layout.apps_dir.display()));
        }
    };
    let mut rows = Vec::new();
    let mut leftovers = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') {
            if file_name.starts_with(STAGING_PREFIX) || file_name.starts_with(OLD_PREFIX) {
                leftovers.push(path);
            }
            continue;
        }
        if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        let manifest = match Manifest::read(&path) {
            Ok(Some(manifest)) => manifest,
            Ok(None) => continue,
            Err(error) => {
                rows.push(Row {
                    name: file_name,
                    version: "-".into(),
                    notes: vec![format!("{error:#}")],
                    details: Vec::new(),
                });
                continue;
            }
        };
        let mut notes = Vec::new();
        match launcher::classify(&manifest.launcher, &manifest.name, &path) {
            Ok(LauncherState::Ours) => {}
            Ok(LauncherState::Missing) => notes.push("command missing".to_string()),
            Ok(_) => notes.push("command replaced by another file".to_string()),
            Err(error) => notes.push(format!("{error:#}")),
        }
        if let Some(desktop) = &manifest.desktop_file
            && !fsutil::exists_no_follow(desktop)
        {
            notes.push("menu entry missing".to_string());
        }
        let mut details = vec![
            format!("files:      {}", path.display()),
            format!("command:    {}", manifest.launcher.display()),
        ];
        if let Some(desktop) = &manifest.desktop_file {
            details.push(format!("menu entry: {}", desktop.display()));
        }
        details.push(format!(
            "installed:  {} from {} ({} extraction)",
            format_date(manifest.installed_at),
            manifest.source,
            manifest.extractor
        ));
        rows.push(Row {
            name: manifest.name,
            version: manifest.version.unwrap_or_else(|| "-".into()),
            notes,
            details,
        });
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    leftovers.sort();
    Ok((rows, leftovers))
}

/// Formats seconds since the Unix epoch as a UTC date (`YYYY-MM-DD`).
fn format_date(secs: u64) -> String {
    // Howard Hinnant's civil_from_days.
    let days = (secs / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dates() {
        assert_eq!(format_date(0), "1970-01-01");
        assert_eq!(format_date(1_733_000_000), "2024-11-30");
        assert_eq!(format_date(951_782_400), "2000-02-29");
    }
}
