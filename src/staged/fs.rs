//! [`StagedFs`], which stages changes the way that is done on this platform,
//! with paths.

use std::ffi::OsStr;
use std::io;
use std::path::Path;

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::Filesystem;
use crate::native::{self, NativeStaged, units};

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
/// [`Clock`]: crate::Clock
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, StagedFs};
///
/// let base = Arc::new(MemoryFs::new());
/// let staged = StagedFs::new(base.clone());
/// staged.create(Path::new("/file"))?.write_all(b"hello")?;
/// assert!((&*base as &dyn Filesystem).read(Path::new("/file")).is_err());
/// staged.apply()?;
/// assert_eq!((&*base as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct StagedFs {
    inner: NativeStaged,
    base: Arc<dyn Filesystem>,
}

impl StagedFs {
    /// Construct a filesystem with nothing staged.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use terrarium::{MemoryFs, StagedFs};
    ///
    /// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
    /// assert!(staged.operations().is_empty());
    /// ```
    pub fn new(base: Arc<dyn Filesystem>) -> Self {
        Self {
            inner: NativeStaged::new(base.to_native()),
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
    /// use std::sync::Arc;
    /// use terrarium::{MemoryFs, StagedFs};
    ///
    /// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
    /// let staged = staged.with_temporary_prefix(".example-")?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn with_temporary_prefix(mut self, prefix: impl AsRef<OsStr>) -> io::Result<Self> {
        let prefix = units(Path::new(prefix.as_ref()));
        self.inner = self.inner.with_temporary_prefix(&prefix)?;
        Ok(self)
    }

    /// The filesystem below.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use terrarium::{MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base.clone());
    /// let expected: Arc<dyn terrarium::Filesystem> = base.clone();
    /// assert!(Arc::ptr_eq(staged.base(), &expected));
    /// ```
    #[must_use]
    pub fn base(&self) -> &Arc<dyn Filesystem> {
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
    /// use terrarium::{Elsewhere, Filesystem, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base.clone());
    /// let read: Elsewhere = Arc::new(|| Ok(b"hello".to_vec()));
    /// staged.create_from(Path::new("/file"), 5, read)?;
    /// staged.apply()?;
    /// assert_eq!((&*base as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn create_from(&self, path: &Path, size: u64, read: Elsewhere) -> io::Result<()> {
        self.inner.create_from(&units(path), size, read)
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
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
    /// staged.create(Path::new("/file"))?.write_all(b"hello")?;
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
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
    /// staged.create(Path::new(r"C:\file"))?.write_all(b"hello")?;
    /// let changes = staged.changes()?;
    /// assert_eq!(changes[0].path, Path::new(r"C:\file"));
    /// # }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn changes(&self) -> io::Result<Vec<Change>> {
        let changes = self.inner.changes()?;
        Ok(map_changes(changes, native::path, native::back))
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
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
    /// staged.create(Path::new("/file"))?.write_all(b"hello")?;
    /// let operations = staged.operations();
    /// assert_eq!(operations.len(), 1);
    /// assert_eq!(operations[0].name(), "create");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn operations(&self) -> Vec<Operation> {
        let operations = self.inner.operations().into_iter();
        operations
            .map(|operation| operation.map(native::path))
            .collect()
    }

    /// Do everything that has been staged, in the order that makes it possible.
    ///
    /// This stops at the first thing that can't be done. If something that is
    /// depended on has been changed by something else, nothing is done at all
    /// unless that happens while this is running. Nothing is staged after this,
    /// whether it fails or not, and files that still are open can't be written
    /// to.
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
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base.clone());
    /// staged.create(Path::new("/file"))?.write_all(b"hello")?;
    /// staged.apply()?;
    /// assert_eq!((&*base as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// assert!(staged.operations().is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[allow(
        clippy::result_large_err,
        reason = "it is only over the limit on Windows, where paths are larger, and applying is not done often"
    )]
    pub fn apply(&self) -> Result<(), ApplyError> {
        self.inner.apply().map_err(|error| error.map(native::path))
    }
}

impl crate::filesystem::sealed::FilesystemSealed for StagedFs {
    fn to_native(&self) -> Arc<dyn crate::native::NativeFilesystem> {
        Arc::new(self.inner.clone())
    }
}

crate::native::impl_filesystem!(StagedFs, |self| &self.inner);
