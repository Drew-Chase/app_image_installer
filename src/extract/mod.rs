//! Unpacking an AppImage into a directory.
//!
//! Two methods:
//! - [`native`]: reads the SquashFS image in Rust. The AppImage is never run.
//!   Used for every Type 2 AppImage whose compression is supported.
//! - [`runtime`]: runs `<appimage> --appimage-extract`. That executes the
//!   third-party program, so as root it needs `--allow-exec`. Used for
//!   Type 1, DwarFS, LZO/LZMA, and anything the native reader fails on.

pub mod native;
pub mod runtime;

use std::fmt;
use std::path::Path;

use anyhow::{Result, bail};

use crate::appimage::{AppImageInfo, Payload};
use crate::fsutil;
use crate::output::warning;

use self::native::NativeImage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Native,
    Runtime,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Native => "native",
            Method::Runtime => "runtime",
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Method::Native => "built-in SquashFS reader",
            Method::Runtime => "the AppImage's own --appimage-extract",
        })
    }
}

/// The method to try first for this AppImage.
pub fn preferred(info: &AppImageInfo) -> Method {
    match info.payload {
        Payload::SquashFs(compression) if compression.natively_supported() => Method::Native,
        _ => Method::Runtime,
    }
}

/// Checks whether the AppImage may be run to extract it.
pub fn check_runtime_allowed(info: &AppImageInfo, is_root: bool, allow_exec: bool) -> Result<()> {
    if let Some(arch) = info.foreign_arch() {
        bail!(
            "this AppImage ({}) can't be read directly, and it's built for {arch}, so it can't be \
             run on this {} machine to extract it",
            info.payload,
            std::env::consts::ARCH
        );
    }
    if is_root && !allow_exec {
        bail!(
            "this AppImage ({}) can't be read directly. Extracting it means running it with \
             --appimage-extract, which runs third-party code as root. Pass --allow-exec to allow that.",
            info.payload
        );
    }
    Ok(())
}

/// Extracts `appimage` into `dest`, which must not exist yet; `dest`'s parent
/// is used as scratch space. Uses `native` if given, falling back to running
/// the AppImage if that fails and running it is allowed.
pub fn extract(
    appimage: &Path,
    info: &AppImageInfo,
    native: Option<&NativeImage>,
    dest: &Path,
    is_root: bool,
    allow_exec: bool,
) -> Result<Method> {
    if let Some(image) = native {
        match image.extract_to(dest) {
            Ok(()) => return Ok(Method::Native),
            Err(error) => {
                if check_runtime_allowed(info, is_root, allow_exec).is_err() {
                    return Err(error);
                }
                warning!(
                    "the built-in reader failed ({error:#}); trying --appimage-extract instead"
                );
                fsutil::remove_any(dest)?;
            }
        }
    } else {
        check_runtime_allowed(info, is_root, allow_exec)?;
    }
    runtime::extract(appimage, dest)?;
    Ok(Method::Runtime)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appimage::{AppImageType, Compression};

    fn info(payload: Payload, arch: Option<&'static str>) -> AppImageInfo {
        AppImageInfo {
            kind: AppImageType::Type2,
            payload_offset: 64,
            payload,
            arch,
        }
    }

    #[test]
    fn prefers_native_for_supported_squashfs() {
        assert_eq!(
            preferred(&info(Payload::SquashFs(Compression::Zstd), None)),
            Method::Native
        );
        assert_eq!(
            preferred(&info(Payload::SquashFs(Compression::Lzo), None)),
            Method::Runtime
        );
        assert_eq!(preferred(&info(Payload::DwarFs, None)), Method::Runtime);
        assert_eq!(preferred(&info(Payload::Unknown, None)), Method::Runtime);
    }

    #[test]
    fn running_as_root_needs_allow_exec() {
        let host = info(Payload::DwarFs, Some(std::env::consts::ARCH));
        assert!(check_runtime_allowed(&host, false, false).is_ok());
        assert!(check_runtime_allowed(&host, true, false).is_err());
        assert!(check_runtime_allowed(&host, true, true).is_ok());
    }

    #[test]
    fn foreign_architectures_cant_be_run() {
        let other = if std::env::consts::ARCH == "aarch64" {
            "x86_64"
        } else {
            "aarch64"
        };
        assert!(check_runtime_allowed(&info(Payload::DwarFs, Some(other)), false, true).is_err());
    }
}
