//! What the filesystems that behave like on Windows do, and how one of them is
//! erased as a [`Filesystem`].

use std::io;

use core::marker::PhantomData;

use alloc::vec::Vec;

use terrarium_core::backend::windows::{Rules, VTable};

use crate::erased;
use crate::windows;
use crate::windows::path;
use crate::windows::{Filesystem, Path, PathBuf};
use crate::{File, Lock};

/// What every filesystem that behaves like on Windows does, which
/// [`Filesystem`] erases behind a pointer and a vtable.
pub(crate) trait Dispatch: sealed::Sealed + Send + Sync + 'static {
    fn current_dir(&self) -> io::Result<PathBuf>;

    /// The current directory of a drive, by its letter in upper case, which is
    /// where a path like `C:file` starts from. That is the root of the drive
    /// if it has had no other, whether or not the drive is there.
    fn current_dir_of(&self, drive: u8) -> io::Result<PathBuf>;

    fn set_current_dir(&self, path: &Path) -> io::Result<()>;

    fn metadata(&self, path: &Path) -> io::Result<windows::Metadata>;

    fn symlink_metadata(&self, path: &Path) -> io::Result<windows::Metadata>;

    fn file_name(&self, path: &Path) -> io::Result<Vec<u16>>;

    fn read_link(&self, path: &Path) -> io::Result<PathBuf>;

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;

    fn absolute(&self, path: &Path) -> io::Result<PathBuf>;

    fn read_dir(&self, path: &Path) -> io::Result<windows::ReadDir>;

    /// Create a directory by itself.
    fn create_dir(&self, path: &Path) -> io::Result<()>;

    /// Create a directory along with those that lead to it, like
    /// [`std::fs::create_dir_all`], which every filesystem does the same way
    /// with [`Self::create_dir`].
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        create_dirs(self, path)
    }

    /// Create a directory as `builder` says, which is along with those that
    /// lead to it if it is recursive.
    fn create_dir_with(&self, path: &Path, builder: &windows::DirBuilder) -> io::Result<()> {
        builder.check()?;

        if builder.is_recursive() {
            create_dirs(self, path)
        } else {
            self.create_dir(path)
        }
    }

    fn set_permissions(&self, path: &Path, permissions: windows::Permissions) -> io::Result<()>;

    fn set_times(&self, path: &Path, times: windows::FileTimes) -> io::Result<()>;

    fn set_times_nofollow(&self, path: &Path, times: windows::FileTimes) -> io::Result<()>;

    fn open(&self, path: &Path) -> io::Result<File>;

    fn open_with(&self, path: &Path, options: &windows::OpenOptions) -> io::Result<File>;

    /// Rename something over a file, which has to work for one that can only be
    /// read as well.
    fn replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.rename(from, to)
    }

    fn create_new(&self, path: &Path) -> io::Result<File>;

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()>;

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()>;

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;

    /// Rename something if nothing is at `to`, in one step.
    fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()>;

    fn remove_file(&self, path: &Path) -> io::Result<()>;

    fn remove_dir(&self, path: &Path) -> io::Result<()>;

    /// Remove a directory along with everything in it, like
    /// [`std::fs::remove_dir_all`], with what removes one thing at a time.
    /// What is real does it on its own instead.
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        remove_all(self, path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>>;

    fn lock(&self, path: &Path) -> io::Result<Lock>;

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>>;

    fn lock_shared(&self, path: &Path) -> io::Result<Lock>;

    fn is_symlink_dir(&self, path: &Path) -> io::Result<bool>;

    fn symlink_dir(&self, target: &Path, path: &Path) -> io::Result<()>;

    fn symlink_file(&self, target: &Path, path: &Path) -> io::Result<()>;
}

/// Create a directory along with those that lead to it, the way
/// [`std::fs::create_dir_all`] does: it is created if what it is in is there,
/// and otherwise what it is in is created first, with what leads to it found
/// like [`std::path::Path::parent`] finds it on Windows. Something that is
/// there already is fine if it is a directory.
fn create_dirs<F>(fs: &F, path: &Path) -> io::Result<()>
where
    F: ?Sized + Dispatch,
{
    if path.as_wide().is_empty() {
        return Ok(());
    }

    let is_dir = || fs.metadata(path).is_ok_and(|metadata| metadata.is_dir());

    match fs.create_dir(path) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) if is_dir() => return Ok(()),
        Err(e) => return Err(e),
    }

    match path::parent(path) {
        Some(parent) => create_dirs(fs, parent)?,
        None => return Err(io::Error::other("failed to create whole tree")),
    }

    match fs.create_dir(path) {
        Ok(()) => Ok(()),
        Err(_) if is_dir() => Ok(()),
        Err(e) => Err(e),
    }
}

/// Remove a directory along with everything in it, the way
/// [`std::fs::remove_dir_all`] does on Windows: a symbolic link to a directory
/// is removed rather than what it leads to, anything else that is not a
/// directory is not removed, and what is in a directory is removed before it
/// is. What is gone already by the time it is removed is fine, below the path
/// that is given.
fn remove_all<F>(fs: &F, path: &Path) -> io::Result<()>
where
    F: ?Sized + Dispatch,
{
    let file_type = fs.symlink_metadata(path)?.file_type();

    if file_type.is_dir() {
        remove_contents(fs, path)
    } else if file_type.is_symlink_dir() {
        remove_only_read_dir(fs, path)
    } else {
        Err(io::ErrorKind::NotADirectory.into())
    }
}

/// Remove what is in a directory, and then the directory.
fn remove_contents<F>(fs: &F, path: &Path) -> io::Result<()>
where
    F: ?Sized + Dispatch,
{
    for entry in fs.read_dir(path)? {
        let entry = entry?;
        let child = entry.path();

        let result = match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => remove_contents(fs, &child),
            Ok(file_type) if file_type.is_symlink_dir() => remove_only_read_dir(fs, &child),
            Ok(..) => fs.remove_file(&child),
            Err(e) => Err(e),
        };

        match result {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }

    match remove_only_read_dir(fs, path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Remove an empty directory, or a link to one, also if it can only be read,
/// which Windows denies until it no longer is. It is again if it could not be
/// removed.
pub(crate) fn remove_only_read_dir<F>(fs: &F, path: &Path) -> io::Result<()>
where
    F: ?Sized + Dispatch,
{
    let denied = match fs.remove_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => e,
        result => return result,
    };

    let Ok(metadata) = fs.symlink_metadata(path) else {
        return Err(denied);
    };

    let only_read = metadata.permissions();

    if !only_read.readonly() {
        return Err(denied);
    }

    let mut writable = only_read;
    writable.set_readonly(false);
    fs.set_permissions(path, writable)?;

    let removed = fs.remove_dir(path);

    if removed.is_err() {
        // What is reported is why it was not removed.
        _ = fs.set_permissions(path, only_read);
    }

    removed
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
            .current_dir_of(|pointer, drive| T::current_dir_of(erased::get(pointer), drive))
            .set_current_dir(|pointer, path| T::set_current_dir(erased::get(pointer), path))
            .metadata(|pointer, path| T::metadata(erased::get(pointer), path))
            .symlink_metadata(|pointer, path| T::symlink_metadata(erased::get(pointer), path))
            .file_name(|pointer, path| T::file_name(erased::get(pointer), path))
            .read_link(|pointer, path| T::read_link(erased::get(pointer), path))
            .canonicalize(|pointer, path| T::canonicalize(erased::get(pointer), path))
            .read_dir(|pointer, path| T::read_dir(erased::get(pointer), path))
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
            .rename_new(|pointer, from, to| T::rename_new(erased::get(pointer), from, to))
            .exchange(|pointer, a, b| T::exchange(erased::get(pointer), a, b))
            .remove_file(|pointer, path| T::remove_file(erased::get(pointer), path))
            .remove_dir(|pointer, path| T::remove_dir(erased::get(pointer), path))
            .remove_dir_all(|pointer, path| T::remove_dir_all(erased::get(pointer), path))
            .try_lock(|pointer, path| T::try_lock(erased::get(pointer), path))
            .lock(|pointer, path| T::lock(erased::get(pointer), path))
            .try_lock_shared(|pointer, path| T::try_lock_shared(erased::get(pointer), path))
            .lock_shared(|pointer, path| T::lock_shared(erased::get(pointer), path))
            .is_symlink_dir(|pointer, path| T::is_symlink_dir(erased::get(pointer), path))
            .symlink_dir(|pointer, target, path| T::symlink_dir(erased::get(pointer), target, path))
            .symlink_file(|pointer, target, path| {
                T::symlink_file(erased::get(pointer), target, path)
            })
            .rules(|pointer| erased::get::<T>(pointer).rules())
            .now(|pointer| erased::get::<T>(pointer).now())
            .replace(|pointer, from, to| T::replace(erased::get(pointer), from, to))
            .absolute(|pointer, path| T::absolute(erased::get(pointer), path))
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
    fn now(&self) -> crate::windows::SystemTime {
        Filesystem::now(self)
    }
}

impl Dispatch for Filesystem {
    #[inline]
    fn current_dir(&self) -> io::Result<PathBuf> {
        Filesystem::current_dir(self)
    }

    #[inline]
    fn current_dir_of(&self, drive: u8) -> io::Result<PathBuf> {
        Filesystem::current_dir_of(self, drive)
    }

    #[inline]
    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        Filesystem::set_current_dir(self, path)
    }

    #[inline]
    fn metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        Filesystem::metadata(self, path)
    }

    #[inline]
    fn symlink_metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        Filesystem::symlink_metadata(self, path)
    }

    #[inline]
    fn file_name(&self, path: &Path) -> io::Result<Vec<u16>> {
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
    fn absolute(&self, path: &Path) -> io::Result<PathBuf> {
        Filesystem::absolute(self, path)
    }

    #[inline]
    fn read_dir(&self, path: &Path) -> io::Result<windows::ReadDir> {
        Filesystem::read_dir(self, path)
    }

    #[inline]
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        self.create_dir_with(path, &windows::DirBuilder::new())
    }

    #[inline]
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        Filesystem::create_dir_all(self, path)
    }

    #[inline]
    fn create_dir_with(&self, path: &Path, builder: &windows::DirBuilder) -> io::Result<()> {
        Filesystem::create_dir_with(self, path, builder)
    }

    #[inline]
    fn set_permissions(&self, path: &Path, permissions: windows::Permissions) -> io::Result<()> {
        Filesystem::set_permissions(self, path, permissions)
    }

    #[inline]
    fn set_times(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        Filesystem::set_times(self, path, times)
    }

    #[inline]
    fn set_times_nofollow(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        Filesystem::set_times_nofollow(self, path, times)
    }

    #[inline]
    fn open(&self, path: &Path) -> io::Result<File> {
        Filesystem::open(self, path)
    }

    #[inline]
    fn open_with(&self, path: &Path, options: &windows::OpenOptions) -> io::Result<File> {
        Filesystem::open_with(self, path, options)
    }

    #[inline]
    fn replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        Filesystem::replace(self, from, to)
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
    fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        Filesystem::rename_new(self, from, to)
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

    #[inline]
    fn is_symlink_dir(&self, path: &Path) -> io::Result<bool> {
        Filesystem::is_symlink_dir(self, path)
    }

    #[inline]
    fn symlink_dir(&self, target: &Path, path: &Path) -> io::Result<()> {
        Filesystem::symlink_dir(self, target, path)
    }

    #[inline]
    fn symlink_file(&self, target: &Path, path: &Path) -> io::Result<()> {
        Filesystem::symlink_file(self, target, path)
    }
}

#[cfg(windows)]
impl windows::Real {
    /// See [`Filesystem::current_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// # let previous = fs.current_dir()?;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.set_current_dir(path("."))?;
    /// assert_eq!(fs.metadata(w("file"))?.len(), 5);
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert!(fs.metadata(path("link"))?.is_file());
    /// assert_eq!(fs.metadata(path("link"))?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<windows::Metadata> {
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert!(fs.symlink_metadata(path("link"))?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<windows::Metadata> {
        Dispatch::symlink_metadata(self, path.as_ref())
    }

    /// See [`Filesystem::is_file`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert_eq!(fs.file_name(path("file"))?, w("file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn file_name(&self, path: impl AsRef<Path>) -> io::Result<Vec<u16>> {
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// fs.symlink(w("target"), path("link"))?;
    /// assert_eq!(fs.read_link(path("link"))?, windows::Path::new(&w("target")));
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Real::new();
    /// let current = fs.current_dir()?;
    /// assert_eq!(fs.absolute(&w("."))?, current);
    /// assert_eq!(fs.absolute(&w(r"C:\link\..\file"))?, windows::Path::new(&w(r"C:\file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn absolute(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        Dispatch::absolute(self, path.as_ref())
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let entry = fs.read_dir(path("."))?.next().unwrap()?;
    /// assert_eq!(entry.file_name(), w("file"));
    /// assert!(entry.file_type()?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<windows::ReadDir> {
        Dispatch::read_dir(self, path.as_ref())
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// let nested = windows::PathBuf::from(dir.path().join("one").join("two"));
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// let builder = windows::DirBuilder::new();
    /// fs.create_dir_with(path("dir"), &builder)?;
    /// assert!(fs.create_dir_with(path("dir"), &builder).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_with(
        &self,
        path: impl AsRef<Path>,
        builder: &windows::DirBuilder,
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let mut permissions = fs.metadata(path("file"))?.permissions();
    /// permissions.set_readonly(true);
    /// fs.set_permissions(path("file"), permissions)?;
    /// assert!(std::fs::metadata(dir.path().join("file"))?.permissions().readonly());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_permissions(
        &self,
        path: impl AsRef<Path>,
        permissions: windows::Permissions,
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
    /// use std::time::Duration;
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let time = windows::SystemTime::UNIX_EPOCH + Duration::from_secs(1);
    /// let times = windows::FileTimes::new().set_modified(time);
    /// fs.set_times(path("file"), times)?;
    /// assert_eq!(fs.metadata(path("file"))?.modified(), time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times(&self, path: impl AsRef<Path>, times: windows::FileTimes) -> io::Result<()> {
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
    /// use std::time::Duration;
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// let time = windows::SystemTime::UNIX_EPOCH + Duration::from_secs(1);
    /// let times = windows::FileTimes::new().set_modified(time);
    /// fs.set_times_nofollow(path("link"), times)?;
    /// assert_eq!(fs.symlink_metadata(path("link"))?.modified(), time);
    /// assert_ne!(fs.metadata(path("link"))?.modified(), time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times_nofollow(
        &self,
        path: impl AsRef<Path>,
        times: windows::FileTimes,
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// std::fs::write(dir.path().join("log"), b"one\n")?;
    /// fs.open_with(path("log"), windows::OpenOptions::new().append(true))?
    ///     .write_all(b"two\n")?;
    /// assert_eq!(std::fs::read(dir.path().join("log"))?, b"one\ntwo\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open_with(
        &self,
        path: impl AsRef<Path>,
        options: &windows::OpenOptions,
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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

    /// See [`Filesystem::rename_new`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::ErrorKind;
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// std::fs::write(dir.path().join("a"), b"one")?;
    /// std::fs::write(dir.path().join("b"), b"two")?;
    /// let error = fs.rename_new(path("a"), path("b")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    /// fs.rename_new(path("a"), path("c"))?;
    /// assert_eq!(std::fs::read(dir.path().join("c"))?, b"one");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename_new(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::rename_new(self, from.as_ref(), to.as_ref())
    }

    /// See [`Filesystem::exchange`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// Windows cannot do this.
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// std::fs::write(dir.path().join("a"), b"a")?;
    /// std::fs::write(dir.path().join("b"), b"bb")?;
    /// let error = fs.exchange(path("a"), path("b")).unwrap_err();
    /// assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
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
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// let one = fs.lock_shared(path("lock"))?;
    /// let two = fs.lock_shared(path("lock"))?;
    /// drop(one);
    /// assert!(fs.try_lock(path("lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        Dispatch::lock_shared(self, path.as_ref())
    }

    /// See [`Filesystem::is_symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// fs.create_dir_all(path("dir"))?;
    /// fs.symlink(path("dir"), path("link"))?;
    /// assert!(fs.is_symlink_dir(path("link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn is_symlink_dir(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        Dispatch::is_symlink_dir(self, path.as_ref())
    }

    /// See [`Filesystem::symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// fs.symlink_dir(path("missing"), path("link"))?;
    /// assert!(fs.is_symlink_dir(path("link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_dir(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_dir(self, target.as_ref(), path.as_ref())
    }

    /// See [`Filesystem::symlink_file`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real::new();
    /// fs.symlink_file(path("missing"), path("link"))?;
    /// assert!(!fs.is_symlink_dir(path("link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_file(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_file(self, target.as_ref(), path.as_ref())
    }
}

#[cfg(feature = "memory")]
impl windows::Memory {
    /// See [`Filesystem::is_symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.symlink(&w("dir"), &w(r"C:\link"))?;
    /// assert!(fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn is_symlink_dir(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        Dispatch::is_symlink_dir(self, path.as_ref())
    }

    /// See [`Filesystem::symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.symlink_dir(&w("missing"), &w(r"C:\link"))?;
    /// assert!(fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_dir(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_dir(self, target.as_ref(), path.as_ref())
    }

    /// See [`Filesystem::symlink_file`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.symlink_file(&w("dir"), &w(r"C:\link"))?;
    /// assert!(!fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_file(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_file(self, target.as_ref(), path.as_ref())
    }
}

#[cfg(feature = "staged")]
impl windows::Staged {
    /// See [`Filesystem::is_symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Staged::new(windows::Memory::new());
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.symlink(&w("dir"), &w(r"C:\link"))?;
    /// assert!(fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn is_symlink_dir(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        Dispatch::is_symlink_dir(self, path.as_ref())
    }

    /// See [`Filesystem::symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Staged::new(windows::Memory::new());
    /// fs.symlink_dir(&w("missing"), &w(r"C:\link"))?;
    /// assert!(fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_dir(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_dir(self, target.as_ref(), path.as_ref())
    }

    /// See [`Filesystem::symlink_file`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Staged::new(windows::Memory::new());
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.symlink_file(&w("dir"), &w(r"C:\link"))?;
    /// assert!(!fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_file(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_file(self, target.as_ref(), path.as_ref())
    }
}

#[cfg(feature = "memory")]
#[cfg_attr(docsrs, doc(cfg(feature = "memory")))]
impl From<windows::Memory> for Filesystem {
    #[inline]
    fn from(value: windows::Memory) -> Self {
        erase(value)
    }
}

#[cfg(feature = "staged")]
#[cfg_attr(docsrs, doc(cfg(feature = "staged")))]
impl From<windows::Staged> for Filesystem {
    #[inline]
    fn from(value: windows::Staged) -> Self {
        erase(value)
    }
}

#[cfg(windows)]
#[cfg_attr(docsrs, doc(cfg(windows)))]
impl From<windows::Real> for Filesystem {
    #[inline]
    fn from(value: windows::Real) -> Self {
        erase(value)
    }
}

pub(crate) mod sealed {
    /// What only this crate can implement.
    pub trait Sealed {
        /// What it does the way Windows does it, which what is staged on top
        /// of it does as well. What is real does all of it.
        fn rules(&self) -> terrarium_core::backend::windows::Rules {
            terrarium_core::backend::windows::Rules::new()
        }

        /// The time that a change to what is staged on top of it gets, which
        /// is the time of the system unless it is in memory.
        fn now(&self) -> crate::windows::SystemTime {
            crate::clock::now_on_windows()
        }
    }
}

#[cfg(feature = "memory")]
impl sealed::Sealed for windows::Memory {
    fn rules(&self) -> terrarium_core::backend::windows::Rules {
        self.current_rules().into()
    }

    fn now(&self) -> crate::windows::SystemTime {
        windows::Memory::clock(self).now_on_windows()
    }
}

#[cfg(feature = "memory")]
impl Dispatch for windows::Memory {
    fn set_permissions(&self, path: &Path, permissions: windows::Permissions) -> io::Result<()> {
        windows::Memory::set_permissions(self, path, permissions)
    }

    fn replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        windows::Memory::replace(self, from, to)
    }

    fn current_dir(&self) -> io::Result<PathBuf> {
        Ok(windows::Memory::current_dir(self))
    }

    fn current_dir_of(&self, drive: u8) -> io::Result<PathBuf> {
        windows::Memory::current_dir_of(self, drive)
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        windows::Memory::set_current_dir(self, path)
    }

    fn metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        windows::Memory::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        windows::Memory::symlink_metadata(self, path)
    }

    fn file_name(&self, path: &Path) -> io::Result<Vec<u16>> {
        windows::Memory::file_name(self, path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        windows::Memory::read_link(self, path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        windows::Memory::canonicalize(self, path)
    }

    fn absolute(&self, path: &Path) -> io::Result<PathBuf> {
        windows::Memory::absolute(self, path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<windows::ReadDir> {
        windows::Memory::read_dir(self, path)
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        windows::Memory::create_dir(self, path)
    }

    fn set_times(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        windows::Memory::set_times(self, path, times)
    }

    fn set_times_nofollow(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        windows::Memory::set_times_nofollow(self, path, times)
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        windows::Memory::open(self, path)
    }

    fn open_with(&self, path: &Path, options: &windows::OpenOptions) -> io::Result<File> {
        windows::Memory::open_with(self, path, options)
    }

    fn create_new(&self, path: &Path) -> io::Result<File> {
        windows::Memory::create_new(self, path)
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Memory::symlink(self, target, path)
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        windows::Memory::hard_link(self, original, path)
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        windows::Memory::copy(self, from, to)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        windows::Memory::rename(self, from, to)
    }

    fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        windows::Memory::rename_new(self, from, to)
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        windows::Memory::exchange(self, a, b)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        windows::Memory::remove_file(self, path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        windows::Memory::remove_dir(self, path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        windows::Memory::try_lock(self, path)
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        windows::Memory::lock(self, path)
    }

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        windows::Memory::try_lock_shared(self, path)
    }

    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        windows::Memory::lock_shared(self, path)
    }

    fn is_symlink_dir(&self, path: &Path) -> io::Result<bool> {
        windows::Memory::is_dir_link(self, path)
    }

    fn symlink_dir(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Memory::symlink_as(self, target, path, true)
    }

    fn symlink_file(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Memory::symlink_as(self, target, path, false)
    }
}

#[cfg(feature = "staged")]
impl sealed::Sealed for windows::Staged {
    fn rules(&self) -> terrarium_core::backend::windows::Rules {
        self.current_rules().into()
    }

    fn now(&self) -> crate::windows::SystemTime {
        self.base_now()
    }
}

#[cfg(feature = "staged")]
impl Dispatch for windows::Staged {
    fn set_permissions(&self, path: &Path, permissions: windows::Permissions) -> io::Result<()> {
        windows::Staged::set_permissions(self, path, permissions)
    }

    fn current_dir(&self) -> io::Result<PathBuf> {
        windows::Staged::current_dir(self)
    }

    fn current_dir_of(&self, drive: u8) -> io::Result<PathBuf> {
        Dispatch::current_dir_of(self.base(), drive)
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        windows::Staged::set_current_dir(self, path)
    }

    fn metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        windows::Staged::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        windows::Staged::symlink_metadata(self, path)
    }

    fn file_name(&self, path: &Path) -> io::Result<Vec<u16>> {
        windows::Staged::file_name(self, path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        windows::Staged::read_link(self, path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        windows::Staged::canonicalize(self, path)
    }

    fn absolute(&self, path: &Path) -> io::Result<PathBuf> {
        windows::Staged::absolute(self, path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<windows::ReadDir> {
        windows::Staged::read_dir(self, path)
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        windows::Staged::create_dir(self, path)
    }

    fn set_times(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        windows::Staged::set_times(self, path, times)
    }

    fn set_times_nofollow(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        windows::Staged::set_times_nofollow(self, path, times)
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        windows::Staged::open(self, path)
    }

    fn open_with(&self, path: &Path, options: &windows::OpenOptions) -> io::Result<File> {
        windows::Staged::open_with(self, path, options)
    }

    fn create_new(&self, path: &Path) -> io::Result<File> {
        windows::Staged::create_new(self, path)
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Staged::symlink(self, target, path)
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        windows::Staged::hard_link(self, original, path)
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        windows::Staged::copy(self, from, to)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        windows::Staged::rename(self, from, to)
    }

    fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        windows::Staged::rename_new(self, from, to)
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        windows::Staged::exchange(self, a, b)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        windows::Staged::remove_file(self, path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        windows::Staged::remove_dir(self, path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        windows::Staged::try_lock(self, path)
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        windows::Staged::lock(self, path)
    }

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        windows::Staged::try_lock_shared(self, path)
    }

    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        windows::Staged::lock_shared(self, path)
    }

    fn is_symlink_dir(&self, path: &Path) -> io::Result<bool> {
        windows::Staged::is_dir_link(self, path)
    }

    fn symlink_dir(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Staged::symlink_as(self, target, path, true)
    }

    fn symlink_file(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Staged::symlink_as(self, target, path, false)
    }
}
