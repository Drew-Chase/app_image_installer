//! Extracts a Type 2 AppImage's SquashFS image in Rust, without running it.
//!
//! Safety rules for the untrusted image:
//! - entry paths with `..` or other non-normal components are refused;
//! - an entry is only written if its parent is a directory this extraction
//!   created, so nothing is ever written through a symlink;
//! - files are created with `create_new`, never opened if they exist;
//! - symlinks are recreated as they are and never followed;
//! - device nodes, pipes, and sockets are skipped;
//! - setuid/setgid/sticky bits are dropped.
//!
//! File contents are streamed, so large AppImages aren't read into memory.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use backhand::{FilesystemReader, InnerNode, SquashfsFileReader};

use crate::desktop::DesktopEntry;
use crate::fsutil;
use crate::output::{detail, trace};
use crate::platform;

const MAX_DESKTOP_SIZE: u64 = 1024 * 1024;
const MAX_SYMLINK_HOPS: usize = 40;

pub struct NativeImage {
    fs: FilesystemReader<'static>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub files: u64,
    pub dirs: u64,
    pub symlinks: u64,
    pub skipped: u64,
    pub bytes: u64,
}

impl NativeImage {
    pub fn open(path: &Path, offset: u64) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("can't open {}", path.display()))?;
        let fs = FilesystemReader::from_reader_with_offset(BufReader::new(file), offset)
            .context("can't read the embedded SquashFS image")?;
        Ok(Self { fs })
    }

    /// Reads the desktop entry at the image root without extracting anything.
    /// Returns its file name and contents.
    pub fn root_desktop(&self) -> Result<Option<(String, DesktopEntry)>> {
        let mut names: Vec<String> = self
            .fs
            .files()
            .filter(|node| node.fullpath.parent() == Some(Path::new("/")))
            .filter_map(|node| node.fullpath.file_name()?.to_str().map(str::to_string))
            .filter(|name| name.ends_with(".desktop") && !name.starts_with('.'))
            .collect();
        names.sort();
        for name in names {
            let Some(file) = self.resolve_file(&Path::new("/").join(&name)) else {
                continue;
            };
            let mut bytes = Vec::new();
            self.fs
                .file(file)
                .reader_checked()?
                .take(MAX_DESKTOP_SIZE)
                .read_to_end(&mut bytes)
                .with_context(|| format!("can't read {name} from the image"))?;
            return Ok(Some((
                name,
                DesktopEntry::parse(&String::from_utf8_lossy(&bytes)),
            )));
        }
        Ok(None)
    }

    /// Follows symlinks inside the image (never out of it) to a regular file.
    fn resolve_file(&self, path: &Path) -> Option<&SquashfsFileReader> {
        let mut current = path.to_path_buf();
        for _ in 0..MAX_SYMLINK_HOPS {
            let node = self.fs.files().find(|node| node.fullpath == current)?;
            match &node.inner {
                InnerNode::File(file) => return Some(file),
                InnerNode::Symlink(link) if link.link.is_relative() => {
                    current = normalize_in_image(&current.parent()?.join(&link.link))?;
                }
                _ => return None,
            }
        }
        None
    }

    /// Extracts the whole image into `dest`, which must not exist yet.
    pub fn extract_to(&self, dest: &Path) -> Result<()> {
        fs::create_dir(dest).with_context(|| format!("can't create {}", dest.display()))?;
        let mut stats = Stats::default();
        let mut created_dirs: HashSet<PathBuf> = HashSet::from([PathBuf::new()]);
        let mut dir_modes: Vec<(PathBuf, u32)> = Vec::new();

        for node in self.fs.files() {
            let rel = fsutil::safe_relative(&node.fullpath).ok_or_else(|| {
                anyhow!(
                    "the image contains an unsafe path: {}",
                    node.fullpath.display()
                )
            })?;
            let mode = u32::from(node.header.permissions) & 0o777;
            if rel.as_os_str().is_empty() {
                if matches!(node.inner, InnerNode::Dir(_)) {
                    dir_modes.push((dest.to_path_buf(), mode));
                }
                continue;
            }
            let parent = rel.parent().unwrap_or(Path::new(""));
            if !created_dirs.contains(parent) {
                bail!(
                    "the image lists {} outside a directory it created",
                    node.fullpath.display()
                );
            }
            let target = dest.join(&rel);
            trace!("  {}", rel.display());
            match &node.inner {
                InnerNode::Dir(_) => {
                    fs::create_dir(&target)
                        .with_context(|| format!("can't create {}", target.display()))?;
                    created_dirs.insert(rel);
                    dir_modes.push((target, mode));
                    stats.dirs += 1;
                }
                InnerNode::File(file) => {
                    stats.bytes += self.write_file(file, &target, mode)?;
                    stats.files += 1;
                }
                InnerNode::Symlink(link) => {
                    platform::symlink(&link.link, &target).with_context(|| {
                        format!("can't create the symlink {}", target.display())
                    })?;
                    stats.symlinks += 1;
                }
                InnerNode::CharacterDevice(_)
                | InnerNode::BlockDevice(_)
                | InnerNode::NamedPipe
                | InnerNode::Socket => {
                    detail!("Skipping special file {}", node.fullpath.display());
                    stats.skipped += 1;
                }
            }
        }

        // Directory modes last, deepest first, so read-only directories don't
        // block writing into them. The owner always keeps full access so the
        // tree can be removed later.
        for (path, mode) in dir_modes.iter().rev() {
            platform::set_mode(path, (mode & 0o755) | 0o700)
                .with_context(|| format!("can't set permissions on {}", path.display()))?;
        }
        detail!(
            "Extracted {} files ({} MiB), {} directories, {} symlinks{}",
            stats.files,
            stats.bytes / (1024 * 1024),
            stats.dirs,
            stats.symlinks,
            if stats.skipped > 0 {
                format!(", skipped {} special files", stats.skipped)
            } else {
                String::new()
            }
        );
        Ok(())
    }

    fn write_file(&self, file: &SquashfsFileReader, target: &Path, mode: u32) -> Result<u64> {
        let out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)
            .with_context(|| format!("can't create {}", target.display()))?;
        let mut writer = BufWriter::with_capacity(256 * 1024, out);
        let mut reader = self.fs.file(file).reader_checked()?;
        let written = io::copy(&mut reader, &mut writer)
            .and_then(|n| writer.flush().map(|()| n))
            .with_context(|| format!("can't extract {}", target.display()))?;
        drop(writer);
        platform::set_mode(target, (mode & 0o755) | 0o400)
            .with_context(|| format!("can't set permissions on {}", target.display()))?;
        Ok(written)
    }
}

/// Lexically normalizes an absolute path inside the image. Returns `None` if
/// `..` would go above the image root.
fn normalize_in_image(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => out.push(name),
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::MAIN_GROUP;
    use crate::fixture::{self, PAYLOAD_OFFSET};

    #[test]
    fn reads_the_root_desktop_entry_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Test-1.0-x86_64.AppImage");
        fixture::standard_app("1.0").write(&path);

        let info = crate::appimage::inspect(&path).unwrap();
        assert_eq!(info.payload_offset, PAYLOAD_OFFSET);
        assert!(matches!(
            info.payload,
            crate::appimage::Payload::SquashFs(_)
        ));

        let image = NativeImage::open(&path, info.payload_offset).unwrap();
        let (name, entry) = image.root_desktop().unwrap().unwrap();
        assert_eq!(name, "test.desktop");
        assert_eq!(entry.get(MAIN_GROUP, "Name"), Some("Test App"));
        assert_eq!(entry.version().as_deref(), Some("1.0"));
    }

    #[test]
    fn image_without_desktop_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.AppImage");
        fixture::Fixture::new()
            .file("AppRun", "#!/bin/sh\n", 0o755)
            .write(&path);
        let image = NativeImage::open(&path, PAYLOAD_OFFSET).unwrap();
        assert!(image.root_desktop().unwrap().is_none());
    }

    #[test]
    fn rejects_files_that_are_not_squashfs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.AppImage");
        fs::write(&path, [0u8; 4096]).unwrap();
        assert!(NativeImage::open(&path, 64).is_err());
    }

    #[test]
    fn normalize_stays_inside_the_image() {
        assert_eq!(
            normalize_in_image(Path::new("/a/b/../c")),
            Some(PathBuf::from("/a/c"))
        );
        assert_eq!(normalize_in_image(Path::new("/a/../../etc")), None);
    }

    #[cfg(unix)]
    #[test]
    fn extracts_the_tree_safely() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.AppImage");
        fixture::standard_app("1.0").write(&path);
        let image = NativeImage::open(&path, PAYLOAD_OFFSET).unwrap();
        let dest = dir.path().join("out");
        image.extract_to(&dest).unwrap();

        let mode = |rel: &str| {
            fs::symlink_metadata(dest.join(rel))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777
        };
        assert_eq!(
            fs::read_to_string(dest.join("AppRun")).unwrap(),
            "#!/bin/sh\necho \"hello-1.0 $*\"\n"
        );
        assert_eq!(mode("AppRun"), 0o755);
        assert_eq!(mode("usr/bin/suid-helper"), 0o755, "setuid bit dropped");
        assert_eq!(
            mode("usr/share/readonly"),
            0o755,
            "owner keeps write access"
        );
        assert_eq!(fs::read(dest.join("test.png")).unwrap(), fixture::PNG);
        assert_eq!(
            fs::read_link(dest.join(".DirIcon")).unwrap(),
            PathBuf::from("test.png")
        );
        assert_eq!(
            fs::read_link(dest.join("usr/escape")).unwrap(),
            PathBuf::from("../../../../../../../../etc/passwd"),
            "escaping symlinks are kept as links, never followed"
        );
        assert!(dest.join("test.desktop").exists());
    }

    #[test]
    fn refuses_an_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.AppImage");
        fixture::Fixture::new()
            .file("AppRun", "#!/bin/sh\n", 0o755)
            .write(&path);
        let image = NativeImage::open(&path, PAYLOAD_OFFSET).unwrap();
        let dest = dir.path().join("out");
        fs::create_dir(&dest).unwrap();
        assert!(image.extract_to(&dest).is_err());
    }
}
