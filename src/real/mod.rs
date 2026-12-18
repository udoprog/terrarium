//! The filesystem of the operating system: `unix::RealFs` and `windows::RealFs`,
//! which are given paths made of what they are made of there, and [`RealFs`],
//! which is the one for this platform with paths.

use crate::metadata::Stat;
use crate::native::NativeRealFs;

/// What is known about a file of the operating system, the way that the
/// filesystems go by, which is what [`NativeRealFs`] says about its path.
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
/// This is `unix::RealFs` on Unix and `windows::RealFs` on Windows, given what paths
/// are made of there, which is never lost along the way.
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use terrarium::RealFs;
///
/// let dir = tempfile::tempdir()?;
/// let path = dir.path().join("file");
/// let fs = RealFs;
/// fs.create(&path)?.write_all(b"hello")?;
/// assert_eq!(fs.read(&path)?, b"hello");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct RealFs;

crate::native::impl_dispatch!(RealFs, |self| &NativeRealFs);
crate::filesystem::impl_dispatch_api!(RealFs);

impl From<RealFs> for crate::Filesystem {
    #[inline]
    fn from(RealFs: RealFs) -> Self {
        crate::native::NativeFilesystem::from(NativeRealFs).into()
    }
}
