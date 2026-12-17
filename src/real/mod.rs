//! The filesystem of the operating system: `UnixReal` and `WindowsReal`,
//! which are given paths made of what they are made of there, and [`RealFs`],
//! which is the one for this platform with paths.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(feature = "staged")]
use alloc::sync::Arc;

#[cfg(unix)]
pub use self::unix::UnixReal;
#[cfg(windows)]
pub use self::windows::WindowsReal;

#[cfg(unix)]
use self::unix::UnixReal as Native;
#[cfg(windows)]
use self::windows::WindowsReal as Native;

use crate::Filesystem;
use crate::metadata::Stat;

/// What is known about a file of the operating system, the way that the
/// filesystems go by, which is what [`Native`] says about its path.
pub(crate) fn file_metadata(file: &std::fs::File) -> std::io::Result<Stat> {
    #[cfg(unix)]
    return self::unix::file_metadata(file).map(Stat::from);
    #[cfg(windows)]
    return self::windows::file_metadata(file).map(Stat::from);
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
/// This is `UnixReal` on Unix and `WindowsReal` on Windows, given what paths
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
    fn native(&self) -> &dyn crate::native::Native {
        &Native
    }

    #[cfg(feature = "staged")]
    fn to_native(&self) -> Arc<dyn crate::native::Native> {
        Arc::new(Native)
    }
}

impl Filesystem for RealFs {}
