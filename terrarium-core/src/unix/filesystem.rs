//! The filesystem that behaves like one on Unix.

use std::io;

use core::fmt;
use core::ptr::NonNull;

use alloc::vec::Vec;

use crate::Capabilities;
use crate::unix;
use crate::unix::SystemTime;
use crate::unix::path;
use crate::unix::rules::Rules;
use crate::unix::vtable::VTable;
use crate::unix::{DiskQuota, Path, PathBuf, StatFs, StatVfs};
use crate::vtable::call;
use crate::{File, Lock};

/// A filesystem that behaves like one on Unix, whose paths are bytes.
///
/// Everything here blocks, so it is to be used from a thread where that is
/// fine. Unless mentioned, symbolic links are followed everywhere except for
/// in the last name of a path.
///
/// It owns whichever of [`Memory`], [`Staged`] or [`Real`] it was
/// made from, which each turn into one with `From`, and clones of it are the
/// same filesystem. [`Real`] is only there on Unix.
///
/// [`Memory`]: https://docs.rs/terrarium/latest/terrarium/unix/struct.Memory.html
/// [`Real`]: https://docs.rs/terrarium/latest/terrarium/unix/struct.Real.html
/// [`Staged`]: https://docs.rs/terrarium/latest/terrarium/unix/struct.Staged.html
///
/// # Examples
///
/// ```
/// use terrarium::unix;
///
/// fn make(fs: &unix::Filesystem) -> std::io::Result<bool> {
///     fs.create_dir_all("/dir")?;
///     Ok(fs.metadata("/dir")?.is_dir())
/// }
///
/// let base = unix::Memory::new();
/// assert!(make(&unix::Staged::new(base.clone()).into())?);
/// assert!(base.metadata("/dir").is_err());
/// assert!(make(&base.into())?);
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct Filesystem {
    pointer: NonNull<()>,
    vtable: &'static VTable,
}

impl Filesystem {
    /// The filesystem that `pointer` and `vtable` are, which takes over the
    /// reference that `pointer` is.
    ///
    /// # Safety
    ///
    /// `vtable` must be for what `pointer` is to, see [`VTable::builder`], and
    /// its reference must not be given back by anything else.
    #[doc(hidden)]
    #[must_use]
    pub const unsafe fn from_raw(pointer: NonNull<()>, vtable: &'static VTable) -> Self {
        Self { pointer, vtable }
    }

    /// How it treats what platforms differ on.
    #[doc(hidden)]
    #[must_use]
    pub fn rules(&self) -> Rules {
        call!(self.rules())
    }

    /// The time that a change gets.
    #[doc(hidden)]
    #[must_use]
    pub fn now(&self) -> SystemTime {
        call!(self.now())
    }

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
        call!(self.current_dir())
    }

    /// Change the current directory.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::NotADirectory`] if it is not a directory. It can fail
    /// for other reasons as well.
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
        let path = path.as_ref();
        call!(self.set_current_dir(path))
    }

    /// What is known about what a path leads to, following symbolic links.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, or if it is a
    /// symbolic link that leads to nothing. It can fail for other reasons as
    /// well.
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
    /// assert!(fs.metadata(b"/link")?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<unix::Metadata> {
        let path = path.as_ref();
        call!(self.metadata(path))
    }

    /// What is known about what is at a path, which is not followed if it is a
    /// symbolic link.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
    /// other reasons as well.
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
    /// assert!(fs.symlink_metadata(b"/link")?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<unix::Metadata> {
        let path = path.as_ref();
        call!(self.symlink_metadata(path))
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
        self.metadata(path).is_ok_and(|metadata| metadata.is_file())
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
        self.metadata(path).is_ok_and(|metadata| metadata.is_dir())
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
            .is_ok_and(|metadata| metadata.is_symlink())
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
        let path = path.as_ref();
        call!(self.file_name(path))
    }

    /// Where a symbolic link leads.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::InvalidInput`] if it is not a symbolic link. It can
    /// fail for other reasons as well.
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
        let path = path.as_ref();
        call!(self.read_link(path))
    }

    /// Where a path leads, from the root and without symbolic links.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
    /// other reasons as well.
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
        let path = path.as_ref();
        call!(self.canonicalize(path))
    }

    /// A path from the root, like [`std::path::absolute`] on Unix, which goes by
    /// what the path says and the current directory rather than by what is there.
    /// So symbolic links stay in it, as does `..`, since that goes up from where
    /// a link leads.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::InvalidInput`] if the path is empty. It also fails if
    /// the current directory is needed and can't be had.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// fs.create_dir_all(b"/dir")?;
    /// fs.set_current_dir(b"/dir")?;
    /// assert_eq!(fs.absolute(b"./link//../file")?, unix::Path::new("/dir/link/../file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn absolute(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        path::absolute(path.as_ref(), || self.current_dir())
    }

    /// Iterate over the name and kind of everything in a directory.
    ///
    /// Reading individual entries can fail after the directory is opened.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::NotADirectory`] if it is not a directory. It can fail
    /// for other reasons as well.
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
        let path = path.as_ref();
        call!(self.read_dir(path))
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
        let path = path.as_ref();
        call!(self.capabilities(path))
    }

    /// How much room there is on the filesystem that a path is on, following
    /// symbolic links, which is `statvfs` in C.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::Unsupported`] if the filesystem can't do this. It can
    /// fail for other reasons as well.
    ///
    /// # Examples
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Real::new());
    /// let stat = fs.statvfs(b"/")?;
    /// assert!(stat.fragment_size() > 0);
    /// assert!(stat.blocks_free() <= stat.blocks());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn statvfs(&self, path: impl AsRef<Path>) -> io::Result<StatVfs> {
        let Some(statvfs) = self.vtable.statvfs else {
            return Err(io::ErrorKind::Unsupported.into());
        };

        // SAFETY: The vtable is for what the pointer is to, which is kept alive
        // for as long as this is.
        unsafe { statvfs(self.pointer, path.as_ref()) }
    }

    /// What is known about the filesystem that a path is on, following symbolic
    /// links, which is `statfs` in C on Linux.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::Unsupported`] if the filesystem can't do this, which
    /// what is real only can on Linux. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    #[cfg_attr(target_os = "linux", doc = "```")]
    #[cfg_attr(not(target_os = "linux"), doc = "```ignore (needs linux)")]
    /// use terrarium::unix;
    ///
    /// const PROC_SUPER_MAGIC: u64 = 0x9fa0;
    ///
    /// let fs = unix::Filesystem::from(unix::Real::new());
    /// assert_eq!(fs.statfs(b"/proc")?.fs_type(), PROC_SUPER_MAGIC);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn statfs(&self, path: impl AsRef<Path>) -> io::Result<StatFs> {
        let Some(statfs) = self.vtable.statfs else {
            return Err(io::ErrorKind::Unsupported.into());
        };

        // SAFETY: The vtable is for what the pointer is to, which is kept alive
        // for as long as this is.
        unsafe { statfs(self.pointer, path.as_ref()) }
    }

    /// The quota that a user has on the filesystem that a path is on, following
    /// symbolic links, which is `quotactl_fd` in C on Linux with `Q_GETQUOTA` and
    /// `USRQUOTA`.
    ///
    /// # Errors
    ///
    /// Having no quota is an error, which is the one of the operating system:
    /// `ESRCH` if the filesystem has none for users, and `ENOSYS` if it can't
    /// have any or the kernel is older than 5.14.
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::Unsupported`] if the filesystem can't do this, which
    /// what is real only can on Linux. It can fail for other reasons as well,
    /// such as when asking for the quota of another user.
    ///
    /// # Examples
    ///
    #[cfg_attr(target_os = "linux", doc = "```no_run")]
    #[cfg_attr(not(target_os = "linux"), doc = "```ignore (needs linux)")]
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Real::new());
    /// let quota = fs.user_quota(b"/home", 1000)?;
    /// println!("{} bytes used", quota.used());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn user_quota(&self, path: impl AsRef<Path>, uid: u32) -> io::Result<DiskQuota> {
        let Some(user_quota) = self.vtable.user_quota else {
            return Err(io::ErrorKind::Unsupported.into());
        };

        // SAFETY: The vtable is for what the pointer is to, which is kept alive
        // for as long as this is.
        unsafe { user_quota(self.pointer, path.as_ref(), uid) }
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
    /// With [`io::ErrorKind::AlreadyExists`] if something is there that is not
    /// a directory. Those that were made before something went wrong are left.
    /// It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// fs.create_dir_all(b"/a/b")?;
    /// assert!(fs.metadata(b"/a/b")?.is_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.create_dir_with(path, unix::DirBuilder::new().recursive(true))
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
    /// assert_eq!(fs.metadata(b"/a/b")?.permissions().mode(), 0o700);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_with(
        &self,
        path: impl AsRef<Path>,
        builder: &unix::DirBuilder,
    ) -> io::Result<()> {
        let path = path.as_ref();
        call!(self.create_dir_with(path, builder))
    }

    /// Set what may be done with what a path leads to, following symbolic
    /// links, like [`std::fs::set_permissions`].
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
    /// fs.set_permissions(b"/dir", unix::Permissions::from_mode(0o700))?;
    /// assert_eq!(fs.metadata(b"/dir")?.permissions().mode(), 0o700);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_permissions(
        &self,
        path: impl AsRef<Path>,
        permissions: unix::Permissions,
    ) -> io::Result<()> {
        let path = path.as_ref();
        call!(self.set_permissions(path, permissions))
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
    /// let time = unix::SystemTime::from_secs(1);
    /// let times = unix::FileTimes::new().set_modified(time);
    /// fs.set_times(b"/file", times)?;
    /// assert_eq!(fs.metadata(b"/file")?.modified(), time);
    ///
    /// let created = unix::FileTimes::new().set_created(unix::SystemTime::UNIX_EPOCH);
    /// assert!(fs.set_times(b"/file", created).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times(&self, path: impl AsRef<Path>, times: unix::FileTimes) -> io::Result<()> {
        let path = path.as_ref();
        call!(self.set_times(path, times))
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
    /// let time = unix::SystemTime::from_secs(1);
    /// let times = unix::FileTimes::new().set_modified(time);
    /// fs.set_times_nofollow(b"/link", times)?;
    /// assert_eq!(fs.symlink_metadata(b"/link")?.modified(), time);
    /// assert_ne!(fs.metadata(b"/link")?.modified(), time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times_nofollow(
        &self,
        path: impl AsRef<Path>,
        times: unix::FileTimes,
    ) -> io::Result<()> {
        let path = path.as_ref();
        call!(self.set_times_nofollow(path, times))
    }

    /// Open a file to read it. A directory can be opened too, which can be
    /// synced but not read.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
    /// other reasons as well.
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
        let path = path.as_ref();
        call!(self.open(path))
    }

    /// Open a file as `options` say, see [`unix::OpenOptions`].
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there and the options do
    /// not make it, [`io::ErrorKind::AlreadyExists`] if something is there and
    /// they only make a new one, and [`io::ErrorKind::InvalidInput`] if they
    /// make no sense, see [`OpenOptions`]. It can fail for other reasons as
    /// well.
    ///
    /// [`OpenOptions`]: crate::unix::OpenOptions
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
        let path = path.as_ref();
        call!(self.open_with(path, options))
    }

    /// Create a file to write to, which nothing can be at already, with
    /// `0o666` less what the umask takes away.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if something is there, and
    /// [`io::ErrorKind::NotFound`] if the directory that it is to be in is
    /// not. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    /// use std::io::Write;
    ///
    /// let fs = unix::Filesystem::from(unix::Memory::new());
    /// fs.create_new(b"/file")?.write_all(b"hello")?;
    /// assert_eq!(fs.metadata(b"/file")?.len(), 5);
    /// assert!(fs.create_new(b"/file").is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_new(&self, path: impl AsRef<Path>) -> io::Result<File> {
        let path = path.as_ref();
        call!(self.create_new(path))
    }

    /// Make a symbolic link at `path` that leads to `target`.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if something is at `path`, and
    /// [`io::ErrorKind::NotFound`] if the directory that it is to be in is not
    /// there. It can fail for other reasons as well.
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
        let target = target.as_ref();
        let path = path.as_ref();
        call!(self.symlink(target, path))
    }

    /// Give what is at `original` another name, which is `path`.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is at `original`, and
    /// [`io::ErrorKind::AlreadyExists`] if something is at `path`. It can fail
    /// for other reasons as well.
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
        let original = original.as_ref();
        let path = path.as_ref();
        call!(self.hard_link(original, path))
    }

    /// Copy a file to where nothing is.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is at `from`, and
    /// [`io::ErrorKind::AlreadyExists`] if something is at `to`, which is
    /// never replaced. It can fail for other reasons as well.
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
        let from = from.as_ref();
        let to = to.as_ref();
        call!(self.copy(from, to))
    }

    /// Move what is at `from` to `to`.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is at `from`, and
    /// [`io::ErrorKind::DirectoryNotEmpty`] if both are directories and there
    /// is something in the one at `to`. It can fail for other reasons as well.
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
        let from = from.as_ref();
        let to = to.as_ref();
        call!(self.rename(from, to))
    }

    /// Exchange what is at two paths at once, which only some filesystems can
    /// do.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is at one of them, and
    /// [`io::ErrorKind::Unsupported`] where this can't be done. It can fail
    /// for other reasons as well.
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
        let a = a.as_ref();
        let b = b.as_ref();
        call!(self.exchange(a, b))
    }

    /// Remove something that is not a directory.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
    /// other reasons as well.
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
        let path = path.as_ref();
        call!(self.remove_file(path))
    }

    /// Remove a directory that is empty.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there,
    /// [`io::ErrorKind::NotADirectory`] if it is not a directory, and
    /// [`io::ErrorKind::DirectoryNotEmpty`] if there is something in it. It
    /// can fail for other reasons as well.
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
        let path = path.as_ref();
        call!(self.remove_dir(path))
    }

    /// Remove a directory along with everything in it.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. What was removed
    /// before something went wrong stays removed. It can fail for other
    /// reasons as well.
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
        let path = path.as_ref();
        call!(self.remove_dir_all(path))
    }

    /// Lock a file, which is made if it is not there, unless something else
    /// holds it.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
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
        let path = path.as_ref();
        call!(self.try_lock(path))
    }

    /// Lock a file, which is made if it is not there, waiting until nothing
    /// else holds it.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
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
        let path = path.as_ref();
        call!(self.lock(path))
    }

    /// Share a lock on a file, which is made if it is not there, unless something
    /// holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// This needs permission to both read and write the file.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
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
        let path = path.as_ref();
        call!(self.try_lock_shared(path))
    }

    /// Share a lock on a file, which is made if it is not there, waiting until
    /// nothing holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// This needs permission to both read and write the file.
    ///
    /// The system on macOS lets those that wait at the same time have it one after
    /// the other, each once the one before it has let go, although they could share
    /// it.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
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
        let path = path.as_ref();
        call!(self.lock_shared(path))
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

impl fmt::Debug for Filesystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Filesystem").finish_non_exhaustive()
    }
}

// SAFETY: What makes a vtable promises that it works from any thread, and from
// several at once.
unsafe impl Send for Filesystem {}
// SAFETY: See above.
unsafe impl Sync for Filesystem {}
