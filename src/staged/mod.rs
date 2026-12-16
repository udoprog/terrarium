//! Changes to a filesystem which are held in memory until they are applied.
//!
//! How that is done depends on the platform as much as the filesystem does, so
//! there is one for each: [`unix`] over bytes, and [`windows`] over 16-bit
//! units. Neither knows about [`Path`], and both are built and tested
//! everywhere. [`StagedFs`] is the one for this platform, with paths.

use std::io;
use std::path::{Path, PathBuf};

use alloc::sync::Arc;
use alloc::vec::Vec;

use core::fmt;

#[cfg(unix)]
use crate::capabilities::Capabilities;
use crate::path::native::{self, units};
use crate::shared::error;
use crate::{DirEntry, File, Filesystem, Kind, Lock, Metadata};

use self::common::{Diff, OperationKind, Source};

mod common;
#[cfg_attr(
    not(unix),
    allow(dead_code, reason = "only the one for this platform is used")
)]
pub(crate) mod unix;
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "only the one for this platform is used")
)]
pub(crate) mod windows;

pub use self::common::Elsewhere;

#[cfg(unix)]
use self::unix::UnixStaged as Native;
#[cfg(windows)]
use self::windows::WindowsStaged as Native;

/// A filesystem on top of another one, which is not changed until what has been
/// staged is applied.
///
/// Clones refer to the same changes. Locks are not staged, they are those of the
/// filesystem below and have to be in a directory that it has.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, StagedFs};
///
/// let base = Arc::new(MemoryFs::new());
/// let staged = StagedFs::new(base.clone());
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
/// assert!((&*base as &dyn Filesystem).read(Path::new("/file")).is_err());
/// staged.apply()?;
/// assert_eq!((&*base as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct StagedFs {
    inner: Native,
}

/// How something came to differ from what is in the filesystem below.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{ChangeKind, Filesystem, MemoryFs, StagedFs};
///
/// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
/// assert_eq!(staged.changes()?[0].change, ChangeKind::Created);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    /// The path did not exist in the base filesystem.
    Created,
    /// The entry at the path existed and has different contents or metadata.
    Changed,
    /// The path no longer exists.
    Removed,
    /// From this path, along with everything in it if it is a directory.
    Moved(PathBuf),
}

/// What applying everything that is staged would do to a path.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, StagedFs};
///
/// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
/// let change = &staged.changes()?[0];
/// assert_eq!(change.path, Path::new("/file"));
/// assert!(change.before.is_none());
/// assert!(change.after.is_some());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Change {
    /// The affected path.
    pub path: PathBuf,
    /// How the entry differs from the base filesystem.
    pub change: ChangeKind,
    /// What is lost or replaced. This is not there if it is moved to somewhere
    /// else.
    pub before: Option<Contents>,
    /// What is staged at the path, or `None` if it is removed.
    pub after: Option<Contents>,
}

/// One side of a [`Change`], which can be used until what is staged is applied.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, StagedFs};
///
/// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
/// let contents = staged.changes()?[0].after.as_ref().unwrap().clone();
/// assert_eq!(contents.metadata().size, 5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct Contents {
    metadata: Metadata,
    source: Source<PathBuf>,
    base: Arc<dyn Filesystem>,
}

/// Something that is done when applying what is staged.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, StagedFs};
///
/// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
/// staged.create_dir_all(Path::new("/dir"))?;
/// assert_eq!(staged.operations()[0].name(), "create_dir");
/// assert_eq!(staged.operations()[0].path(), Path::new("/dir"));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    kind: OperationKind<PathBuf>,
}

impl Operation {
    fn new(kind: OperationKind<PathBuf>) -> Self {
        Self { kind }
    }

    /// The stable, machine-readable operation name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match &self.kind {
            OperationKind::CreateDir { .. } => "create_dir",
            OperationKind::Create { .. } => "create",
            OperationKind::Symlink { .. } => "symlink",
            OperationKind::HardLink { .. } => "hard_link",
            OperationKind::Copy { .. } => "copy",
            OperationKind::Rename { .. } => "rename",
            OperationKind::RemoveFile { .. } => "remove_file",
            OperationKind::RemoveDir { .. } => "remove_dir",
        }
    }

    /// The primary destination path affected by this operation.
    #[must_use]
    pub fn path(&self) -> &Path {
        match &self.kind {
            OperationKind::CreateDir { path }
            | OperationKind::Create { path, .. }
            | OperationKind::Symlink { path, .. }
            | OperationKind::HardLink { path, .. }
            | OperationKind::Copy { to: path, .. }
            | OperationKind::Rename { to: path, .. }
            | OperationKind::RemoveFile { path }
            | OperationKind::RemoveDir { path } => path,
        }
    }

    /// The source path for operations involving two paths.
    #[must_use]
    pub fn source(&self) -> Option<&Path> {
        match &self.kind {
            OperationKind::HardLink { original, .. } => Some(original),
            OperationKind::Copy { from, .. } | OperationKind::Rename { from, .. } => Some(from),
            _ => None,
        }
    }

    /// The symbolic-link target, if this is a symlink operation.
    #[must_use]
    pub fn target(&self) -> Option<&Path> {
        match &self.kind {
            OperationKind::Symlink { target, .. } => Some(target),
            _ => None,
        }
    }

    /// Whether a created file is executable. Only Unix has this.
    #[cfg(unix)]
    #[must_use]
    pub fn executable(&self) -> Option<bool> {
        match &self.kind {
            OperationKind::Create { executable, .. } => Some(*executable),
            _ => None,
        }
    }
}

/// Why not everything that was staged has been applied.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, StagedFs};
///
/// let base = Arc::new(MemoryFs::new());
/// base.put("/file", b"before")?;
/// let staged = StagedFs::new(base.clone());
/// staged.remove_file(Path::new("/file"))?;
/// base.put("/file", b"after")?;
/// let error = staged.apply().unwrap_err();
/// assert_eq!(error.operation.name(), "remove_file");
/// assert_eq!(error.operation.path(), Path::new("/file"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ApplyError {
    /// What was not done.
    pub operation: Operation,
    /// Everything that was done before that, in order.
    pub applied: Vec<Operation>,
    /// Why the operation failed.
    pub reason: Reason,
}

/// The reason an apply operation failed.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, Reason, StagedFs};
///
/// let base = Arc::new(MemoryFs::new());
/// base.put("/file", b"before")?;
/// let staged = StagedFs::new(base.clone());
/// staged.remove_file(Path::new("/file"))?;
/// base.put("/file", b"after")?;
/// let error = staged.apply().unwrap_err();
/// assert!(matches!(
///     error.reason,
///     Reason::Changed(path) if path == Path::new("/file")
/// ));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub enum Reason {
    /// Something else has changed what is at this path since it was staged.
    Changed(PathBuf),
    /// An operation on the base filesystem returned an error.
    Failed(io::Error),
}

impl Contents {
    /// What is known about it.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, Kind, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base);
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// let metadata = staged.changes()?[0].after.as_ref().unwrap().metadata();
    /// assert_eq!(metadata.kind, Kind::File);
    /// assert_eq!(metadata.size, 5);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn metadata(&self) -> Metadata {
        self.metadata
    }

    /// Open a file.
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
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base);
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// let mut file = staged.changes()?[0].after.as_ref().unwrap().open()?;
    /// let mut text = String::new();
    /// file.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn open(&self) -> io::Result<File> {
        let contents = common::Contents {
            metadata: self.metadata,
            source: self.source.clone(),
        };

        common::open(&contents, |path| self.base.open(path))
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
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base);
    /// staged.symlink(Path::new("target"), Path::new("/link"))?;
    /// let contents = &staged.changes()?[0].after;
    /// assert_eq!(
    ///     contents.as_ref().unwrap().target()?,
    ///     Path::new("target"),
    /// );
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn target(&self) -> io::Result<PathBuf> {
        match &self.source {
            Source::Symlink(target) => Ok(target.clone()),
            Source::Base(path) => self.base.read_link(path),
            _ => error(io::ErrorKind::InvalidInput),
        }
    }

    fn new<U>(
        contents: common::Contents<Vec<U>>,
        base: &Arc<dyn Filesystem>,
        path: fn(Vec<U>) -> PathBuf,
    ) -> Self {
        Self {
            metadata: contents.metadata,
            source: contents.source.map(path),
            base: base.clone(),
        }
    }
}

impl Change {
    /// What it is, or was if it is removed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, Kind, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base);
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// assert_eq!(staged.changes()?[0].kind(), Some(Kind::File));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn kind(&self) -> Option<Kind> {
        let contents = self.after.as_ref().or(self.before.as_ref())?;
        Some(contents.metadata.kind)
    }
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
            inner: Native::new(base),
        }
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
        self.inner.base()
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

    /// The same as [`StagedFs::create_from`], for a file that its owner is
    /// allowed to execute. Only Unix has this.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be staged.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Elsewhere, Filesystem, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base.clone());
    /// let read: Elsewhere = Arc::new(|| Ok(b"binary".to_vec()));
    /// staged.create_from_executable(Path::new("/program"), 6, read)?;
    /// staged.apply()?;
    /// assert!(base.metadata(Path::new("/program"))?.executable);
    /// # }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(unix)]
    pub fn create_from_executable(
        &self,
        path: &Path,
        size: u64,
        read: Elsewhere,
    ) -> io::Result<()> {
        self.inner.create_from_executable(&units(path), size, read)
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
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// let changes = staged.changes()?;
    /// assert_eq!(changes[0].path, Path::new("/file"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn changes(&self) -> io::Result<Vec<Change>> {
        Ok(changes(
            self.inner.changes()?,
            self.inner.base(),
            native::path,
        ))
    }

    /// Everything that applying what is staged would do, in order. This is worked
    /// out by comparing what is staged to what is in the filesystem below, and
    /// is not what was done to get there.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// let operations = staged.operations();
    /// assert_eq!(operations.len(), 1);
    /// assert_eq!(operations[0].name(), "create");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn operations(&self) -> Vec<Operation> {
        let operations = self.inner.operations().into_iter();
        operations
            .map(|kind| operation(kind, native::path))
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
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base.clone());
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// staged.apply()?;
    /// assert_eq!((&*base as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// assert!(staged.operations().is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn apply(&self) -> Result<(), ApplyError> {
        self.inner
            .apply()
            .map_err(|failure| apply_error(failure, native::path))
    }
}

/// What is staged, with paths made of units written as paths by `path`.
pub(crate) fn changes<U>(
    changes: Vec<common::Change<Vec<U>>>,
    base: &Arc<dyn Filesystem>,
    path: fn(Vec<U>) -> PathBuf,
) -> Vec<Change> {
    let changes = changes.into_iter().map(|change| Change {
        path: path(change.path),
        change: match change.diff {
            Diff::Created => ChangeKind::Created,
            Diff::Changed => ChangeKind::Changed,
            Diff::Removed => ChangeKind::Removed,
            Diff::Moved(from) => ChangeKind::Moved(path(from)),
        },
        before: change.before.map(|c| Contents::new(c, base, path)),
        after: change.after.map(|c| Contents::new(c, base, path)),
    });

    changes.collect()
}

/// Something that is done, see [`changes`].
pub(crate) fn operation<U>(kind: OperationKind<Vec<U>>, path: fn(Vec<U>) -> PathBuf) -> Operation {
    Operation::new(kind.map(path))
}

/// Why applying failed, see [`changes`].
pub(crate) fn apply_error<U>(
    failure: common::Failure<Vec<U>>,
    path: fn(Vec<U>) -> PathBuf,
) -> ApplyError {
    ApplyError {
        operation: operation(failure.operation, path),
        applied: failure
            .applied
            .into_iter()
            .map(|kind| operation(kind, path))
            .collect(),
        reason: match failure.reason {
            common::Reason::Changed(changed) => Reason::Changed(path(changed)),
            common::Reason::Failed(error) => Reason::Failed(error),
        },
    }
}

impl crate::filesystem::sealed::FilesystemSealed for StagedFs {
    fn is_dir_link(&self, path: &Path) -> io::Result<bool> {
        self.inner.is_dir_link(&units(path))
    }

    fn symlink_as(&self, target: &Path, path: &Path, dir: bool) -> io::Result<()> {
        self.inner.symlink_as(&units(target), &units(path), dir)
    }
}

impl Filesystem for StagedFs {
    fn current_dir(&self) -> io::Result<PathBuf> {
        Ok(native::path(self.inner.current_dir()?))
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        self.inner.set_current_dir(&units(path))
    }

    #[cfg(unix)]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        self.inner.capabilities(&units(path))
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.inner.metadata(&units(path))
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.inner.symlink_metadata(&units(path))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(native::path(self.inner.read_link(&units(path))?))
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(native::path(self.inner.canonicalize(&units(path))?))
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let entries = self.inner.read_dir(&units(path))?.into_iter();

        let entries = entries.map(|(name, kind)| DirEntry {
            path: path.join(native::name(name)),
            kind,
        });

        Ok(entries.collect())
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.inner.create_dir_all(&units(path))
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        self.inner.open(&units(path))
    }

    fn create(&self, path: &Path) -> io::Result<File> {
        self.inner.create(&units(path))
    }

    #[cfg(unix)]
    fn create_executable(&self, path: &Path) -> io::Result<File> {
        self.inner.create_executable(&units(path))
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        self.inner.symlink(&units(target), &units(path))
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        self.inner.hard_link(&units(original), &units(path))
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.inner.copy(&units(from), &units(to))
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.inner.rename(&units(from), &units(to))
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        self.inner.exchange(&units(a), &units(b))
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.inner.remove_file(&units(path))
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.inner.remove_dir(&units(path))
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        self.inner.remove_dir_all(&units(path))
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        self.inner.try_lock(&units(path))
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        self.inner.lock(&units(path))
    }
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            OperationKind::CreateDir { path } | OperationKind::Create { path, .. } => {
                write!(f, "creating {}", path.display())
            }
            OperationKind::Symlink { target, path } => {
                write!(f, "linking {} to {}", path.display(), target.display())
            }
            OperationKind::HardLink { original, path } => {
                write!(f, "linking {} to {}", path.display(), original.display())
            }
            OperationKind::Copy { from, to } => {
                write!(f, "copying {} to {}", from.display(), to.display())
            }
            OperationKind::Rename { from, to } => {
                write!(f, "moving {} to {}", from.display(), to.display())
            }
            OperationKind::RemoveFile { path } | OperationKind::RemoveDir { path } => {
                write!(f, "removing {}", path.display())
            }
        }
    }
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.operation.fmt(f)
    }
}

impl std::error::Error for ApplyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.reason {
            Reason::Failed(error) => Some(error),
            reason @ Reason::Changed(_) => Some(reason),
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed(path) => write!(f, "{} was changed in the meantime", path.display()),
            Self::Failed(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Reason {}
