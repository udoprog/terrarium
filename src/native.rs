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
    filesystem::Dispatch as NativeDispatch,
};
#[cfg(windows)]
pub(crate) use crate::windows::{
    Filesystem as NativeFilesystem, Metadata as NativeMetadata, Real as NativeReal,
    filesystem::Dispatch as NativeDispatch,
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

/// Implement the path-based [`Dispatch`](crate::filesystem::Dispatch)
/// interface directly on a concrete native backend.
macro_rules! impl_dispatch {
    ($ty:ty, |$this:ident| $inner:expr) => {
        impl $crate::filesystem::Dispatch for $ty {
            fn current_dir(&$this) -> std::io::Result<std::path::PathBuf> {
                $crate::native::NativeDispatch::current_dir($inner).map(std::path::PathBuf::from)
            }

            fn set_current_dir(&$this, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeDispatch::set_current_dir($inner, &$crate::native::path(path))
            }

            fn metadata(&$this, path: &std::path::Path) -> std::io::Result<$crate::Metadata> {
                $crate::native::NativeDispatch::metadata($inner, &$crate::native::path(path))
                    .map($crate::Metadata::from_native)
            }

            fn symlink_metadata(&$this, path: &std::path::Path) -> std::io::Result<$crate::Metadata> {
                $crate::native::NativeDispatch::symlink_metadata($inner, &$crate::native::path(path))
                    .map($crate::Metadata::from_native)
            }

            fn read_link(&$this, path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
                $crate::native::NativeDispatch::read_link($inner, &$crate::native::path(path)).map(std::path::PathBuf::from)
            }

            fn canonicalize(&$this, path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
                $crate::native::NativeDispatch::canonicalize($inner, &$crate::native::path(path)).map(std::path::PathBuf::from)
            }

            fn read_dir(&$this, path: &std::path::Path) -> std::io::Result<$crate::ReadDir> {
                let entries = $crate::native::NativeDispatch::read_dir($inner, &$crate::native::path(path))?;
                Ok($crate::ReadDir::from_native(entries))
            }

            #[cfg(unix)]
            fn capabilities(&$this, path: &std::path::Path) -> std::io::Result<$crate::Capabilities> {
                $crate::native::NativeDispatch::capabilities($inner, &$crate::native::path(path))
            }

            fn create_dir_all(&$this, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeDispatch::create_dir_all($inner, &$crate::native::path(path))
            }

            fn create_dir_with(
                &$this,
                path: &std::path::Path,
                builder: &$crate::DirBuilder,
            ) -> std::io::Result<()> {
                $crate::native::NativeDispatch::create_dir_with(
                    $inner,
                    &$crate::native::path(path),
                    builder.native(),
                )
            }

            #[cfg(unix)]
            fn set_mode(&$this, path: &std::path::Path, mode: u32) -> std::io::Result<()> {
                $crate::native::NativeDispatch::set_mode($inner, &$crate::native::path(path), mode)
            }

            fn set_times_nofollow(&$this, path: &std::path::Path, times: $crate::FileTimes) -> std::io::Result<()> {
                $crate::native::NativeDispatch::set_times_nofollow(
                    $inner,
                    &$crate::native::path(path),
                    times.native()?,
                )
            }

            fn set_times(&$this, path: &std::path::Path, times: $crate::FileTimes) -> std::io::Result<()> {
                $crate::native::NativeDispatch::set_times(
                    $inner,
                    &$crate::native::path(path),
                    times.native()?,
                )
            }

            fn open(&$this, path: &std::path::Path) -> std::io::Result<$crate::File> {
                $crate::native::NativeDispatch::open($inner, &$crate::native::path(path))
            }

            fn open_with(
                &$this,
                path: &std::path::Path,
                options: &$crate::OpenOptions,
            ) -> std::io::Result<$crate::File> {
                $crate::native::NativeDispatch::open_with($inner, &$crate::native::path(path), options.native())
            }

            fn create_new(&$this, path: &std::path::Path) -> std::io::Result<$crate::File> {
                $crate::native::NativeDispatch::create_new($inner, &$crate::native::path(path))
            }

            fn symlink(&$this, target: &std::path::Path, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeDispatch::symlink(
                    $inner,
                    &$crate::native::path(target),
                    &$crate::native::path(path),
                )
            }

            fn hard_link(&$this, original: &std::path::Path, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeDispatch::hard_link(
                    $inner,
                    &$crate::native::path(original),
                    &$crate::native::path(path),
                )
            }

            fn copy(&$this, from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeDispatch::copy(
                    $inner,
                    &$crate::native::path(from),
                    &$crate::native::path(to),
                )
            }

            fn rename(&$this, from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeDispatch::rename(
                    $inner,
                    &$crate::native::path(from),
                    &$crate::native::path(to),
                )
            }

            fn exchange(&$this, a: &std::path::Path, b: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeDispatch::exchange(
                    $inner,
                    &$crate::native::path(a),
                    &$crate::native::path(b),
                )
            }

            fn remove_file(&$this, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeDispatch::remove_file($inner, &$crate::native::path(path))
            }

            fn remove_dir(&$this, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeDispatch::remove_dir($inner, &$crate::native::path(path))
            }

            fn remove_dir_all(&$this, path: &std::path::Path) -> std::io::Result<()> {
                $crate::native::NativeDispatch::remove_dir_all($inner, &$crate::native::path(path))
            }

            fn try_lock(&$this, path: &std::path::Path) -> std::io::Result<Option<$crate::Lock>> {
                $crate::native::NativeDispatch::try_lock($inner, &$crate::native::path(path))
            }

            fn lock(&$this, path: &std::path::Path) -> std::io::Result<$crate::Lock> {
                $crate::native::NativeDispatch::lock($inner, &$crate::native::path(path))
            }

            fn try_lock_shared(
                &$this,
                path: &std::path::Path,
            ) -> std::io::Result<Option<$crate::Lock>> {
                $crate::native::NativeDispatch::try_lock_shared($inner, &$crate::native::path(path))
            }

            fn lock_shared(&$this, path: &std::path::Path) -> std::io::Result<$crate::Lock> {
                $crate::native::NativeDispatch::lock_shared($inner, &$crate::native::path(path))
            }
        }
    };
}

pub(crate) use impl_dispatch;
