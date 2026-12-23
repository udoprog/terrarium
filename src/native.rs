//! Types and paths for the platform that this is built for. This is the only
//! place where [`Path`] and the paths of the platform meet. Nothing is lost
//! either way: paths are bytes on Unix, and on Windows they are 16-bit units
//! which [`OsStr`] keeps as they are even when they are not valid UTF-16.
//!
//! [`OsStr`]: std::ffi::OsStr

#[cfg(feature = "staged")]
use std::path::PathBuf;

#[cfg(unix)]
pub(crate) use crate::unix::{
    Filesystem as NativeFilesystem, Metadata as NativeMetadata, Real as NativeReal,
};
#[cfg(windows)]
pub(crate) use crate::windows::{
    Filesystem as NativeFilesystem, Metadata as NativeMetadata, Real as NativeReal,
};

#[cfg(all(unix, feature = "memory"))]
pub(crate) use crate::unix::Memory as NativeMemory;
#[cfg(all(windows, feature = "memory"))]
pub(crate) use crate::windows::Memory as NativeMemory;

#[cfg(all(unix, feature = "staged"))]
pub(crate) use crate::unix::{PathBuf as NativePathBuf, Staged as NativeStaged};
#[cfg(all(windows, feature = "staged"))]
pub(crate) use crate::windows::{PathBuf as NativePathBuf, Staged as NativeStaged};

pub(crate) use terrarium_core::backend::path;

/// A path of this platform, kept, which a path always is on the platform that
/// this is built for.
#[cfg(feature = "staged")]
#[allow(
    clippy::unnecessary_wraps,
    clippy::ptr_arg,
    reason = "what it is given to wants this"
)]
pub(crate) fn back(path: &PathBuf) -> std::io::Result<NativePathBuf> {
    Ok(NativePathBuf::from(path.clone()))
}
