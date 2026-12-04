//! The few operating-system calls that only exist on Unix.
//!
//! Everything else in the crate is portable, so it type-checks and its unit
//! tests run on the Windows dev machine. The non-Unix versions are stubs: `main`
//! refuses to run when [`SUPPORTED`] is false.

pub use imp::*;

#[cfg(unix)]
mod imp {
    use std::fs::{self, Metadata, Permissions};
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    pub const SUPPORTED: bool = true;

    pub fn symlink(target: &Path, link: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    /// Permission bits of `meta` (`st_mode & 0o7777`).
    pub fn mode(meta: &Metadata) -> u32 {
        meta.permissions().mode() & 0o7777
    }

    pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
        fs::set_permissions(path, Permissions::from_mode(mode))
    }

    /// True when the effective user is root.
    pub fn is_root() -> bool {
        rustix::process::geteuid().is_root()
    }
}

#[cfg(not(unix))]
mod imp {
    use std::fs::Metadata;
    use std::io;
    use std::path::Path;

    pub const SUPPORTED: bool = false;

    pub fn symlink(_target: &Path, _link: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symlinks are only supported on Linux",
        ))
    }

    pub fn mode(meta: &Metadata) -> u32 {
        if meta.permissions().readonly() {
            0o444
        } else {
            0o644
        }
    }

    pub fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
        Ok(())
    }

    pub fn is_root() -> bool {
        false
    }
}
