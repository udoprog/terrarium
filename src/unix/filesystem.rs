//! What the filesystems that behave like on Unix do, and how one of them is
//! erased as a [`Filesystem`].

use std::io;

use core::marker::PhantomData;

use alloc::vec::Vec;

use terrarium_core::backend::unix::{Rules, VTable};

use crate::Capabilities;
use crate::erased;
use crate::unix;
use crate::unix::path;
use crate::unix::{Filesystem, Path, PathBuf};
use crate::{File, Lock};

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

    fn statvfs(&self, path: &Path) -> io::Result<unix::Statvfs>;

    fn statfs(&self, path: &Path) -> io::Result<unix::Statfs>;

    fn user_quota(&self, path: &Path, uid: u32) -> io::Result<unix::Dqblk>;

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
        builder.check()?;

        if builder.is_recursive() {
            create_dirs(self, path, builder.given_mode())
        } else {
            self.create_dir(path, builder.given_mode())
        }
    }

    fn set_permissions(&self, path: &Path, permissions: unix::Permissions) -> io::Result<()>;

    fn set_times(&self, path: &Path, times: unix::FileTimes) -> io::Result<()>;

    fn set_times_nofollow(&self, path: &Path, times: unix::FileTimes) -> io::Result<()>;

    fn open(&self, path: &Path) -> io::Result<File>;

    fn open_with(&self, path: &Path, options: &unix::OpenOptions) -> io::Result<File>;

    fn create_new(&self, path: &Path) -> io::Result<File>;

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
    if path::is_empty(path) {
        return Ok(());
    }

    let is_dir = || fs.metadata(path).is_ok_and(|metadata| metadata.is_dir());

    match fs.create_dir(path, mode) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) if is_dir() => return Ok(()),
        Err(e) => return Err(e),
    }

    match path::parent(path) {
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
    if fs.symlink_metadata(path)?.is_symlink() {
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

/// The vtable of a `T`, of which there is only the one.
struct VTableOf<T> {
    _value: PhantomData<T>,
}

impl<T> VTableOf<T>
where
    T: Dispatch,
{
    // SAFETY: Each entry is only called with a pointer that came from erasing
    // a `T`, whose strong reference is kept until `drop` is called with it, and
    // which can be used from any thread and several at once, as `Dispatch`
    // says.
    const VTABLE: &'static VTable = &unsafe {
        VTable::builder(erased::clone::<T>, erased::drop::<T>)
            .current_dir(|pointer| T::current_dir(erased::get(pointer)))
            .set_current_dir(|pointer, path| T::set_current_dir(erased::get(pointer), path))
            .metadata(|pointer, path| T::metadata(erased::get(pointer), path))
            .symlink_metadata(|pointer, path| T::symlink_metadata(erased::get(pointer), path))
            .file_name(|pointer, path| T::file_name(erased::get(pointer), path))
            .read_link(|pointer, path| T::read_link(erased::get(pointer), path))
            .canonicalize(|pointer, path| T::canonicalize(erased::get(pointer), path))
            .read_dir(|pointer, path| T::read_dir(erased::get(pointer), path))
            .capabilities(|pointer, path| T::capabilities(erased::get(pointer), path))
            .statvfs(|pointer, path| T::statvfs(erased::get(pointer), path))
            .statfs(|pointer, path| T::statfs(erased::get(pointer), path))
            .user_quota(|pointer, path, uid| T::user_quota(erased::get(pointer), path, uid))
            .create_dir_with(|pointer, path, builder| {
                T::create_dir_with(erased::get(pointer), path, builder)
            })
            .set_permissions(|pointer, path, permissions| {
                T::set_permissions(erased::get(pointer), path, permissions)
            })
            .set_times(|pointer, path, times| T::set_times(erased::get(pointer), path, times))
            .set_times_nofollow(|pointer, path, times| {
                T::set_times_nofollow(erased::get(pointer), path, times)
            })
            .open(|pointer, path| T::open(erased::get(pointer), path))
            .open_with(|pointer, path, options| T::open_with(erased::get(pointer), path, options))
            .create_new(|pointer, path| T::create_new(erased::get(pointer), path))
            .symlink(|pointer, target, path| T::symlink(erased::get(pointer), target, path))
            .hard_link(|pointer, original, path| T::hard_link(erased::get(pointer), original, path))
            .copy(|pointer, from, to| T::copy(erased::get(pointer), from, to))
            .rename(|pointer, from, to| T::rename(erased::get(pointer), from, to))
            .exchange(|pointer, a, b| T::exchange(erased::get(pointer), a, b))
            .remove_file(|pointer, path| T::remove_file(erased::get(pointer), path))
            .remove_dir(|pointer, path| T::remove_dir(erased::get(pointer), path))
            .remove_dir_all(|pointer, path| T::remove_dir_all(erased::get(pointer), path))
            .try_lock(|pointer, path| T::try_lock(erased::get(pointer), path))
            .lock(|pointer, path| T::lock(erased::get(pointer), path))
            .try_lock_shared(|pointer, path| T::try_lock_shared(erased::get(pointer), path))
            .lock_shared(|pointer, path| T::lock_shared(erased::get(pointer), path))
            .rules(|pointer| erased::get::<T>(pointer).rules())
            .now(|pointer| erased::get::<T>(pointer).now())
            .build()
    };
}

/// Erase `value` behind a pointer and the vtable for `T`.
pub(crate) fn erase<T>(value: T) -> Filesystem
where
    T: Dispatch,
{
    // SAFETY: The vtable is the one for what is erased, whose strong reference
    // is given up here.
    unsafe { Filesystem::from_raw(erased::into_raw(value), VTableOf::<T>::VTABLE) }
}

impl sealed::Sealed for Filesystem {
    #[inline]
    fn rules(&self) -> Rules {
        Filesystem::rules(self)
    }

    #[inline]
    fn now(&self) -> crate::unix::SystemTime {
        Filesystem::now(self)
    }
}

impl Dispatch for Filesystem {
    #[inline]
    fn current_dir(&self) -> io::Result<PathBuf> {
        Filesystem::current_dir(self)
    }

    #[inline]
    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        Filesystem::set_current_dir(self, path)
    }

    #[inline]
    fn metadata(&self, path: &Path) -> io::Result<unix::Metadata> {
        Filesystem::metadata(self, path)
    }

    #[inline]
    fn symlink_metadata(&self, path: &Path) -> io::Result<unix::Metadata> {
        Filesystem::symlink_metadata(self, path)
    }

    #[inline]
    fn file_name(&self, path: &Path) -> io::Result<Vec<u8>> {
        Filesystem::file_name(self, path)
    }

    #[inline]
    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        Filesystem::read_link(self, path)
    }

    #[inline]
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Filesystem::canonicalize(self, path)
    }

    #[inline]
    fn read_dir(&self, path: &Path) -> io::Result<unix::ReadDir> {
        Filesystem::read_dir(self, path)
    }

    #[inline]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        Filesystem::capabilities(self, path)
    }

    #[inline]
    fn statvfs(&self, path: &Path) -> io::Result<unix::Statvfs> {
        Filesystem::statvfs(self, path)
    }

    #[inline]
    fn statfs(&self, path: &Path) -> io::Result<unix::Statfs> {
        Filesystem::statfs(self, path)
    }

    #[inline]
    fn user_quota(&self, path: &Path, uid: u32) -> io::Result<unix::Dqblk> {
        Filesystem::user_quota(self, path, uid)
    }

    #[inline]
    fn create_dir(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.create_dir_with(path, unix::DirBuilder::new().mode(mode))
    }

    #[inline]
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        Filesystem::create_dir_all(self, path)
    }

    #[inline]
    fn create_dir_with(&self, path: &Path, builder: &unix::DirBuilder) -> io::Result<()> {
        Filesystem::create_dir_with(self, path, builder)
    }

    #[inline]
    fn set_permissions(&self, path: &Path, permissions: unix::Permissions) -> io::Result<()> {
        Filesystem::set_permissions(self, path, permissions)
    }

    #[inline]
    fn set_times(&self, path: &Path, times: unix::FileTimes) -> io::Result<()> {
        Filesystem::set_times(self, path, times)
    }

    #[inline]
    fn set_times_nofollow(&self, path: &Path, times: unix::FileTimes) -> io::Result<()> {
        Filesystem::set_times_nofollow(self, path, times)
    }

    #[inline]
    fn open(&self, path: &Path) -> io::Result<File> {
        Filesystem::open(self, path)
    }

    #[inline]
    fn open_with(&self, path: &Path, options: &unix::OpenOptions) -> io::Result<File> {
        Filesystem::open_with(self, path, options)
    }

    #[inline]
    fn create_new(&self, path: &Path) -> io::Result<File> {
        Filesystem::create_new(self, path)
    }

    #[inline]
    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        Filesystem::symlink(self, target, path)
    }

    #[inline]
    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        Filesystem::hard_link(self, original, path)
    }

    #[inline]
    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        Filesystem::copy(self, from, to)
    }

    #[inline]
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        Filesystem::rename(self, from, to)
    }

    #[inline]
    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        Filesystem::exchange(self, a, b)
    }

    #[inline]
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        Filesystem::remove_file(self, path)
    }

    #[inline]
    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        Filesystem::remove_dir(self, path)
    }

    #[inline]
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        Filesystem::remove_dir_all(self, path)
    }

    #[inline]
    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        Filesystem::try_lock(self, path)
    }

    #[inline]
    fn lock(&self, path: &Path) -> io::Result<Lock> {
        Filesystem::lock(self, path)
    }

    #[inline]
    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        Filesystem::try_lock_shared(self, path)
    }

    #[inline]
    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        Filesystem::lock_shared(self, path)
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert!(fs.metadata(path("link"))?.is_file());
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
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert!(fs.symlink_metadata(path("link"))?.is_symlink());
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
    /// let fs = unix::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert!(fs.is_file(path("link")));
    /// assert!(!fs.is_file(path("missing")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_file(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok_and(|metadata| metadata.is_file())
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
    /// let fs = unix::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.create_dir_all(path("dir"))?;
    /// assert!(fs.is_dir(path("dir")));
    /// assert!(!fs.is_dir(path("file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_dir(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok_and(|metadata| metadata.is_dir())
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
    /// let fs = unix::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("missing"), path("link"))?;
    /// assert!(fs.is_symlink(path("link")));
    /// assert!(!fs.is_symlink(path("file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_symlink(&self, path: impl AsRef<Path>) -> bool {
        self.symlink_metadata(path)
            .is_ok_and(|metadata| metadata.is_symlink())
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
    /// fs.create_dir_all(path("dir"))?;
    /// fs.symlink(path("dir"), path("link"))?;
    /// assert_eq!(fs.canonicalize(path("link"))?, fs.canonicalize(path("dir"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        Dispatch::canonicalize(self, path.as_ref())
    }

    /// See [`Filesystem::absolute`].
    ///
    /// # Errors
    ///
    /// Returns an error if the path is empty, or if the filesystem operation
    /// cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Real::new();
    /// let current = fs.current_dir()?;
    /// assert_eq!(fs.absolute(b".")?, current);
    /// assert_eq!(fs.absolute(b"/link/../file")?, unix::Path::new("/link/../file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn absolute(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        terrarium_core::backend::unix::absolute(path.as_ref(), || self.current_dir())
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
    /// std::fs::write(dir.path().join("program"), b"binary")?;
    /// assert!(fs.capabilities(path("program"))?.is_empty());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn capabilities(&self, path: impl AsRef<Path>) -> io::Result<Capabilities> {
        Dispatch::capabilities(self, path.as_ref())
    }

    /// See [`Filesystem::statvfs`].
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
    /// let fs = unix::Real::new();
    /// let stat = fs.statvfs(b"/")?;
    /// assert!(stat.frsize() > 0);
    /// assert!(stat.bfree() <= stat.blocks());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn statvfs(&self, path: impl AsRef<Path>) -> io::Result<unix::Statvfs> {
        Dispatch::statvfs(self, path.as_ref())
    }

    /// See [`Filesystem::statfs`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    #[cfg_attr(target_os = "linux", doc = "```")]
    #[cfg_attr(not(target_os = "linux"), doc = "```ignore (needs linux)")]
    /// use terrarium::unix;
    ///
    /// const PROC_SUPER_MAGIC: u64 = 0x9fa0;
    ///
    /// let fs = unix::Real::new();
    /// assert_eq!(fs.statfs(b"/proc")?.f_type(), PROC_SUPER_MAGIC);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn statfs(&self, path: impl AsRef<Path>) -> io::Result<unix::Statfs> {
        Dispatch::statfs(self, path.as_ref())
    }

    /// See [`Filesystem::user_quota`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    #[cfg_attr(target_os = "linux", doc = "```no_run")]
    #[cfg_attr(not(target_os = "linux"), doc = "```ignore (needs linux)")]
    /// use terrarium::unix;
    ///
    /// let fs = unix::Real::new();
    /// let quota = fs.user_quota(b"/home", 1000)?;
    /// println!("{} bytes used", quota.dqb_curspace());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn user_quota(&self, path: impl AsRef<Path>, uid: u32) -> io::Result<unix::Dqblk> {
        Dispatch::user_quota(self, path.as_ref(), uid)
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
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| unix::PathBuf::from(dir.path().join(name));
    /// let fs = unix::Real::new();
    /// let nested = unix::PathBuf::from(dir.path().join("one").join("two"));
    /// fs.create_dir_all(&nested)?;
    /// assert!(fs.metadata(&nested)?.is_dir());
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
    /// let fs = unix::Real::new();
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

    /// See [`Filesystem::set_permissions`].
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
    /// let fs = unix::Real::new();
    /// fs.create_dir_all(path("dir"))?;
    /// fs.set_permissions(path("dir"), unix::Permissions::from_mode(0o700))?;
    /// assert_eq!(fs.metadata(path("dir"))?.permissions().mode(), 0o700);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_permissions(
        &self,
        path: impl AsRef<Path>,
        permissions: unix::Permissions,
    ) -> io::Result<()> {
        Dispatch::set_permissions(self, path.as_ref(), permissions)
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
    /// let fs = unix::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let time = unix::SystemTime::from_secs(1);
    /// let times = unix::FileTimes::new().set_modified(time);
    /// fs.set_times(path("file"), times)?;
    /// assert_eq!(fs.metadata(path("file"))?.modified(), time);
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
    /// let fs = unix::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// let time = unix::SystemTime::from_secs(1);
    /// let times = unix::FileTimes::new().set_modified(time);
    /// fs.set_times_nofollow(path("link"), times)?;
    /// assert_eq!(fs.symlink_metadata(path("link"))?.modified(), time);
    /// assert_ne!(fs.metadata(path("link"))?.modified(), time);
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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

    /// See [`Filesystem::create_new`].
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
    /// let fs = unix::Real::new();
    /// fs.create_new(path("file"))?.write_all(b"hello")?;
    /// assert_eq!(std::fs::read(dir.path().join("file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_new(&self, path: impl AsRef<Path>) -> io::Result<File> {
        Dispatch::create_new(self, path.as_ref())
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
    /// let fs = unix::Real::new();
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
#[cfg_attr(docsrs, doc(cfg(feature = "memory")))]
impl From<unix::Memory> for Filesystem {
    #[inline]
    fn from(value: unix::Memory) -> Self {
        erase(value)
    }
}

#[cfg(feature = "staged")]
#[cfg_attr(docsrs, doc(cfg(feature = "staged")))]
impl From<unix::Staged> for Filesystem {
    #[inline]
    fn from(value: unix::Staged) -> Self {
        erase(value)
    }
}

#[cfg(unix)]
#[cfg_attr(docsrs, doc(cfg(unix)))]
impl From<unix::Real> for Filesystem {
    #[inline]
    fn from(value: unix::Real) -> Self {
        erase(value)
    }
}

pub(crate) mod sealed {
    /// What only this crate can implement.
    pub trait Sealed {
        /// How it treats what platforms differ on, like whether names in a
        /// directory that differ only by case are the same name, as on macOS.
        fn rules(&self) -> terrarium_core::backend::unix::Rules;

        /// The time that a change to what is staged on top of it gets, which
        /// is the time of the system unless it is in memory.
        fn now(&self) -> crate::unix::SystemTime {
            crate::clock::now()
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

    fn statvfs(&self, path: &Path) -> io::Result<unix::Statvfs> {
        unix::Memory::statvfs(self, path)
    }

    fn statfs(&self, path: &Path) -> io::Result<unix::Statfs> {
        unix::Memory::statfs(self, path)
    }

    fn user_quota(&self, path: &Path, uid: u32) -> io::Result<unix::Dqblk> {
        unix::Memory::user_quota(self, path, uid)
    }

    fn create_dir(&self, path: &Path, mode: u32) -> io::Result<()> {
        unix::Memory::create_dir(self, path, mode)
    }

    fn set_permissions(&self, path: &Path, permissions: unix::Permissions) -> io::Result<()> {
        unix::Memory::set_permissions(self, path, permissions)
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

    fn create_new(&self, path: &Path) -> io::Result<File> {
        unix::Memory::create_new(self, path)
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

    fn statvfs(&self, path: &Path) -> io::Result<unix::Statvfs> {
        unix::Staged::statvfs(self, path)
    }

    fn statfs(&self, path: &Path) -> io::Result<unix::Statfs> {
        unix::Staged::statfs(self, path)
    }

    fn user_quota(&self, path: &Path, uid: u32) -> io::Result<unix::Dqblk> {
        unix::Staged::user_quota(self, path, uid)
    }

    fn create_dir(&self, path: &Path, mode: u32) -> io::Result<()> {
        unix::Staged::create_dir(self, path, mode)
    }

    fn set_permissions(&self, path: &Path, permissions: unix::Permissions) -> io::Result<()> {
        unix::Staged::set_permissions(self, path, permissions)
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

    fn create_new(&self, path: &Path) -> io::Result<File> {
        unix::Staged::create_new(self, path)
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
