//! Types and paths for the platform that this is built for. This is the only
//! place where [`Path`] and the paths of the platform meet. Nothing is lost
//! either way: paths are bytes on Unix, and on Windows they are 16-bit units
//! which [`OsStr`] keeps as they are even when they are not valid UTF-16.
//!
//! [`OsStr`]: std::ffi::OsStr

use core::ops::Deref;
use std::ffi::OsString;
use std::path::Path;

use alloc::boxed::Box;
#[cfg(windows)]
use alloc::vec::Vec;

#[cfg(unix)]
pub(crate) use crate::unix::{
    DirBuilder as NativeDirBuilder, DirEntry as NativeDirEntry, FileTimes as NativeFileTimes,
    FileType as NativeFileType, Filesystem as NativeFilesystem, Metadata as NativeMetadata,
    OpenOptions as NativeOpenOptions, Path as NativePath, Permissions as NativePermissions,
    ReadDir as NativeReadDir, SystemTime as NativeSystemTime,
};
#[cfg(windows)]
pub(crate) use crate::windows::{
    DirBuilder as NativeDirBuilder, DirEntry as NativeDirEntry, FileTimes as NativeFileTimes,
    FileType as NativeFileType, Filesystem as NativeFilesystem, Metadata as NativeMetadata,
    OpenOptions as NativeOpenOptions, Path as NativePath, Permissions as NativePermissions,
    ReadDir as NativeReadDir, SystemTime as NativeSystemTime,
};

/// What paths are made of on this platform.
#[cfg(unix)]
type Unit = u8;

/// What paths are made of on this platform.
#[cfg(windows)]
type Unit = u16;

/// A path as a path of this platform, which it is on Unix.
#[cfg(unix)]
#[doc(hidden)]
#[must_use]
pub fn path(path: &Path) -> impl Deref<Target = NativePath> + '_ {
    use std::os::unix::ffi::OsStrExt;
    NativePath::new(path.as_os_str().as_bytes())
}

/// A path as a path of this platform, which is written out on Windows, on the
/// stack unless it is long.
#[cfg(windows)]
#[doc(hidden)]
#[must_use]
pub fn path(path: &Path) -> impl Deref<Target = NativePath> + use<> {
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
enum Wide {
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
                    *len = len.saturating_add(1);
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
impl Deref for Wide {
    type Target = NativePath;

    fn deref(&self) -> &NativePath {
        NativePath::new(match self {
            Self::Inline(len, units) => units.get(..*len).unwrap_or_default(),
            Self::Heap(heap) => heap,
        })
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
