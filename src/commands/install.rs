//! `install` (and `update`, which is an install in [`Mode::Replace`]).
//!
//! Order of operations, so a failure never leaves a half-installed app:
//! 1. Preflight: inspect the AppImage, work out the name, check every target
//!    path for conflicts. Nothing is written.
//! 2. Extract into a staging directory inside the apps directory (same file
//!    system, so the final move is a rename). Prepare the desktop entry and
//!    manifest there.
//! 3. Commit: move the app directory into place, write the launcher and the
//!    desktop entry. Each step records how to undo it; if a later step fails,
//!    earlier ones are rolled back and an update leaves the old version.
//! 4. Clean up: delete the previous version and backups.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};

use crate::appimage::{self, AppImageType};
use crate::commands::{OLD_PREFIX, STAGING_PREFIX};
use crate::desktop::{self, DesktopEntry, Integration, MAIN_GROUP};
use crate::extract::{self, Method, native::NativeImage};
use crate::fsutil;
use crate::launcher::{self, LauncherState};
use crate::layout::Layout;
use crate::manifest::Manifest;
use crate::name;
use crate::output::{detail, info, warning};
use crate::platform;

/// Leftover staging and old-version directories older than this are removed.
const LEFTOVER_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `install`: the app must not exist yet, unless `force` is set.
    Fresh,
    /// `update`: the app must exist and is replaced.
    Replace,
}

pub struct Request<'a> {
    pub appimage: &'a Path,
    pub name: Option<&'a str>,
    pub mode: Mode,
    pub force: bool,
    /// Whether to add an application-menu entry.
    pub desktop: bool,
    pub remove_source: bool,
    pub allow_exec: bool,
}

pub fn run(layout: &Layout, dry_run: bool, request: Request) -> Result<()> {
    // ---- 1. Preflight ----
    let appimage = std::path::absolute(request.appimage)
        .with_context(|| format!("can't resolve {}", request.appimage.display()))?;
    let meta =
        fs::metadata(&appimage).with_context(|| format!("can't open {}", appimage.display()))?;
    if !meta.is_file() {
        bail!("{} isn't a file", appimage.display());
    }
    let file_name = appimage
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let info = appimage::inspect(&appimage)?;
    detail!(
        "{file_name}: {}, {} at byte {}",
        info.kind,
        info.payload,
        info.payload_offset
    );
    if info.kind == AppImageType::Unknown {
        warning!("{file_name} has no AppImage magic bytes; treating it as a Type 2 AppImage");
    }
    if let Some(arch) = info.foreign_arch() {
        warning!(
            "{file_name} is built for {arch}, but this machine is {}; it probably won't run",
            std::env::consts::ARCH
        );
    }

    let is_root = platform::is_root();
    let mut method = extract::preferred(&info);
    let native = match method {
        Method::Native => match NativeImage::open(&appimage, info.payload_offset) {
            Ok(image) => Some(image),
            Err(error) => {
                warning!("{error:#}; falling back to --appimage-extract");
                method = Method::Runtime;
                None
            }
        },
        Method::Runtime => None,
    };
    if method == Method::Runtime {
        extract::check_runtime_allowed(&info, is_root, request.allow_exec)?;
    }
    let preview = native
        .as_ref()
        .and_then(|image| match image.root_desktop() {
            Ok(entry) => entry,
            Err(error) => {
                detail!("can't read the desktop entry before extracting: {error:#}");
                None
            }
        });

    let name = resolve_name(request.name, &file_name, preview.as_ref())?;
    let app_dir = layout.app_dir(&name);
    let launcher_path = layout.launcher_path(&name);
    let desktop_path = layout.desktop_path(&name);

    let existing = existing_install(&app_dir, &name)?;
    match (request.mode, &existing) {
        (Mode::Fresh, Some(old)) if !request.force => bail!(
            "{name}{} is already installed in {}. Use `update {name} <APPIMAGE>` to replace it, \
             or `install --force`.",
            version_suffix(old.version.as_deref()),
            app_dir.display()
        ),
        (Mode::Replace, None) => bail!("{name} isn't installed in {}", layout.apps_dir.display()),
        _ => {}
    }
    if let Some(old) = &existing
        && old.scope != layout.scope
    {
        bail!(
            "{} was installed with {} scope; use the same scope to replace it",
            app_dir.display(),
            old.scope.as_str()
        );
    }

    match launcher::classify(&launcher_path, &name, &app_dir)? {
        LauncherState::Directory => {
            bail!(
                "{} is a directory; refusing to replace it",
                launcher_path.display()
            )
        }
        LauncherState::Foreign(what) if !request.force => bail!(
            "{} already exists ({what}) and wasn't created by app_image_installer. \
             Use `install --force` to replace it, or --name to pick another name.",
            launcher_path.display()
        ),
        LauncherState::Foreign(what) => {
            warning!(
                "replacing {} ({what}) because of --force",
                launcher_path.display()
            )
        }
        LauncherState::Missing | LauncherState::Ours => {}
    }

    let mut want_desktop = request.desktop;
    if want_desktop
        && preview
            .as_ref()
            .is_some_and(|(_, entry)| !entry.wants_integration())
    {
        info!(
            "Not adding a menu entry: the AppImage asks not to be integrated (X-AppImage-Integrate=false)"
        );
        want_desktop = false;
    }
    if want_desktop
        && fsutil::exists_no_follow(&desktop_path)
        && !desktop::is_ours(&desktop_path, &name)
    {
        if desktop_path.is_dir() || !request.force {
            bail!(
                "{} already exists and wasn't created by app_image_installer. \
                 Use --force to replace it, or --no-desktop.",
                desktop_path.display()
            );
        }
        warning!("replacing {} because of --force", desktop_path.display());
    }

    if dry_run {
        let new_version = preview.as_ref().and_then(|(_, entry)| entry.version());
        print_plan(&PlanSummary {
            file_name: &file_name,
            name: &name,
            info: &info,
            method,
            app_dir: &app_dir,
            launcher: &launcher_path,
            desktop: want_desktop.then_some(desktop_path.as_path()),
            existing: existing.as_ref(),
            new_version: new_version.as_deref(),
        });
        return Ok(());
    }

    // ---- 2. Extract and prepare ----
    info!("Installing {file_name} as `{name}`");
    fs::create_dir_all(&layout.apps_dir)
        .with_context(|| format!("can't create {}", layout.apps_dir.display()))?;
    remove_stale_leftovers(&layout.apps_dir);
    let staging = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(&layout.apps_dir)
        .with_context(|| {
            format!(
                "can't create a staging directory in {}",
                layout.apps_dir.display()
            )
        })?;
    let tree = staging.path().join("app");
    let method = match extract::extract(
        &appimage,
        &info,
        native.as_ref(),
        &tree,
        is_root,
        request.allow_exec,
    ) {
        Ok(method) => method,
        Err(error) => {
            let _ = fsutil::remove_dir_tree(staging.path());
            return Err(error);
        }
    };
    drop(native);

    let prepared = prepare(&tree, layout, &name, &file_name, method, want_desktop)?;

    // ---- 3. Commit ----
    let mut transaction = Transaction::default();
    let removed_desktop = match commit(
        &mut transaction,
        layout,
        &tree,
        &prepared,
        existing.as_ref(),
    ) {
        Ok(removed_desktop) => removed_desktop,
        Err(error) => {
            transaction.rollback();
            return Err(error);
        }
    };
    transaction.finish();
    drop(staging);

    // ---- 4. Report ----
    if prepared.desktop_text.is_some() || removed_desktop {
        desktop::refresh_database(&layout.applications_dir);
    }
    if request.remove_source {
        match fs::remove_file(&appimage) {
            Ok(()) => detail!("Deleted {}", appimage.display()),
            Err(error) => warning!(
                "installed, but couldn't delete {}: {error}",
                appimage.display()
            ),
        }
    }
    let version = prepared.manifest.version.as_deref();
    match (existing.as_ref().map(|old| old.version.as_deref()), version) {
        (Some(Some(from)), Some(to)) if from != to => info!("Updated {name} from {from} to {to}"),
        (Some(_), Some(to)) => info!("Updated {name} to {to}"),
        (Some(_), None) => info!("Updated {name}"),
        (None, _) => info!(
            "Installed {name}{} in {}",
            version_suffix(version),
            app_dir.display()
        ),
    }
    info!("  Command:    {}", launcher_path.display());
    if let Some(path) = &prepared.manifest.desktop_file {
        info!("  Menu entry: {}", path.display());
    }
    if !layout.bin_dir_on_path() {
        warning!(
            "{dir} isn't on your PATH, so `{name}` can't be run by name yet. Log out and back in \
             (some distributions add it at login once it exists), or add this to your shell profile:\n  \
             export PATH=\"{dir}:$PATH\"",
            dir = layout.bin_dir.display()
        );
    }
    Ok(())
}

/// Everything prepared in the staging tree, ready to commit.
struct Prepared {
    manifest: Manifest,
    launcher_text: String,
    desktop_text: Option<String>,
}

fn prepare(
    tree: &Path,
    layout: &Layout,
    name: &str,
    file_name: &str,
    method: Method,
    want_desktop: bool,
) -> Result<Prepared> {
    let app_dir = layout.app_dir(name);
    let launcher_path = layout.launcher_path(name);

    let apprun = fsutil::resolve_within(tree, Path::new("AppRun"))
        .map(|rel| tree.join(rel))
        .filter(|path| path.is_file())
        .with_context(|| format!("{file_name} has no AppRun entry point at its root"))?;
    let mode = platform::mode(&fs::metadata(&apprun)?);
    if mode & 0o100 == 0 {
        platform::set_mode(&apprun, mode | 0o100)?;
    }

    let root_entry = desktop::find_root_entry(tree)?;
    let version = root_entry.as_ref().and_then(|(_, entry)| entry.version());

    let mut desktop_text = None;
    let wants_integration = root_entry
        .as_ref()
        .is_none_or(|(_, entry)| entry.wants_integration());
    if want_desktop && wants_integration {
        let icon_name = root_entry.as_ref().and_then(|(_, entry)| entry.icon_name());
        let icon = desktop::find_icon(tree, icon_name.as_deref()).map(|rel| app_dir.join(rel));
        if icon.is_none() {
            warning!("no icon found in the AppImage; the menu entry will use a generic icon");
        }
        let original_id = root_entry
            .as_ref()
            .map(|(file, _)| file.trim_end_matches(".desktop").to_string())
            .unwrap_or_default();
        let integration = Integration {
            app: name,
            launcher: &launcher_path,
            icon: icon.as_deref(),
            original_id: &original_id,
        };
        let entry: DesktopEntry = match root_entry {
            Some((_, mut entry)) if entry.has_group(MAIN_GROUP) => {
                desktop::rewrite(&mut entry, &integration)?;
                entry
            }
            _ => {
                warning!("the AppImage has no usable desktop entry; creating a basic one");
                desktop::generate(&integration)?
            }
        };
        desktop_text = Some(entry.render());
    } else if want_desktop {
        info!(
            "Not adding a menu entry: the AppImage asks not to be integrated (X-AppImage-Integrate=false)"
        );
    }

    let manifest = Manifest {
        name: name.to_string(),
        scope: layout.scope,
        source: file_name.to_string(),
        version,
        extractor: method.as_str().to_string(),
        installed_at: Manifest::now(),
        launcher: launcher_path,
        desktop_file: desktop_text.as_ref().map(|_| layout.desktop_path(name)),
    };
    manifest.write(tree)?;
    fsutil::normalize_modes(tree, layout.scope)?;
    let launcher_text = launcher::render(name, &app_dir)?;
    Ok(Prepared {
        manifest,
        launcher_text,
        desktop_text,
    })
}

/// Moves everything into place. Returns whether a stale desktop entry was
/// removed.
fn commit(
    transaction: &mut Transaction,
    layout: &Layout,
    tree: &Path,
    prepared: &Prepared,
    existing: Option<&Manifest>,
) -> Result<bool> {
    let name = &prepared.manifest.name;
    let app_dir = layout.app_dir(name);

    // The app directory.
    if existing.is_some() {
        let old = fsutil::unique_path(&layout.apps_dir, &format!("{OLD_PREFIX}{name}-"));
        fs::rename(&app_dir, &old)
            .with_context(|| format!("can't move {} aside", app_dir.display()))?;
        if let Err(error) = fs::rename(tree, &app_dir) {
            let _ = fs::rename(&old, &app_dir);
            return Err(error)
                .with_context(|| format!("can't move the new version into {}", app_dir.display()));
        }
        transaction.push(Undo::RestoreDir {
            path: app_dir.clone(),
            old,
        });
    } else {
        fs::rename(tree, &app_dir)
            .with_context(|| format!("can't create {}", app_dir.display()))?;
        transaction.push(Undo::RemoveDir(app_dir.clone()));
    }

    // The launcher.
    let launcher_path = &prepared.manifest.launcher;
    fs::create_dir_all(&layout.bin_dir)
        .with_context(|| format!("can't create {}", layout.bin_dir.display()))?;
    replace_file(
        transaction,
        launcher_path,
        prepared.launcher_text.as_bytes(),
        0o755,
    )?;
    if let Some(old) = existing
        && &old.launcher != launcher_path
        && launcher::classify(&old.launcher, name, &app_dir)? == LauncherState::Ours
    {
        remove_file(transaction, &old.launcher)?;
    }

    // The desktop entry.
    if let (Some(text), Some(path)) = (&prepared.desktop_text, &prepared.manifest.desktop_file) {
        fs::create_dir_all(&layout.applications_dir)
            .with_context(|| format!("can't create {}", layout.applications_dir.display()))?;
        replace_file(transaction, path, text.as_bytes(), 0o644)?;
    }
    if let Some(old_desktop) = existing.and_then(|old| old.desktop_file.as_ref())
        && prepared.manifest.desktop_file.as_ref() != Some(old_desktop)
        && desktop::is_ours(old_desktop, name)
    {
        remove_file(transaction, old_desktop)?;
        return Ok(true);
    }
    Ok(false)
}

/// Writes `path`, keeping whatever was there as a backup until the
/// transaction finishes.
fn replace_file(
    transaction: &mut Transaction,
    path: &Path,
    contents: &[u8],
    mode: u32,
) -> Result<()> {
    let backup = if fsutil::exists_no_follow(path) {
        Some(move_to_backup(path)?)
    } else {
        None
    };
    if let Err(error) = fsutil::atomic_write(path, contents, mode) {
        if let Some(backup) = &backup {
            let _ = fs::rename(backup, path);
        }
        return Err(error);
    }
    transaction.push(Undo::RestoreFile {
        path: path.to_path_buf(),
        backup,
    });
    Ok(())
}

/// Removes `path`, keeping it as a backup until the transaction finishes.
fn remove_file(transaction: &mut Transaction, path: &Path) -> Result<()> {
    let backup = move_to_backup(path)?;
    transaction.push(Undo::RestoreFile {
        path: path.to_path_buf(),
        backup: Some(backup),
    });
    Ok(())
}

fn move_to_backup(path: &Path) -> Result<PathBuf> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let file = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let backup = fsutil::unique_path(dir, &format!(".{file}.aii-backup-"));
    fs::rename(path, &backup).with_context(|| format!("can't move {} aside", path.display()))?;
    Ok(backup)
}

enum Undo {
    /// A fresh app directory: remove it.
    RemoveDir(PathBuf),
    /// A replaced app directory: put the old one back. On success, delete it.
    RestoreDir { path: PathBuf, old: PathBuf },
    /// A written or removed file: restore the backup (if any). On success,
    /// delete the backup.
    RestoreFile {
        path: PathBuf,
        backup: Option<PathBuf>,
    },
}

#[derive(Default)]
struct Transaction {
    undo: Vec<Undo>,
}

impl Transaction {
    fn push(&mut self, undo: Undo) {
        self.undo.push(undo);
    }

    fn rollback(self) {
        for undo in self.undo.into_iter().rev() {
            match undo {
                Undo::RemoveDir(path) => {
                    let _ = fsutil::remove_dir_tree(&path);
                }
                Undo::RestoreDir { path, old } => {
                    let _ = fsutil::remove_dir_tree(&path);
                    if let Err(error) = fs::rename(&old, &path) {
                        warning!(
                            "couldn't restore the previous version from {} to {}: {error}",
                            old.display(),
                            path.display()
                        );
                    }
                }
                Undo::RestoreFile { path, backup } => {
                    let _ = fs::remove_file(&path);
                    if let Some(backup) = backup {
                        let _ = fs::rename(&backup, &path);
                    }
                }
            }
        }
    }

    fn finish(self) {
        for undo in self.undo {
            match undo {
                Undo::RemoveDir(_) => {}
                Undo::RestoreDir { old, .. } => {
                    if let Err(error) = fsutil::remove_dir_tree(&old) {
                        warning!(
                            "couldn't remove the previous version at {}: {error}",
                            old.display()
                        );
                    }
                }
                Undo::RestoreFile { backup, .. } => {
                    if let Some(backup) = backup {
                        let _ = fsutil::remove_any(&backup);
                    }
                }
            }
        }
    }
}

fn resolve_name(
    explicit: Option<&str>,
    file_name: &str,
    preview: Option<&(String, DesktopEntry)>,
) -> Result<String> {
    if let Some(name) = explicit {
        name::validate(name)?;
        return Ok(name.to_string());
    }
    if let Some(name) = name::derive_from_filename(file_name) {
        return Ok(name);
    }
    if let Some((desktop_file, entry)) = preview
        && let Some(name) = name::derive_from_desktop(entry.exec_program().as_deref(), desktop_file)
    {
        return Ok(name);
    }
    bail!("can't work out an app name from '{file_name}'. Pass one with --name.")
}

/// The manifest of an existing install at `app_dir`, or `None` if nothing is
/// there. Fails if something not installed by this tool is in the way.
fn existing_install(app_dir: &Path, name: &str) -> Result<Option<Manifest>> {
    match fs::symlink_metadata(app_dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("can't check {}", app_dir.display()));
        }
        Ok(meta) if !meta.is_dir() => bail!(
            "{} exists and wasn't installed by app_image_installer, so it won't be replaced. \
             Pick another name with --name.",
            app_dir.display()
        ),
        Ok(_) => {}
    }
    match Manifest::read(app_dir)? {
        Some(manifest) if manifest.name == name => Ok(Some(manifest)),
        Some(manifest) => bail!(
            "{} contains an install record for '{}', not '{name}'; not touching it",
            app_dir.display(),
            manifest.name
        ),
        None => bail!(
            "{} already exists and wasn't installed by app_image_installer, so it won't be replaced. \
             Pick another name with --name.",
            app_dir.display()
        ),
    }
}

/// Removes staging and old-version directories left by interrupted runs.
fn remove_stale_leftovers(apps_dir: &Path) {
    let Ok(entries) = fs::read_dir(apps_dir) else {
        return;
    };
    let cutoff = SystemTime::now()
        .checked_sub(LEFTOVER_MAX_AGE)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if !(file_name.starts_with(STAGING_PREFIX) || file_name.starts_with(OLD_PREFIX)) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() && meta.modified().is_ok_and(|modified| modified < cutoff) {
            match fsutil::remove_dir_tree(&path) {
                Ok(()) => detail!("Removed leftover {}", path.display()),
                Err(error) => warning!("couldn't remove leftover {}: {error}", path.display()),
            }
        }
    }
}

fn version_suffix(version: Option<&str>) -> String {
    version.map(|v| format!(" ({v})")).unwrap_or_default()
}

struct PlanSummary<'a> {
    file_name: &'a str,
    name: &'a str,
    info: &'a appimage::AppImageInfo,
    method: Method,
    app_dir: &'a Path,
    launcher: &'a Path,
    desktop: Option<&'a Path>,
    existing: Option<&'a Manifest>,
    new_version: Option<&'a str>,
}

fn print_plan(plan: &PlanSummary) {
    info!("Would install {} as `{}`", plan.file_name, plan.name);
    info!("  Format:     {}, {}", plan.info.kind, plan.info.payload);
    info!("  Extraction: {}", plan.method);
    if let Some(version) = plan.new_version {
        info!("  Version:    {version}");
    }
    match plan.existing {
        Some(old) => info!(
            "  App files:  {} (replacing{})",
            plan.app_dir.display(),
            old.version
                .as_deref()
                .map(|v| format!(" version {v}"))
                .unwrap_or_else(|| " the current install".into())
        ),
        None => info!("  App files:  {}", plan.app_dir.display()),
    }
    info!("  Command:    {}", plan.launcher.display());
    match plan.desktop {
        Some(path) => info!("  Menu entry: {}", path.display()),
        None => info!("  Menu entry: none"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_resolution_order() {
        assert_eq!(
            resolve_name(Some("custom"), "MyApp-1.0.AppImage", None).unwrap(),
            "custom"
        );
        assert!(resolve_name(Some("bad/name"), "MyApp-1.0.AppImage", None).is_err());
        assert_eq!(
            resolve_name(None, "MyApp-1.0.AppImage", None).unwrap(),
            "myapp"
        );
        let preview = (
            "org.kde.krita.desktop".to_string(),
            DesktopEntry::parse("[Desktop Entry]\nExec=krita %U\n"),
        );
        assert_eq!(
            resolve_name(None, "1.0.AppImage", Some(&preview)).unwrap(),
            "krita"
        );
        assert!(resolve_name(None, "1.0.AppImage", None).is_err());
    }

    #[test]
    fn existing_install_detection() {
        let dir = tempfile::tempdir().unwrap();
        let app_dir = dir.path().join("myapp");
        assert!(existing_install(&app_dir, "myapp").unwrap().is_none());

        fs::create_dir(&app_dir).unwrap();
        assert!(
            existing_install(&app_dir, "myapp").is_err(),
            "a directory we didn't create"
        );

        let manifest = Manifest {
            name: "myapp".into(),
            scope: crate::layout::Scope::User,
            source: "x".into(),
            version: None,
            extractor: "native".into(),
            installed_at: 0,
            launcher: dir.path().join("bin/myapp"),
            desktop_file: None,
        };
        manifest.write(&app_dir).unwrap();
        assert_eq!(existing_install(&app_dir, "myapp").unwrap(), Some(manifest));
        assert!(existing_install(&app_dir, "other").is_err());
    }
}
