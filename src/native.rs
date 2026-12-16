//! Paths on the platform that this is built for, and what they are made of,
//! which is the only place where [`Path`] and units meet. Nothing is lost
//! either way: paths are bytes on Unix, and on Windows they are 16-bit units
//! which [`OsStr`] keeps as they are even when they are not valid UTF-16.
//!
//! [`OsStr`]: std::ffi::OsStr

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use alloc::boxed::Box;
use alloc::vec::Vec;

#[cfg(unix)]
pub(crate) use crate::UnixFilesystem as Native;
#[cfg(windows)]
pub(crate) use crate::WindowsFilesystem as Native;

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
