//! Types and paths for the platform that this is built for. This is the only
//! place where [`Path`] and the paths of the platform meet. Nothing is lost
//! either way: paths are bytes on Unix, and on Windows they are 16-bit units
//! which [`OsStr`] keeps as they are even when they are not valid UTF-16.
//!
//! [`OsStr`]: std::ffi::OsStr

use std::ffi::OsString;
use std::path::Path;
#[cfg(feature = "staged")]
use std::path::PathBuf;

use core::marker::PhantomData;
use core::ptr::NonNull;

use alloc::boxed::Box;
#[cfg(windows)]
use alloc::vec::Vec;

#[cfg(unix)]
pub(crate) use crate::{
    unix::DirBuilder as NativeDirBuilder, unix::DirEntry as NativeDirEntry,
    unix::FileTimes as NativeFileTimes, unix::FileType as NativeFileType,
    unix::Metadata as NativeMetadata, unix::OpenOptions as NativeOpenOptions,
    unix::ReadDir as NativeReadDir, unix::Real as NativeReal,
    unix::filesystem::Dispatch as NativeDispatch,
};
#[cfg(windows)]
pub(crate) use crate::{
    windows::DirBuilder as NativeDirBuilder, windows::DirEntry as NativeDirEntry,
    windows::FileTimes as NativeFileTimes, windows::FileType as NativeFileType,
    windows::Metadata as NativeMetadata, windows::OpenOptions as NativeOpenOptions,
    windows::ReadDir as NativeReadDir, windows::Real as NativeReal,
    windows::filesystem::Dispatch as NativeDispatch,
};

#[cfg(unix)]
pub(crate) use crate::unix::Filesystem as NativeFilesystem;
#[cfg(unix)]
pub(crate) use crate::unix::Path as NativePath;
#[cfg(all(unix, feature = "staged"))]
pub(crate) use crate::unix::PathBuf as NativePathBuf;
#[cfg(windows)]
pub(crate) use crate::windows::Filesystem as NativeFilesystem;
#[cfg(windows)]
pub(crate) use crate::windows::Path as NativePath;
#[cfg(all(windows, feature = "staged"))]
pub(crate) use crate::windows::PathBuf as NativePathBuf;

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

/// A path as a path of this platform, which it is on Unix.
#[cfg(unix)]
pub(crate) fn path(path: &Path) -> impl core::ops::Deref<Target = NativePath> + '_ {
    use std::os::unix::ffi::OsStrExt;
    NativePath::new(path.as_os_str().as_bytes())
}

/// A path as a path of this platform, which is written out on Windows, on the
/// stack unless it is long.
#[cfg(windows)]
pub(crate) fn path(path: &Path) -> Wide {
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
impl core::ops::Deref for Wide {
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
                    .map($crate::Metadata)
            }

            fn symlink_metadata(&$this, path: &std::path::Path) -> std::io::Result<$crate::Metadata> {
                $crate::native::NativeDispatch::symlink_metadata($inner, &$crate::native::path(path))
                    .map($crate::Metadata)
            }

            fn read_link(&$this, path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
                $crate::native::NativeDispatch::read_link($inner, &$crate::native::path(path)).map(std::path::PathBuf::from)
            }

            fn canonicalize(&$this, path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
                $crate::native::NativeDispatch::canonicalize($inner, &$crate::native::path(path)).map(std::path::PathBuf::from)
            }

            fn read_dir(&$this, path: &std::path::Path) -> std::io::Result<$crate::ReadDir> {
                let entries = $crate::native::NativeDispatch::read_dir($inner, &$crate::native::path(path))?;
                Ok($crate::ReadDir::new(entries))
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
                    &builder.0,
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
                    $crate::native::NativeFileTimes(times.times()?),
                )
            }

            fn set_times(&$this, path: &std::path::Path, times: $crate::FileTimes) -> std::io::Result<()> {
                $crate::native::NativeDispatch::set_times(
                    $inner,
                    &$crate::native::path(path),
                    $crate::native::NativeFileTimes(times.times()?),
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
                $crate::native::NativeDispatch::open_with($inner, &$crate::native::path(path), &options.0)
            }

            fn create(&$this, path: &std::path::Path) -> std::io::Result<$crate::File> {
                $crate::native::NativeDispatch::create($inner, &$crate::native::path(path))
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

impl_dispatch!(NativeFilesystem, |self| self);

/// What the vtable of a [`Filesystem`] that is a bridge to a filesystem for
/// this platform, made from a `T`, gets at: that filesystem, whose own vtable
/// is the one for `T`.
///
/// [`Filesystem`]: crate::Filesystem
pub(crate) struct Bridge<T>(PhantomData<T>);

impl<T> crate::filesystem::Access for Bridge<T>
where
    T: NativeDispatch,
{
    type Value = NativeFilesystem;

    #[inline]
    unsafe fn drop(pointer: NonNull<()>) {
        // SAFETY: Upheld by the caller.
        unsafe { crate::erased::drop::<T>(pointer) }
    }

    #[inline]
    unsafe fn clone(pointer: NonNull<()>) -> NonNull<()> {
        // SAFETY: Upheld by the caller.
        unsafe { crate::erased::clone::<T>(pointer) }
    }

    #[inline]
    unsafe fn with<R>(pointer: NonNull<()>, f: impl FnOnce(&NativeFilesystem) -> R) -> R {
        // SAFETY: Upheld by the caller.
        f(&*unsafe { NativeFilesystem::view::<T>(pointer) })
    }

    #[inline]
    unsafe fn into_native(pointer: NonNull<()>) -> NativeFilesystem {
        // SAFETY: Upheld by the caller.
        unsafe { NativeFilesystem::from_raw::<T>(pointer) }
    }
}
