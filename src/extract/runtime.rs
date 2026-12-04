//! Extracts an AppImage by running it with `--appimage-extract`.
//!
//! This executes the third-party program, so it's only used for formats the
//! native reader can't handle, and only as root with `--allow-exec` (see
//! [`super::check_runtime_allowed`]). The AppImage is copied into the staging
//! directory first: the user's file is never `chmod`ed, and a `noexec`
//! download directory doesn't matter.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use crate::fsutil;
use crate::output::{self, info};
use crate::platform;

/// Extracts into `dest`, which must not exist; `dest`'s parent is the working
/// directory (the runtime always writes `./squashfs-root`).
pub fn extract(appimage: &Path, dest: &Path) -> Result<()> {
    let work = dest
        .parent()
        .ok_or_else(|| anyhow!("{} has no parent directory", dest.display()))?;
    let copy = fsutil::unique_path(work, ".aii-runtime-");
    fs::copy(appimage, &copy).with_context(|| format!("can't copy {}", appimage.display()))?;
    let result = platform::set_mode(&copy, 0o700)
        .map_err(Into::into)
        .and_then(|()| run(&copy, work));
    let _ = fs::remove_file(&copy);
    result?;

    let root = work.join("squashfs-root");
    match fs::symlink_metadata(&root) {
        Ok(meta) if meta.is_dir() => {}
        _ => bail!("--appimage-extract finished but didn't create squashfs-root"),
    }
    fs::rename(&root, dest)
        .with_context(|| format!("can't move the extracted files to {}", dest.display()))?;
    Ok(())
}

fn run(exe: &Path, work: &Path) -> Result<()> {
    info!("Running the AppImage with --appimage-extract to unpack it");
    let verbose = output::level() >= 3;
    let output = Command::new(exe)
        .arg("--appimage-extract")
        .current_dir(work)
        .env_remove("APPIMAGE")
        .env_remove("APPDIR")
        .env_remove("ARGV0")
        .stdin(Stdio::null())
        .stdout(if verbose {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped())
        .output()
        .with_context(|| "can't run the AppImage to extract it")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let lines: Vec<&str> = stderr.lines().collect();
        let tail = lines[lines.len().saturating_sub(10)..].join("\n");
        bail!(
            "`--appimage-extract` failed ({}){}",
            output.status,
            if tail.is_empty() {
                String::new()
            } else {
                format!(":\n{tail}")
            }
        );
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A shell script standing in for an AppImage runtime.
    fn fake_appimage(dir: &Path, body: &str) -> std::path::PathBuf {
        let path = dir.join("fake.AppImage");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        // Deliberately not executable: the extractor must copy it.
        path
    }

    #[test]
    fn runs_appimage_extract_in_the_staging_directory() {
        let dir = tempfile::tempdir().unwrap();
        let appimage = fake_appimage(
            dir.path(),
            "[ \"$1\" = --appimage-extract ] || exit 9\n\
             mkdir -p squashfs-root/usr\n\
             printf '#!/bin/sh\\necho hi\\n' > squashfs-root/AppRun",
        );
        let staging = dir.path().join("staging");
        fs::create_dir(&staging).unwrap();
        let dest = staging.join("app");
        extract(&appimage, &dest).unwrap();
        assert!(dest.join("AppRun").is_file());
        assert!(dest.join("usr").is_dir());
        let leftovers: Vec<_> = fs::read_dir(&staging)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(
            leftovers,
            vec![std::ffi::OsString::from("app")],
            "the copy is removed"
        );
    }

    #[test]
    fn reports_failures_with_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let appimage = fake_appimage(dir.path(), "echo 'boom: not supported' >&2\nexit 3");
        let staging = dir.path().join("staging");
        fs::create_dir(&staging).unwrap();
        let error = extract(&appimage, &staging.join("app")).unwrap_err();
        assert!(
            format!("{error:#}").contains("boom: not supported"),
            "{error:#}"
        );
    }

    #[test]
    fn fails_when_nothing_is_extracted() {
        let dir = tempfile::tempdir().unwrap();
        let appimage = fake_appimage(dir.path(), "exit 0");
        let staging = dir.path().join("staging");
        fs::create_dir(&staging).unwrap();
        assert!(extract(&appimage, &staging.join("app")).is_err());
    }
}
