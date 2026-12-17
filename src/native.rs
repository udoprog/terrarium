//! Types and paths for the platform that this is built for. This is the only
//! place where [`Path`] and units meet. Nothing is lost
//! either way: paths are bytes on Unix, and on Windows they are 16-bit units
//! which [`OsStr`] keeps as they are even when they are not valid UTF-16.
//!
//! [`OsStr`]: std::ffi::OsStr

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use alloc::boxed::Box;
use alloc::vec::Vec;

#[cfg(unix)]
pub(crate) use crate::{
    unix::DirBuilder as NativeDirBuilder, unix::DirEntry as NativeDirEntry,
    unix::FileType as NativeFileType, unix::Filesystem as NativeFilesystem,
    unix::Metadata as NativeMetadata, unix::OpenOptions as NativeOpenOptions,
    unix::ReadDir as NativeReadDir, unix::Real as NativeReal,
};
#[cfg(windows)]
pub(crate) use crate::{
    windows::DirBuilder as NativeDirBuilder, windows::DirEntry as NativeDirEntry,
    windows::FileType as NativeFileType, windows::Filesystem as NativeFilesystem,
    windows::Metadata as NativeMetadata, windows::OpenOptions as NativeOpenOptions,
    windows::ReadDir as NativeReadDir, windows::Real as NativeReal,
};

#[cfg(all(unix, feature = "memory"))]
pub(crate) use crate::unix::Memory as NativeMemory;
#[cfg(all(windows, feature = "memory"))]
pub(crate) use crate::windows::Memory as NativeMemory;

#[cfg(all(unix, feature = "staged"))]
pub(crate) use crate::unix::Staged as NativeStaged;
#[cfg(all(windows, feature = "staged"))]
pub(crate) use crate::windows::Staged as NativeStaged;

/// What paths are made of on this platform.
#[cfg(unix)]
pub(crate) type Unit = u8;

/// What paths are made of on this platform.
#[cfg(windows)]
pub(crate) type Unit = u16;

/// What a path is made of, which is what it is on Unix.
#[cfg(unix)]
pub(crate) fn units(path: &Path) -> impl core::ops::Deref<Target = [Unit]> + '_ {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes()
}

/// What a path is made of, which is written out on Windows, on the stack
/// unless it is long.
#[cfg(windows)]
pub(crate) fn units(path: &Path) -> Wide {
    use std::os::windows::ffi::OsStrExt;

    let mut out = Wide::Inline(0, [0; INLINE]);

    for unit in path.as_os_str().encode_wide() {
        out.push(unit);
    }

    out
}

/// How many units a path written out on Windows can have before it is put
/// somewhere else than the stack.
#[cfg(windows)]
const INLINE: usize = 256;

/// A path written out as 16-bit units.
#[cfg(windows)]
#[allow(
    clippy::large_enum_variant,
    reason = "it is on the stack, which is the point"
)]
pub(crate) enum Wide {
    Inline(usize, [u16; INLINE]),
    Heap(Vec<u16>),
}

#[cfg(windows)]
impl Wide {
    fn push(&mut self, unit: u16) {
        match self {
            Self::Inline(len, units) => {
                if let Some(slot) = units.get_mut(*len) {
                    *slot = unit;
                    *len += 1;
                } else {
                    let mut heap = Vec::with_capacity(INLINE * 2);
                    heap.extend_from_slice(units);
                    heap.push(unit);
                    *self = Self::Heap(heap);
                }
            }
            Self::Heap(heap) => heap.push(unit),
        }
    }
}

#[cfg(windows)]
impl core::ops::Deref for Wide {
    type Target = [u16];

    fn deref(&self) -> &[u16] {
        match self {
            Self::Inline(len, units) => units.get(..*len).unwrap_or_default(),
            Self::Heap(heap) => heap,
        }
    }
}

/// A name made of units.
#[cfg(unix)]
pub(crate) fn name(units: Box<[Unit]>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(units.into_vec())
}

/// A name made of units.
#[cfg(windows)]
#[allow(clippy::needless_pass_by_value, reason = "it is kept on Unix")]
pub(crate) fn name(units: Box<[Unit]>) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    OsString::from_wide(&units)
}

/// A path made of units.
#[cfg(unix)]
pub(crate) fn path(units: Vec<Unit>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(OsString::from_vec(units))
}

/// A path made of units.
#[cfg(windows)]
#[allow(clippy::needless_pass_by_value, reason = "it is kept on Unix")]
pub(crate) fn path(units: Vec<Unit>) -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    PathBuf::from(OsString::from_wide(&units))
}

/// When something was, from nanoseconds since the Unix epoch, which every one
/// of them can be.
pub(crate) fn system_time(nanos: i64) -> SystemTime {
    let duration = Duration::from_nanos(nanos.unsigned_abs());

    if nanos < 0 {
        UNIX_EPOCH - duration
    } else {
        UNIX_EPOCH + duration
    }
}

/// How many nanoseconds since the Unix epoch something was, which is
/// [`system_time`] the other way.
///
/// # Errors
///
/// With [`io::ErrorKind::InvalidInput`] if it is too far from the epoch to
/// be counted that way, which is more than about 292 years.
pub(crate) fn nanos(time: SystemTime) -> io::Result<i64> {
    let nanos = match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i128::try_from(after.as_nanos()).ok(),
        Err(before) => i128::try_from(before.duration().as_nanos())
            .ok()
            .map(|nanos| -nanos),
    };

    nanos
        .and_then(|nanos| i64::try_from(nanos).ok())
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// What a path is made of, kept. This is [`path`] the other way, which always
/// works on the platform that this is built for.
#[cfg(feature = "staged")]
#[allow(
    clippy::unnecessary_wraps,
    clippy::ptr_arg,
    reason = "what it is given to wants this"
)]
pub(crate) fn back(path: &PathBuf) -> std::io::Result<Vec<Unit>> {
    Ok(units(path).to_vec())
}

/// Implement the path-based interface directly on a concrete native backend.
macro_rules! impl_filesystem {
    ($ty:ty, |$this:ident| $inner:expr) => {
        impl $crate::Filesystem for $ty {
            fn current_dir(&$this) -> std::io::Result<std::path::PathBuf> {
                Ok($crate::native::path(
                    $crate::native::NativeFilesystem::current_dir($inner)?,
                ))
            }

            fn set_current_dir(&$this, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::set_current_dir($inner, &$crate::native::units(path))
            }

            fn metadata(&$this, path: &std::path::Path) -> std::io::Result<$crate::Metadata> {
                $crate::native::NativeFilesystem::metadata($inner, &$crate::native::units(path))
                    .map($crate::Metadata)
            }

            fn symlink_metadata(&$this, path: &std::path::Path) -> std::io::Result<$crate::Metadata> {
                $crate::native::NativeFilesystem::symlink_metadata($inner, &$crate::native::units(path))
                    .map($crate::Metadata)
            }

            fn read_link(&$this, path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
                Ok($crate::native::path(
                    $crate::native::NativeFilesystem::read_link($inner, &$crate::native::units(path))?,
                ))
            }

            fn canonicalize(&$this, path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
                Ok($crate::native::path(
                    $crate::native::NativeFilesystem::canonicalize($inner, &$crate::native::units(path))?,
                ))
            }

            fn read_dir(&$this, path: &std::path::Path) -> std::io::Result<$crate::ReadDir> {
                let entries = $crate::native::NativeFilesystem::read_dir($inner, &$crate::native::units(path))?;
                Ok($crate::ReadDir::new(entries))
            }

            #[cfg(unix)]
            fn capabilities(&$this, path: &std::path::Path) -> std::io::Result<$crate::Capabilities> {
                $crate::native::NativeFilesystem::capabilities($inner, &$crate::native::units(path))
            }

            fn create_dir_all(&$this, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::create_dir_all($inner, &$crate::native::units(path))
            }

            fn create_dir_with(
                &$this,
                path: &std::path::Path,
                builder: &$crate::DirBuilder,
            ) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::create_dir_with(
                    $inner,
                    &$crate::native::units(path),
                    &builder.0,
                )
            }

            #[cfg(unix)]
            fn set_mode(&$this, path: &std::path::Path, mode: u32) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::set_mode($inner, &$crate::native::units(path), mode)
            }

            fn set_modified(&$this, path: &std::path::Path, modified: std::time::SystemTime) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::set_modified(
                    $inner,
                    &$crate::native::units(path),
                    $crate::native::nanos(modified)?,
                )
            }

            fn open(&$this, path: &std::path::Path) -> std::io::Result<$crate::File> {
                $crate::native::NativeFilesystem::open($inner, &$crate::native::units(path))
            }

            fn open_with(
                &$this,
                path: &std::path::Path,
                options: &$crate::OpenOptions,
            ) -> std::io::Result<$crate::File> {
                $crate::native::NativeFilesystem::open_with($inner, &$crate::native::units(path), &options.0)
            }

            fn create(&$this, path: &std::path::Path) -> std::io::Result<$crate::File> {
                $crate::native::NativeFilesystem::create($inner, &$crate::native::units(path))
            }

            fn symlink(&$this, target: &std::path::Path, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::symlink(
                    $inner,
                    &$crate::native::units(target),
                    &$crate::native::units(path),
                )
            }

            fn hard_link(&$this, original: &std::path::Path, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::hard_link(
                    $inner,
                    &$crate::native::units(original),
                    &$crate::native::units(path),
                )
            }

            fn copy(&$this, from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::copy(
                    $inner,
                    &$crate::native::units(from),
                    &$crate::native::units(to),
                )
            }

            fn rename(&$this, from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::rename(
                    $inner,
                    &$crate::native::units(from),
                    &$crate::native::units(to),
                )
            }

            fn exchange(&$this, a: &std::path::Path, b: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::exchange(
                    $inner,
                    &$crate::native::units(a),
                    &$crate::native::units(b),
                )
            }

            fn remove_file(&$this, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::remove_file($inner, &$crate::native::units(path))
            }

            fn remove_dir(&$this, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::remove_dir($inner, &$crate::native::units(path))
            }

            fn remove_dir_all(&$this, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeFilesystem::remove_dir_all($inner, &$crate::native::units(path))
            }

            fn try_lock(&$this, path: &std::path::Path) -> std::io::Result<Option<$crate::Lock>> {
                $crate::native::NativeFilesystem::try_lock($inner, &$crate::native::units(path))
            }

            fn lock(&$this, path: &std::path::Path) -> std::io::Result<$crate::Lock> {
                $crate::native::NativeFilesystem::lock($inner, &$crate::native::units(path))
            }
        }
    };
}

pub(crate) use impl_filesystem;
