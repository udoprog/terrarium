//! The filesystem that behaves like one on Unix, and what implements it.

use std::io;

use core::marker::PhantomData;
#[cfg(unix)]
use core::mem::ManuallyDrop;
use core::ptr::NonNull;

use alloc::vec::Vec;

use crate::Capabilities;
use crate::erased;
use crate::unix;
use crate::unix::{Path, PathBuf};
use crate::{File, Kind, Lock};

/// A filesystem that behaves like one on Unix, whose paths are bytes.
///
/// Everything here blocks, so it is to be used from a thread where that is
/// fine. Unless mentioned, symbolic links are followed everywhere except for
/// in the last name of a path.
///
/// It owns whichever of `unix::Memory`, `unix::Staged` or `unix::Real` it was
/// made from, which each turn into one with `From`, and clones of it are the
/// same filesystem. `unix::Real` is only there on Unix.
///
/// # Examples
///
/// ```
/// use terrarium::{Kind, unix};
///
/// fn make(fs: &unix::Filesystem) -> std::io::Result<Kind> {
///     fs.create_dir_all("/dir")?;
///     Ok(fs.metadata("/dir")?.kind())
/// }
///
/// let base = unix::Memory::new();
/// assert_eq!(make(&unix::Staged::new(base.clone()).into())?, Kind::Dir);
/// assert!(base.metadata("/dir").is_err());
/// assert_eq!(make(&base.into())?, Kind::Dir);
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct Filesystem {
    pointer: NonNull<()>,
    vtable: &'static VTable,
}

impl Filesystem {
    /// The current directory, which relative paths are from.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// assert_eq!(fs.current_dir()?, unix::Path::new("/"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn current_dir(&self) -> io::Result<PathBuf> {
        Dispatch::current_dir(self)
    }

    /// Change the current directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/dir/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.set_current_dir(b"/dir")?;
    /// assert_eq!(fs.metadata(b"file")?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_current_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::set_current_dir(self, path.as_ref())
    }

    /// What is known about what a path leads to, following symbolic links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    /// use terrarium::Kind;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.symlink(b"file", b"/link")?;
    /// assert_eq!(fs.metadata(b"/link")?.kind(), Kind::File);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<unix::Metadata> {
        Dispatch::metadata(self, path.as_ref())
    }

    /// What is known about what is at a path, which is not followed if it is a
    /// symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    /// use terrarium::Kind;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.symlink(b"file", b"/link")?;
    /// assert_eq!(fs.symlink_metadata(b"/link")?.kind(), Kind::Symlink);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<unix::Metadata> {
        Dispatch::symlink_metadata(self, path.as_ref())
    }

    /// Whether a path leads to a regular file, following symbolic links, like
    /// [`std::path::Path::is_file`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::metadata`] to find out
    /// why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.symlink(b"file", b"/link")?;
    /// assert!(fs.is_file(b"/link"));
    /// assert!(!fs.is_file(b"/missing"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_file(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::File)
    }

    /// Whether a path leads to a directory, following symbolic links, like
    /// [`std::path::Path::is_dir`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::metadata`] to find out
    /// why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.create_dir_all(b"/dir")?;
    /// assert!(fs.is_dir(b"/dir"));
    /// assert!(!fs.is_dir(b"/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_dir(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Dir)
    }

    /// Whether what is at a path is a symbolic link, wherever it leads, like
    /// [`std::path::Path::is_symlink`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::symlink_metadata`] to
    /// find out why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.symlink(b"missing", b"/link")?;
    /// assert!(fs.is_symlink(b"/link"));
    /// assert!(!fs.is_symlink(b"/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_symlink(&self, path: impl AsRef<Path>) -> bool {
        self.symlink_metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Symlink)
    }

    /// Whether a path leads to anything, following symbolic links, like
    /// [`std::path::Path::exists`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::try_exists`] to tell
    /// that apart from there being nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.symlink(b"missing", b"/link")?;
    /// assert!(fs.exists(b"/file"));
    /// assert!(!fs.exists(b"/link"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn exists(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok()
    }

    /// Whether a path leads to anything, following symbolic links, like
    /// [`std::path::Path::try_exists`]. It is `false` for a link that leads to
    /// nothing.
    ///
    /// # Errors
    ///
    /// Returns an error if it can't be found out whether there is anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// assert!(fs.try_exists(b"/file")?);
    /// assert!(!fs.try_exists(b"/missing")?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_exists(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        crate::metadata::found(self.metadata(path))
    }

    /// What the last name of a path is called in the directory that it is
    /// in, which can differ by case from how `path` writes it where case is
    /// ignored, as on macOS. It is not followed if it is a symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// the path does not end in a name.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// let fs = unix::Filesystem::from(memory.clone());
    /// memory.case_sensitive(false);
    /// memory.put(b"/Dir/README.txt", b"hello")?;
    /// assert_eq!(fs.file_name(b"/dir/readme.TXT")?, b"README.txt");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn file_name(&self, path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        Dispatch::file_name(self, path.as_ref())
    }

    /// Where a symbolic link leads.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// fs.symlink(b"target", b"/link")?;
    /// assert_eq!(fs.read_link(b"/link")?, unix::Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_link(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        Dispatch::read_link(self, path.as_ref())
    }

    /// Where a path leads, from the root and without symbolic links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/dir/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.symlink(b"dir", b"/link")?;
    /// assert_eq!(fs.canonicalize(b"/link/file")?, unix::Path::new("/dir/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        Dispatch::canonicalize(self, path.as_ref())
    }

    /// Iterate over the name and kind of everything in a directory.
    ///
    /// Reading individual entries can fail after the directory is opened.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/dir/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.create_dir_all(b"/dir/sub")?;
    /// let entries = fs.read_dir(b"/dir")?;
    /// let entries: Vec<_> = entries.map(|entry| entry.map(|entry| (entry.file_name().to_vec(), entry.file_type().unwrap().is_dir()))).collect::<std::io::Result<_>>()?;
    /// assert_eq!(entries, [(b"file".to_vec(), false), (b"sub".to_vec(), true)]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<unix::ReadDir> {
        Dispatch::read_dir(self, path.as_ref())
    }

    /// The capabilities that a file gives what runs it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/program", b"binary")?;
    /// let fs = unix::Filesystem::from(memory);
    /// assert!(fs.capabilities(b"/program")?.is_empty());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn capabilities(&self, path: impl AsRef<Path>) -> io::Result<Capabilities> {
        Dispatch::capabilities(self, path.as_ref())
    }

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
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    /// use terrarium::Kind;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// fs.create_dir_all(b"/a/b")?;
    /// assert_eq!(fs.metadata(b"/a/b")?.kind(), Kind::Dir);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::create_dir_all(self, path.as_ref())
    }

    /// Create a directory as `builder` says, like
    /// [`std::fs::DirBuilder::create`]. Only the directory is created unless
    /// the builder is recursive, and it is an error if it is there already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// let mut builder = unix::DirBuilder::new();
    /// assert!(fs.create_dir_with(b"/a/b", builder.mode(0o700)).is_err());
    /// fs.create_dir_with(b"/a/b", builder.recursive(true))?;
    /// assert_eq!(fs.metadata(b"/a/b")?.mode(), 0o700);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_with(
        &self,
        path: impl AsRef<Path>,
        builder: &unix::DirBuilder,
    ) -> io::Result<()> {
        Dispatch::create_dir_with(self, path.as_ref(), builder)
    }

    /// Set the permission bits of what a path leads to, following symbolic
    /// links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// fs.create_dir_all(b"/dir")?;
    /// fs.set_mode(b"/dir", 0o700)?;
    /// assert_eq!(fs.metadata(b"/dir")?.mode(), 0o700);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_mode(&self, path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
        Dispatch::set_mode(self, path.as_ref(), mode)
    }

    /// Set the times of what a path leads to, following symbolic links,
    /// like [`std::fs::set_times`]. Those that `times` does not have are
    /// left as they are, and when it was last accessed always is.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, and
    /// [`io::ErrorKind::Unsupported`] if one of the times can't be set there.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// let times = unix::FileTimes::new().set_modified(1_000_000_000);
    /// fs.set_times(b"/file", times)?;
    /// assert_eq!(fs.metadata(b"/file")?.modified(), 1_000_000_000);
    ///
    /// let created = unix::FileTimes::new().set_created(0);
    /// assert!(fs.set_times(b"/file", created).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times(&self, path: impl AsRef<Path>, times: unix::FileTimes) -> io::Result<()> {
        Dispatch::set_times(self, path.as_ref(), times)
    }

    /// Set the times of what is at a path, which is not followed if it is a
    /// symbolic link, like [`std::fs::set_times_nofollow`].
    ///
    /// # Errors
    ///
    /// Like [`Self::set_times`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.symlink(b"file", b"/link")?;
    /// let times = unix::FileTimes::new().set_modified(1_000_000_000);
    /// fs.set_times_nofollow(b"/link", times)?;
    /// assert_eq!(fs.symlink_metadata(b"/link")?.modified(), 1_000_000_000);
    /// assert_ne!(fs.metadata(b"/link")?.modified(), 1_000_000_000);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times_nofollow(
        &self,
        path: impl AsRef<Path>,
        times: unix::FileTimes,
    ) -> io::Result<()> {
        Dispatch::set_times_nofollow(self, path.as_ref(), times)
    }

    /// Open a file to read it. A directory can be opened too, which can be
    /// synced but not read.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    /// use std::io::Read;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// let mut data = String::new();
    /// fs.open(b"/file")?.read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        Dispatch::open(self, path.as_ref())
    }

    /// Open a file as `options` say, see [`unix::OpenOptions`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    /// use std::io::Write;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/log", b"one\n")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.open_with(b"/log", unix::OpenOptions::new().append(true))?.write_all(b"two\n")?;
    /// assert_eq!(fs.metadata(b"/log")?.len(), 8);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open_with(
        &self,
        path: impl AsRef<Path>,
        options: &unix::OpenOptions,
    ) -> io::Result<File> {
        Dispatch::open_with(self, path.as_ref(), options)
    }

    /// Create a file to write to, which nothing can be at already, with
    /// `0o666` less what the umask takes away.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    /// use std::io::Write;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// fs.create(b"/file")?.write_all(b"hello")?;
    /// assert_eq!(fs.metadata(b"/file")?.len(), 5);
    /// assert!(fs.create(b"/file").is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create(&self, path: impl AsRef<Path>) -> io::Result<File> {
        Dispatch::create(self, path.as_ref())
    }

    /// Make a symbolic link at `path` that leads to `target`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.symlink(b"file", b"/link")?;
    /// assert_eq!(fs.metadata(b"/link")?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink(self, target.as_ref(), path.as_ref())
    }

    /// Give what is at `original` another name, which is `path`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.hard_link(b"/file", b"/other")?;
    /// assert_eq!(fs.metadata(b"/file")?.id(), fs.metadata(b"/other")?.id());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn hard_link(&self, original: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::hard_link(self, original.as_ref(), path.as_ref())
    }

    /// Copy a file to where nothing is.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.copy(b"/file", b"/copy")?;
    /// assert_ne!(fs.metadata(b"/file")?.id(), fs.metadata(b"/copy")?.id());
    /// assert_eq!(fs.metadata(b"/copy")?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn copy(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::copy(self, from.as_ref(), to.as_ref())
    }

    /// Move what is at `from` to `to`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/a", b"one")?;
    /// memory.put(b"/b", b"two")?;
    /// let fs = unix::Filesystem::from(memory.clone());
    /// fs.rename(b"/a", b"/b")?;
    /// let mut entries = memory.read_dir(b"/")?;
    /// assert_eq!(entries.next().unwrap()?.file_name(), b"b");
    /// assert!(entries.next().is_none());
    /// assert_eq!(fs.metadata(b"/b")?.len(), 3);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::rename(self, from.as_ref(), to.as_ref())
    }

    /// Exchange what is at two paths at once, which only some filesystems can
    /// do.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/a", b"a")?;
    /// memory.put(b"/b", b"bb")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.exchange(b"/a", b"/b")?;
    /// assert_eq!(fs.metadata(b"/a")?.len(), 2);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn exchange(&self, a: impl AsRef<Path>, b: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::exchange(self, a.as_ref(), b.as_ref())
    }

    /// Remove something that is not a directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory);
    /// fs.remove_file(b"/file")?;
    /// assert!(fs.metadata(b"/file").is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_file(self, path.as_ref())
    }

    /// Remove a directory that is empty.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// fs.create_dir_all(b"/dir")?;
    /// fs.remove_dir(b"/dir")?;
    /// assert!(fs.metadata(b"/dir").is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_dir(self, path.as_ref())
    }

    /// Remove a directory along with everything in it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/dir/sub/file", b"hello")?;
    /// let fs = unix::Filesystem::from(memory.clone());
    /// fs.remove_dir_all(b"/dir")?;
    /// assert!(memory.read_dir(b"/")?.next().is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_dir_all(self, path.as_ref())
    }

    /// Lock a file, which is made if it is not there, unless something else
    /// holds it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// let lock = fs.try_lock(b"/lock")?;
    /// assert!(lock.is_some());
    /// assert!(fs.try_lock(b"/lock")?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(b"/lock")?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        Dispatch::try_lock(self, path.as_ref())
    }

    /// Lock a file, which is made if it is not there, waiting until nothing
    /// else holds it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// let lock = fs.lock(b"/lock")?;
    /// assert!(fs.try_lock(b"/lock")?.is_none());
    /// drop(lock);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        Dispatch::lock(self, path.as_ref())
    }

    /// Share a lock on a file, which is made if it is not there, unless something
    /// holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// This needs permission to both read and write the file.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// let one = fs.try_lock_shared(b"/lock")?;
    /// let two = fs.try_lock_shared(b"/lock")?;
    /// assert!(one.is_some() && two.is_some());
    /// assert!(fs.try_lock(b"/lock")?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        Dispatch::try_lock_shared(self, path.as_ref())
    }

    /// Share a lock on a file, which is made if it is not there, waiting until
    /// nothing holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// This needs permission to both read and write the file.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// let one = fs.lock_shared(b"/lock")?;
    /// let two = fs.lock_shared(b"/lock")?;
    /// drop(one);
    /// assert!(fs.try_lock(b"/lock")?.is_none());
    /// drop(two);
    /// assert!(fs.try_lock(b"/lock")?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        Dispatch::lock_shared(self, path.as_ref())
    }

    /// Whether `this` and `other` are the same filesystem, like
    /// [`Arc::ptr_eq`](alloc::sync::Arc::ptr_eq). This is only `true` for
    /// clones of one, not for ones that are merely alike.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// assert!(unix::Filesystem::ptr_eq(&fs, &fs.clone()));
    /// assert!(!unix::Filesystem::ptr_eq(&fs, &unix::Memory::new().into()));
    /// ```
    #[must_use]
    pub fn ptr_eq(this: &Self, other: &Self) -> bool {
        this.pointer == other.pointer
    }
}

/// What every filesystem that behaves like on Unix does, which
/// [`Filesystem`] erases behind a pointer and a vtable.
pub(crate) trait Dispatch: sealed::Sealed + Send + Sync + 'static {
    fn current_dir(&self) -> io::Result<PathBuf>;

    fn set_current_dir(&self, path: &Path) -> io::Result<()>;

    fn metadata(&self, path: &Path) -> io::Result<unix::Metadata>;

    fn symlink_metadata(&self, path: &Path) -> io::Result<unix::Metadata>;

    fn file_name(&self, path: &Path) -> io::Result<Vec<u8>>;

    fn read_link(&self, path: &Path) -> io::Result<PathBuf>;

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;

    fn read_dir(&self, path: &Path) -> io::Result<unix::ReadDir>;

    fn capabilities(&self, path: &Path) -> io::Result<Capabilities>;

    /// Create a directory by itself, with `mode` less the umask.
    fn create_dir(&self, path: &Path, mode: u32) -> io::Result<()>;

    /// Create a directory along with those that lead to it, like
    /// [`std::fs::create_dir_all`], which every filesystem does the same way
    /// with [`Self::create_dir`].
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        create_dirs(self, path, 0o777)
    }

    /// Create a directory as `builder` says, which is along with those that
    /// lead to it if it is recursive.
    fn create_dir_with(&self, path: &Path, builder: &unix::DirBuilder) -> io::Result<()> {
        if builder.recursive {
            create_dirs(self, path, builder.mode)
        } else {
            self.create_dir(path, builder.mode)
        }
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()>;

    fn set_times(&self, path: &Path, times: unix::FileTimes) -> io::Result<()>;

    fn set_times_nofollow(&self, path: &Path, times: unix::FileTimes) -> io::Result<()>;

    fn open(&self, path: &Path) -> io::Result<File>;

    fn open_with(&self, path: &Path, options: &unix::OpenOptions) -> io::Result<File>;

    fn create(&self, path: &Path) -> io::Result<File>;

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()>;

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()>;

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()>;

    fn remove_file(&self, path: &Path) -> io::Result<()>;

    fn remove_dir(&self, path: &Path) -> io::Result<()>;

    /// Remove a directory along with everything in it, like
    /// [`std::fs::remove_dir_all`], with what removes one thing at a time.
    /// What is real does it from what it has open instead, so that a link
    /// which is put where a directory was is not followed.
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        remove_all(self, path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>>;

    fn lock(&self, path: &Path) -> io::Result<Lock>;

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>>;

    fn lock_shared(&self, path: &Path) -> io::Result<Lock>;
}

/// Create a directory along with those that lead to it with `mode`, the way
/// [`std::fs::create_dir_all`] does: it is created if what it is in is there,
/// and otherwise what it is in is created first, with what leads to it found
/// like [`std::path::Path::parent`] finds it. Something that is there already
/// is fine if it is a directory.
fn create_dirs<F>(fs: &F, path: &Path, mode: u32) -> io::Result<()>
where
    F: ?Sized + Dispatch,
{
    if path.is_empty() {
        return Ok(());
    }

    let is_dir = || {
        fs.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Dir)
    };

    match fs.create_dir(path, mode) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) if is_dir() => return Ok(()),
        Err(e) => return Err(e),
    }

    match path.parent() {
        Some(parent) => create_dirs(fs, parent, mode)?,
        None => return Err(io::Error::other("failed to create whole tree")),
    }

    match fs.create_dir(path, mode) {
        Ok(()) => Ok(()),
        Err(_) if is_dir() => Ok(()),
        Err(e) => Err(e),
    }
}

/// Remove a directory along with everything in it, the way
/// [`std::fs::remove_dir_all`] does on Unix: a symbolic link is removed rather
/// than what it leads to, and what is in a directory is removed before it is.
/// What is gone already by the time it is removed is fine, below the path
/// that is given.
fn remove_all<F>(fs: &F, path: &Path) -> io::Result<()>
where
    F: ?Sized + Dispatch,
{
    if fs.symlink_metadata(path)?.kind() == Kind::Symlink {
        return fs.remove_file(path);
    }

    remove_contents(fs, path, true)
}

/// Remove what is in a directory, and then the directory, unless it is not
/// one, which is an error if it is `top` and removed like a file otherwise.
fn remove_contents<F>(fs: &F, path: &Path, top: bool) -> io::Result<()>
where
    F: ?Sized + Dispatch,
{
    let entries = match fs.read_dir(path) {
        Err(e) if !top && e.kind() == io::ErrorKind::NotADirectory => {
            return fs.remove_file(path);
        }
        result => result?,
    };

    for entry in entries {
        let entry = entry?;
        let child = entry.path();

        let result = match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => remove_contents(fs, &child, false),
            Ok(..) => fs.remove_file(&child),
            Err(e) => Err(e),
        };

        match result {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }

    match fs.remove_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// What a [`Filesystem`] does with what it has erased.
#[allow(
    clippy::type_complexity,
    reason = "each entry is the method it stands for"
)]
struct VTable {
    drop: unsafe fn(NonNull<()>),
    clone: unsafe fn(NonNull<()>) -> NonNull<()>,
    #[cfg(feature = "staged")]
    rules: fn(NonNull<()>) -> crate::unix::memory::Rules,
    #[cfg(feature = "staged")]
    clock: fn(NonNull<()>) -> crate::Clock,
    /// The vtable of the crate-level filesystem that this is, which turns
    /// paths into what they are made of here and calls this one.
    #[cfg(unix)]
    paths: &'static crate::filesystem::FilesystemVTable,
    current_dir: fn(NonNull<()>) -> io::Result<PathBuf>,
    set_current_dir: fn(NonNull<()>, &Path) -> io::Result<()>,
    metadata: fn(NonNull<()>, &Path) -> io::Result<unix::Metadata>,
    symlink_metadata: fn(NonNull<()>, &Path) -> io::Result<unix::Metadata>,
    file_name: fn(NonNull<()>, &Path) -> io::Result<Vec<u8>>,
    read_link: fn(NonNull<()>, &Path) -> io::Result<PathBuf>,
    canonicalize: fn(NonNull<()>, &Path) -> io::Result<PathBuf>,
    read_dir: fn(NonNull<()>, &Path) -> io::Result<unix::ReadDir>,
    capabilities: fn(NonNull<()>, &Path) -> io::Result<Capabilities>,
    create_dir: fn(NonNull<()>, &Path, u32) -> io::Result<()>,
    set_mode: fn(NonNull<()>, &Path, u32) -> io::Result<()>,
    set_times: fn(NonNull<()>, &Path, unix::FileTimes) -> io::Result<()>,
    set_times_nofollow: fn(NonNull<()>, &Path, unix::FileTimes) -> io::Result<()>,
    open: fn(NonNull<()>, &Path) -> io::Result<File>,
    open_with: fn(NonNull<()>, &Path, &unix::OpenOptions) -> io::Result<File>,
    create: fn(NonNull<()>, &Path) -> io::Result<File>,
    symlink: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    hard_link: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    copy: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    rename: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    exchange: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    remove_file: fn(NonNull<()>, &Path) -> io::Result<()>,
    remove_dir: fn(NonNull<()>, &Path) -> io::Result<()>,
    remove_dir_all: fn(NonNull<()>, &Path) -> io::Result<()>,
    try_lock: fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>,
    lock: fn(NonNull<()>, &Path) -> io::Result<Lock>,
    try_lock_shared: fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>,
    lock_shared: fn(NonNull<()>, &Path) -> io::Result<Lock>,
}

/// The vtable of a `T`, of which there is only the one.
#[cfg_attr(
    not(any(unix, feature = "memory", feature = "staged")),
    allow(
        dead_code,
        reason = "nothing here behaves like on Unix without being in memory"
    )
)]
struct VTableOf<T>(PhantomData<T>);

impl<T> VTableOf<T>
where
    T: Dispatch,
{
    // SAFETY: Each entry is only called by a `Filesystem` with a pointer that
    // came from erasing a `T`, which it keeps alive.
    const VTABLE: &'static VTable = &VTable {
        drop: erased::drop::<T>,
        clone: erased::clone::<T>,
        #[cfg(feature = "staged")]
        rules: |pointer| sealed::Sealed::rules(unsafe { erased::get::<T>(pointer) }),
        #[cfg(unix)]
        paths: crate::filesystem::VTable::<crate::native::Bridge<T>>::VTABLE,
        #[cfg(feature = "staged")]
        clock: |pointer| sealed::Sealed::clock(unsafe { erased::get::<T>(pointer) }),
        current_dir: |pointer| T::current_dir(unsafe { erased::get::<T>(pointer) }),
        set_current_dir: |pointer, path| {
            T::set_current_dir(unsafe { erased::get::<T>(pointer) }, path)
        },
        metadata: |pointer, path| T::metadata(unsafe { erased::get::<T>(pointer) }, path),
        symlink_metadata: |pointer, path| {
            T::symlink_metadata(unsafe { erased::get::<T>(pointer) }, path)
        },
        file_name: |pointer, path| T::file_name(unsafe { erased::get::<T>(pointer) }, path),
        read_link: |pointer, path| T::read_link(unsafe { erased::get::<T>(pointer) }, path),
        canonicalize: |pointer, path| T::canonicalize(unsafe { erased::get::<T>(pointer) }, path),
        read_dir: |pointer, path| T::read_dir(unsafe { erased::get::<T>(pointer) }, path),
        capabilities: |pointer, path| T::capabilities(unsafe { erased::get::<T>(pointer) }, path),
        create_dir: |pointer, path, mode| {
            T::create_dir(unsafe { erased::get::<T>(pointer) }, path, mode)
        },
        set_mode: |pointer, path, mode| {
            T::set_mode(unsafe { erased::get::<T>(pointer) }, path, mode)
        },
        set_times: |pointer, path, times| {
            T::set_times(unsafe { erased::get::<T>(pointer) }, path, times)
        },
        set_times_nofollow: |pointer, path, times| {
            T::set_times_nofollow(unsafe { erased::get::<T>(pointer) }, path, times)
        },
        open: |pointer, path| T::open(unsafe { erased::get::<T>(pointer) }, path),
        open_with: |pointer, path, options| {
            T::open_with(unsafe { erased::get::<T>(pointer) }, path, options)
        },
        create: |pointer, path| T::create(unsafe { erased::get::<T>(pointer) }, path),
        symlink: |pointer, target, path| {
            T::symlink(unsafe { erased::get::<T>(pointer) }, target, path)
        },
        hard_link: |pointer, original, path| {
            T::hard_link(unsafe { erased::get::<T>(pointer) }, original, path)
        },
        copy: |pointer, from, to| T::copy(unsafe { erased::get::<T>(pointer) }, from, to),
        rename: |pointer, from, to| T::rename(unsafe { erased::get::<T>(pointer) }, from, to),
        exchange: |pointer, a, b| T::exchange(unsafe { erased::get::<T>(pointer) }, a, b),
        remove_file: |pointer, path| T::remove_file(unsafe { erased::get::<T>(pointer) }, path),
        remove_dir: |pointer, path| T::remove_dir(unsafe { erased::get::<T>(pointer) }, path),
        remove_dir_all: |pointer, path| {
            T::remove_dir_all(unsafe { erased::get::<T>(pointer) }, path)
        },
        try_lock: |pointer, path| T::try_lock(unsafe { erased::get::<T>(pointer) }, path),
        lock: |pointer, path| T::lock(unsafe { erased::get::<T>(pointer) }, path),
        try_lock_shared: |pointer, path| {
            T::try_lock_shared(unsafe { erased::get::<T>(pointer) }, path)
        },
        lock_shared: |pointer, path| T::lock_shared(unsafe { erased::get::<T>(pointer) }, path),
    };
}

impl Filesystem {
    /// Erase `value` behind a pointer and the vtable for `T`.
    #[cfg_attr(
        not(any(unix, feature = "memory", feature = "staged")),
        allow(
            dead_code,
            reason = "nothing here behaves like on Unix without being in memory"
        )
    )]
    pub(crate) fn erase<T>(value: T) -> Self
    where
        T: Dispatch,
    {
        Self {
            pointer: erased::into_raw(value),
            vtable: VTableOf::<T>::VTABLE,
        }
    }
}

impl Clone for Filesystem {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            // SAFETY: This holds a strong reference to what it erased.
            pointer: unsafe { (self.vtable.clone)(self.pointer) },
            vtable: self.vtable,
        }
    }
}

impl Drop for Filesystem {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: This gives back the strong reference that it holds.
        unsafe { (self.vtable.drop)(self.pointer) };
    }
}

// SAFETY: What is erased is `Send` and `Sync`, as `Dispatch` says, and it is
// only ever reached through a shared reference.
unsafe impl Send for Filesystem {}
// SAFETY: See above.
unsafe impl Sync for Filesystem {}

impl sealed::Sealed for Filesystem {
    #[cfg(feature = "staged")]
    #[inline]
    fn rules(&self) -> crate::unix::memory::Rules {
        (self.vtable.rules)(self.pointer)
    }

    #[cfg(feature = "staged")]
    #[inline]
    fn clock(&self) -> crate::Clock {
        (self.vtable.clock)(self.pointer)
    }
}

impl Dispatch for Filesystem {
    #[inline]
    fn current_dir(&self) -> io::Result<PathBuf> {
        (self.vtable.current_dir)(self.pointer)
    }

    #[inline]
    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        (self.vtable.set_current_dir)(self.pointer, path)
    }

    #[inline]
    fn metadata(&self, path: &Path) -> io::Result<unix::Metadata> {
        (self.vtable.metadata)(self.pointer, path)
    }

    #[inline]
    fn symlink_metadata(&self, path: &Path) -> io::Result<unix::Metadata> {
        (self.vtable.symlink_metadata)(self.pointer, path)
    }

    #[inline]
    fn file_name(&self, path: &Path) -> io::Result<Vec<u8>> {
        (self.vtable.file_name)(self.pointer, path)
    }

    #[inline]
    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        (self.vtable.read_link)(self.pointer, path)
    }

    #[inline]
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        (self.vtable.canonicalize)(self.pointer, path)
    }

    #[inline]
    fn read_dir(&self, path: &Path) -> io::Result<unix::ReadDir> {
        (self.vtable.read_dir)(self.pointer, path)
    }

    #[inline]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        (self.vtable.capabilities)(self.pointer, path)
    }

    #[inline]
    fn create_dir(&self, path: &Path, mode: u32) -> io::Result<()> {
        (self.vtable.create_dir)(self.pointer, path, mode)
    }

    #[inline]
    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        (self.vtable.set_mode)(self.pointer, path, mode)
    }

    #[inline]
    fn set_times(&self, path: &Path, times: unix::FileTimes) -> io::Result<()> {
        (self.vtable.set_times)(self.pointer, path, times)
    }

    #[inline]
    fn set_times_nofollow(&self, path: &Path, times: unix::FileTimes) -> io::Result<()> {
        (self.vtable.set_times_nofollow)(self.pointer, path, times)
    }

    #[inline]
    fn open(&self, path: &Path) -> io::Result<File> {
        (self.vtable.open)(self.pointer, path)
    }

    #[inline]
    fn open_with(&self, path: &Path, options: &unix::OpenOptions) -> io::Result<File> {
        (self.vtable.open_with)(self.pointer, path, options)
    }

    #[inline]
    fn create(&self, path: &Path) -> io::Result<File> {
        (self.vtable.create)(self.pointer, path)
    }

    #[inline]
    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        (self.vtable.symlink)(self.pointer, target, path)
    }

    #[inline]
    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        (self.vtable.hard_link)(self.pointer, original, path)
    }

    #[inline]
    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        (self.vtable.copy)(self.pointer, from, to)
    }

    #[inline]
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        (self.vtable.rename)(self.pointer, from, to)
    }

    #[inline]
    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        (self.vtable.exchange)(self.pointer, a, b)
    }

    #[inline]
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        (self.vtable.remove_file)(self.pointer, path)
    }

    #[inline]
    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        (self.vtable.remove_dir)(self.pointer, path)
    }

    #[inline]
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        (self.vtable.remove_dir_all)(self.pointer, path)
    }

    #[inline]
    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        (self.vtable.try_lock)(self.pointer, path)
    }

    #[inline]
    fn lock(&self, path: &Path) -> io::Result<Lock> {
        (self.vtable.lock)(self.pointer, path)
    }

    #[inline]
    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        (self.vtable.try_lock_shared)(self.pointer, path)
    }

    #[inline]
    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        (self.vtable.lock_shared)(self.pointer, path)
    }
}

#[cfg(unix)]
impl unix::Real {
    /// See [`Filesystem::current_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Real;
    /// let current = std::path::PathBuf::from(fs.current_dir()?);
    /// assert_eq!(current, std::env::current_dir()?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn current_dir(&self) -> io::Result<PathBuf> {
        Dispatch::current_dir(self)
    }

    /// See [`Filesystem::set_current_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// This changes the current directory of the process.
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// # let previous = fs.current_dir()?;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.set_current_dir(path("."))?;
    /// assert_eq!(fs.metadata(b"file")?.len(), 5);
    /// # fs.set_current_dir(previous)?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_current_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::set_current_dir(self, path.as_ref())
    }

    /// See [`Filesystem::metadata`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Kind;
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert_eq!(fs.metadata(path("link"))?.kind(), Kind::File);
    /// assert_eq!(fs.metadata(path("link"))?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<unix::Metadata> {
        Dispatch::metadata(self, path.as_ref())
    }

    /// See [`Filesystem::symlink_metadata`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Kind;
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert_eq!(fs.symlink_metadata(path("link"))?.kind(), Kind::Symlink);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<unix::Metadata> {
        Dispatch::symlink_metadata(self, path.as_ref())
    }

    /// See [`Filesystem::is_file`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert!(fs.is_file(path("link")));
    /// assert!(!fs.is_file(path("missing")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_file(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::File)
    }

    /// See [`Filesystem::is_dir`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.create_dir_all(path("dir"))?;
    /// assert!(fs.is_dir(path("dir")));
    /// assert!(!fs.is_dir(path("file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_dir(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Dir)
    }

    /// See [`Filesystem::is_symlink`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("missing"), path("link"))?;
    /// assert!(fs.is_symlink(path("link")));
    /// assert!(!fs.is_symlink(path("file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_symlink(&self, path: impl AsRef<Path>) -> bool {
        self.symlink_metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Symlink)
    }

    /// See [`Filesystem::exists`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("missing"), path("link"))?;
    /// assert!(fs.exists(path("file")));
    /// assert!(!fs.exists(path("link")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn exists(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok()
    }

    /// See [`Filesystem::try_exists`].
    ///
    /// # Errors
    ///
    /// Returns an error if it can't be found out whether there is anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert!(fs.try_exists(path("file"))?);
    /// assert!(!fs.try_exists(path("missing"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_exists(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        crate::metadata::found(self.metadata(path))
    }

    /// See [`Filesystem::file_name`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert_eq!(fs.file_name(path("file"))?, b"file");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn file_name(&self, path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        Dispatch::file_name(self, path.as_ref())
    }

    /// See [`Filesystem::read_link`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// fs.symlink(b"target", path("link"))?;
    /// assert_eq!(fs.read_link(path("link"))?, unix::Path::new(&b"target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_link(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        Dispatch::read_link(self, path.as_ref())
    }

    /// See [`Filesystem::canonicalize`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// fs.create_dir_all(path("dir"))?;
    /// fs.symlink(path("dir"), path("link"))?;
    /// assert_eq!(fs.canonicalize(path("link"))?, fs.canonicalize(path("dir"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        Dispatch::canonicalize(self, path.as_ref())
    }

    /// See [`Filesystem::read_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let entry = fs.read_dir(path("."))?.next().unwrap()?;
    /// assert_eq!(entry.file_name(), b"file");
    /// assert!(entry.file_type()?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<unix::ReadDir> {
        Dispatch::read_dir(self, path.as_ref())
    }

    /// See [`Filesystem::capabilities`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("program"), b"binary")?;
    /// assert!(fs.capabilities(path("program"))?.is_empty());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn capabilities(&self, path: impl AsRef<Path>) -> io::Result<Capabilities> {
        Dispatch::capabilities(self, path.as_ref())
    }

    /// See [`Filesystem::create_dir_all`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Kind;
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// let nested = unix::PathBuf::from(dir.path().join("one").join("two"));
    /// fs.create_dir_all(&nested)?;
    /// assert_eq!(fs.metadata(&nested)?.kind(), Kind::Dir);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::create_dir_all(self, path.as_ref())
    }

    /// See [`Filesystem::create_dir_with`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// let builder = unix::DirBuilder::new();
    /// fs.create_dir_with(path("dir"), &builder)?;
    /// assert!(fs.create_dir_with(path("dir"), &builder).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_with(
        &self,
        path: impl AsRef<Path>,
        builder: &unix::DirBuilder,
    ) -> io::Result<()> {
        Dispatch::create_dir_with(self, path.as_ref(), builder)
    }

    /// See [`Filesystem::set_mode`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// fs.create_dir_all(path("dir"))?;
    /// fs.set_mode(path("dir"), 0o700)?;
    /// assert_eq!(fs.metadata(path("dir"))?.mode(), 0o700);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_mode(&self, path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
        Dispatch::set_mode(self, path.as_ref(), mode)
    }

    /// See [`Filesystem::set_times`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let times = unix::FileTimes::new().set_modified(1_000_000_000);
    /// fs.set_times(path("file"), times)?;
    /// assert_eq!(fs.metadata(path("file"))?.modified(), 1_000_000_000);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times(&self, path: impl AsRef<Path>, times: unix::FileTimes) -> io::Result<()> {
        Dispatch::set_times(self, path.as_ref(), times)
    }

    /// See [`Filesystem::set_times_nofollow`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// let times = unix::FileTimes::new().set_modified(1_000_000_000);
    /// fs.set_times_nofollow(path("link"), times)?;
    /// assert_eq!(fs.symlink_metadata(path("link"))?.modified(), 1_000_000_000);
    /// assert_ne!(fs.metadata(path("link"))?.modified(), 1_000_000_000);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times_nofollow(
        &self,
        path: impl AsRef<Path>,
        times: unix::FileTimes,
    ) -> io::Result<()> {
        Dispatch::set_times_nofollow(self, path.as_ref(), times)
    }

    /// See [`Filesystem::open`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let mut data = String::new();
    /// fs.open(path("file"))?.read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        Dispatch::open(self, path.as_ref())
    }

    /// See [`Filesystem::open_with`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("log"), b"one\n")?;
    /// fs.open_with(path("log"), unix::OpenOptions::new().append(true))?
    ///     .write_all(b"two\n")?;
    /// assert_eq!(std::fs::read(dir.path().join("log"))?, b"one\ntwo\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open_with(
        &self,
        path: impl AsRef<Path>,
        options: &unix::OpenOptions,
    ) -> io::Result<File> {
        Dispatch::open_with(self, path.as_ref(), options)
    }

    /// See [`Filesystem::create`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// fs.create(path("file"))?.write_all(b"hello")?;
    /// assert_eq!(std::fs::read(dir.path().join("file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create(&self, path: impl AsRef<Path>) -> io::Result<File> {
        Dispatch::create(self, path.as_ref())
    }

    /// See [`Filesystem::symlink`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert_eq!(std::fs::read(dir.path().join("link"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink(self, target.as_ref(), path.as_ref())
    }

    /// See [`Filesystem::hard_link`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.hard_link(path("file"), path("other"))?;
    /// assert_eq!(fs.metadata(path("file"))?.id(), fs.metadata(path("other"))?.id());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn hard_link(&self, original: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::hard_link(self, original.as_ref(), path.as_ref())
    }

    /// See [`Filesystem::copy`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.copy(path("file"), path("copy"))?;
    /// assert_eq!(std::fs::read(dir.path().join("copy"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn copy(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::copy(self, from.as_ref(), to.as_ref())
    }

    /// See [`Filesystem::rename`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("a"), b"one")?;
    /// std::fs::write(dir.path().join("b"), b"two")?;
    /// fs.rename(path("a"), path("b"))?;
    /// assert!(fs.metadata(path("a")).is_err());
    /// assert_eq!(std::fs::read(dir.path().join("b"))?, b"one");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::rename(self, from.as_ref(), to.as_ref())
    }

    /// See [`Filesystem::exchange`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("a"), b"a")?;
    /// std::fs::write(dir.path().join("b"), b"bb")?;
    /// fs.exchange(path("a"), path("b"))?;
    /// assert_eq!(fs.metadata(path("a"))?.len(), 2);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn exchange(&self, a: impl AsRef<Path>, b: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::exchange(self, a.as_ref(), b.as_ref())
    }

    /// See [`Filesystem::remove_file`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.remove_file(path("file"))?;
    /// assert!(fs.metadata(path("file")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_file(self, path.as_ref())
    }

    /// See [`Filesystem::remove_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// fs.create_dir_all(path("dir"))?;
    /// fs.remove_dir(path("dir"))?;
    /// assert!(fs.metadata(path("dir")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_dir(self, path.as_ref())
    }

    /// See [`Filesystem::remove_dir_all`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// std::fs::create_dir_all(dir.path().join("dir").join("sub"))?;
    /// std::fs::write(dir.path().join("dir").join("sub").join("file"), b"hello")?;
    /// fs.remove_dir_all(path("dir"))?;
    /// assert!(fs.metadata(path("dir")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_dir_all(self, path.as_ref())
    }

    /// See [`Filesystem::try_lock`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// let lock = fs.try_lock(path("lock"))?;
    /// assert!(lock.is_some());
    /// assert!(fs.try_lock(path("lock"))?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(path("lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        Dispatch::try_lock(self, path.as_ref())
    }

    /// See [`Filesystem::lock`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// let lock = fs.lock(path("lock"))?;
    /// assert!(fs.try_lock(path("lock"))?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(path("lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        Dispatch::lock(self, path.as_ref())
    }

    /// See [`Filesystem::try_lock_shared`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// let one = fs.try_lock_shared(path("lock"))?;
    /// let two = fs.try_lock_shared(path("lock"))?;
    /// assert!(one.is_some() && two.is_some());
    /// assert!(fs.try_lock(path("lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        Dispatch::try_lock_shared(self, path.as_ref())
    }

    /// See [`Filesystem::lock_shared`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real;
    /// let one = fs.lock_shared(path("lock"))?;
    /// let two = fs.lock_shared(path("lock"))?;
    /// drop(one);
    /// assert!(fs.try_lock(path("lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        Dispatch::lock_shared(self, path.as_ref())
    }
}

#[cfg(feature = "memory")]
impl From<unix::Memory> for Filesystem {
    #[inline]
    fn from(value: unix::Memory) -> Self {
        Self::erase(value)
    }
}

#[cfg(feature = "staged")]
impl From<unix::Staged> for Filesystem {
    #[inline]
    fn from(value: unix::Staged) -> Self {
        Self::erase(value)
    }
}

#[cfg(unix)]
impl From<unix::Real> for Filesystem {
    #[inline]
    fn from(value: unix::Real) -> Self {
        Self::erase(value)
    }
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
impl Dispatch for unix::Memory {
    fn current_dir(&self) -> io::Result<PathBuf> {
        Ok(unix::Memory::current_dir(self))
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        unix::Memory::set_current_dir(self, path)
    }

    fn metadata(&self, path: &Path) -> io::Result<unix::Metadata> {
        unix::Memory::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<unix::Metadata> {
        unix::Memory::symlink_metadata(self, path)
    }

    fn file_name(&self, path: &Path) -> io::Result<Vec<u8>> {
        unix::Memory::file_name(self, path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        unix::Memory::read_link(self, path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        unix::Memory::canonicalize(self, path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<unix::ReadDir> {
        unix::Memory::read_dir(self, path)
    }

    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        unix::Memory::capabilities(self, path)
    }

    fn create_dir(&self, path: &Path, mode: u32) -> io::Result<()> {
        unix::Memory::create_dir(self, path, mode)
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        unix::Memory::set_mode(self, path, mode)
    }

    fn set_times(&self, path: &Path, times: unix::FileTimes) -> io::Result<()> {
        unix::Memory::set_times(self, path, times)
    }

    fn set_times_nofollow(&self, path: &Path, times: unix::FileTimes) -> io::Result<()> {
        unix::Memory::set_times_nofollow(self, path, times)
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        unix::Memory::open(self, path)
    }

    fn open_with(&self, path: &Path, options: &unix::OpenOptions) -> io::Result<File> {
        unix::Memory::open_with(self, path, options)
    }

    fn create(&self, path: &Path) -> io::Result<File> {
        unix::Memory::create(self, path)
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        unix::Memory::symlink(self, target, path)
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        unix::Memory::hard_link(self, original, path)
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        unix::Memory::copy(self, from, to)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        unix::Memory::rename(self, from, to)
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        unix::Memory::exchange(self, a, b)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        unix::Memory::remove_file(self, path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        unix::Memory::remove_dir(self, path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        unix::Memory::try_lock(self, path)
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        unix::Memory::lock(self, path)
    }

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        unix::Memory::try_lock_shared(self, path)
    }

    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        unix::Memory::lock_shared(self, path)
    }
}

#[cfg(feature = "staged")]
impl Dispatch for unix::Staged {
    fn current_dir(&self) -> io::Result<PathBuf> {
        unix::Staged::current_dir(self)
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        unix::Staged::set_current_dir(self, path)
    }

    fn metadata(&self, path: &Path) -> io::Result<unix::Metadata> {
        unix::Staged::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<unix::Metadata> {
        unix::Staged::symlink_metadata(self, path)
    }

    fn file_name(&self, path: &Path) -> io::Result<Vec<u8>> {
        unix::Staged::file_name(self, path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        unix::Staged::read_link(self, path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        unix::Staged::canonicalize(self, path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<unix::ReadDir> {
        unix::Staged::read_dir(self, path)
    }

    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        unix::Staged::capabilities(self, path)
    }

    fn create_dir(&self, path: &Path, mode: u32) -> io::Result<()> {
        unix::Staged::create_dir(self, path, mode)
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        unix::Staged::set_mode(self, path, mode)
    }

    fn set_times(&self, path: &Path, times: unix::FileTimes) -> io::Result<()> {
        unix::Staged::set_times(self, path, times)
    }

    fn set_times_nofollow(&self, path: &Path, times: unix::FileTimes) -> io::Result<()> {
        unix::Staged::set_times_nofollow(self, path, times)
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        unix::Staged::open(self, path)
    }

    fn open_with(&self, path: &Path, options: &unix::OpenOptions) -> io::Result<File> {
        unix::Staged::open_with(self, path, options)
    }

    fn create(&self, path: &Path) -> io::Result<File> {
        unix::Staged::create(self, path)
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        unix::Staged::symlink(self, target, path)
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        unix::Staged::hard_link(self, original, path)
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        unix::Staged::copy(self, from, to)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        unix::Staged::rename(self, from, to)
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        unix::Staged::exchange(self, a, b)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        unix::Staged::remove_file(self, path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        unix::Staged::remove_dir(self, path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        unix::Staged::try_lock(self, path)
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        unix::Staged::lock(self, path)
    }

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        unix::Staged::try_lock_shared(self, path)
    }

    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        unix::Staged::lock_shared(self, path)
    }
}

#[cfg(unix)]
impl Filesystem {
    /// The filesystem that `pointer` is, without a strong reference of its
    /// own, so it is not to be dropped.
    ///
    /// # Safety
    ///
    /// `pointer` must have come from erasing a `T`, and be alive for as long
    /// as what this gives is.
    #[inline]
    pub(crate) unsafe fn view<T>(pointer: NonNull<()>) -> ManuallyDrop<Self>
    where
        T: Dispatch,
    {
        ManuallyDrop::new(Self {
            pointer,
            vtable: VTableOf::<T>::VTABLE,
        })
    }

    /// The filesystem that `pointer` is, which takes over the strong reference
    /// that it is.
    ///
    /// # Safety
    ///
    /// `pointer` must have come from erasing a `T`, and its strong reference
    /// must not be given back by anything else.
    #[inline]
    pub(crate) unsafe fn from_raw<T>(pointer: NonNull<()>) -> Self
    where
        T: Dispatch,
    {
        Self {
            pointer,
            vtable: VTableOf::<T>::VTABLE,
        }
    }
}

/// The same filesystem, given paths, which keeps what this has and calls it
/// through a vtable that turns paths into what they are made of here.
#[cfg(unix)]
impl From<Filesystem> for crate::Filesystem {
    #[inline]
    fn from(value: Filesystem) -> Self {
        let value = ManuallyDrop::new(value);
        // SAFETY: The vtable is the bridge for what the pointer is, and the
        // strong reference of `value`, which is not dropped, is taken over.
        unsafe { crate::Filesystem::from_raw(value.pointer, value.vtable.paths) }
    }
}

/// The filesystem that one given paths is.
#[cfg(unix)]
impl From<crate::Filesystem> for Filesystem {
    #[inline]
    fn from(value: crate::Filesystem) -> Self {
        value.into_native()
    }
}
