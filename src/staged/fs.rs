//! [`Staged`], which stages changes the way that is done on this platform,
//! with paths.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use alloc::vec::Vec;

use crate::Filesystem;
use crate::native::{self, NativeFilesystem, NativeStaged};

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
    /// ```
    /// # #[cfg(unix)] {
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let staged = Staged::new(Memory::new());
    /// staged.create_new(Path::new("/file"))?.write_all(b"hello")?;
    /// let changes = staged.changes()?;
    /// assert_eq!(changes[0].path, Path::new("/file"));
    /// # }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// On Windows:
    ///
    /// ```
    /// # #[cfg(windows)] {
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let staged = Staged::new(Memory::new());
    /// staged.create_new(Path::new(r"C:\file"))?.write_all(b"hello")?;
    /// let changes = staged.changes()?;
    /// assert_eq!(changes[0].path, Path::new(r"C:\file"));
    /// # }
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

crate::native::impl_dispatch!(Staged, |self| &self.inner);
crate::filesystem::impl_dispatch_api! {
    Staged;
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
    current_dir;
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
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.create_dir_all(Path::new("/work"))?;
    /// let fs = Staged::new(memory.clone());
    /// fs.set_current_dir(Path::new("/work"))?;
    /// assert_eq!(memory.current_dir()?, Path::new("/work"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows:
    ///
    /// ```
    /// # #[cfg(windows)] {
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.create_dir_all(Path::new(r"C:\work"))?;
    /// let fs = Staged::new(memory.clone());
    /// fs.set_current_dir(Path::new(r"C:\work"))?;
    /// assert_eq!(memory.current_dir()?, Path::new(r"C:\work"));
    /// # }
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
    /// use std::path::Path;
    /// use terrarium::{Kind, Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// assert_eq!(fs.metadata(Path::new("/file"))?.kind(), Kind::File);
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
    /// use std::path::Path;
    /// use terrarium::{Kind, Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.symlink(Path::new("/file"), Path::new("/link"))?;
    /// assert_eq!(fs.metadata(Path::new("/link"))?.kind(), Kind::File);
    /// assert_eq!(fs.symlink_metadata(Path::new("/link"))?.kind(), Kind::Symlink);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    symlink_metadata;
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
    is_file;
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
    is_dir;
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
    is_symlink;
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
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// assert!(fs.try_exists("/file")?);
    /// assert!(!fs.try_exists("/missing")?);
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
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.symlink(Path::new("target"), Path::new("/link"))?;
    /// assert_eq!(fs.read_link(Path::new("/link"))?, Path::new("target"));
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
    /// On Unix:
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.create_dir_all(Path::new("/dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new("/link"))?;
    /// assert_eq!(fs.canonicalize(Path::new("/link"))?, Path::new("/dir"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, where the result is a verbatim path:
    ///
    /// ```
    /// # #[cfg(windows)] {
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.create_dir_all(Path::new(r"C:\dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new(r"C:\link"))?;
    /// assert_eq!(fs.canonicalize(Path::new(r"C:\link"))?, Path::new(r"\\?\C:\dir"));
    /// # }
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
    /// use std::path::Path;
    /// use terrarium::{Capabilities, Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/program", b"binary")?;
    /// let fs = Staged::new(memory);
    /// assert_eq!(fs.capabilities(Path::new("/program"))?, Capabilities::NONE);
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.create_dir_all(Path::new("/one/two"))?;
    /// assert!(fs.metadata(Path::new("/one/two")).is_ok());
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
    /// use std::path::Path;
    /// use terrarium::{DirBuilder, Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.create_dir_with(Path::new("/one"), &DirBuilder::new())?;
    /// assert!(fs.create_dir_with(Path::new("/one"), &DirBuilder::new()).is_err());
    /// assert!(fs.metadata(Path::new("/one")).is_ok());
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let memory = Memory::new();
    /// memory.put("/secret", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.set_mode(Path::new("/secret"), 0o600)?;
    /// assert_eq!(fs.metadata(Path::new("/secret"))?.mode(), 0o600);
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
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/dir/new", b"hello")?;
    /// let fs = Staged::new(memory);
    /// fs.rename(Path::new("/dir/new"), Path::new("/dir/file"))?;
    /// fs.open(Path::new("/dir"))?.sync_all()?;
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
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.symlink(Path::new("target"), Path::new("/link"))?;
    /// assert_eq!(fs.read_link(Path::new("/link"))?, Path::new("target"));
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/a", b"a")?;
    /// memory.put("/b", b"b")?;
    /// let fs = Staged::new(memory);
    /// fs.exchange(Path::new("/a"), Path::new("/b"))?;
    /// assert_eq!(fs.read(Path::new("/a"))?, b"b");
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, which cannot do this:
    ///
    /// ```
    /// # #[cfg(windows)] {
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// fs.create_dir_all(Path::new("/empty"))?;
    /// fs.remove_dir(Path::new("/empty"))?;
    /// assert!(fs.metadata(Path::new("/empty")).is_err());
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let fs = Staged::new(Memory::new());
    /// let lock = fs.lock(Path::new("/lock"))?;
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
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
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Staged::new(memory);
    /// assert_eq!(fs.read_to_string(Path::new("/file"))?, "hello");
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
    write;
}

impl From<Staged> for Filesystem {
    #[inline]
    fn from(value: Staged) -> Self {
        crate::native::NativeFilesystem::from(value.inner).into()
    }
}
