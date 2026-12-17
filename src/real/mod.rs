//! The filesystem of the operating system: `unix::Real` and `windows::Real`,
//! which are given paths made of what they are made of there, and [`RealFs`],
//! which is the one for this platform with paths.

#[cfg(feature = "staged")]
use alloc::sync::Arc;

use crate::metadata::Stat;
use crate::native::NativeReal;

/// What is known about a file of the operating system, the way that the
/// filesystems go by, which is what [`NativeReal`] says about its path.
pub(crate) fn file_metadata(file: &std::fs::File) -> std::io::Result<Stat> {
    #[cfg(unix)]
    return crate::unix::real::file_metadata(file).map(Stat::from);
    #[cfg(windows)]
    return crate::windows::real::file_metadata(file).map(Stat::from);
}

/// Read a file of the operating system from `offset`, as the platform does.
pub(crate) fn read_at(file: &std::fs::File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buf, offset);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buf, offset);
}

/// The filesystem of the operating system, with paths.
///
/// This is `unix::Real` on Unix and `windows::Real` on Windows, given what paths
/// are made of there, which is never lost along the way.
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use std::path::Path;
/// use terrarium::{Filesystem, RealFs};
///
/// let dir = tempfile::tempdir()?;
/// let path = dir.path().join("file");
/// let fs = RealFs;
/// fs.create(&path)?.write_all(b"hello")?;
/// assert_eq!((&fs as &dyn Filesystem).read(&path)?, b"hello");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct RealFs;

impl crate::filesystem::sealed::FilesystemSealed for RealFs {
    #[cfg(feature = "staged")]
    fn to_native(&self) -> Arc<dyn crate::native::NativeFilesystem> {
        Arc::new(NativeReal)
    }
}

crate::native::impl_filesystem!(RealFs, |self| &NativeReal);
