//! The record each install keeps in `{app_dir}/.app-image-installer`.
//!
//! `list`, `update`, and `uninstall` only treat an app directory as installed
//! by this tool if it contains this file, and `uninstall` reads it to find the
//! launcher and desktop entry it created. The format is `key=value` lines.
//! Unknown keys are ignored so later versions can add fields; a higher
//! `format` number is refused.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};

use crate::fsutil::utf8;
use crate::layout::Scope;
use crate::name;
use crate::platform;

pub const FILE_NAME: &str = ".app-image-installer";
pub const FORMAT_VERSION: u32 = 1;
const MAX_SIZE: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub scope: Scope,
    /// File name of the AppImage this was installed from.
    pub source: String,
    /// `X-AppImage-Version` from the app's desktop entry, if it has one.
    pub version: Option<String>,
    /// `native` or `runtime`.
    pub extractor: String,
    /// Seconds since the Unix epoch.
    pub installed_at: u64,
    pub launcher: PathBuf,
    pub desktop_file: Option<PathBuf>,
}

impl Manifest {
    pub fn path(app_dir: &Path) -> PathBuf {
        app_dir.join(FILE_NAME)
    }

    pub fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    pub fn render(&self) -> Result<String> {
        let mut out =
            String::from("# Written by app_image_installer. Don't edit or delete this file.\n");
        let mut line = |key: &str, value: &str| -> Result<()> {
            if value.contains(['\n', '\r']) {
                bail!("the manifest value for '{key}' contains a line break");
            }
            out.push_str(key);
            out.push('=');
            out.push_str(value);
            out.push('\n');
            Ok(())
        };
        line("format", &FORMAT_VERSION.to_string())?;
        line("name", &self.name)?;
        line("scope", self.scope.as_str())?;
        line("source", &self.source)?;
        if let Some(version) = &self.version {
            line("version", version)?;
        }
        line("extractor", &self.extractor)?;
        line("installed_at", &self.installed_at.to_string())?;
        line("launcher", utf8(&self.launcher)?)?;
        if let Some(desktop) = &self.desktop_file {
            line("desktop_file", utf8(desktop)?)?;
        }
        Ok(out)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let mut map = HashMap::new();
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .ok_or_else(|| anyhow!("malformed line '{line}'"))?;
            map.insert(key.trim(), value);
        }
        let required = |key: &str| {
            map.get(key)
                .copied()
                .ok_or_else(|| anyhow!("missing '{key}'"))
        };

        let format: u32 = required("format")?.parse().context("invalid 'format'")?;
        if format > FORMAT_VERSION {
            bail!("written by a newer version of app_image_installer (format {format})");
        }
        let name = required("name")?.to_string();
        name::validate(&name)?;
        let scope = Scope::parse(required("scope")?).ok_or_else(|| anyhow!("invalid 'scope'"))?;
        Ok(Self {
            name,
            scope,
            source: map.get("source").copied().unwrap_or_default().to_string(),
            version: map
                .get("version")
                .map(|v| v.to_string())
                .filter(|v| !v.is_empty()),
            extractor: map
                .get("extractor")
                .copied()
                .unwrap_or("unknown")
                .to_string(),
            installed_at: map
                .get("installed_at")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            launcher: PathBuf::from(required("launcher")?),
            desktop_file: map
                .get("desktop_file")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
        })
    }

    /// Reads the manifest of `app_dir`. Returns `Ok(None)` when there is no
    /// manifest (or it isn't a regular file), meaning the directory wasn't
    /// installed by this tool.
    pub fn read(app_dir: &Path) -> Result<Option<Self>> {
        let path = Self::path(app_dir);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Ok(None),
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    || e.kind() == io::ErrorKind::NotADirectory =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e).with_context(|| format!("can't read {}", path.display())),
        }
        let mut text = String::new();
        fs::File::open(&path)
            .and_then(|f| f.take(MAX_SIZE).read_to_string(&mut text))
            .with_context(|| format!("can't read {}", path.display()))?;
        Self::parse(&text)
            .map(Some)
            .with_context(|| format!("{} is damaged", path.display()))
    }

    /// Writes the manifest into `app_dir`, replacing anything already at that
    /// path. Only called on the freshly extracted tree, which this tool owns.
    pub fn write(&self, app_dir: &Path) -> Result<()> {
        let path = Self::path(app_dir);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&path)?,
            Ok(_) => fs::remove_file(&path)?,
            Err(_) => {}
        }
        fs::write(&path, self.render()?)
            .with_context(|| format!("can't write {}", path.display()))?;
        platform::set_mode(&path, 0o644)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Manifest {
        Manifest {
            name: "myapp".into(),
            scope: Scope::User,
            source: "MyApp-1.2.3-x86_64.AppImage".into(),
            version: Some("1.2.3".into()),
            extractor: "native".into(),
            installed_at: 1_733_000_000,
            launcher: PathBuf::from("/home/u/.local/bin/myapp"),
            desktop_file: Some(PathBuf::from(
                "/home/u/.local/share/applications/appimage-myapp.desktop",
            )),
        }
    }

    #[test]
    fn round_trips() {
        let manifest = sample();
        assert_eq!(
            Manifest::parse(&manifest.render().unwrap()).unwrap(),
            manifest
        );

        let minimal = Manifest {
            version: None,
            desktop_file: None,
            scope: Scope::System,
            ..sample()
        };
        assert_eq!(
            Manifest::parse(&minimal.render().unwrap()).unwrap(),
            minimal
        );
    }

    #[test]
    fn rejects_line_breaks_in_values() {
        let manifest = Manifest {
            version: Some("1.0\nlauncher=/etc/passwd".into()),
            ..sample()
        };
        assert!(manifest.render().is_err());
    }

    #[test]
    fn ignores_unknown_keys_and_comments() {
        let text =
            "# comment\nformat=1\nname=foo\nscope=user\nlauncher=/b/foo\nfuture_key=whatever\n";
        let manifest = Manifest::parse(text).unwrap();
        assert_eq!(manifest.name, "foo");
        assert_eq!(manifest.desktop_file, None);
    }

    #[test]
    fn rejects_newer_formats_and_missing_keys() {
        assert!(Manifest::parse("format=2\nname=foo\nscope=user\nlauncher=/b/foo\n").is_err());
        assert!(Manifest::parse("format=1\nscope=user\nlauncher=/b/foo\n").is_err());
        assert!(Manifest::parse("format=1\nname=foo\nscope=everyone\nlauncher=/b/foo\n").is_err());
        assert!(Manifest::parse("format=1\nname=../x\nscope=user\nlauncher=/b/foo\n").is_err());
        assert!(Manifest::parse("not a key value line\n").is_err());
    }

    #[test]
    fn read_and_write_in_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Manifest::read(dir.path()).unwrap(), None);
        let manifest = sample();
        manifest.write(dir.path()).unwrap();
        assert_eq!(Manifest::read(dir.path()).unwrap(), Some(manifest));
    }

    #[test]
    fn write_replaces_a_directory_planted_at_the_manifest_path() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(FILE_NAME)).unwrap();
        assert_eq!(Manifest::read(dir.path()).unwrap(), None);
        sample().write(dir.path()).unwrap();
        assert!(Manifest::read(dir.path()).unwrap().is_some());
    }
}
