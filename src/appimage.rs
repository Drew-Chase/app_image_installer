//! Reads an AppImage's header: its type, where the embedded filesystem starts,
//! and what kind of filesystem it is. Only a few bytes are read; the AppImage
//! is never executed here.
//!
//! A Type 2 AppImage is an ELF program (the runtime) with a filesystem image
//! appended. The image starts right after the ELF section header table, at
//! `e_shoff + e_shentsize * e_shnum`, which is how the AppImage runtime itself
//! finds it. A Type 1 AppImage is an ISO 9660 image with an ELF header in its
//! system area.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppImageType {
    Type1,
    Type2,
    /// An ELF file without the AppImage magic bytes. Some build tools omit them.
    Unknown,
}

impl fmt::Display for AppImageType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AppImageType::Type1 => "Type 1 AppImage",
            AppImageType::Type2 => "Type 2 AppImage",
            AppImageType::Unknown => "ELF file without AppImage magic",
        })
    }
}

/// SquashFS compression, from the superblock's compressor id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    Gzip,
    Lzma,
    Lzo,
    Xz,
    Lz4,
    Zstd,
    Unknown(u16),
}

impl Compression {
    fn from_id(id: u16) -> Self {
        match id {
            1 => Compression::Gzip,
            2 => Compression::Lzma,
            3 => Compression::Lzo,
            4 => Compression::Xz,
            5 => Compression::Lz4,
            6 => Compression::Zstd,
            other => Compression::Unknown(other),
        }
    }

    /// Whether the built-in SquashFS reader can decompress this.
    pub fn natively_supported(self) -> bool {
        matches!(
            self,
            Compression::Gzip | Compression::Xz | Compression::Lz4 | Compression::Zstd
        )
    }
}

impl fmt::Display for Compression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Compression::Gzip => f.write_str("gzip"),
            Compression::Lzma => f.write_str("lzma"),
            Compression::Lzo => f.write_str("lzo"),
            Compression::Xz => f.write_str("xz"),
            Compression::Lz4 => f.write_str("lz4"),
            Compression::Zstd => f.write_str("zstd"),
            Compression::Unknown(id) => write!(f, "unknown compression {id}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Payload {
    SquashFs(Compression),
    DwarFs,
    Iso9660,
    Unknown,
}

impl fmt::Display for Payload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Payload::SquashFs(compression) => write!(f, "SquashFS ({compression})"),
            Payload::DwarFs => f.write_str("DwarFS"),
            Payload::Iso9660 => f.write_str("ISO 9660"),
            Payload::Unknown => f.write_str("unrecognized filesystem"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppImageInfo {
    pub kind: AppImageType,
    /// Byte offset of the embedded filesystem image.
    pub payload_offset: u64,
    pub payload: Payload,
    /// CPU architecture of the runtime, in `std::env::consts::ARCH` terms.
    pub arch: Option<&'static str>,
}

impl AppImageInfo {
    /// The AppImage's architecture, if it differs from this machine's.
    pub fn foreign_arch(&self) -> Option<&'static str> {
        self.arch.filter(|arch| *arch != std::env::consts::ARCH)
    }
}

pub fn inspect(path: &Path) -> Result<AppImageInfo> {
    let mut file = File::open(path).with_context(|| format!("can't open {}", path.display()))?;
    let len = file
        .metadata()
        .with_context(|| format!("can't read {}", path.display()))?
        .len();
    inspect_reader(&mut file, len)
        .with_context(|| format!("{} isn't a usable AppImage", path.display()))
}

pub fn inspect_reader<R: Read + Seek>(reader: &mut R, len: u64) -> Result<AppImageInfo> {
    let mut header = [0u8; 64];
    let read = read_up_to(reader, &mut header)?;
    if read < 52 || header[..4] != *b"\x7fELF" {
        bail!("it doesn't start with an ELF header");
    }
    let kind = match &header[8..11] {
        b"AI\x02" => AppImageType::Type2,
        b"AI\x01" => AppImageType::Type1,
        _ => AppImageType::Unknown,
    };
    let elf = Elf::parse(&header[..read])?;
    let arch = arch_name(elf.machine);

    if kind == AppImageType::Type1 {
        let payload = if has_iso9660_magic(reader, len)? {
            Payload::Iso9660
        } else {
            Payload::Unknown
        };
        return Ok(AppImageInfo {
            kind,
            payload_offset: 0,
            payload,
            arch,
        });
    }

    let payload_offset = u64::from(elf.shentsize)
        .checked_mul(u64::from(elf.shnum))
        .and_then(|table| elf.shoff.checked_add(table))
        .context("the ELF section header table is out of range")?;
    if payload_offset >= len {
        bail!(
            "no embedded filesystem found after the ELF runtime (offset {payload_offset}, file size {len})"
        );
    }

    reader.seek(SeekFrom::Start(payload_offset))?;
    let mut magic = [0u8; 22];
    let read = read_up_to(reader, &mut magic)?;
    let payload = if read >= 22 && magic[..4] == *b"hsqs" {
        Payload::SquashFs(Compression::from_id(u16::from_le_bytes([
            magic[20], magic[21],
        ])))
    } else if read >= 6 && magic[..6] == *b"DWARFS" {
        Payload::DwarFs
    } else {
        Payload::Unknown
    };
    Ok(AppImageInfo {
        kind,
        payload_offset,
        payload,
        arch,
    })
}

/// The ELF header fields needed to find the payload.
struct Elf {
    shoff: u64,
    shentsize: u16,
    shnum: u16,
    machine: u16,
}

impl Elf {
    fn parse(header: &[u8]) -> Result<Self> {
        let little_endian = match header[5] {
            1 => true,
            2 => false,
            other => bail!("unknown ELF byte order {other}"),
        };
        let u16_at = |at: usize| {
            let bytes = [header[at], header[at + 1]];
            if little_endian {
                u16::from_le_bytes(bytes)
            } else {
                u16::from_be_bytes(bytes)
            }
        };
        let u32_at = |at: usize| {
            let bytes: [u8; 4] = header[at..at + 4].try_into().expect("4 bytes");
            if little_endian {
                u32::from_le_bytes(bytes)
            } else {
                u32::from_be_bytes(bytes)
            }
        };
        let u64_at = |at: usize| {
            let bytes: [u8; 8] = header[at..at + 8].try_into().expect("8 bytes");
            if little_endian {
                u64::from_le_bytes(bytes)
            } else {
                u64::from_be_bytes(bytes)
            }
        };
        match header[4] {
            // ELFCLASS32: e_shoff at 0x20, e_shentsize at 0x2E, e_shnum at 0x30.
            1 => Ok(Self {
                shoff: u64::from(u32_at(0x20)),
                shentsize: u16_at(0x2E),
                shnum: u16_at(0x30),
                machine: u16_at(0x12),
            }),
            // ELFCLASS64: e_shoff at 0x28, e_shentsize at 0x3A, e_shnum at 0x3C.
            2 if header.len() >= 64 => Ok(Self {
                shoff: u64_at(0x28),
                shentsize: u16_at(0x3A),
                shnum: u16_at(0x3C),
                machine: u16_at(0x12),
            }),
            2 => bail!("the ELF header is truncated"),
            other => bail!("unknown ELF class {other}"),
        }
    }
}

/// Maps `e_machine` to the names `std::env::consts::ARCH` uses.
fn arch_name(machine: u16) -> Option<&'static str> {
    match machine {
        0x03 => Some("x86"),
        0x3E => Some("x86_64"),
        0x28 => Some("arm"),
        0xB7 => Some("aarch64"),
        0xF3 => Some("riscv64"),
        0x15 => Some("powerpc64"),
        0x16 => Some("s390x"),
        0x102 => Some("loongarch64"),
        _ => None,
    }
}

/// ISO 9660 images have `CD001` at byte 0x8001.
fn has_iso9660_magic<R: Read + Seek>(reader: &mut R, len: u64) -> io::Result<bool> {
    const AT: u64 = 0x8001;
    if len < AT + 5 {
        return Ok(false);
    }
    reader.seek(SeekFrom::Start(AT))?;
    let mut magic = [0u8; 5];
    reader.read_exact(&mut magic)?;
    Ok(magic == *b"CD001")
}

fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A 64-bit ELF header followed by `payload`, with the section header
    /// fields chosen so the payload starts right after the header.
    fn elf64(little_endian: bool, magic: Option<u8>, payload: &[u8]) -> Vec<u8> {
        let mut h = vec![0u8; 64];
        h[..4].copy_from_slice(b"\x7fELF");
        h[4] = 2;
        h[5] = if little_endian { 1 } else { 2 };
        if let Some(kind) = magic {
            h[8..11].copy_from_slice(&[b'A', b'I', kind]);
        }
        let put16 = |h: &mut Vec<u8>, at: usize, v: u16| {
            let b = if little_endian {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            };
            h[at..at + 2].copy_from_slice(&b);
        };
        put16(&mut h, 0x12, 0x3E);
        let shoff: u64 = 32;
        let b = if little_endian {
            shoff.to_le_bytes()
        } else {
            shoff.to_be_bytes()
        };
        h[0x28..0x30].copy_from_slice(&b);
        put16(&mut h, 0x3A, 16);
        put16(&mut h, 0x3C, 2); // 32 + 16 * 2 = 64
        h.extend_from_slice(payload);
        h
    }

    fn elf32(payload: &[u8]) -> Vec<u8> {
        let mut h = vec![0u8; 52];
        h[..4].copy_from_slice(b"\x7fELF");
        h[4] = 1;
        h[5] = 1;
        h[8..11].copy_from_slice(b"AI\x02");
        h[0x12..0x14].copy_from_slice(&0x03u16.to_le_bytes());
        h[0x20..0x24].copy_from_slice(&52u32.to_le_bytes());
        h[0x2E..0x30].copy_from_slice(&40u16.to_le_bytes());
        h[0x30..0x32].copy_from_slice(&0u16.to_le_bytes());
        h.extend_from_slice(payload);
        h
    }

    fn squashfs_superblock(compression: u16) -> Vec<u8> {
        let mut sb = vec![0u8; 96];
        sb[..4].copy_from_slice(b"hsqs");
        sb[20..22].copy_from_slice(&compression.to_le_bytes());
        sb
    }

    fn inspect_bytes(bytes: &[u8]) -> Result<AppImageInfo> {
        inspect_reader(&mut Cursor::new(bytes), bytes.len() as u64)
    }

    #[test]
    fn type2_squashfs_little_endian() {
        let info = inspect_bytes(&elf64(true, Some(2), &squashfs_superblock(6))).unwrap();
        assert_eq!(info.kind, AppImageType::Type2);
        assert_eq!(info.payload_offset, 64);
        assert_eq!(info.payload, Payload::SquashFs(Compression::Zstd));
        assert_eq!(info.arch, Some("x86_64"));
    }

    #[test]
    fn big_endian_header() {
        let info = inspect_bytes(&elf64(false, Some(2), &squashfs_superblock(1))).unwrap();
        assert_eq!(info.payload_offset, 64);
        assert_eq!(info.payload, Payload::SquashFs(Compression::Gzip));
    }

    #[test]
    fn elf32_header() {
        let info = inspect_bytes(&elf32(&squashfs_superblock(4))).unwrap();
        assert_eq!(info.payload_offset, 52);
        assert_eq!(info.payload, Payload::SquashFs(Compression::Xz));
        assert_eq!(info.arch, Some("x86"));
    }

    #[test]
    fn missing_magic_is_tolerated() {
        let info = inspect_bytes(&elf64(true, None, &squashfs_superblock(1))).unwrap();
        assert_eq!(info.kind, AppImageType::Unknown);
        assert!(matches!(info.payload, Payload::SquashFs(_)));
    }

    #[test]
    fn dwarfs_and_unknown_payloads() {
        let info =
            inspect_bytes(&elf64(true, Some(2), b"DWARFS\x02\x00 and more bytes here")).unwrap();
        assert_eq!(info.payload, Payload::DwarFs);
        let info = inspect_bytes(&elf64(true, Some(2), &[0u8; 40])).unwrap();
        assert_eq!(info.payload, Payload::Unknown);
    }

    #[test]
    fn unsupported_compression_is_reported() {
        let info = inspect_bytes(&elf64(true, Some(2), &squashfs_superblock(3))).unwrap();
        assert_eq!(info.payload, Payload::SquashFs(Compression::Lzo));
        assert!(!Compression::Lzo.natively_supported());
        assert!(Compression::Zstd.natively_supported());
    }

    #[test]
    fn type1_detects_iso9660() {
        let mut bytes = elf64(true, Some(1), &[]);
        bytes.resize(0x9000, 0);
        bytes[0x8001..0x8006].copy_from_slice(b"CD001");
        let info = inspect_bytes(&bytes).unwrap();
        assert_eq!(info.kind, AppImageType::Type1);
        assert_eq!(info.payload, Payload::Iso9660);
    }

    #[test]
    fn rejects_non_elf_and_truncated_files() {
        assert!(
            inspect_bytes(b"PK\x03\x04 not an elf file at all, just a zip header and padding")
                .is_err()
        );
        assert!(inspect_bytes(b"\x7fELF").is_err());
    }

    #[test]
    fn rejects_payload_offset_past_end_of_file() {
        // A plain ELF binary: the section header table ends exactly at EOF.
        let bytes = elf64(true, None, &[]);
        assert!(inspect_bytes(&bytes).is_err());
    }

    #[test]
    fn rejects_overflowing_offsets() {
        let mut bytes = elf64(true, Some(2), &squashfs_superblock(1));
        bytes[0x28..0x30].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(inspect_bytes(&bytes).is_err());
    }
}
