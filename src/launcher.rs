//! The command placed in the bin directory for each app.
//!
//! It's a small shell script rather than a symlink to `AppRun`: many `AppRun`
//! scripts find their files with `dirname "$0"`, which breaks when `$0` is a
//! symlink in another directory. The script also sets `APPDIR` and `ARGV0`,
//! which the AppImage runtime normally provides.
//!
//! The marker lines let [`classify`] recognize a launcher this tool wrote, so
//! `install --force`, `update`, and `uninstall` never replace or delete a file
//! they didn't create.

use std::fs;
use std::io;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::fsutil::utf8;

pub const MARKER: &str = "# Managed by app_image_installer. Reinstall the app to change this file.";
const APP_KEY: &str = "# app-image-installer-app: ";
const MAX_SCRIPT_SIZE: u64 = 16 * 1024;

pub fn render(app: &str, app_dir: &Path) -> Result<String> {
    let dir = utf8(app_dir)?;
    if dir.contains(['\n', '\r', '\0']) {
        bail!(
            "the install path {} contains a line break",
            app_dir.display()
        );
    }
    Ok(format!(
        "#!/bin/sh\n\
         {MARKER}\n\
         {APP_KEY}{app}\n\
         APPDIR={dir}\n\
         export APPDIR\n\
         ARGV0=\"$0\"\n\
         export ARGV0\n\
         exec \"$APPDIR/AppRun\" \"$@\"\n",
        dir = shell_quote(dir),
    ))
}

/// Quotes `s` for POSIX `sh` using single quotes.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// True if `text` is the launcher this tool writes for `app` installed in
/// `app_dir`.
pub fn is_ours(text: &str, app: &str, app_dir: &Path) -> bool {
    let Some(dir) = app_dir.to_str() else {
        return false;
    };
    let app_line = format!("{APP_KEY}{app}");
    let dir_line = format!("APPDIR={}", shell_quote(dir));
    let has = |wanted: &str| text.lines().any(|line| line == wanted);
    has(MARKER) && has(&app_line) && has(&dir_line)
}

/// What is currently at a launcher path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherState {
    Missing,
    /// A launcher this tool wrote for this app and app directory.
    Ours,
    /// Something else; the string describes it for error messages.
    Foreign(&'static str),
    /// A directory. Never replaced, even with `--force`.
    Directory,
}

pub fn classify(path: &Path, app: &str, app_dir: &Path) -> Result<LauncherState> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(LauncherState::Missing),
        Err(e) => return Err(e).with_context(|| format!("can't check {}", path.display())),
    };
    let file_type = meta.file_type();
    if file_type.is_dir() {
        return Ok(LauncherState::Directory);
    }
    if file_type.is_symlink() {
        return Ok(LauncherState::Foreign("a symlink"));
    }
    if !file_type.is_file() {
        return Ok(LauncherState::Foreign("a special file"));
    }
    if meta.len() > MAX_SCRIPT_SIZE {
        return Ok(LauncherState::Foreign("a file"));
    }
    let bytes = fs::read(path).with_context(|| format!("can't read {}", path.display()))?;
    if is_ours(&String::from_utf8_lossy(&bytes), app, app_dir) {
        Ok(LauncherState::Ours)
    } else {
        Ok(LauncherState::Foreign("a file"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn renders_a_script_that_runs_apprun() {
        let script = render("myapp", Path::new("/home/u/.local/share/appimages/myapp")).unwrap();
        assert!(script.starts_with("#!/bin/sh\n"));
        assert!(script.contains("\nAPPDIR='/home/u/.local/share/appimages/myapp'\n"));
        assert!(script.contains("\nexec \"$APPDIR/AppRun\" \"$@\"\n"));
        assert!(is_ours(
            &script,
            "myapp",
            Path::new("/home/u/.local/share/appimages/myapp")
        ));
    }

    #[test]
    fn quotes_single_quotes_in_paths() {
        assert_eq!(shell_quote("/home/o'neil/app"), r"'/home/o'\''neil/app'");
        let dir = Path::new("/home/o'neil/apps/x");
        let script = render("x", dir).unwrap();
        assert!(is_ours(&script, "x", dir));
    }

    #[test]
    fn is_ours_checks_app_and_directory() {
        let dir = Path::new("/apps/myapp");
        let script = render("myapp", dir).unwrap();
        assert!(!is_ours(&script, "other", dir));
        assert!(!is_ours(&script, "myapp", Path::new("/apps/other")));
        assert!(!is_ours(
            "#!/bin/sh\nexec /usr/bin/myapp \"$@\"\n",
            "myapp",
            dir
        ));
    }

    #[test]
    fn classify_states() {
        let tmp = tempfile::tempdir().unwrap();
        let app_dir = PathBuf::from("/apps/myapp");
        let path = tmp.path().join("myapp");
        assert_eq!(
            classify(&path, "myapp", &app_dir).unwrap(),
            LauncherState::Missing
        );

        fs::write(&path, render("myapp", &app_dir).unwrap()).unwrap();
        assert_eq!(
            classify(&path, "myapp", &app_dir).unwrap(),
            LauncherState::Ours
        );

        fs::write(&path, "#!/bin/sh\necho mine\n").unwrap();
        assert_eq!(
            classify(&path, "myapp", &app_dir).unwrap(),
            LauncherState::Foreign("a file")
        );

        let dir_path = tmp.path().join("dir");
        fs::create_dir(&dir_path).unwrap();
        assert_eq!(
            classify(&dir_path, "dir", &app_dir).unwrap(),
            LauncherState::Directory
        );
    }
}
