//! Where installed apps live on disk.
//!
//! `install`, `update`, `uninstall`, and `list` all build their paths from a
//! [`Layout`], so this module is the single source of truth for the on-disk
//! layout. Changing a default here leaves apps installed by an older version
//! invisible to `list`, `update`, and `uninstall`.
//!
//! | | User scope (default) | System scope (`--system`) |
//! |---|---|---|
//! | App directory | `$XDG_DATA_HOME/appimages/{app}` | `/opt/appimages/{app}` |
//! | Launcher | `~/.local/bin/{app}` | `/usr/local/bin/{app}` |
//! | Desktop entry | `$XDG_DATA_HOME/applications/appimage-{app}.desktop` | `/usr/local/share/applications/appimage-{app}.desktop` |

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::cli::GlobalArgs;
use crate::platform;

pub const SYSTEM_APPS_DIR: &str = "/opt/appimages";
pub const SYSTEM_BIN_DIR: &str = "/usr/local/bin";
pub const SYSTEM_APPLICATIONS_DIR: &str = "/usr/local/share/applications";
/// Subdirectory of the XDG data directory that holds per-user apps.
pub const USER_APPS_SUBDIR: &str = "appimages";
/// Prefix for desktop entry file names, so an entry never shadows the entry of
/// a distro package with the same name.
pub const DESKTOP_PREFIX: &str = "appimage-";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    User,
    System,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::User => "user",
            Scope::System => "system",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "user" => Some(Scope::User),
            "system" => Some(Scope::System),
            _ => None,
        }
    }
}

/// Directory overrides from the command line.
#[derive(Debug, Default, Clone)]
pub struct Overrides {
    pub apps_dir: Option<PathBuf>,
    pub bin_dir: Option<PathBuf>,
    pub applications_dir: Option<PathBuf>,
}

impl From<&GlobalArgs> for Overrides {
    fn from(args: &GlobalArgs) -> Self {
        Self {
            apps_dir: args.apps_dir.clone(),
            bin_dir: args.bin_dir.clone(),
            applications_dir: args.applications_dir.clone(),
        }
    }
}

/// The environment variables the layout depends on. Passed in explicitly so
/// tests never read or depend on the real home directory.
#[derive(Debug, Default, Clone)]
pub struct Env {
    pub home: Option<OsString>,
    pub xdg_data_home: Option<OsString>,
}

impl Env {
    pub fn from_process() -> Self {
        Self {
            home: std::env::var_os("HOME"),
            xdg_data_home: std::env::var_os("XDG_DATA_HOME"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Layout {
    pub scope: Scope,
    /// Holds one directory per installed app.
    pub apps_dir: PathBuf,
    /// Holds the launcher script for each app.
    pub bin_dir: PathBuf,
    /// Holds the `.desktop` entry for each app.
    pub applications_dir: PathBuf,
}

impl Layout {
    pub fn resolve(scope: Scope, overrides: &Overrides, env: &Env) -> Result<Self> {
        let apps_dir = match &overrides.apps_dir {
            Some(dir) => absolute(dir)?,
            None => match scope {
                Scope::System => PathBuf::from(SYSTEM_APPS_DIR),
                Scope::User => data_home(env)?.join(USER_APPS_SUBDIR),
            },
        };
        let bin_dir = match &overrides.bin_dir {
            Some(dir) => absolute(dir)?,
            None => match scope {
                Scope::System => PathBuf::from(SYSTEM_BIN_DIR),
                Scope::User => home_dir(env)?.join(".local").join("bin"),
            },
        };
        let applications_dir = match &overrides.applications_dir {
            Some(dir) => absolute(dir)?,
            None => match scope {
                Scope::System => PathBuf::from(SYSTEM_APPLICATIONS_DIR),
                Scope::User => data_home(env)?.join("applications"),
            },
        };
        Ok(Self {
            scope,
            apps_dir,
            bin_dir,
            applications_dir,
        })
    }

    pub fn app_dir(&self, name: &str) -> PathBuf {
        self.apps_dir.join(name)
    }

    pub fn launcher_path(&self, name: &str) -> PathBuf {
        self.bin_dir.join(name)
    }

    pub fn desktop_path(&self, name: &str) -> PathBuf {
        self.applications_dir
            .join(format!("{DESKTOP_PREFIX}{name}.desktop"))
    }

    /// Fails unless the current user may change this layout. System-wide
    /// installs need root; the tool doesn't re-run itself with sudo.
    pub fn require_write_access(&self) -> Result<()> {
        if self.scope == Scope::System && !platform::is_root() {
            bail!(
                "--system installs for all users and needs root. \
                 Re-run the same command with sudo."
            );
        }
        Ok(())
    }

    /// True when the bin directory is on `PATH`, so the app can be run by name.
    pub fn bin_dir_on_path(&self) -> bool {
        let Some(path) = std::env::var_os("PATH") else {
            return false;
        };
        let canonical_bin = fs::canonicalize(&self.bin_dir).ok();
        std::env::split_paths(&path).any(|entry| {
            entry == self.bin_dir
                || (canonical_bin.is_some() && fs::canonicalize(&entry).ok() == canonical_bin)
        })
    }
}

fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).with_context(|| format!("can't resolve {}", path.display()))
}

fn home_dir(env: &Env) -> Result<PathBuf> {
    match &env.home {
        Some(home) if !home.is_empty() && Path::new(home).is_absolute() => Ok(PathBuf::from(home)),
        _ => bail!(
            "HOME isn't set to an absolute path, so the per-user install location is unknown. \
             Set HOME, pass the directories explicitly, or use --system."
        ),
    }
}

/// `$XDG_DATA_HOME`, or `~/.local/share`. The XDG spec says a relative
/// `XDG_DATA_HOME` must be ignored.
fn data_home(env: &Env) -> Result<PathBuf> {
    match &env.xdg_data_home {
        Some(dir) if Path::new(dir).is_absolute() => Ok(PathBuf::from(dir)),
        _ => Ok(home_dir(env)?.join(".local").join("share")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        std::env::temp_dir().join("aii-layout-test-home")
    }

    fn env_with(xdg: Option<OsString>) -> Env {
        Env {
            home: Some(home().into_os_string()),
            xdg_data_home: xdg,
        }
    }

    #[test]
    fn user_scope_defaults_to_local_share() {
        let layout = Layout::resolve(Scope::User, &Overrides::default(), &env_with(None)).unwrap();
        let share = home().join(".local").join("share");
        assert_eq!(layout.apps_dir, share.join("appimages"));
        assert_eq!(layout.bin_dir, home().join(".local").join("bin"));
        assert_eq!(layout.applications_dir, share.join("applications"));
        assert_eq!(
            layout.desktop_path("foo"),
            share.join("applications").join("appimage-foo.desktop")
        );
    }

    #[test]
    fn absolute_xdg_data_home_is_honored() {
        let xdg = std::env::temp_dir().join("aii-xdg");
        let layout = Layout::resolve(
            Scope::User,
            &Overrides::default(),
            &env_with(Some(xdg.clone().into())),
        )
        .unwrap();
        assert_eq!(layout.apps_dir, xdg.join("appimages"));
        assert_eq!(layout.applications_dir, xdg.join("applications"));
        // The bin directory is not under XDG_DATA_HOME.
        assert_eq!(layout.bin_dir, home().join(".local").join("bin"));
    }

    #[test]
    fn relative_xdg_data_home_is_ignored() {
        let layout = Layout::resolve(
            Scope::User,
            &Overrides::default(),
            &env_with(Some("relative/dir".into())),
        )
        .unwrap();
        assert_eq!(
            layout.apps_dir,
            home().join(".local").join("share").join("appimages")
        );
    }

    #[test]
    fn user_scope_without_home_fails() {
        let env = Env {
            home: None,
            xdg_data_home: None,
        };
        assert!(Layout::resolve(Scope::User, &Overrides::default(), &env).is_err());
        let env = Env {
            home: Some("relative".into()),
            xdg_data_home: None,
        };
        assert!(Layout::resolve(Scope::User, &Overrides::default(), &env).is_err());
    }

    #[test]
    fn user_scope_with_all_overrides_needs_no_home() {
        let base = std::env::temp_dir();
        let overrides = Overrides {
            apps_dir: Some(base.join("a")),
            bin_dir: Some(base.join("b")),
            applications_dir: Some(base.join("c")),
        };
        let layout = Layout::resolve(Scope::User, &overrides, &Env::default()).unwrap();
        assert_eq!(layout.apps_dir, base.join("a"));
        assert_eq!(layout.bin_dir, base.join("b"));
        assert_eq!(layout.applications_dir, base.join("c"));
    }

    #[test]
    fn system_scope_defaults() {
        let layout =
            Layout::resolve(Scope::System, &Overrides::default(), &Env::default()).unwrap();
        assert_eq!(layout.apps_dir, PathBuf::from("/opt/appimages"));
        assert_eq!(layout.bin_dir, PathBuf::from("/usr/local/bin"));
        assert_eq!(
            layout.applications_dir,
            PathBuf::from("/usr/local/share/applications")
        );
        assert_eq!(layout.app_dir("foo"), PathBuf::from("/opt/appimages/foo"));
    }

    #[test]
    fn relative_overrides_become_absolute() {
        let overrides = Overrides {
            apps_dir: Some("rel".into()),
            ..Default::default()
        };
        let layout = Layout::resolve(Scope::System, &overrides, &Env::default()).unwrap();
        assert!(layout.apps_dir.is_absolute());
        assert!(layout.apps_dir.ends_with("rel"));
    }

    #[test]
    fn scope_round_trips() {
        for scope in [Scope::User, Scope::System] {
            assert_eq!(Scope::parse(scope.as_str()), Some(scope));
        }
        assert_eq!(Scope::parse("global"), None);
    }
}
