//! How paths on the platform that this is built for are made of units, which
//! is the only place where [`Path`] and units meet.

use alloc::borrow::Cow;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// What paths are made of on this platform.
#[cfg(unix)]
pub(crate) type Unit = u8;

/// What paths are made of on this platform.
#[cfg(windows)]
pub(crate) type Unit = u16;

/// What a path is made of.
#[cfg(unix)]
pub(crate) fn units(path: &Path) -> Cow<'_, [Unit]> {
    use std::os::unix::ffi::OsStrExt;
    Cow::Borrowed(path.as_os_str().as_bytes())
}

/// What a path is made of.
#[cfg(windows)]
pub(crate) fn units(path: &Path) -> Cow<'_, [Unit]> {
    use std::os::windows::ffi::OsStrExt;
    Cow::Owned(path.as_os_str().encode_wide().collect())
}

/// A name made of units.
#[cfg(unix)]
pub(crate) fn name(units: impl Into<alloc::vec::Vec<Unit>>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(units.into())
}

/// A name made of units.
#[cfg(windows)]
pub(crate) fn name(units: impl AsRef<[Unit]>) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    OsString::from_wide(units.as_ref())
}

/// A path made of units.
pub(crate) fn path(units: alloc::vec::Vec<Unit>) -> PathBuf {
    PathBuf::from(name(units))
}
