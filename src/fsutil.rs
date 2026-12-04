//! File-system helpers shared by extraction and the install commands.
//!
//! The extracted tree is third-party content: it can contain symlinks that
//! point anywhere. Code that needs to look inside it goes through
//! [`resolve_within`], which follows symlinks by hand and refuses to leave the
//! tree.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};

use crate::layout::Scope;
use crate::platform;

/// Most symlinks followed while resolving one path, like Linux's `MAXSYMLINKS`.
const MAX_SYMLINK_HOPS: usize = 40;

/// Resolves `rel` inside `root`, following symlinks without ever leaving
/// `root`. Returns the resolved path relative to `root`, or `None` if it
/// doesn't exist, escapes `root` (an absolute symlink target or too many
/// `..`), or loops.
pub fn resolve_within(root: &Path, rel: &Path) -> Option<PathBuf> {
    enum Part {
        Up,
        Name(OsString),
    }
    fn parts(path: &Path) -> Option<VecDeque<Part>> {
        let mut out = VecDeque::new();
        for component in path.components() {
            match component {
                Component::Normal(name) => out.push_back(Part::Name(name.to_os_string())),
                Component::ParentDir => out.push_back(Part::Up),
                Component::CurDir => {}
                Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        Some(out)
    }

    let mut pending = parts(rel)?;
    let mut resolved: Vec<OsString> = Vec::new();
    let mut hops = 0;
    while let Some(part) = pending.pop_front() {
        match part {
            Part::Up => {
                resolved.pop()?;
            }
            Part::Name(name) => {
                let mut candidate = root.to_path_buf();
                candidate.extend(&resolved);
                candidate.push(&name);
                let meta = fs::symlink_metadata(&candidate).ok()?;
                if meta.file_type().is_symlink() {
                    hops += 1;
                    if hops > MAX_SYMLINK_HOPS {
                        return None;
                    }
                    let target = fs::read_link(&candidate).ok()?;
                    let mut target_parts = parts(&target)?;
                    target_parts.extend(pending);
                    pending = target_parts;
                } else {
                    resolved.push(name);
                }
            }
        }
    }
    Some(resolved.iter().collect())
}

/// Converts an absolute path from inside an image (`/usr/bin/app`) into a
/// relative one (`usr/bin/app`). Returns `None` for anything that could point
/// outside the extraction directory. The image root becomes an empty path.
pub fn safe_relative(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => out.push(name),
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

/// Writes `contents` to `path` by writing a temporary file next to it and
/// renaming it into place, so readers never see a half-written file.
pub fn atomic_write(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow!("{} has no parent directory", path.display()))?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".aii-tmp-")
        .tempfile_in(dir)
        .with_context(|| format!("can't create a temporary file in {}", dir.display()))?;
    tmp.write_all(contents)?;
    tmp.as_file().sync_all()?;
    platform::set_mode(tmp.path(), mode)?;
    tmp.persist(path)
        .map_err(|e| e.error)
        .with_context(|| format!("can't write {}", path.display()))?;
    Ok(())
}

/// Applies the permission policy to an extracted tree, without following
/// symlinks:
/// - setuid, setgid, and sticky bits are removed, as is group/other write;
/// - the owner can always read files and fully use directories (so the tree
///   can be removed later);
/// - for system installs, everything is readable by all users and anything
///   the owner can execute is executable by all.
pub fn normalize_modes(root: &Path, scope: Scope) -> Result<()> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let meta = fs::symlink_metadata(&dir)?;
        platform::set_mode(&dir, dir_mode(platform::mode(&meta), scope))
            .with_context(|| format!("can't set permissions on {}", dir.display()))?;
        for entry in fs::read_dir(&dir).with_context(|| format!("can't read {}", dir.display()))? {
            let path = entry?.path();
            let meta = fs::symlink_metadata(&path)?;
            let file_type = meta.file_type();
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() {
                platform::set_mode(&path, file_mode(platform::mode(&meta), scope))
                    .with_context(|| format!("can't set permissions on {}", path.display()))?;
            }
        }
    }
    Ok(())
}

pub fn file_mode(mode: u32, scope: Scope) -> u32 {
    let mut mode = (mode & 0o755) | 0o400;
    if scope == Scope::System {
        mode |= 0o444;
        if mode & 0o100 != 0 {
            mode |= 0o111;
        }
    }
    mode
}

pub fn dir_mode(mode: u32, scope: Scope) -> u32 {
    match scope {
        Scope::User => (mode & 0o755) | 0o700,
        Scope::System => 0o755,
    }
}

/// True if something (including a dangling symlink) exists at `path`.
pub fn exists_no_follow(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// A path in `dir` that doesn't exist yet, named `{prefix}{pid}-{nanos}`.
pub fn unique_path(dir: &Path, prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut n = 0u32;
    loop {
        let candidate = dir.join(format!("{prefix}{}-{nanos}-{n}", std::process::id()));
        if !exists_no_follow(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Removes a file or a directory tree, without following symlinks. Missing
/// paths are fine.
pub fn remove_any(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => remove_dir_tree(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// `remove_dir_all` that also copes with read-only directories (which a
/// partial `--appimage-extract` can leave behind) by giving the owner write
/// access first. Never follows symlinks.
pub fn remove_dir_tree(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => {
            let mut stack = vec![path.to_path_buf()];
            while let Some(dir) = stack.pop() {
                let Ok(meta) = fs::symlink_metadata(&dir) else {
                    continue;
                };
                if !meta.is_dir() {
                    continue;
                }
                let _ = platform::set_mode(&dir, platform::mode(&meta) | 0o700);
                if let Ok(entries) = fs::read_dir(&dir) {
                    stack.extend(entries.flatten().map(|entry| entry.path()));
                }
            }
            fs::remove_dir_all(path)
        }
    }
}

pub fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| anyhow!("the path {} isn't valid UTF-8", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_relative_strips_the_root_and_rejects_parent_components() {
        assert_eq!(safe_relative(Path::new("/")), Some(PathBuf::new()));
        assert_eq!(
            safe_relative(Path::new("/usr/bin/app")),
            Some(PathBuf::from("usr").join("bin").join("app"))
        );
        assert_eq!(safe_relative(Path::new("/usr/../../etc")), None);
    }

    #[test]
    fn file_and_dir_modes() {
        assert_eq!(file_mode(0o4755, Scope::User), 0o755);
        assert_eq!(file_mode(0o666, Scope::User), 0o644);
        assert_eq!(file_mode(0o000, Scope::User), 0o400);
        assert_eq!(file_mode(0o700, Scope::System), 0o755);
        assert_eq!(file_mode(0o600, Scope::System), 0o644);
        assert_eq!(dir_mode(0o1777, Scope::User), 0o755);
        assert_eq!(dir_mode(0o500, Scope::User), 0o700);
        assert_eq!(dir_mode(0o700, Scope::System), 0o755);
    }

    #[test]
    fn atomic_write_creates_and_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        atomic_write(&path, b"one", 0o644).unwrap();
        atomic_write(&path, b"two", 0o644).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no temporary files left behind"
        );
    }

    #[test]
    fn resolve_within_plain_paths() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::write(dir.path().join("a/b/file"), "x").unwrap();
        assert_eq!(
            resolve_within(dir.path(), Path::new("a/b/file")),
            Some(PathBuf::from("a").join("b").join("file"))
        );
        assert_eq!(
            resolve_within(dir.path(), Path::new("a/b/../b/file")),
            Some(PathBuf::from("a").join("b").join("file"))
        );
        assert_eq!(resolve_within(dir.path(), Path::new("a/missing")), None);
        assert_eq!(resolve_within(dir.path(), Path::new("../outside")), None);
        assert_eq!(resolve_within(dir.path(), Path::new("/etc/passwd")), None);
    }

    #[test]
    fn unique_path_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        let path = unique_path(dir.path(), ".aii-old-x-");
        assert!(!path.exists());
        assert!(
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(".aii-old-x-")
        );
    }

    #[cfg(unix)]
    mod unix {
        use super::super::*;
        use std::os::unix::fs::{PermissionsExt, symlink};

        #[test]
        fn resolve_within_follows_symlinks_inside_the_tree() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            fs::create_dir_all(root.join("usr/share/icons")).unwrap();
            fs::write(root.join("usr/share/icons/app.png"), "png").unwrap();
            symlink("usr/share/icons/app.png", root.join(".DirIcon")).unwrap();
            symlink(".DirIcon", root.join("chain")).unwrap();
            symlink("share/icons", root.join("usr/link")).unwrap();
            let expected = Some(PathBuf::from("usr/share/icons/app.png"));
            assert_eq!(resolve_within(root, Path::new(".DirIcon")), expected);
            assert_eq!(resolve_within(root, Path::new("chain")), expected);
            // `..` after a symlink applies to the link's target, as in the
            // kernel: usr/link/.. is usr/share, not usr.
            assert_eq!(
                resolve_within(root, Path::new("usr/link/../icons/app.png")),
                expected
            );
        }

        #[test]
        fn resolve_within_refuses_to_escape() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("root");
            fs::create_dir(&root).unwrap();
            fs::write(dir.path().join("secret"), "x").unwrap();
            symlink("/etc/passwd", root.join("absolute")).unwrap();
            symlink("../secret", root.join("relative")).unwrap();
            symlink("loop2", root.join("loop1")).unwrap();
            symlink("loop1", root.join("loop2")).unwrap();
            assert_eq!(resolve_within(&root, Path::new("absolute")), None);
            assert_eq!(resolve_within(&root, Path::new("relative")), None);
            assert_eq!(resolve_within(&root, Path::new("loop1")), None);
        }

        #[test]
        fn normalize_modes_applies_the_policy_without_following_symlinks() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("app");
            fs::create_dir_all(root.join("bin")).unwrap();
            let outside = dir.path().join("outside");
            fs::write(&outside, "x").unwrap();
            fs::set_permissions(&outside, fs::Permissions::from_mode(0o600)).unwrap();
            fs::write(root.join("bin/suid"), "x").unwrap();
            fs::set_permissions(root.join("bin/suid"), fs::Permissions::from_mode(0o4777)).unwrap();
            fs::write(root.join("private"), "x").unwrap();
            fs::set_permissions(root.join("private"), fs::Permissions::from_mode(0o600)).unwrap();
            symlink(&outside, root.join("link")).unwrap();

            normalize_modes(&root, Scope::System).unwrap();
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o7777;
            assert_eq!(mode(&root.join("bin/suid")), 0o755);
            assert_eq!(mode(&root.join("private")), 0o644);
            assert_eq!(mode(&root.join("bin")), 0o755);
            assert_eq!(
                mode(&outside),
                0o600,
                "symlink target outside the tree is untouched"
            );
        }
    }
}
