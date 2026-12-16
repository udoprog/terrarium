//! [`UnixFilesystem`], which is a filesystem whose paths are made of what
//! they are made of on Unix.

use std::io;

use alloc::boxed::Box;
use alloc::vec::Vec;

#[cfg(unix)]
use crate::Capabilities;
use crate::{File, Kind, Lock, Metadata, OpenOptions};

/// A filesystem that behaves like one on Unix, whose paths are bytes.
///
/// Everything here blocks, so it is to be used from a thread where that is
/// fine. Unless mentioned, symbolic links are followed everywhere except for
/// in the last name of a path.
///
/// It is implemented by `UnixMemory` and `UnixStaged` on every platform,
/// and by `UnixReal` on Unix. It can't be implemented outside of
/// this crate.
///
/// # Examples
///
/// ```
/// use std::sync::Arc;
/// use terrarium::{Kind, UnixFilesystem, UnixMemory, UnixStaged};
///
/// # fn units(path: &str) -> Vec<u8> { path.as_bytes().to_vec() }
/// fn make(fs: &dyn UnixFilesystem) -> std::io::Result<Kind> {
///     fs.create_dir_all(&units("/dir"))?;
///     Ok(fs.metadata(&units("/dir"))?.kind)
/// }
///
/// let base = Arc::new(UnixMemory::new());
/// assert_eq!(make(&UnixStaged::new(base.clone()))?, Kind::Dir);
/// assert!(base.metadata(&units("/dir")).is_err());
/// assert_eq!(make(&*base)?, Kind::Dir);
/// # Ok::<(), std::io::Error>(())
/// ```
pub trait UnixFilesystem: sealed::Sealed + Send + Sync + 'static {
    /// The current directory, which relative paths are from.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn current_dir(&self) -> io::Result<Vec<u8>>;

    /// Change the current directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn set_current_dir(&self, path: &[u8]) -> io::Result<()>;

    /// What is known about what a path leads to, following symbolic links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn metadata(&self, path: &[u8]) -> io::Result<Metadata>;

    /// What is known about what is at a path, which is not followed if it is a
    /// symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn symlink_metadata(&self, path: &[u8]) -> io::Result<Metadata>;

    /// Where a symbolic link leads.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>>;

    /// Where a path leads, from the root and without symbolic links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn canonicalize(&self, path: &[u8]) -> io::Result<Vec<u8>>;

    /// The name and kind of everything in a directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn read_dir(&self, path: &[u8]) -> io::Result<Vec<(Box<[u8]>, Kind)>>;

    /// The capabilities that a file gives what runs it, which only matter on
    /// Unix.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    #[cfg(unix)]
    fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities>;

    /// Create a directory along with those that lead to it, unless it is there
    /// already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn create_dir_all(&self, path: &[u8]) -> io::Result<()>;

    /// Create a directory like [`Self::create_dir_all`], where those that are
    /// made get `mode` less what the umask takes away, which only matters on
    /// Unix.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    #[cfg(unix)]
    fn create_dir_all_with_mode(&self, path: &[u8], mode: u32) -> io::Result<()>;

    /// Set the permission bits of what a path leads to, following symbolic
    /// links, which only matters on Unix.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    #[cfg(unix)]
    fn set_mode(&self, path: &[u8], mode: u32) -> io::Result<()>;

    /// Open a file to read it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn open(&self, path: &[u8]) -> io::Result<File>;

    /// Open a file as `options` say, see [`OpenOptions`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn open_with(&self, path: &[u8], options: &OpenOptions) -> io::Result<File>;

    /// Create a file to write to, which nothing can be at already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn create(&self, path: &[u8]) -> io::Result<File>;

    /// Create a file like [`Self::create`], which only its owner can read or
    /// write where that can be said.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn create_private(&self, path: &[u8]) -> io::Result<File> {
        self.create(path)
    }

    /// Create a file like [`Self::create`], which its owner is allowed to
    /// execute, which only matters on Unix.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    #[cfg(unix)]
    fn create_executable(&self, path: &[u8]) -> io::Result<File>;

    /// Make a symbolic link at `path` that leads to `target`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()>;

    /// Give what is at `original` another name, which is `path`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()>;

    /// Copy a file to where nothing is.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()>;

    /// Move what is at `from` to `to`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()>;

    /// Exchange what is at two paths at once, which only some filesystems can
    /// do.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn exchange(&self, a: &[u8], b: &[u8]) -> io::Result<()>;

    /// Remove something that is not a directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn remove_file(&self, path: &[u8]) -> io::Result<()>;

    /// Remove a directory that is empty.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn remove_dir(&self, path: &[u8]) -> io::Result<()>;

    /// Remove a directory along with everything in it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn remove_dir_all(&self, path: &[u8]) -> io::Result<()>;

    /// Lock a file, which is made if it is not there, unless something else
    /// holds it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>>;

    /// Lock a file, which is made if it is not there, waiting until nothing
    /// else holds it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn lock(&self, path: &[u8]) -> io::Result<Lock>;
}

pub(crate) mod sealed {
    /// What only this crate can implement.
    pub trait Sealed {}
}

#[cfg(feature = "memory")]
impl sealed::Sealed for crate::UnixMemory {}

#[cfg(feature = "memory")]
impl UnixFilesystem for crate::UnixMemory {
    fn current_dir(&self) -> io::Result<Vec<u8>> {
        Ok(crate::UnixMemory::current_dir(self))
    }

    fn set_current_dir(&self, path: &[u8]) -> io::Result<()> {
        crate::UnixMemory::set_current_dir(self, path)
    }

    fn metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        crate::UnixMemory::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        crate::UnixMemory::symlink_metadata(self, path)
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        crate::UnixMemory::read_link(self, path)
    }

    fn canonicalize(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        crate::UnixMemory::canonicalize(self, path)
    }

    fn read_dir(&self, path: &[u8]) -> io::Result<Vec<(Box<[u8]>, Kind)>> {
        crate::UnixMemory::read_dir(self, path)
    }

    #[cfg(unix)]
    fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities> {
        crate::UnixMemory::capabilities(self, path)
    }

    fn create_dir_all(&self, path: &[u8]) -> io::Result<()> {
        crate::UnixMemory::create_dir_all(self, path)
    }

    #[cfg(unix)]
    fn create_dir_all_with_mode(&self, path: &[u8], mode: u32) -> io::Result<()> {
        crate::UnixMemory::create_dir_all_with_mode(self, path, mode)
    }

    #[cfg(unix)]
    fn set_mode(&self, path: &[u8], mode: u32) -> io::Result<()> {
        crate::UnixMemory::set_mode(self, path, mode)
    }

    fn open(&self, path: &[u8]) -> io::Result<File> {
        crate::UnixMemory::open(self, path)
    }

    fn open_with(&self, path: &[u8], options: &OpenOptions) -> io::Result<File> {
        crate::UnixMemory::open_with(self, path, options)
    }

    fn create(&self, path: &[u8]) -> io::Result<File> {
        crate::UnixMemory::create(self, path)
    }

    fn create_private(&self, path: &[u8]) -> io::Result<File> {
        crate::UnixMemory::create_private(self, path)
    }

    #[cfg(unix)]
    fn create_executable(&self, path: &[u8]) -> io::Result<File> {
        crate::UnixMemory::create_executable(self, path)
    }

    fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()> {
        crate::UnixMemory::symlink(self, target, path)
    }

    fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()> {
        crate::UnixMemory::hard_link(self, original, path)
    }

    fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        crate::UnixMemory::copy(self, from, to)
    }

    fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        crate::UnixMemory::rename(self, from, to)
    }

    fn exchange(&self, a: &[u8], b: &[u8]) -> io::Result<()> {
        crate::UnixMemory::exchange(self, a, b)
    }

    fn remove_file(&self, path: &[u8]) -> io::Result<()> {
        crate::UnixMemory::remove_file(self, path)
    }

    fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
        crate::UnixMemory::remove_dir(self, path)
    }

    fn remove_dir_all(&self, path: &[u8]) -> io::Result<()> {
        crate::UnixMemory::remove_dir_all(self, path)
    }

    fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>> {
        crate::UnixMemory::try_lock(self, path)
    }

    fn lock(&self, path: &[u8]) -> io::Result<Lock> {
        crate::UnixMemory::lock(self, path)
    }
}

#[cfg(feature = "staged")]
impl sealed::Sealed for crate::UnixStaged {}

#[cfg(feature = "staged")]
impl UnixFilesystem for crate::UnixStaged {
    fn current_dir(&self) -> io::Result<Vec<u8>> {
        crate::UnixStaged::current_dir(self)
    }

    fn set_current_dir(&self, path: &[u8]) -> io::Result<()> {
        crate::UnixStaged::set_current_dir(self, path)
    }

    fn metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        crate::UnixStaged::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        crate::UnixStaged::symlink_metadata(self, path)
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        crate::UnixStaged::read_link(self, path)
    }

    fn canonicalize(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        crate::UnixStaged::canonicalize(self, path)
    }

    fn read_dir(&self, path: &[u8]) -> io::Result<Vec<(Box<[u8]>, Kind)>> {
        crate::UnixStaged::read_dir(self, path)
    }

    #[cfg(unix)]
    fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities> {
        crate::UnixStaged::capabilities(self, path)
    }

    fn create_dir_all(&self, path: &[u8]) -> io::Result<()> {
        crate::UnixStaged::create_dir_all(self, path)
    }

    #[cfg(unix)]
    fn create_dir_all_with_mode(&self, path: &[u8], mode: u32) -> io::Result<()> {
        crate::UnixStaged::create_dir_all_with_mode(self, path, mode)
    }

    #[cfg(unix)]
    fn set_mode(&self, path: &[u8], mode: u32) -> io::Result<()> {
        crate::UnixStaged::set_mode(self, path, mode)
    }

    fn open(&self, path: &[u8]) -> io::Result<File> {
        crate::UnixStaged::open(self, path)
    }

    fn open_with(&self, path: &[u8], options: &OpenOptions) -> io::Result<File> {
        crate::UnixStaged::open_with(self, path, options)
    }

    fn create(&self, path: &[u8]) -> io::Result<File> {
        crate::UnixStaged::create(self, path)
    }

    fn create_private(&self, path: &[u8]) -> io::Result<File> {
        crate::UnixStaged::create_private(self, path)
    }

    #[cfg(unix)]
    fn create_executable(&self, path: &[u8]) -> io::Result<File> {
        crate::UnixStaged::create_executable(self, path)
    }

    fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()> {
        crate::UnixStaged::symlink(self, target, path)
    }

    fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()> {
        crate::UnixStaged::hard_link(self, original, path)
    }

    fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        crate::UnixStaged::copy(self, from, to)
    }

    fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        crate::UnixStaged::rename(self, from, to)
    }

    fn exchange(&self, a: &[u8], b: &[u8]) -> io::Result<()> {
        crate::UnixStaged::exchange(self, a, b)
    }

    fn remove_file(&self, path: &[u8]) -> io::Result<()> {
        crate::UnixStaged::remove_file(self, path)
    }

    fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
        crate::UnixStaged::remove_dir(self, path)
    }

    fn remove_dir_all(&self, path: &[u8]) -> io::Result<()> {
        crate::UnixStaged::remove_dir_all(self, path)
    }

    fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>> {
        crate::UnixStaged::try_lock(self, path)
    }

    fn lock(&self, path: &[u8]) -> io::Result<Lock> {
        crate::UnixStaged::lock(self, path)
    }
}
