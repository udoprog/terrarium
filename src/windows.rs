//! What is about Windows: [`WindowsFilesystem`], which is a filesystem whose
//! paths are made of what they are made of on Windows.

use std::io;

use alloc::vec::Vec;

use crate::WindowsReadDir;
use crate::{File, Lock, WindowsMetadata, WindowsOpenOptions};

/// A filesystem that behaves like one on Windows, whose paths are 16-bit units,
/// which do not have to be valid UTF-16.
///
/// Everything here blocks, so it is to be used from a thread where that is
/// fine. Unless mentioned, symbolic links are followed everywhere except for
/// in the last name of a path.
///
/// It is implemented by `WindowsMemory` and `WindowsStaged` on every platform,
/// and by `WindowsReal` on Windows. It can't be implemented outside of
/// this crate.
///
/// # Examples
///
/// ```
/// use std::sync::Arc;
/// use terrarium::{Kind, WindowsFilesystem, WindowsMemory, WindowsStaged};
///
/// # fn units(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// fn make(fs: &dyn WindowsFilesystem) -> std::io::Result<Kind> {
///     fs.create_dir_all(&units(r"C:\dir"))?;
///     Ok(fs.metadata(&units(r"C:\dir"))?.kind())
/// }
///
/// let base = Arc::new(WindowsMemory::new());
/// assert_eq!(make(&WindowsStaged::new(base.clone()))?, Kind::Dir);
/// assert!(base.metadata(&units(r"C:\dir")).is_err());
/// assert_eq!(make(&*base)?, Kind::Dir);
/// # Ok::<(), std::io::Error>(())
/// ```
pub trait WindowsFilesystem: sealed::Sealed + Send + Sync + 'static {
    /// The current directory, which relative paths are from.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn current_dir(&self) -> io::Result<Vec<u16>>;

    /// Change the current directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn set_current_dir(&self, path: &[u16]) -> io::Result<()>;

    /// What is known about what a path leads to, following symbolic links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn metadata(&self, path: &[u16]) -> io::Result<WindowsMetadata>;

    /// What is known about what is at a path, which is not followed if it is a
    /// symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn symlink_metadata(&self, path: &[u16]) -> io::Result<WindowsMetadata>;

    /// Where a symbolic link leads.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn read_link(&self, path: &[u16]) -> io::Result<Vec<u16>>;

    /// Where a path leads, from the root and without symbolic links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn canonicalize(&self, path: &[u16]) -> io::Result<Vec<u16>>;

    /// Iterate over the name and kind of everything in a directory.
    ///
    /// Reading individual entries can fail after the directory is opened.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn read_dir(&self, path: &[u16]) -> io::Result<WindowsReadDir>;

    /// Create a directory along with those that lead to it, unless it is there
    /// already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn create_dir_all(&self, path: &[u16]) -> io::Result<()>;

    /// Open a file to read it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or
    /// with [`io::ErrorKind::PermissionDenied`] if it is a directory.
    fn open(&self, path: &[u16]) -> io::Result<File>;

    /// Open a file as `options` say, see [`WindowsOpenOptions`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn open_with(&self, path: &[u16], options: &WindowsOpenOptions) -> io::Result<File>;

    /// Create a file to write to, which nothing can be at already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn create(&self, path: &[u16]) -> io::Result<File>;

    /// Make a symbolic link at `path` that leads to `target`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn symlink(&self, target: &[u16], path: &[u16]) -> io::Result<()>;

    /// Give what is at `original` another name, which is `path`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn hard_link(&self, original: &[u16], path: &[u16]) -> io::Result<()>;

    /// Copy a file to where nothing is.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn copy(&self, from: &[u16], to: &[u16]) -> io::Result<()>;

    /// Move what is at `from` to `to`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn rename(&self, from: &[u16], to: &[u16]) -> io::Result<()>;

    /// Exchange what is at two paths at once, which only some filesystems can
    /// do.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn exchange(&self, a: &[u16], b: &[u16]) -> io::Result<()>;

    /// Remove something that is not a directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn remove_file(&self, path: &[u16]) -> io::Result<()>;

    /// Remove a directory that is empty.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn remove_dir(&self, path: &[u16]) -> io::Result<()>;

    /// Remove a directory along with everything in it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn remove_dir_all(&self, path: &[u16]) -> io::Result<()>;

    /// Lock a file, which is made if it is not there, unless something else
    /// holds it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn try_lock(&self, path: &[u16]) -> io::Result<Option<Lock>>;

    /// Lock a file, which is made if it is not there, waiting until nothing
    /// else holds it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn lock(&self, path: &[u16]) -> io::Result<Lock>;

    /// Whether something is a symbolic link to a directory, which is decided
    /// when it is made, and which is removed like a directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn is_symlink_dir(&self, path: &[u16]) -> io::Result<bool>;

    /// Make a symbolic link to a directory, whatever `target` is now.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn symlink_dir(&self, target: &[u16], path: &[u16]) -> io::Result<()>;

    /// Make a symbolic link to a file, whatever `target` is now.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn symlink_file(&self, target: &[u16], path: &[u16]) -> io::Result<()>;
}

/// What only Windows can say about the type of something in a directory,
/// for [`FileType`](crate::FileType), like
/// `std::os::windows::fs::FileTypeExt`. It can't be implemented outside of
/// this crate.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, MemoryFs};
/// use terrarium::windows::FileTypeExt;
///
/// let fs = MemoryFs::new();
/// fs.create_dir_all(Path::new(r"C:\dir"))?;
/// fs.symlink(Path::new(r"C:\dir"), Path::new(r"C:\link"))?;
/// let link = fs
///     .read_dir(Path::new(r"C:\"))?
///     .find(|entry| entry.as_ref().is_ok_and(|entry| entry.file_name() == "link"))
///     .unwrap()?;
/// assert!(link.file_type()?.is_symlink_dir());
/// assert!(!link.file_type()?.is_symlink_file());
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(windows)]
pub trait FileTypeExt: ext::Sealed {
    /// Whether it is a symbolic link that is made to be to a directory.
    #[must_use]
    fn is_symlink_dir(&self) -> bool;

    /// Whether it is a symbolic link that is made to be to a file.
    #[must_use]
    fn is_symlink_file(&self) -> bool;
}

#[cfg(windows)]
impl FileTypeExt for crate::FileType {
    #[inline]
    fn is_symlink_dir(&self) -> bool {
        self.0.is_symlink_dir()
    }

    #[inline]
    fn is_symlink_file(&self) -> bool {
        self.0.is_symlink_file()
    }
}

#[cfg(windows)]
mod ext {
    /// What only this crate can implement.
    pub trait Sealed {}
    impl Sealed for crate::FileType {}
}

pub(crate) mod sealed {
    /// What only this crate can implement.
    pub trait Sealed {}
}

#[cfg(feature = "memory")]
impl sealed::Sealed for crate::WindowsMemory {}

#[cfg(feature = "memory")]
impl WindowsFilesystem for crate::WindowsMemory {
    fn current_dir(&self) -> io::Result<Vec<u16>> {
        Ok(crate::WindowsMemory::current_dir(self))
    }

    fn set_current_dir(&self, path: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::set_current_dir(self, path)
    }

    fn metadata(&self, path: &[u16]) -> io::Result<WindowsMetadata> {
        crate::WindowsMemory::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &[u16]) -> io::Result<WindowsMetadata> {
        crate::WindowsMemory::symlink_metadata(self, path)
    }

    fn read_link(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        crate::WindowsMemory::read_link(self, path)
    }

    fn canonicalize(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        crate::WindowsMemory::canonicalize(self, path)
    }

    fn read_dir(&self, path: &[u16]) -> io::Result<WindowsReadDir> {
        crate::WindowsMemory::read_dir(self, path)
    }

    fn create_dir_all(&self, path: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::create_dir_all(self, path)
    }

    fn open(&self, path: &[u16]) -> io::Result<File> {
        crate::WindowsMemory::open(self, path)
    }

    fn open_with(&self, path: &[u16], options: &WindowsOpenOptions) -> io::Result<File> {
        crate::WindowsMemory::open_with(self, path, options)
    }

    fn create(&self, path: &[u16]) -> io::Result<File> {
        crate::WindowsMemory::create(self, path)
    }

    fn symlink(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::symlink(self, target, path)
    }

    fn hard_link(&self, original: &[u16], path: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::hard_link(self, original, path)
    }

    fn copy(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::copy(self, from, to)
    }

    fn rename(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::rename(self, from, to)
    }

    fn exchange(&self, a: &[u16], b: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::exchange(self, a, b)
    }

    fn remove_file(&self, path: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::remove_file(self, path)
    }

    fn remove_dir(&self, path: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::remove_dir(self, path)
    }

    fn remove_dir_all(&self, path: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::remove_dir_all(self, path)
    }

    fn try_lock(&self, path: &[u16]) -> io::Result<Option<Lock>> {
        crate::WindowsMemory::try_lock(self, path)
    }

    fn lock(&self, path: &[u16]) -> io::Result<Lock> {
        crate::WindowsMemory::lock(self, path)
    }

    fn is_symlink_dir(&self, path: &[u16]) -> io::Result<bool> {
        crate::WindowsMemory::is_dir_link(self, path)
    }

    fn symlink_dir(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::symlink_as(self, target, path, true)
    }

    fn symlink_file(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        crate::WindowsMemory::symlink_as(self, target, path, false)
    }
}

#[cfg(feature = "staged")]
impl sealed::Sealed for crate::WindowsStaged {}

#[cfg(feature = "staged")]
impl WindowsFilesystem for crate::WindowsStaged {
    fn current_dir(&self) -> io::Result<Vec<u16>> {
        crate::WindowsStaged::current_dir(self)
    }

    fn set_current_dir(&self, path: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::set_current_dir(self, path)
    }

    fn metadata(&self, path: &[u16]) -> io::Result<WindowsMetadata> {
        crate::WindowsStaged::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &[u16]) -> io::Result<WindowsMetadata> {
        crate::WindowsStaged::symlink_metadata(self, path)
    }

    fn read_link(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        crate::WindowsStaged::read_link(self, path)
    }

    fn canonicalize(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        crate::WindowsStaged::canonicalize(self, path)
    }

    fn read_dir(&self, path: &[u16]) -> io::Result<WindowsReadDir> {
        crate::WindowsStaged::read_dir(self, path)
    }

    fn create_dir_all(&self, path: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::create_dir_all(self, path)
    }

    fn open(&self, path: &[u16]) -> io::Result<File> {
        crate::WindowsStaged::open(self, path)
    }

    fn open_with(&self, path: &[u16], options: &WindowsOpenOptions) -> io::Result<File> {
        crate::WindowsStaged::open_with(self, path, options)
    }

    fn create(&self, path: &[u16]) -> io::Result<File> {
        crate::WindowsStaged::create(self, path)
    }

    fn symlink(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::symlink(self, target, path)
    }

    fn hard_link(&self, original: &[u16], path: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::hard_link(self, original, path)
    }

    fn copy(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::copy(self, from, to)
    }

    fn rename(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::rename(self, from, to)
    }

    fn exchange(&self, a: &[u16], b: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::exchange(self, a, b)
    }

    fn remove_file(&self, path: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::remove_file(self, path)
    }

    fn remove_dir(&self, path: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::remove_dir(self, path)
    }

    fn remove_dir_all(&self, path: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::remove_dir_all(self, path)
    }

    fn try_lock(&self, path: &[u16]) -> io::Result<Option<Lock>> {
        crate::WindowsStaged::try_lock(self, path)
    }

    fn lock(&self, path: &[u16]) -> io::Result<Lock> {
        crate::WindowsStaged::lock(self, path)
    }

    fn is_symlink_dir(&self, path: &[u16]) -> io::Result<bool> {
        crate::WindowsStaged::is_dir_link(self, path)
    }

    fn symlink_dir(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::symlink_as(self, target, path, true)
    }

    fn symlink_file(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        crate::WindowsStaged::symlink_as(self, target, path, false)
    }
}
