//! What type something is on the platform that this is built
//! for, like [`std::fs::FileType`]. Each platform has its own in its module,
//! [`unix::FileType`] and [`windows::FileType`].
//!
//! [`unix::FileType`]: crate::unix::FileType
//! [`windows::FileType`]: crate::windows::FileType

use core::fmt;

use crate::native::NativeFileType;

/// What type something is, like [`std::fs::FileType`]. It is
/// what a [`unix::FileType`] or a [`windows::FileType`] is, whichever this is
/// built for, and what only one platform can say is there through
/// `unix::FileTypeExt` or `windows::FileTypeExt`, like it is with std.
///
/// [`unix::FileType`]: crate::unix::FileType
/// [`windows::FileType`]: crate::windows::FileType
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, Memory};
///
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// let file_type = fs.read_dir(Path::new("/"))?.next().unwrap()?.file_type()?;
/// assert!(file_type.is_file());
/// assert!(!file_type.is_dir());
/// assert!(!file_type.is_symlink());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileType {
    pub(crate) inner: NativeFileType,
}

impl FileType {
    pub(crate) const fn from_native(inner: NativeFileType) -> Self {
        Self { inner }
    }

    /// Whether it is a directory, which a symbolic link is not.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all(Path::new("/dir"))?;
    /// let file_type = fs.read_dir(Path::new("/"))?.next().unwrap()?.file_type()?;
    /// assert!(file_type.is_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_dir(&self) -> bool {
        self.inner.is_dir()
    }

    /// Whether it is a regular file, which a symbolic link is not.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let file_type = fs.read_dir(Path::new("/"))?.next().unwrap()?.file_type()?;
    /// assert!(file_type.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_file(&self) -> bool {
        self.inner.is_file()
    }

    /// Whether it is a symbolic link, which is not followed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.symlink(Path::new("/file"), Path::new("/link"))?;
    /// let link = fs
    ///     .read_dir(Path::new("/"))?
    ///     .find(|entry| entry.as_ref().is_ok_and(|entry| entry.file_name() == "link"))
    ///     .unwrap()?;
    /// assert!(link.file_type()?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_symlink(&self) -> bool {
        self.inner.is_symlink()
    }
}

impl fmt::Debug for FileType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}
