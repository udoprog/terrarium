//! The filesystem that behaves like one on Unix, and what implements it.

use std::io;

use alloc::vec::Vec;

use crate::Capabilities;
use crate::unix;
use crate::{File, Lock};

/// A filesystem that behaves like one on Unix, whose paths are bytes.
///
/// Everything here blocks, so it is to be used from a thread where that is
/// fine. Unless mentioned, symbolic links are followed everywhere except for
/// in the last name of a path.
///
/// It is implemented by `unix::Memory` and `unix::Staged` on every platform,
/// and by `unix::Real` on Unix. It can't be implemented outside of
/// this crate.
///
/// # Examples
///
/// ```
/// use std::sync::Arc;
/// use terrarium::{Kind, unix};
///
/// # fn units(path: &str) -> Vec<u8> { path.as_bytes().to_vec() }
/// fn make(fs: &dyn unix::Filesystem) -> std::io::Result<Kind> {
///     fs.create_dir_all(&units("/dir"))?;
///     Ok(fs.metadata(&units("/dir"))?.kind())
/// }
///
/// let base = Arc::new(unix::Memory::new());
/// assert_eq!(make(&unix::Staged::new(base.clone()))?, Kind::Dir);
/// assert!(base.metadata(&units("/dir")).is_err());
/// assert_eq!(make(&*base)?, Kind::Dir);
/// # Ok::<(), std::io::Error>(())
/// ```
pub trait Filesystem: sealed::Sealed + Send + Sync + 'static {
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
    fn metadata(&self, path: &[u8]) -> io::Result<unix::Metadata>;

    /// What is known about what is at a path, which is not followed if it is a
    /// symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn symlink_metadata(&self, path: &[u8]) -> io::Result<unix::Metadata>;

    /// What the last name of a path is called in the directory that it is
    /// in, which can differ by case from how `path` writes it where case is
    /// ignored, as on macOS. It is not followed if it is a symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// the path does not end in a name.
    fn file_name(&self, path: &[u8]) -> io::Result<Vec<u8>>;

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

    /// Iterate over the name and kind of everything in a directory.
    ///
    /// Reading individual entries can fail after the directory is opened.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn read_dir(&self, path: &[u8]) -> io::Result<unix::ReadDir>;

    /// The capabilities that a file gives what runs it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities>;

    /// Create a directory along with those that lead to it, unless it is there
    /// already.
    ///
    /// What is created gets `0o777` less the umask. To create directories with
    /// other permission bits, use [`Self::create_dir_with`] with
    /// [`DirBuilder::mode`](unix::DirBuilder::mode) rather than setting them
    /// afterwards, which leaves a moment where others can put something in
    /// them.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn create_dir_all(&self, path: &[u8]) -> io::Result<()>;

    /// Create a directory as `builder` says, like
    /// [`std::fs::DirBuilder::create`]. Only the directory is created unless
    /// the builder is recursive, and it is an error if it is there already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn create_dir_with(&self, path: &[u8], builder: &unix::DirBuilder) -> io::Result<()>;

    /// Set the permission bits of what a path leads to, following symbolic
    /// links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn set_mode(&self, path: &[u8], mode: u32) -> io::Result<()>;

    /// Set the times of what a path leads to, following symbolic links,
    /// like [`std::fs::set_times`]. Those that `times` does not have are
    /// left as they are, and when it was last accessed always is.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, and
    /// [`io::ErrorKind::Unsupported`] if one of the times can't be set there.
    fn set_times(&self, path: &[u8], times: unix::FileTimes) -> io::Result<()>;

    /// Set the times of what is at a path, which is not followed if it is a
    /// symbolic link, like [`std::fs::set_times_nofollow`].
    ///
    /// # Errors
    ///
    /// Like [`Self::set_times`].
    fn set_times_nofollow(&self, path: &[u8], times: unix::FileTimes) -> io::Result<()>;

    /// Open a file to read it. A directory can be opened too, which can be
    /// synced but not read.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn open(&self, path: &[u8]) -> io::Result<File>;

    /// Open a file as `options` say, see [`unix::OpenOptions`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn open_with(&self, path: &[u8], options: &unix::OpenOptions) -> io::Result<File>;

    /// Create a file to write to, which nothing can be at already, with
    /// `0o666` less what the umask takes away.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn create(&self, path: &[u8]) -> io::Result<File>;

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
    pub trait Sealed {
        /// How it treats what platforms differ on, like whether names in a
        /// directory that differ only by case are the same name, as on macOS.
        #[cfg(feature = "staged")]
        fn rules(&self) -> crate::unix::memory::Rules;

        /// Where what is staged on top of it gets the time from, which is the
        /// time of the system unless it is in memory.
        #[cfg(feature = "staged")]
        fn clock(&self) -> crate::Clock {
            crate::clock::process()
        }
    }
}

#[cfg(feature = "memory")]
impl Filesystem for unix::Memory {
    fn current_dir(&self) -> io::Result<Vec<u8>> {
        Ok(unix::Memory::current_dir(self))
    }

    fn set_current_dir(&self, path: &[u8]) -> io::Result<()> {
        unix::Memory::set_current_dir(self, path)
    }

    fn metadata(&self, path: &[u8]) -> io::Result<unix::Metadata> {
        unix::Memory::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &[u8]) -> io::Result<unix::Metadata> {
        unix::Memory::symlink_metadata(self, path)
    }

    fn file_name(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        unix::Memory::file_name(self, path)
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        unix::Memory::read_link(self, path)
    }

    fn canonicalize(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        unix::Memory::canonicalize(self, path)
    }

    fn read_dir(&self, path: &[u8]) -> io::Result<unix::ReadDir> {
        unix::Memory::read_dir(self, path)
    }

    fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities> {
        unix::Memory::capabilities(self, path)
    }

    fn create_dir_all(&self, path: &[u8]) -> io::Result<()> {
        unix::Memory::create_dir_all(self, path)
    }

    fn create_dir_with(&self, path: &[u8], builder: &unix::DirBuilder) -> io::Result<()> {
        unix::Memory::create_dir_with(self, path, builder)
    }

    fn set_mode(&self, path: &[u8], mode: u32) -> io::Result<()> {
        unix::Memory::set_mode(self, path, mode)
    }

    fn set_times(&self, path: &[u8], times: unix::FileTimes) -> io::Result<()> {
        unix::Memory::set_times(self, path, times)
    }

    fn set_times_nofollow(&self, path: &[u8], times: unix::FileTimes) -> io::Result<()> {
        unix::Memory::set_times_nofollow(self, path, times)
    }

    fn open(&self, path: &[u8]) -> io::Result<File> {
        unix::Memory::open(self, path)
    }

    fn open_with(&self, path: &[u8], options: &unix::OpenOptions) -> io::Result<File> {
        unix::Memory::open_with(self, path, options)
    }

    fn create(&self, path: &[u8]) -> io::Result<File> {
        unix::Memory::create(self, path)
    }

    fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()> {
        unix::Memory::symlink(self, target, path)
    }

    fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()> {
        unix::Memory::hard_link(self, original, path)
    }

    fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        unix::Memory::copy(self, from, to)
    }

    fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        unix::Memory::rename(self, from, to)
    }

    fn exchange(&self, a: &[u8], b: &[u8]) -> io::Result<()> {
        unix::Memory::exchange(self, a, b)
    }

    fn remove_file(&self, path: &[u8]) -> io::Result<()> {
        unix::Memory::remove_file(self, path)
    }

    fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
        unix::Memory::remove_dir(self, path)
    }

    fn remove_dir_all(&self, path: &[u8]) -> io::Result<()> {
        unix::Memory::remove_dir_all(self, path)
    }

    fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>> {
        unix::Memory::try_lock(self, path)
    }

    fn lock(&self, path: &[u8]) -> io::Result<Lock> {
        unix::Memory::lock(self, path)
    }
}

#[cfg(feature = "staged")]
impl Filesystem for unix::Staged {
    fn current_dir(&self) -> io::Result<Vec<u8>> {
        unix::Staged::current_dir(self)
    }

    fn set_current_dir(&self, path: &[u8]) -> io::Result<()> {
        unix::Staged::set_current_dir(self, path)
    }

    fn metadata(&self, path: &[u8]) -> io::Result<unix::Metadata> {
        unix::Staged::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &[u8]) -> io::Result<unix::Metadata> {
        unix::Staged::symlink_metadata(self, path)
    }

    fn file_name(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        unix::Staged::file_name(self, path)
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        unix::Staged::read_link(self, path)
    }

    fn canonicalize(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        unix::Staged::canonicalize(self, path)
    }

    fn read_dir(&self, path: &[u8]) -> io::Result<unix::ReadDir> {
        unix::Staged::read_dir(self, path)
    }

    fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities> {
        unix::Staged::capabilities(self, path)
    }

    fn create_dir_all(&self, path: &[u8]) -> io::Result<()> {
        unix::Staged::create_dir_all(self, path)
    }

    fn create_dir_with(&self, path: &[u8], builder: &unix::DirBuilder) -> io::Result<()> {
        unix::Staged::create_dir_with(self, path, builder)
    }

    fn set_mode(&self, path: &[u8], mode: u32) -> io::Result<()> {
        unix::Staged::set_mode(self, path, mode)
    }

    fn set_times(&self, path: &[u8], times: unix::FileTimes) -> io::Result<()> {
        unix::Staged::set_times(self, path, times)
    }

    fn set_times_nofollow(&self, path: &[u8], times: unix::FileTimes) -> io::Result<()> {
        unix::Staged::set_times_nofollow(self, path, times)
    }

    fn open(&self, path: &[u8]) -> io::Result<File> {
        unix::Staged::open(self, path)
    }

    fn open_with(&self, path: &[u8], options: &unix::OpenOptions) -> io::Result<File> {
        unix::Staged::open_with(self, path, options)
    }

    fn create(&self, path: &[u8]) -> io::Result<File> {
        unix::Staged::create(self, path)
    }

    fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()> {
        unix::Staged::symlink(self, target, path)
    }

    fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()> {
        unix::Staged::hard_link(self, original, path)
    }

    fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        unix::Staged::copy(self, from, to)
    }

    fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        unix::Staged::rename(self, from, to)
    }

    fn exchange(&self, a: &[u8], b: &[u8]) -> io::Result<()> {
        unix::Staged::exchange(self, a, b)
    }

    fn remove_file(&self, path: &[u8]) -> io::Result<()> {
        unix::Staged::remove_file(self, path)
    }

    fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
        unix::Staged::remove_dir(self, path)
    }

    fn remove_dir_all(&self, path: &[u8]) -> io::Result<()> {
        unix::Staged::remove_dir_all(self, path)
    }

    fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>> {
        unix::Staged::try_lock(self, path)
    }

    fn lock(&self, path: &[u8]) -> io::Result<Lock> {
        unix::Staged::lock(self, path)
    }
}
