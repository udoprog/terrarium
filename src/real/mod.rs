//! The filesystem of the operating system: `unix::Real` and `windows::Real`,
//! which are given paths made of what they are made of there, and [`Real`],
//! which is the one for this platform with paths.

use crate::metadata::Stat;
use crate::native::NativeReal;

/// What is known about a file of the operating system, the way that the
/// filesystems go by, which is what [`NativeReal`] says about its path.
pub(crate) fn file_metadata(file: &std::fs::File) -> std::io::Result<Stat> {
    #[cfg(unix)]
    return crate::unix::real::file_metadata(file).map(Stat::from);
    #[cfg(windows)]
    return crate::windows::real::file_metadata(file).map(Stat::from);
}

/// Read a file of the operating system from `offset`, as the platform does.
pub(crate) fn read_at(file: &std::fs::File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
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
/// let fs = Real;
/// fs.create_new(&path)?.write_all(b"hello")?;
/// assert_eq!(fs.read(&path)?, b"hello");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct Real;

crate::native::impl_dispatch!(Real, |self| &NativeReal);
crate::filesystem::impl_dispatch_api! {
    Real;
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
    /// let fs = Real;
    /// assert_eq!(fs.current_dir()?, std::env::current_dir()?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    current_dir;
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
    /// let fs = Real;
    /// # let previous = fs.current_dir()?;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.set_current_dir(dir.path())?;
    /// assert_eq!(fs.read("file")?, b"hello");
    /// # fs.set_current_dir(previous)?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    set_current_dir;
    /// See [`Filesystem::metadata`](crate::Filesystem::metadata).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Kind, Real};
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert_eq!(fs.metadata(dir.path().join("file"))?.kind(), Kind::File);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    metadata;
    /// See [`Filesystem::symlink_metadata`](crate::Filesystem::symlink_metadata).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Kind, Real};
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(dir.path().join("file"), dir.path().join("link"))?;
    /// assert_eq!(fs.metadata(dir.path().join("link"))?.kind(), Kind::File);
    /// assert_eq!(fs.symlink_metadata(dir.path().join("link"))?.kind(), Kind::Symlink);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    symlink_metadata;
    /// See [`Filesystem::is_file`](crate::Filesystem::is_file).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink("file", dir.path().join("link"))?;
    /// assert!(fs.is_file(dir.path().join("link")));
    /// assert!(!fs.is_file(dir.path().join("missing")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    is_file;
    /// See [`Filesystem::is_dir`](crate::Filesystem::is_dir).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.create_dir_all(dir.path().join("dir"))?;
    /// assert!(fs.is_dir(dir.path().join("dir")));
    /// assert!(!fs.is_dir(dir.path().join("file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    is_dir;
    /// See [`Filesystem::is_symlink`](crate::Filesystem::is_symlink).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink("missing", dir.path().join("link"))?;
    /// assert!(fs.is_symlink(dir.path().join("link")));
    /// assert!(!fs.is_symlink(dir.path().join("file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    is_symlink;
    /// See [`Filesystem::exists`](crate::Filesystem::exists).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink("missing", dir.path().join("link"))?;
    /// assert!(fs.exists(dir.path().join("file")));
    /// assert!(!fs.exists(dir.path().join("link")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    exists;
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
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert!(fs.try_exists(dir.path().join("file"))?);
    /// assert!(!fs.try_exists(dir.path().join("missing"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    try_exists;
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
    /// let fs = Real;
    /// fs.symlink(Path::new("target"), dir.path().join("link"))?;
    /// assert_eq!(fs.read_link(dir.path().join("link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    read_link;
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
    /// let fs = Real;
    /// fs.create_dir_all(dir.path().join("dir"))?;
    /// fs.symlink(Path::new("dir"), dir.path().join("link"))?;
    /// assert_eq!(
    ///     fs.canonicalize(dir.path().join("link"))?,
    ///     fs.canonicalize(dir.path().join("dir"))?,
    /// );
    /// # Ok::<(), std::io::Error>(())
    /// ```
    canonicalize;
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
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let mut entries = fs.read_dir(dir.path())?;
    /// assert_eq!(entries.next().unwrap()?.path(), dir.path().join("file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    read_dir;
    /// See [`Filesystem::capabilities`](crate::Filesystem::capabilities).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Capabilities, Real};
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real;
    /// std::fs::write(dir.path().join("program"), b"binary")?;
    /// assert_eq!(fs.capabilities(dir.path().join("program"))?, Capabilities::NONE);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    capabilities;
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
    /// let fs = Real;
    /// fs.create_dir_all(dir.path().join("one/two"))?;
    /// assert!(fs.metadata(dir.path().join("one/two")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    create_dir_all;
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
    /// let fs = Real;
    /// fs.create_dir_with(dir.path().join("one"), &DirBuilder::new())?;
    /// assert!(fs.create_dir_with(dir.path().join("one"), &DirBuilder::new()).is_err());
    /// assert!(fs.metadata(dir.path().join("one")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    create_dir_with;
    /// See [`Filesystem::set_mode`](crate::Filesystem::set_mode).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    /// use terrarium::unix::MetadataExt;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real;
    /// std::fs::write(dir.path().join("secret"), b"hello")?;
    /// fs.set_mode(dir.path().join("secret"), 0o600)?;
    /// assert_eq!(fs.metadata(dir.path().join("secret"))?.mode(), 0o600);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    set_mode;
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
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// fs.set_times(dir.path().join("file"), FileTimes::new().set_modified(time))?;
    /// assert_eq!(fs.metadata(dir.path().join("file"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    set_times;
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
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(Path::new("file"), dir.path().join("link"))?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// let times = FileTimes::new().set_modified(time);
    /// fs.set_times_nofollow(dir.path().join("link"), times)?;
    /// assert_eq!(fs.symlink_metadata(dir.path().join("link"))?.modified()?, time);
    /// assert_ne!(fs.metadata(dir.path().join("link"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    set_times_nofollow;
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
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let mut text = String::new();
    /// fs.open(dir.path().join("file"))?.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// Making a rename durable on Unix:
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real;
    /// std::fs::write(dir.path().join("new"), b"hello")?;
    /// fs.rename(dir.path().join("new"), dir.path().join("file"))?;
    /// fs.open(dir.path())?.sync_all()?;
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    open;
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
    /// let fs = Real;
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
    open_with;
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
    /// let fs = Real;
    /// let mut file = fs.create_new(dir.path().join("file"))?;
    /// file.write_all(b"hello")?;
    /// drop(file);
    /// assert_eq!(fs.read(dir.path().join("file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    create_new;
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
    /// let fs = Real;
    /// fs.symlink(Path::new("target"), dir.path().join("link"))?;
    /// assert_eq!(fs.read_link(dir.path().join("link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    symlink;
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
    /// let fs = Real;
    /// std::fs::write(dir.path().join("original"), b"hello")?;
    /// fs.hard_link(dir.path().join("original"), dir.path().join("other"))?;
    /// assert_eq!(fs.read(dir.path().join("other"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    hard_link;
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
    /// let fs = Real;
    /// std::fs::write(dir.path().join("from"), b"hello")?;
    /// fs.copy(dir.path().join("from"), dir.path().join("to"))?;
    /// assert_eq!(fs.read(dir.path().join("to"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    copy;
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
    /// let fs = Real;
    /// std::fs::write(dir.path().join("from"), b"hello")?;
    /// fs.rename(dir.path().join("from"), dir.path().join("to"))?;
    /// assert_eq!(fs.read(dir.path().join("to"))?, b"hello");
    /// assert!(fs.metadata(dir.path().join("from")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    rename;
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
    /// ```
    /// # #[cfg(unix)] {
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real;
    /// std::fs::write(dir.path().join("a"), b"a")?;
    /// std::fs::write(dir.path().join("b"), b"b")?;
    /// fs.exchange(dir.path().join("a"), dir.path().join("b"))?;
    /// assert_eq!(fs.read(dir.path().join("a"))?, b"b");
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, which cannot do this:
    ///
    /// ```
    /// # #[cfg(windows)] {
    /// use std::io::ErrorKind;
    /// use terrarium::Real;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let fs = Real;
    /// std::fs::write(dir.path().join("a"), b"a")?;
    /// std::fs::write(dir.path().join("b"), b"b")?;
    /// let error = fs.exchange(dir.path().join("a"), dir.path().join("b")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::Unsupported);
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    exchange;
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
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.remove_file(dir.path().join("file"))?;
    /// assert!(fs.metadata(dir.path().join("file")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    remove_file;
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
    /// let fs = Real;
    /// fs.create_dir_all(dir.path().join("empty"))?;
    /// fs.remove_dir(dir.path().join("empty"))?;
    /// assert!(fs.metadata(dir.path().join("empty")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    remove_dir;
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
    /// let fs = Real;
    /// fs.create_dir_all(dir.path().join("dir"))?;
    /// std::fs::write(dir.path().join("dir").join("file"), b"hello")?;
    /// fs.remove_dir_all(dir.path().join("dir"))?;
    /// assert!(fs.metadata(dir.path().join("dir")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    remove_dir_all;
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
    /// let fs = Real;
    /// let lock = fs.try_lock(dir.path().join("lock"))?.unwrap();
    /// assert!(fs.try_lock(dir.path().join("lock"))?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(dir.path().join("lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    try_lock;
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
    /// let fs = Real;
    /// let lock = fs.lock(dir.path().join("lock"))?;
    /// assert!(fs.try_lock(dir.path().join("lock"))?.is_none());
    /// drop(lock);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    lock;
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
    /// let fs = Real;
    /// let one = fs.try_lock_shared(dir.path().join("lock"))?;
    /// let two = fs.try_lock_shared(dir.path().join("lock"))?;
    /// assert!(one.is_some() && two.is_some());
    /// assert!(fs.try_lock(dir.path().join("lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    try_lock_shared;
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
    /// let fs = Real;
    /// let one = fs.lock_shared(dir.path().join("lock"))?;
    /// let two = fs.lock_shared(dir.path().join("lock"))?;
    /// drop(one);
    /// assert!(fs.try_lock(dir.path().join("lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    lock_shared;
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
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert_eq!(fs.read(dir.path().join("file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    read;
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
    /// let fs = Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert_eq!(fs.read_to_string(dir.path().join("file"))?, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    read_to_string;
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
    /// let fs = Real;
    /// fs.write(dir.path().join("file"), b"hello")?;
    /// assert_eq!(std::fs::read(dir.path().join("file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    write;
}

impl From<Real> for crate::Filesystem {
    #[inline]
    fn from(Real: Real) -> Self {
        crate::native::NativeFilesystem::from(NativeReal).into()
    }
}
