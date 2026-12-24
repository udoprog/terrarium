//! The filesystem of the operating system: `unix::Real` and `windows::Real`,
//! which are given paths made of what they are made of there, and [`Real`],
//! which is the one for this platform with paths.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use alloc::string::String;
use alloc::vec::Vec;

use terrarium_core::backend::AnyPermissions;
#[cfg(unix)]
use terrarium_core::backend::unix::Sealed;

#[cfg(unix)]
use crate::Capabilities;
use crate::metadata::{Stat, found};
use crate::native::{self, NativeReal};
#[cfg(unix)]
use crate::unix::FilesystemExt;
use crate::{DirBuilder, File, FileTimes, Lock, Metadata, OpenOptions, Permissions, ReadDir};

/// What is known about a file of the operating system, the way that the
/// filesystems go by, which is what [`NativeReal`] says about its path.
pub(crate) fn file_metadata(file: &std::fs::File) -> io::Result<Stat> {
    #[cfg(unix)]
    return crate::unix::real::file_metadata(file).map(Stat::from);
    #[cfg(windows)]
    return crate::windows::real::file_metadata(file).map(Stat::from);
}

/// Set what may be done with a file of the operating system that is open.
pub(crate) fn set_permissions(file: &std::fs::File, permissions: AnyPermissions) -> io::Result<()> {
    #[cfg(unix)]
    return crate::unix::real::set_file_permissions(file, permissions);
    #[cfg(windows)]
    return crate::windows::real::set_file_permissions(file, permissions.on_windows());
}

/// Read a file of the operating system from `offset`, as the platform does.
pub(crate) fn read_at(file: &std::fs::File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buf, offset);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buf, offset);
}

/// The filesystem of the operating system, with paths.
///
/// This is `unix::Real` on Unix and `windows::Real` on Windows, given what paths
/// are made of there, which is never lost along the way.
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use terrarium::Real;
///
/// let dir = tempfile::tempdir()?;
/// let path = dir.path().join("file");
/// let fs = Real::new();
/// fs.create_new(&path)?.write_all(b"hello")?;
/// assert_eq!(fs.read(&path)?, b"hello");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct Real {
    _private: (),
}

impl Real {
    /// Make the filesystem of the operating system.
    #[inline]
    #[must_use]
    pub const fn new() -> Self {
        Self { _private: () }
    }

    /// See [`Filesystem::current_dir`](crate::Filesystem::current_dir).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let fs = Real::new();
    /// assert_eq!(fs.current_dir()?, std::env::current_dir()?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn current_dir(&self) -> io::Result<PathBuf> {
        NativeReal::new().current_dir().map(PathBuf::from)
    }

    /// See [`Filesystem::set_current_dir`](crate::Filesystem::set_current_dir).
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
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// # let previous = fs.current_dir()?;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.set_current_dir(dir.path())?;
    /// assert_eq!(fs.read("file")?, b"hello");
    /// # fs.set_current_dir(previous)?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_current_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        NativeReal::new().set_current_dir(&*native::path(path.as_ref()))
    }

    /// See [`Filesystem::metadata`](crate::Filesystem::metadata).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert!(fs.metadata(dir.path().join("file"))?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<Metadata> {
        NativeReal::new()
            .metadata(&*native::path(path.as_ref()))
            .map(Metadata::from_native)
    }

    /// See [`Filesystem::symlink_metadata`](crate::Filesystem::symlink_metadata).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(dir.path().join("file"), dir.path().join("link"))?;
    /// assert!(fs.metadata(dir.path().join("link"))?.is_file());
    /// assert!(fs.symlink_metadata(dir.path().join("link"))?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<Metadata> {
        NativeReal::new()
            .symlink_metadata(&*native::path(path.as_ref()))
            .map(Metadata::from_native)
    }

    /// See [`Filesystem::is_file`](crate::Filesystem::is_file).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink("file", dir.path().join("link"))?;
    /// assert!(fs.is_file(dir.path().join("link")));
    /// assert!(!fs.is_file(dir.path().join("missing")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_file(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok_and(|metadata| metadata.is_file())
    }

    /// See [`Filesystem::is_dir`](crate::Filesystem::is_dir).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.create_dir_all(dir.path().join("dir"))?;
    /// assert!(fs.is_dir(dir.path().join("dir")));
    /// assert!(!fs.is_dir(dir.path().join("file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_dir(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok_and(|metadata| metadata.is_dir())
    }

    /// See [`Filesystem::is_symlink`](crate::Filesystem::is_symlink).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink("missing", dir.path().join("link"))?;
    /// assert!(fs.is_symlink(dir.path().join("link")));
    /// assert!(!fs.is_symlink(dir.path().join("file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_symlink(&self, path: impl AsRef<Path>) -> bool {
        self.symlink_metadata(path)
            .is_ok_and(|metadata| metadata.is_symlink())
    }

    /// See [`Filesystem::exists`](crate::Filesystem::exists).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink("missing", dir.path().join("link"))?;
    /// assert!(fs.exists(dir.path().join("file")));
    /// assert!(!fs.exists(dir.path().join("link")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn exists(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok()
    }

    /// See [`Filesystem::try_exists`](crate::Filesystem::try_exists).
    ///
    /// # Errors
    ///
    /// Returns an error if it can't be found out whether there is anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert!(fs.try_exists(dir.path().join("file"))?);
    /// assert!(!fs.try_exists(dir.path().join("missing"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_exists(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        found(self.metadata(path))
    }

    /// See [`Filesystem::read_link`](crate::Filesystem::read_link).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// fs.symlink(Path::new("target"), dir.path().join("link"))?;
    /// assert_eq!(fs.read_link(dir.path().join("link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_link(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        NativeReal::new()
            .read_link(&*native::path(path.as_ref()))
            .map(PathBuf::from)
    }

    /// See [`Filesystem::canonicalize`](crate::Filesystem::canonicalize).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// fs.create_dir_all(dir.path().join("dir"))?;
    /// fs.symlink(Path::new("dir"), dir.path().join("link"))?;
    /// assert_eq!(
    ///     fs.canonicalize(dir.path().join("link"))?,
    ///     fs.canonicalize(dir.path().join("dir"))?,
    /// );
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        NativeReal::new()
            .canonicalize(&*native::path(path.as_ref()))
            .map(PathBuf::from)
    }

    /// See [`Filesystem::absolute`](crate::Filesystem::absolute).
    ///
    /// # Errors
    ///
    /// Returns an error if the path is empty, or if the filesystem operation
    /// cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// assert_eq!(Real::new().absolute("link/../file")?, std::path::absolute("link/../file")?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn absolute(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        NativeReal::new()
            .absolute(&*native::path(path.as_ref()))
            .map(PathBuf::from)
    }

    /// See [`Filesystem::read_dir`](crate::Filesystem::read_dir).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let mut entries = fs.read_dir(dir.path())?;
    /// assert_eq!(entries.next().unwrap()?.path(), dir.path().join("file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<ReadDir> {
        NativeReal::new()
            .read_dir(&*native::path(path.as_ref()))
            .map(ReadDir::from_native)
    }

    /// See [`Filesystem::create_dir_all`](crate::Filesystem::create_dir_all).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// fs.create_dir_all(dir.path().join("one/two"))?;
    /// assert!(fs.metadata(dir.path().join("one/two")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        NativeReal::new().create_dir_all(&*native::path(path.as_ref()))
    }

    /// See [`Filesystem::create_dir_with`](crate::Filesystem::create_dir_with).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{DirBuilder, Real};
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// fs.create_dir_with(dir.path().join("one"), &DirBuilder::new())?;
    /// assert!(fs.create_dir_with(dir.path().join("one"), &DirBuilder::new()).is_err());
    /// assert!(fs.metadata(dir.path().join("one")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_with(&self, path: impl AsRef<Path>, builder: &DirBuilder) -> io::Result<()> {
        NativeReal::new().create_dir_with(&*native::path(path.as_ref()), builder.native())
    }

    /// See [`Filesystem::set_permissions`](crate::Filesystem::set_permissions).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let mut permissions = fs.metadata(dir.path().join("file"))?.permissions();
    /// permissions.set_readonly(true);
    /// fs.set_permissions(dir.path().join("file"), permissions)?;
    /// assert!(fs.metadata(dir.path().join("file"))?.permissions().readonly());
    /// # // So that it can be removed.
    /// # permissions.set_readonly(false);
    /// # fs.set_permissions(dir.path().join("file"), permissions)?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_permissions(
        &self,
        path: impl AsRef<Path>,
        permissions: Permissions,
    ) -> io::Result<()> {
        NativeReal::new().set_permissions(&*native::path(path.as_ref()), permissions.into_native())
    }

    /// See [`Filesystem::set_times`](crate::Filesystem::set_times).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Real};
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// fs.set_times(dir.path().join("file"), FileTimes::new().set_modified(time))?;
    /// assert_eq!(fs.metadata(dir.path().join("file"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times(&self, path: impl AsRef<Path>, times: FileTimes) -> io::Result<()> {
        NativeReal::new().set_times(&*native::path(path.as_ref()), times.native())
    }

    /// See [`Filesystem::set_times_nofollow`](crate::Filesystem::set_times_nofollow).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Real};
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(Path::new("file"), dir.path().join("link"))?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// let times = FileTimes::new().set_modified(time);
    /// fs.set_times_nofollow(dir.path().join("link"), times)?;
    /// assert_eq!(fs.symlink_metadata(dir.path().join("link"))?.modified()?, time);
    /// assert_ne!(fs.metadata(dir.path().join("link"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times_nofollow(&self, path: impl AsRef<Path>, times: FileTimes) -> io::Result<()> {
        NativeReal::new().set_times_nofollow(&*native::path(path.as_ref()), times.native())
    }

    /// See [`Filesystem::open`](crate::Filesystem::open).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let mut text = String::new();
    /// fs.open(dir.path().join("file"))?.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// Making a rename durable on Unix:
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("new"), b"hello")?;
    /// fs.rename(dir.path().join("new"), dir.path().join("file"))?;
    /// fs.open(dir.path())?.sync_all()?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        NativeReal::new().open(&*native::path(path.as_ref()))
    }

    /// See [`Filesystem::open_with`](crate::Filesystem::open_with).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::{Read, Seek, SeekFrom, Write};
    /// use terrarium::{OpenOptions, Real};
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello world")?;
    ///
    /// let mut file = fs.open_with(dir.path().join("file"), OpenOptions::new().read(true).write(true))?;
    /// file.seek(SeekFrom::Start(6))?;
    /// file.write_all(b"there")?;
    /// file.rewind()?;
    /// let mut text = String::new();
    /// file.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello there");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open_with(&self, path: impl AsRef<Path>, options: &OpenOptions) -> io::Result<File> {
        NativeReal::new().open_with(&*native::path(path.as_ref()), options.native())
    }

    /// See [`Filesystem::create_new`](crate::Filesystem::create_new).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// let mut file = fs.create_new(dir.path().join("file"))?;
    /// file.write_all(b"hello")?;
    /// drop(file);
    /// assert_eq!(fs.read(dir.path().join("file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_new(&self, path: impl AsRef<Path>) -> io::Result<File> {
        NativeReal::new().create_new(&*native::path(path.as_ref()))
    }

    /// See [`Filesystem::symlink`](crate::Filesystem::symlink).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// fs.symlink(Path::new("target"), dir.path().join("link"))?;
    /// assert_eq!(fs.read_link(dir.path().join("link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        NativeReal::new().symlink(
            &*native::path(target.as_ref()),
            &*native::path(path.as_ref()),
        )
    }

    /// See [`Filesystem::hard_link`](crate::Filesystem::hard_link).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("original"), b"hello")?;
    /// fs.hard_link(dir.path().join("original"), dir.path().join("other"))?;
    /// assert_eq!(fs.read(dir.path().join("other"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn hard_link(&self, original: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        NativeReal::new().hard_link(
            &*native::path(original.as_ref()),
            &*native::path(path.as_ref()),
        )
    }

    /// See [`Filesystem::copy`](crate::Filesystem::copy).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("from"), b"hello")?;
    /// fs.copy(dir.path().join("from"), dir.path().join("to"))?;
    /// assert_eq!(fs.read(dir.path().join("to"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn copy(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        NativeReal::new().copy(&*native::path(from.as_ref()), &*native::path(to.as_ref()))
    }

    /// See [`Filesystem::rename`](crate::Filesystem::rename).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("from"), b"hello")?;
    /// fs.rename(dir.path().join("from"), dir.path().join("to"))?;
    /// assert_eq!(fs.read(dir.path().join("to"))?, b"hello");
    /// assert!(fs.metadata(dir.path().join("from")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        NativeReal::new().rename(&*native::path(from.as_ref()), &*native::path(to.as_ref()))
    }

    /// See [`Filesystem::rename_new`](crate::Filesystem::rename_new).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::ErrorKind;
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("from"), b"hello")?;
    /// std::fs::write(dir.path().join("to"), b"there")?;
    /// let error = fs.rename_new(dir.path().join("from"), dir.path().join("to")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    /// fs.rename_new(dir.path().join("from"), dir.path().join("other"))?;
    /// assert_eq!(fs.read(dir.path().join("other"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename_new(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        NativeReal::new().rename_new(&*native::path(from.as_ref()), &*native::path(to.as_ref()))
    }

    /// See [`Filesystem::exchange`](crate::Filesystem::exchange).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// On Unix:
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("a"), b"a")?;
    /// std::fs::write(dir.path().join("b"), b"b")?;
    /// fs.exchange(dir.path().join("a"), dir.path().join("b"))?;
    /// assert_eq!(fs.read(dir.path().join("a"))?, b"b");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, which cannot do this:
    ///
    #[cfg_attr(windows, doc = "```")]
    #[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
    /// use std::io::ErrorKind;
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("a"), b"a")?;
    /// std::fs::write(dir.path().join("b"), b"b")?;
    /// let error = fs.exchange(dir.path().join("a"), dir.path().join("b")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::Unsupported);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn exchange(&self, a: impl AsRef<Path>, b: impl AsRef<Path>) -> io::Result<()> {
        NativeReal::new().exchange(&*native::path(a.as_ref()), &*native::path(b.as_ref()))
    }

    /// See [`Filesystem::remove_file`](crate::Filesystem::remove_file).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.remove_file(dir.path().join("file"))?;
    /// assert!(fs.metadata(dir.path().join("file")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
        NativeReal::new().remove_file(&*native::path(path.as_ref()))
    }

    /// See [`Filesystem::remove_dir`](crate::Filesystem::remove_dir).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// fs.create_dir_all(dir.path().join("empty"))?;
    /// fs.remove_dir(dir.path().join("empty"))?;
    /// assert!(fs.metadata(dir.path().join("empty")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        NativeReal::new().remove_dir(&*native::path(path.as_ref()))
    }

    /// See [`Filesystem::remove_dir_all`](crate::Filesystem::remove_dir_all).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// fs.create_dir_all(dir.path().join("dir"))?;
    /// std::fs::write(dir.path().join("dir").join("file"), b"hello")?;
    /// fs.remove_dir_all(dir.path().join("dir"))?;
    /// assert!(fs.metadata(dir.path().join("dir")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        NativeReal::new().remove_dir_all(&*native::path(path.as_ref()))
    }

    /// See [`Filesystem::try_lock`](crate::Filesystem::try_lock).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// let lock = fs.try_lock(dir.path().join("lock"))?.unwrap();
    /// assert!(fs.try_lock(dir.path().join("lock"))?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(dir.path().join("lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        NativeReal::new().try_lock(&*native::path(path.as_ref()))
    }

    /// See [`Filesystem::lock`](crate::Filesystem::lock).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// let lock = fs.lock(dir.path().join("lock"))?;
    /// assert!(fs.try_lock(dir.path().join("lock"))?.is_none());
    /// drop(lock);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        NativeReal::new().lock(&*native::path(path.as_ref()))
    }

    /// See [`Filesystem::try_lock_shared`](crate::Filesystem::try_lock_shared).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// let one = fs.try_lock_shared(dir.path().join("lock"))?;
    /// let two = fs.try_lock_shared(dir.path().join("lock"))?;
    /// assert!(one.is_some() && two.is_some());
    /// assert!(fs.try_lock(dir.path().join("lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        NativeReal::new().try_lock_shared(&*native::path(path.as_ref()))
    }

    /// See [`Filesystem::lock_shared`](crate::Filesystem::lock_shared).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// let one = fs.lock_shared(dir.path().join("lock"))?;
    /// let two = fs.lock_shared(dir.path().join("lock"))?;
    /// drop(one);
    /// assert!(fs.try_lock(dir.path().join("lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        NativeReal::new().lock_shared(&*native::path(path.as_ref()))
    }

    /// See [`Filesystem::read`](crate::Filesystem::read).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert_eq!(fs.read(dir.path().join("file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read(&self, path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.open(path)?.read_to_end(&mut out)?;
        Ok(out)
    }

    /// See [`Filesystem::read_to_string`](crate::Filesystem::read_to_string).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert_eq!(fs.read_to_string(dir.path().join("file"))?, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_to_string(&self, path: impl AsRef<Path>) -> io::Result<String> {
        let mut out = String::new();
        self.open(path)?.read_to_string(&mut out)?;
        Ok(out)
    }

    /// See [`Filesystem::write`](crate::Filesystem::write).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real::new();
    /// fs.write(dir.path().join("file"), b"hello")?;
    /// assert_eq!(std::fs::read(dir.path().join("file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn write(&self, path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        self.open_with(path, &options)?.write_all(contents.as_ref())
    }
}

impl From<Real> for crate::Filesystem {
    #[inline]
    fn from(_: Real) -> Self {
        crate::native::NativeFilesystem::from(NativeReal::new()).into()
    }
}

#[cfg(unix)]
impl Sealed for Real {}

#[cfg(unix)]
#[cfg_attr(docsrs, doc(cfg(unix)))]
impl FilesystemExt for Real {
    #[inline]
    fn capabilities(&self, path: impl AsRef<Path>) -> io::Result<Capabilities> {
        NativeReal::new().capabilities(&*native::path(path.as_ref()))
    }
}
