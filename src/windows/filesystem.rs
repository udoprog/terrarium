//! The filesystem that behaves like one on Windows, and what implements it.

use std::io;

use alloc::vec::Vec;

use crate::windows;
use crate::{File, Lock};

/// A filesystem that behaves like one on Windows, whose paths are 16-bit units,
/// which do not have to be valid UTF-16.
///
/// Everything here blocks, so it is to be used from a thread where that is
/// fine. Unless mentioned, symbolic links are followed everywhere except for
/// in the last name of a path.
///
/// It is implemented by `windows::Memory` and `windows::Staged` on every platform,
/// and by `windows::Real` on Windows. It can't be implemented outside of
/// this crate.
///
/// # Examples
///
/// ```
/// use std::sync::Arc;
/// use terrarium::{Kind, windows};
///
/// # fn units(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// fn make(fs: &dyn windows::Filesystem) -> std::io::Result<Kind> {
///     fs.create_dir_all(&units(r"C:\dir"))?;
///     Ok(fs.metadata(&units(r"C:\dir"))?.kind())
/// }
///
/// let base = Arc::new(windows::Memory::new());
/// assert_eq!(make(&windows::Staged::new(base.clone()))?, Kind::Dir);
/// assert!(base.metadata(&units(r"C:\dir")).is_err());
/// assert_eq!(make(&*base)?, Kind::Dir);
/// # Ok::<(), std::io::Error>(())
/// ```
pub trait Filesystem: sealed::Sealed + Send + Sync + 'static {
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
    fn metadata(&self, path: &[u16]) -> io::Result<windows::Metadata>;

    /// What is known about what is at a path, which is not followed if it is a
    /// symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn symlink_metadata(&self, path: &[u16]) -> io::Result<windows::Metadata>;

    /// What the last name of a path is called in the directory that it is
    /// in, which can differ by case from how `path` writes it. It is not
    /// followed if it is a symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// `path` is the root of a volume.
    fn file_name(&self, path: &[u16]) -> io::Result<Vec<u16>>;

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
    fn read_dir(&self, path: &[u16]) -> io::Result<windows::ReadDir>;

    /// Create a directory along with those that lead to it, unless it is there
    /// already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn create_dir_all(&self, path: &[u16]) -> io::Result<()>;

    /// Create a directory as `builder` says, like
    /// [`std::fs::DirBuilder::create`]. Only the directory is created unless
    /// the builder is recursive, and it is an error if it is there already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn create_dir_with(&self, path: &[u16], builder: &windows::DirBuilder) -> io::Result<()>;

    /// Set the times of what a path leads to, following symbolic links,
    /// like [`std::fs::set_times`]. Those that `times` does not have are
    /// left as they are, and when it was last accessed always is.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, and
    /// [`io::ErrorKind::Unsupported`] if one of the times can't be set there.
    fn set_times(&self, path: &[u16], times: windows::FileTimes) -> io::Result<()>;

    /// Set the times of what is at a path, which is not followed if it is a
    /// symbolic link, like [`std::fs::set_times_nofollow`].
    ///
    /// # Errors
    ///
    /// Like [`Self::set_times`].
    fn set_times_nofollow(&self, path: &[u16], times: windows::FileTimes) -> io::Result<()>;

    /// Open a file to read it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or
    /// with [`io::ErrorKind::PermissionDenied`] if it is a directory.
    fn open(&self, path: &[u16]) -> io::Result<File>;

    /// Open a file as `options` say, see [`windows::OpenOptions`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn open_with(&self, path: &[u16], options: &windows::OpenOptions) -> io::Result<File>;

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

pub(crate) mod sealed {
    /// What only this crate can implement.
    pub trait Sealed {
        /// What it does the way Windows does it, which what is staged on top
        /// of it does as well. What is real does all of it.
        #[cfg(feature = "staged")]
        fn rules(&self) -> crate::windows::memory::Rules {
            crate::windows::memory::Rules::ntfs()
        }

        /// Where what is staged on top of it gets the time from, which is the
        /// time of the system unless it is in memory.
        #[cfg(feature = "staged")]
        fn clock(&self) -> crate::Clock {
            crate::clock::process()
        }
    }
}

#[cfg(feature = "memory")]
impl sealed::Sealed for windows::Memory {
    #[cfg(feature = "staged")]
    fn rules(&self) -> crate::windows::memory::Rules {
        self.current_rules()
    }

    #[cfg(feature = "staged")]
    fn clock(&self) -> crate::Clock {
        windows::Memory::clock(self)
    }
}

#[cfg(feature = "memory")]
impl Filesystem for windows::Memory {
    fn current_dir(&self) -> io::Result<Vec<u16>> {
        Ok(windows::Memory::current_dir(self))
    }

    fn set_current_dir(&self, path: &[u16]) -> io::Result<()> {
        windows::Memory::set_current_dir(self, path)
    }

    fn metadata(&self, path: &[u16]) -> io::Result<windows::Metadata> {
        windows::Memory::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &[u16]) -> io::Result<windows::Metadata> {
        windows::Memory::symlink_metadata(self, path)
    }

    fn file_name(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        windows::Memory::file_name(self, path)
    }

    fn read_link(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        windows::Memory::read_link(self, path)
    }

    fn canonicalize(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        windows::Memory::canonicalize(self, path)
    }

    fn read_dir(&self, path: &[u16]) -> io::Result<windows::ReadDir> {
        windows::Memory::read_dir(self, path)
    }

    fn create_dir_all(&self, path: &[u16]) -> io::Result<()> {
        windows::Memory::create_dir_all(self, path)
    }

    fn create_dir_with(&self, path: &[u16], builder: &windows::DirBuilder) -> io::Result<()> {
        windows::Memory::create_dir_with(self, path, builder)
    }

    fn set_times(&self, path: &[u16], times: windows::FileTimes) -> io::Result<()> {
        windows::Memory::set_times(self, path, times)
    }

    fn set_times_nofollow(&self, path: &[u16], times: windows::FileTimes) -> io::Result<()> {
        windows::Memory::set_times_nofollow(self, path, times)
    }

    fn open(&self, path: &[u16]) -> io::Result<File> {
        windows::Memory::open(self, path)
    }

    fn open_with(&self, path: &[u16], options: &windows::OpenOptions) -> io::Result<File> {
        windows::Memory::open_with(self, path, options)
    }

    fn create(&self, path: &[u16]) -> io::Result<File> {
        windows::Memory::create(self, path)
    }

    fn symlink(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        windows::Memory::symlink(self, target, path)
    }

    fn hard_link(&self, original: &[u16], path: &[u16]) -> io::Result<()> {
        windows::Memory::hard_link(self, original, path)
    }

    fn copy(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        windows::Memory::copy(self, from, to)
    }

    fn rename(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        windows::Memory::rename(self, from, to)
    }

    fn exchange(&self, a: &[u16], b: &[u16]) -> io::Result<()> {
        windows::Memory::exchange(self, a, b)
    }

    fn remove_file(&self, path: &[u16]) -> io::Result<()> {
        windows::Memory::remove_file(self, path)
    }

    fn remove_dir(&self, path: &[u16]) -> io::Result<()> {
        windows::Memory::remove_dir(self, path)
    }

    fn remove_dir_all(&self, path: &[u16]) -> io::Result<()> {
        windows::Memory::remove_dir_all(self, path)
    }

    fn try_lock(&self, path: &[u16]) -> io::Result<Option<Lock>> {
        windows::Memory::try_lock(self, path)
    }

    fn lock(&self, path: &[u16]) -> io::Result<Lock> {
        windows::Memory::lock(self, path)
    }

    fn is_symlink_dir(&self, path: &[u16]) -> io::Result<bool> {
        windows::Memory::is_dir_link(self, path)
    }

    fn symlink_dir(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        windows::Memory::symlink_as(self, target, path, true)
    }

    fn symlink_file(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        windows::Memory::symlink_as(self, target, path, false)
    }
}

#[cfg(feature = "staged")]
impl sealed::Sealed for windows::Staged {
    fn rules(&self) -> crate::windows::memory::Rules {
        self.current_rules()
    }

    fn clock(&self) -> crate::Clock {
        self.base_clock()
    }
}

#[cfg(feature = "staged")]
impl Filesystem for windows::Staged {
    fn current_dir(&self) -> io::Result<Vec<u16>> {
        windows::Staged::current_dir(self)
    }

    fn set_current_dir(&self, path: &[u16]) -> io::Result<()> {
        windows::Staged::set_current_dir(self, path)
    }

    fn metadata(&self, path: &[u16]) -> io::Result<windows::Metadata> {
        windows::Staged::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &[u16]) -> io::Result<windows::Metadata> {
        windows::Staged::symlink_metadata(self, path)
    }

    fn file_name(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        windows::Staged::file_name(self, path)
    }

    fn read_link(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        windows::Staged::read_link(self, path)
    }

    fn canonicalize(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        windows::Staged::canonicalize(self, path)
    }

    fn read_dir(&self, path: &[u16]) -> io::Result<windows::ReadDir> {
        windows::Staged::read_dir(self, path)
    }

    fn create_dir_all(&self, path: &[u16]) -> io::Result<()> {
        windows::Staged::create_dir_all(self, path)
    }

    fn create_dir_with(&self, path: &[u16], builder: &windows::DirBuilder) -> io::Result<()> {
        windows::Staged::create_dir_with(self, path, builder)
    }

    fn set_times(&self, path: &[u16], times: windows::FileTimes) -> io::Result<()> {
        windows::Staged::set_times(self, path, times)
    }

    fn set_times_nofollow(&self, path: &[u16], times: windows::FileTimes) -> io::Result<()> {
        windows::Staged::set_times_nofollow(self, path, times)
    }

    fn open(&self, path: &[u16]) -> io::Result<File> {
        windows::Staged::open(self, path)
    }

    fn open_with(&self, path: &[u16], options: &windows::OpenOptions) -> io::Result<File> {
        windows::Staged::open_with(self, path, options)
    }

    fn create(&self, path: &[u16]) -> io::Result<File> {
        windows::Staged::create(self, path)
    }

    fn symlink(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        windows::Staged::symlink(self, target, path)
    }

    fn hard_link(&self, original: &[u16], path: &[u16]) -> io::Result<()> {
        windows::Staged::hard_link(self, original, path)
    }

    fn copy(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        windows::Staged::copy(self, from, to)
    }

    fn rename(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        windows::Staged::rename(self, from, to)
    }

    fn exchange(&self, a: &[u16], b: &[u16]) -> io::Result<()> {
        windows::Staged::exchange(self, a, b)
    }

    fn remove_file(&self, path: &[u16]) -> io::Result<()> {
        windows::Staged::remove_file(self, path)
    }

    fn remove_dir(&self, path: &[u16]) -> io::Result<()> {
        windows::Staged::remove_dir(self, path)
    }

    fn remove_dir_all(&self, path: &[u16]) -> io::Result<()> {
        windows::Staged::remove_dir_all(self, path)
    }

    fn try_lock(&self, path: &[u16]) -> io::Result<Option<Lock>> {
        windows::Staged::try_lock(self, path)
    }

    fn lock(&self, path: &[u16]) -> io::Result<Lock> {
        windows::Staged::lock(self, path)
    }

    fn is_symlink_dir(&self, path: &[u16]) -> io::Result<bool> {
        windows::Staged::is_dir_link(self, path)
    }

    fn symlink_dir(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        windows::Staged::symlink_as(self, target, path, true)
    }

    fn symlink_file(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        windows::Staged::symlink_as(self, target, path, false)
    }
}
