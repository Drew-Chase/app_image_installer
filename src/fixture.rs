//! Builds small fake AppImages for tests: a synthetic 64-bit ELF header with
//! the Type 2 magic, followed by a real SquashFS image written with backhand.
//!
//! Used by the unit tests and, through `#[path]`, by `tests/cli.rs`, so it
//! depends only on `std` and `backhand`.
#![allow(dead_code)]

use std::fs::File;
use std::io::{Cursor, Write};
use std::path::Path;

use backhand::{FilesystemWriter, NodeHeader};

/// Where the SquashFS image starts: right after the 64-byte ELF header.
pub const PAYLOAD_OFFSET: u64 = 64;

/// A tiny valid PNG (1x1 pixel).
pub const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

enum Entry {
    Dir {
        path: String,
        mode: u16,
    },
    File {
        path: String,
        data: Vec<u8>,
        mode: u16,
    },
    Symlink {
        path: String,
        target: String,
    },
}

#[derive(Default)]
pub struct Fixture {
    entries: Vec<Entry>,
}

impl Fixture {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a directory. Parents must be added first.
    pub fn dir(mut self, path: &str, mode: u16) -> Self {
        self.entries.push(Entry::Dir {
            path: path.into(),
            mode,
        });
        self
    }

    pub fn file(mut self, path: &str, data: impl Into<Vec<u8>>, mode: u16) -> Self {
        self.entries.push(Entry::File {
            path: path.into(),
            data: data.into(),
            mode,
        });
        self
    }

    pub fn symlink(mut self, path: &str, target: &str) -> Self {
        self.entries.push(Entry::Symlink {
            path: path.into(),
            target: target.into(),
        });
        self
    }

    /// Writes the AppImage to `out`.
    pub fn write(self, out: &Path) {
        let mut writer = FilesystemWriter::default();
        writer.set_root_mode(0o755);
        let header = |mode| NodeHeader::new(mode, 0, 0, 0);
        for entry in self.entries {
            match entry {
                Entry::Dir { path, mode } => writer.push_dir(&path, header(mode)),
                Entry::File { path, data, mode } => {
                    writer.push_file(Cursor::new(data), &path, header(mode))
                }
                Entry::Symlink { path, target } => {
                    writer.push_symlink(target, &path, header(0o777))
                }
            }
            .expect("add fixture entry");
        }
        let mut file = File::create(out).expect("create fixture");
        file.write_all(&elf_header()).expect("write ELF header");
        writer
            .write_with_offset(&mut file, PAYLOAD_OFFSET)
            .expect("write SquashFS image");
    }
}

/// A typical AppImage: `AppRun` prints `hello-{version}` and its arguments,
/// the root desktop entry is a symlink into `usr/share/applications` (as
/// linuxdeploy does it), plus an icon, `.DirIcon`, a setuid file, a symlink
/// that points outside the image, a read-only directory, and an owner-only
/// file.
pub fn standard_app(version: &str) -> Fixture {
    Fixture::new()
        .file(
            "AppRun",
            format!("#!/bin/sh\necho \"hello-{version} $*\"\n"),
            0o755,
        )
        .symlink("test.desktop", "usr/share/applications/test.desktop")
        .file("test.png", PNG, 0o644)
        .symlink(".DirIcon", "test.png")
        .dir("usr", 0o755)
        .dir("usr/bin", 0o755)
        .file("usr/bin/suid-helper", "#!/bin/sh\n", 0o4755)
        .dir("usr/share", 0o755)
        .dir("usr/share/applications", 0o755)
        .file(
            "usr/share/applications/test.desktop",
            format!(
                "[Desktop Entry]\nType=Application\nName=Test App\nExec=testapp %U\nIcon=test\n\
                 Categories=Utility;\nX-AppImage-Version={version}\nActions=second;\n\n\
                 [Desktop Action second]\nName=Second\nExec=testapp --second\n"
            ),
            0o644,
        )
        .dir("usr/share/readonly", 0o555)
        .file("usr/share/readonly/data", "data", 0o444)
        .file("usr/share/private", "owner only", 0o600)
        .symlink("usr/escape", "../../../../../../../../etc/passwd")
}

/// A 64-bit little-endian x86_64 ELF header with the AppImage Type 2 magic,
/// whose section header fields place the payload at [`PAYLOAD_OFFSET`].
pub fn elf_header() -> [u8; 64] {
    let mut h = [0u8; 64];
    h[..4].copy_from_slice(b"\x7fELF");
    h[4] = 2; // 64-bit
    h[5] = 1; // little-endian
    h[6] = 1; // ELF version
    h[8..11].copy_from_slice(b"AI\x02");
    h[0x10..0x12].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    let machine: u16 = match std::env::consts::ARCH {
        "aarch64" => 0xB7,
        _ => 0x3E,
    };
    h[0x12..0x14].copy_from_slice(&machine.to_le_bytes());
    h[0x28..0x30].copy_from_slice(&PAYLOAD_OFFSET.to_le_bytes()); // e_shoff
    h[0x3A..0x3C].copy_from_slice(&64u16.to_le_bytes()); // e_shentsize
    h[0x3C..0x3E].copy_from_slice(&0u16.to_le_bytes()); // e_shnum
    h
}
