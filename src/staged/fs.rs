//! [`Staged`], which stages changes the way that is done on this platform,
//! with paths.

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use alloc::string::String;
use alloc::vec::Vec;

#[cfg(unix)]
use terrarium_core::backend::unix::Sealed;

#[cfg(unix)]
use crate::Capabilities;
use crate::metadata::found;
use crate::native::{self, NativeFilesystem, NativeStaged};
#[cfg(unix)]
use crate::unix::FilesystemExt;
use crate::{
    DirBuilder, File, FileTimes, Filesystem, Lock, Metadata, OpenOptions, Permissions, ReadDir,
};

use super::Elsewhere;
use super::types::{ApplyError, Change, Operation, map_changes};

/// A filesystem on top of another one, which is not changed until what has been
/// staged is applied.
///
/// Clones refer to the same changes. Locks are not staged, they are those of the
/// filesystem below and have to be in a directory that it has.
///
/// What is staged gets its times from the [`Clock`] of the filesystem below if
/// that one is in memory, whichever clock it has by then, and otherwise from
/// that of the system.
///
/// A file that is written to is replaced at once when it is applied, unless it
/// has more than one name below. It is then written to where it is, so that
/// every name has what is written, and has a part of it if that is
/// interrupted. What is written is lost if every name that has been used here
/// is removed or replaced before it is applied.
///
/// [`Clock`]: crate::Clock
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use std::path::Path;
/// use terrarium::{Memory, Staged};
///
/// let base = Memory::new();
/// let staged = Staged::new(base.clone());
/// staged.create_new(Path::new("/file"))?.write_all(b"hello")?;
/// assert!(base.read(Path::new("/file")).is_err());
/// staged.apply()?;
/// assert_eq!(base.read(Path::new("/file"))?, b"hello");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct Staged {
    inner: NativeStaged,
    base: Filesystem,
}

impl Staged {
    /// Construct a filesystem with nothing staged.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Memory, Staged};
    ///
    /// let staged = Staged::new(Memory::new());
    /// assert!(staged.operations().is_empty());
    /// ```
    pub fn new(base: impl Into<Filesystem>) -> Self {
        let base = base.into();

        Self {
            inner: NativeStaged::new(NativeFilesystem::from(base.clone())),
            base,
        }
    }

    /// Use `prefix` followed by a number for temporary names, instead of
    /// `.terrarium-`.
    ///
    /// Anything under such a name is left behind if applying is interrupted.
    /// Most of it is new, but what has to be moved out of the way first, such as
    /// one of two files that are swapped, might not be anywhere else.
    ///
    /// # Errors
    ///
    /// Returns an error if `prefix` cannot be part of a name, such as if it has
    /// a separator in it.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Memory, Staged};
    ///
    /// let staged = Staged::new(Memory::new());
    /// let staged = staged.with_temporary_prefix(".example-")?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn with_temporary_prefix(mut self, prefix: impl AsRef<OsStr>) -> io::Result<Self> {
        let prefix = native::path(Path::new(prefix.as_ref()));
        self.inner = self.inner.with_temporary_prefix(&*prefix)?;
        Ok(self)
    }

    /// The filesystem below.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Filesystem, Memory, Staged};
    ///
    /// let base: Filesystem = Memory::new().into();
    /// let staged = Staged::new(base.clone());
    /// let expected = base.clone();
    /// assert!(Filesystem::ptr_eq(staged.base(), &expected));
    /// ```
    #[must_use]
    pub fn base(&self) -> &Filesystem {
        &self.base
    }

    /// Create a file of a known size without holding on to what is in it, which
    /// is read from somewhere else than this filesystem.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be staged.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Elsewhere, Memory, Staged};
    ///
    /// let base = Memory::new();
    /// let staged = Staged::new(base.clone());
    /// let read: Elsewhere = Arc::new(|| Ok(b"hello".to_vec()));
    /// staged.create_from(Path::new("/file"), 5, read)?;
    /// staged.apply()?;
    /// assert_eq!(base.read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn create_from(&self, path: &Path, size: u64, read: Elsewhere) -> io::Result<()> {
        self.inner.create_from(&*native::path(path), size, read)
    }

    /// What applying everything that is staged would change, by path. This is how
    /// things would end up, and not what is done to get there.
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
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let staged = Staged::new(Memory::new());
    /// staged.create_new(Path::new("/file"))?.write_all(b"hello")?;
    /// let changes = staged.changes()?;
    /// assert_eq!(changes[0].path, Path::new("/file"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// On Windows:
    ///
    #[cfg_attr(windows, doc = "```")]
    #[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let staged = Staged::new(Memory::new());
    /// staged.create_new(Path::new(r"C:\file"))?.write_all(b"hello")?;
    /// let changes = staged.changes()?;
    /// assert_eq!(changes[0].path, Path::new(r"C:\file"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn changes(&self) -> io::Result<Vec<Change>> {
        let changes = self.inner.changes()?;
        Ok(map_changes(changes, PathBuf::from, native::back))
    }

    /// Everything that applying what is staged would do, in order. This is worked
    /// out by comparing what is staged to what is in the filesystem below, and
    /// is not what was done to get there.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let staged = Staged::new(Memory::new());
    /// staged.create_new(Path::new("/file"))?.write_all(b"hello")?;
    /// let operations = staged.operations();
    /// assert_eq!(operations.len(), 1);
    /// assert_eq!(operations[0].name(), "create");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn operations(&self) -> Vec<Operation> {
        let operations = self.inner.operations().into_iter();
        operations
            .map(|operation| operation.map(PathBuf::from))
            .collect()
    }

    /// Do everything that has been staged, in the order that makes it possible.
    ///
    /// This stops at the first thing that can't be done. If something that is
    /// depended on has been changed by something else, nothing is done at all
    /// unless that happens while this is running. Nothing is staged after this,
    /// whether it fails or not, and files that still are open can't be written
    /// to and might not show what is written to them by path after.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let base = Memory::new();
    /// let staged = Staged::new(base.clone());
    /// staged.create_new(Path::new("/file"))?.write_all(b"hello")?;
    /// staged.apply()?;
    /// assert_eq!(base.read(Path::new("/file"))?, b"hello");
    /// assert!(staged.operations().is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[allow(
        clippy::result_large_err,
        reason = "it is only over the limit on Windows, where paths are larger, and applying is not done often"
    )]
    pub fn apply(&self) -> Result<(), ApplyError> {
        self.inner.apply().map_err(|error| error.map(PathBuf::from))
    }
}

impl Staged {
    /// See [`Filesystem::current_dir`](crate::Filesystem::current_dir).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// assert!(fs.current_dir()?.is_absolute());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn current_dir(&self) -> io::Result<PathBuf> {
        self.inner.current_dir().map(PathBuf::from)
    }

    /// See [`Filesystem::set_current_dir`](crate::Filesystem::set_current_dir).
    ///
    /// The current directory is that of the filesystem below, so it has to be
    /// there.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// `path` is not a directory below.
    ///
    /// # Examples
    ///
    /// On Unix:
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.create_dir_all(Path::new("/work"))?;
    /// let fs = Staged::new(memory.clone());
    /// fs.set_current_dir(Path::new("/work"))?;
    /// assert_eq!(memory.current_dir()?, Path::new("/work"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows:
    ///
    #[cfg_attr(windows, doc = "```")]
    #[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.create_dir_all(Path::new(r"C:\work"))?;
    /// let fs = Staged::new(memory.clone());
    /// fs.set_current_dir(Path::new(r"C:\work"))?;
    /// assert_eq!(memory.current_dir()?, Path::new(r"C:\work"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_current_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.set_current_dir(&*native::path(path.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// assert!(fs.metadata(Path::new("/file"))?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<Metadata> {
        self.inner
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.symlink(Path::new("/file"), Path::new("/link"))?;
    /// assert!(fs.metadata(Path::new("/link"))?.is_file());
    /// assert!(fs.symlink_metadata(Path::new("/link"))?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<Metadata> {
        self.inner
            .symlink_metadata(&*native::path(path.as_ref()))
            .map(Metadata::from_native)
    }

    /// See [`Filesystem::is_file`](crate::Filesystem::is_file).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.symlink("file", "/link")?;
    /// assert!(fs.is_file("/link"));
    /// assert!(!fs.is_file("/missing"));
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
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.create_dir_all("/dir")?;
    /// assert!(fs.is_dir("/dir"));
    /// assert!(!fs.is_dir("/file"));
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
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.symlink("missing", "/link")?;
    /// assert!(fs.is_symlink("/link"));
    /// assert!(!fs.is_symlink("/file"));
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
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.symlink("missing", "/link")?;
    /// assert!(fs.exists("/file"));
    /// assert!(!fs.exists("/link"));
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
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// assert!(fs.try_exists("/file")?);
    /// assert!(!fs.try_exists("/missing")?);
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
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.symlink(Path::new("target"), Path::new("/link"))?;
    /// assert_eq!(fs.read_link(Path::new("/link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_link(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        self.inner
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
    /// On Unix:
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.create_dir_all(Path::new("/dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new("/link"))?;
    /// assert_eq!(fs.canonicalize(Path::new("/link"))?, Path::new("/dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, where the result is a verbatim path:
    ///
    #[cfg_attr(windows, doc = "```")]
    #[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.create_dir_all(Path::new(r"C:\dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new(r"C:\link"))?;
    /// assert_eq!(fs.canonicalize(Path::new(r"C:\link"))?, Path::new(r"\\?\C:\dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        self.inner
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
    /// On Unix, where `..` stays:
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.base().create_dir_all("/dir")?;
    /// fs.set_current_dir("/dir")?;
    /// assert_eq!(fs.absolute("link/../file")?, Path::new("/dir/link/../file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, where it does not:
    ///
    #[cfg_attr(windows, doc = "```")]
    #[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.base().create_dir_all(r"C:\dir")?;
    /// fs.set_current_dir(r"C:\dir")?;
    /// assert_eq!(fs.absolute(r"C:link\..\file")?, Path::new(r"C:\dir\file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn absolute(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        self.inner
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// let mut entries = fs.read_dir(Path::new("/"))?;
    /// assert_eq!(entries.next().unwrap()?.path(), Path::new("/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<ReadDir> {
        self.inner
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.create_dir_all(Path::new("/one/two"))?;
    /// assert!(fs.metadata(Path::new("/one/two")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.create_dir_all(&*native::path(path.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{DirBuilder, Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.create_dir_with(Path::new("/one"), &DirBuilder::new())?;
    /// assert!(fs.create_dir_with(Path::new("/one"), &DirBuilder::new()).is_err());
    /// assert!(fs.metadata(Path::new("/one")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_with(&self, path: impl AsRef<Path>, builder: &DirBuilder) -> io::Result<()> {
        self.inner
            .create_dir_with(&*native::path(path.as_ref()), builder.native())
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
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// let mut permissions = fs.metadata("/file")?.permissions();
    /// permissions.set_readonly(true);
    /// fs.set_permissions("/file", permissions)?;
    /// assert!(fs.metadata("/file")?.permissions().readonly());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_permissions(
        &self,
        path: impl AsRef<Path>,
        permissions: Permissions,
    ) -> io::Result<()> {
        self.inner
            .set_permissions(&*native::path(path.as_ref()), permissions.into_native())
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
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// fs.set_times(Path::new("/file"), FileTimes::new().set_modified(time))?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times(&self, path: impl AsRef<Path>, times: FileTimes) -> io::Result<()> {
        self.inner
            .set_times(&*native::path(path.as_ref()), times.native())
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
    /// use terrarium::{FileTimes, Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.symlink(Path::new("file"), Path::new("/link"))?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// let times = FileTimes::new().set_modified(time);
    /// fs.set_times_nofollow(Path::new("/link"), times)?;
    /// assert_eq!(fs.symlink_metadata(Path::new("/link"))?.modified()?, time);
    /// assert_ne!(fs.metadata(Path::new("/link"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times_nofollow(&self, path: impl AsRef<Path>, times: FileTimes) -> io::Result<()> {
        self.inner
            .set_times_nofollow(&*native::path(path.as_ref()), times.native())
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// let mut text = String::new();
    /// fs.open(Path::new("/file"))?.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// Making a rename durable on Unix:
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/dir/new", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.rename(Path::new("/dir/new"), Path::new("/dir/file"))?;
    /// fs.open(Path::new("/dir"))?.sync_all()?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        self.inner.open(&*native::path(path.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, OpenOptions, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello world")?;
    /// let fs = Staged::new(memory);
    ///
    /// let mut file = fs.open_with(Path::new("/file"), OpenOptions::new().read(true).write(true))?;
    /// file.seek(SeekFrom::Start(6))?;
    /// file.write_all(b"there")?;
    /// file.rewind()?;
    /// let mut text = String::new();
    /// file.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello there");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open_with(&self, path: impl AsRef<Path>, options: &OpenOptions) -> io::Result<File> {
        self.inner
            .open_with(&*native::path(path.as_ref()), options.native())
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// let mut file = fs.create_new(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// drop(file);
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_new(&self, path: impl AsRef<Path>) -> io::Result<File> {
        self.inner.create_new(&*native::path(path.as_ref()))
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
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.symlink(Path::new("target"), Path::new("/link"))?;
    /// assert_eq!(fs.read_link(Path::new("/link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.symlink(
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/original", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.hard_link(Path::new("/original"), Path::new("/other"))?;
    /// assert_eq!(fs.read(Path::new("/other"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn hard_link(&self, original: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.hard_link(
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/from", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.copy(Path::new("/from"), Path::new("/to"))?;
    /// assert_eq!(fs.read(Path::new("/to"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn copy(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        self.inner
            .copy(&*native::path(from.as_ref()), &*native::path(to.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/from", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.rename(Path::new("/from"), Path::new("/to"))?;
    /// assert_eq!(fs.read(Path::new("/to"))?, b"hello");
    /// assert!(fs.metadata(Path::new("/from")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        self.inner
            .rename(&*native::path(from.as_ref()), &*native::path(to.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/from", b"hello")?;
    /// memory.put("/to", b"there")?;
    /// let fs = Staged::new(memory);
    /// let error = fs.rename_new(Path::new("/from"), Path::new("/to")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    /// fs.rename_new(Path::new("/from"), Path::new("/other"))?;
    /// assert_eq!(fs.read(Path::new("/other"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename_new(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        self.inner
            .rename_new(&*native::path(from.as_ref()), &*native::path(to.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/a", b"a")?;
    /// memory.put("/b", b"b")?;
    /// let fs = Staged::new(memory);
    /// fs.exchange(Path::new("/a"), Path::new("/b"))?;
    /// assert_eq!(fs.read(Path::new("/a"))?, b"b");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, which cannot do this:
    ///
    #[cfg_attr(windows, doc = "```")]
    #[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
    /// use std::io::ErrorKind;
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put(r"C:\a", b"a")?;
    /// memory.put(r"C:\b", b"b")?;
    /// let fs = Staged::new(memory);
    /// let error = fs.exchange(Path::new(r"C:\a"), Path::new(r"C:\b")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::Unsupported);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn exchange(&self, a: impl AsRef<Path>, b: impl AsRef<Path>) -> io::Result<()> {
        self.inner
            .exchange(&*native::path(a.as_ref()), &*native::path(b.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.remove_file(Path::new("/file"))?;
    /// assert!(fs.metadata(Path::new("/file")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.remove_file(&*native::path(path.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.create_dir_all(Path::new("/empty"))?;
    /// fs.remove_dir(Path::new("/empty"))?;
    /// assert!(fs.metadata(Path::new("/empty")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.remove_dir(&*native::path(path.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/dir/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.remove_dir_all(Path::new("/dir"))?;
    /// assert!(fs.metadata(Path::new("/dir")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.remove_dir_all(&*native::path(path.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// let lock = fs.try_lock(Path::new("/lock"))?.unwrap();
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        self.inner.try_lock(&*native::path(path.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// let lock = fs.lock(Path::new("/lock"))?;
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(lock);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        self.inner.lock(&*native::path(path.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// let one = fs.try_lock_shared(Path::new("/lock"))?;
    /// let two = fs.try_lock_shared(Path::new("/lock"))?;
    /// assert!(one.is_some() && two.is_some());
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        self.inner.try_lock_shared(&*native::path(path.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// let one = fs.lock_shared(Path::new("/lock"))?;
    /// let two = fs.lock_shared(Path::new("/lock"))?;
    /// drop(one);
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(two);
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        self.inner.lock_shared(&*native::path(path.as_ref()))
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// assert_eq!(fs.read_to_string(Path::new("/file"))?, "hello");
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory.clone());
    /// fs.write(Path::new("/file"), b"there")?;
    /// assert_eq!(fs.read(Path::new("/file"))?, b"there");
    /// assert_eq!(memory.read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn write(&self, path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        self.open_with(path, &options)?.write_all(contents.as_ref())
    }
}

#[cfg_attr(docsrs, doc(cfg(feature = "staged")))]
impl From<Staged> for Filesystem {
    #[inline]
    fn from(value: Staged) -> Self {
        crate::native::NativeFilesystem::from(value.inner).into()
    }
}

#[cfg(unix)]
impl Sealed for Staged {}

#[cfg(unix)]
#[cfg_attr(docsrs, doc(cfg(all(unix, feature = "staged"))))]
impl FilesystemExt for Staged {
    #[inline]
    fn capabilities(&self, path: impl AsRef<Path>) -> io::Result<Capabilities> {
        self.inner.capabilities(&*native::path(path.as_ref()))
    }
}
