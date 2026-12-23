//! What is staged, and what is done when it is applied, with paths written
//! as `P`. That is [`PathBuf`] for [`Staged`], bytes for [`unix::Staged`] and
//! 16-bit units for [`windows::Staged`].
//!
//! [`Staged`]: crate::Staged
//! [`unix::Staged`]: crate::unix::Staged
//! [`windows::Staged`]: crate::windows::Staged

use std::io;
use std::path::PathBuf;

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use core::fmt;
use core::ops::Deref;

use crate::metadata::Stat;
use crate::shared::{Platform, error};
use crate::{File, Kind, unix, windows};
#[cfg(any(unix, windows))]
use crate::{Metadata, Permissions};

use super::common::{self, Diff, OperationKind, Source};

/// How something came to differ from what is in the filesystem below.
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use std::path::Path;
/// use terrarium::{ChangeKind, Memory, Staged};
///
/// let staged = Staged::new(Memory::new());
/// staged.create_new(Path::new("/file"))?.write_all(b"hello")?;
/// assert_eq!(staged.changes()?[0].change, ChangeKind::Created);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind<P = PathBuf> {
    /// The path did not exist in the base filesystem.
    Created,
    /// The entry at the path existed and has different contents or metadata.
    Changed,
    /// The path no longer exists.
    Removed,
    /// From this path, along with everything in it if it is a directory.
    Moved(P),
}

/// What applying everything that is staged would do to a path.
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
/// let change = &staged.changes()?[0];
/// assert_eq!(change.path, Path::new("/file"));
/// assert!(change.before.is_none());
/// assert!(change.after.is_some());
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
/// let change = &staged.changes()?[0];
/// assert_eq!(change.path, Path::new(r"C:\file"));
/// assert!(change.before.is_none());
/// assert!(change.after.is_some());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Change<P = PathBuf> {
    /// The affected path.
    pub path: P,
    /// How the entry differs from the base filesystem.
    pub change: ChangeKind<P>,
    /// What is lost or replaced. This is not there if it is moved to somewhere
    /// else.
    pub before: Option<Contents<P>>,
    /// What is staged at the path, or `None` if it is removed.
    pub after: Option<Contents<P>>,
}

/// One side of a [`Change`], which can be used until what is staged is applied.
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
/// let contents = staged.changes()?[0].after.as_ref().unwrap().clone();
/// assert_eq!(contents.metadata().len(), 5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct Contents<P = PathBuf> {
    pub(crate) metadata: Stat,
    source: Source<P>,
    below: Arc<Below<P>>,
}

/// What opens a file below, given a path written as `P`.
type Open<P> = Box<dyn Fn(&P) -> io::Result<File> + Send + Sync>;

/// What reads where a symbolic link below leads, given a path written as `P`.
type ReadLink<P> = Box<dyn Fn(&P) -> io::Result<P> + Send + Sync>;

/// What is read from the filesystem below, given paths written as `P`.
pub(crate) struct Below<P> {
    platform: Platform,
    open: Open<P>,
    read_link: ReadLink<P>,
}

impl<P: 'static> Below<P> {
    pub(crate) fn new(
        platform: Platform,
        open: impl Fn(&P) -> io::Result<File> + Send + Sync + 'static,
        read_link: impl Fn(&P) -> io::Result<P> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            platform,
            open: Box::new(open),
            read_link: Box::new(read_link),
        })
    }

    /// The same, given paths written as `Q`, which are written as `P` with
    /// `back`. That can fail, since not every path can be written every way.
    #[cfg_attr(
        not(any(unix, windows)),
        expect(
            dead_code,
            reason = "only the paths of this platform are written as those of std"
        )
    )]
    pub(crate) fn map<Q: 'static>(
        self: Arc<Self>,
        f: fn(P) -> Q,
        back: fn(&Q) -> io::Result<P>,
    ) -> Arc<Below<Q>> {
        let other = self.clone();

        Below::new(
            self.platform,
            move |path| (self.open)(&back(path)?),
            move |path| Ok(f((other.read_link)(&back(path)?)?)),
        )
    }
}

/// The same changes, with paths written as `Q`, which are written as `P` with
/// `back` to read what is below.
#[cfg_attr(
    not(any(unix, windows)),
    expect(
        dead_code,
        reason = "only the paths of this platform are written as those of std"
    )
)]
pub(crate) fn map_changes<P: 'static, Q: 'static>(
    changes: Vec<Change<P>>,
    f: fn(P) -> Q,
    back: fn(&Q) -> io::Result<P>,
) -> Vec<Change<Q>> {
    let below = changes.iter().find_map(|change| {
        let contents = change.before.as_ref().or(change.after.as_ref())?;
        Some(contents.below.clone().map(f, back))
    });

    let map = |change: Change<P>| change.map(f, below.as_ref());
    changes.into_iter().map(map).collect()
}

/// Something that is done when applying what is staged.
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
/// let staged = Staged::new(Memory::new());
/// staged.create_dir_all(Path::new("/dir"))?;
/// assert_eq!(staged.operations()[0].name(), "create_dir");
/// assert_eq!(staged.operations()[0].path(), Path::new("/dir"));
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
/// let staged = Staged::new(Memory::new());
/// staged.create_dir_all(Path::new(r"C:\dir"))?;
/// assert_eq!(staged.operations()[0].name(), "create_dir");
/// assert_eq!(staged.operations()[0].path(), Path::new(r"C:\dir"));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation<P = PathBuf> {
    kind: OperationKind<P>,
}

impl<P> Operation<P> {
    pub(crate) fn new(kind: OperationKind<P>) -> Self {
        Self { kind }
    }

    /// The same, with paths written another way.
    pub(crate) fn map<Q>(self, f: fn(P) -> Q) -> Operation<Q> {
        Operation::new(self.kind.map(f))
    }

    /// The stable, machine-readable operation name.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let staged = Staged::new(Memory::new());
    /// staged.create_dir_all(Path::new("/dir"))?;
    /// assert_eq!(staged.operations()[0].name(), "create_dir");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match &self.kind {
            OperationKind::CreateDir { .. } => "create_dir",
            OperationKind::CreateDirWithMode { .. } => "create_dir_with_mode",
            OperationKind::Create { .. } => "create",
            OperationKind::CreateWithMode { .. } => "create_with_mode",
            OperationKind::Write { .. } => "write",
            OperationKind::SetMode { .. } | OperationKind::SetOnlyRead { .. } => "set_permissions",
            OperationKind::SetTimes { .. } => "set_times",
            OperationKind::Symlink { .. } => "symlink",
            OperationKind::HardLink { .. } => "hard_link",
            OperationKind::Copy { .. } => "copy",
            OperationKind::Rename { .. } => "rename",
            OperationKind::RemoveFile { .. } => "remove_file",
            OperationKind::RemoveDir { .. } => "remove_dir",
        }
    }

    /// The primary destination path affected by this operation.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// staged.create_dir_all(b"/dir")?;
    /// assert_eq!(staged.operations()[0].path(), unix::Path::new("/dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn path(&self) -> &P::Target
    where
        P: Deref,
    {
        match &self.kind {
            OperationKind::CreateDir { path, .. }
            | OperationKind::CreateDirWithMode { path, .. }
            | OperationKind::Create { path, .. }
            | OperationKind::CreateWithMode { path, .. }
            | OperationKind::Write { path, .. }
            | OperationKind::SetMode { path, .. }
            | OperationKind::SetOnlyRead { path, .. }
            | OperationKind::SetTimes { path, .. }
            | OperationKind::Symlink { path, .. }
            | OperationKind::HardLink { path, .. }
            | OperationKind::Copy { to: path, .. }
            | OperationKind::Rename { to: path, .. }
            | OperationKind::RemoveFile { path }
            | OperationKind::RemoveDir { path } => path,
        }
    }

    /// The source path for operations involving two paths.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/from", b"hello")?;
    /// let staged = unix::Staged::new(base);
    /// staged.rename(b"/from", b"/to")?;
    /// let operation = &staged.operations()[0];
    /// assert_eq!(operation.name(), "rename");
    /// assert_eq!(operation.source(), Some(unix::Path::new("/from")));
    /// assert_eq!(operation.path(), unix::Path::new("/to"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn source(&self) -> Option<&P::Target>
    where
        P: Deref,
    {
        match &self.kind {
            OperationKind::HardLink { original, .. } => Some(original),
            OperationKind::Copy { from, .. } | OperationKind::Rename { from, .. } => Some(from),
            _ => None,
        }
    }

    /// The symbolic-link target, if this is a symlink operation.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// staged.symlink(b"target", b"/link")?;
    /// let operation = &staged.operations()[0];
    /// assert_eq!(operation.name(), "symlink");
    /// assert_eq!(operation.target(), Some(unix::Path::new("target")));
    /// assert_eq!(operation.source(), None);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn target(&self) -> Option<&P::Target>
    where
        P: Deref,
    {
        match &self.kind {
            OperationKind::Symlink { target, .. } => Some(target),
            _ => None,
        }
    }

    /// The permission bits that something is created with or that are set.
    fn mode(&self) -> Option<u32> {
        match &self.kind {
            OperationKind::CreateDirWithMode { mode, .. }
            | OperationKind::CreateWithMode { mode, .. }
            | OperationKind::SetMode { mode, .. } => Some(*mode),
            _ => None,
        }
    }

    /// Whether something is set to only be read.
    fn only_read(&self) -> Option<bool> {
        match &self.kind {
            OperationKind::SetOnlyRead { only_read, .. } => Some(*only_read),
            _ => None,
        }
    }
}

#[cfg(any(unix, windows))]
impl Operation<PathBuf> {
    /// The permissions that something is created with, which the umask can take
    /// some of away on Unix, or that are set. Something that is created without
    /// any gets what the filesystem gives it.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Memory, Staged};
    ///
    /// let base = Memory::new();
    /// base.put("/file", b"hello")?;
    /// let staged = Staged::new(base);
    /// let mut permissions = staged.metadata("/file")?.permissions();
    /// permissions.set_readonly(true);
    /// staged.set_permissions("/file", permissions)?;
    /// let operations = staged.operations();
    /// assert_eq!(operations[0].name(), "set_permissions");
    /// assert_eq!(operations[0].permissions(), Some(permissions));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn permissions(&self) -> Option<Permissions> {
        #[cfg(unix)]
        let native = self.mode().map(unix::Permissions::from_mode);
        #[cfg(windows)]
        let native = self.only_read().map(windows::Permissions::from_readonly);
        native.map(Permissions::from_native)
    }
}

impl Operation<unix::PathBuf> {
    /// The permission bits that something is created with, which the umask
    /// can take some of away, or that are set. Something that is created
    /// without any gets what the filesystem gives it.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/secret", b"hello")?;
    /// let staged = unix::Staged::new(base);
    /// let private = unix::Permissions::from_mode(0o600);
    /// staged.set_permissions(b"/secret", private)?;
    /// let operations = staged.operations();
    /// assert_eq!(operations[0].name(), "set_permissions");
    /// assert_eq!(operations[0].permissions(), Some(private));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn permissions(&self) -> Option<unix::Permissions> {
        self.mode().map(unix::Permissions::from_mode)
    }
}

impl Operation<windows::PathBuf> {
    /// Whether something is set to only be read, or not to.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let base = windows::Memory::new();
    /// base.put(&w(r"C:\file"), b"hello")?;
    /// let staged = windows::Staged::new(base);
    /// let mut permissions = staged.metadata(&w(r"C:\file"))?.permissions();
    /// permissions.set_readonly(true);
    /// staged.set_permissions(&w(r"C:\file"), permissions)?;
    /// let operations = staged.operations();
    /// assert_eq!(operations[0].name(), "set_permissions");
    /// assert_eq!(operations[0].permissions(), Some(permissions));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn permissions(&self) -> Option<windows::Permissions> {
        self.only_read().map(windows::Permissions::from_readonly)
    }
}

/// Why not everything that was staged has been applied.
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
/// let base = Memory::new();
/// base.put("/file", b"before")?;
/// let staged = Staged::new(base.clone());
/// staged.remove_file(Path::new("/file"))?;
/// base.put("/file", b"after")?;
/// let error = staged.apply().unwrap_err();
/// assert_eq!(error.operation.name(), "remove_file");
/// assert_eq!(error.operation.path(), Path::new("/file"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// On Windows:
///
#[cfg_attr(windows, doc = "```")]
#[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
/// use std::path::Path;
/// use terrarium::{Memory, Staged};
///
/// let base = Memory::new();
/// base.put(r"C:\file", b"before")?;
/// let staged = Staged::new(base.clone());
/// staged.remove_file(Path::new(r"C:\file"))?;
/// base.put(r"C:\file", b"after")?;
/// let error = staged.apply().unwrap_err();
/// assert_eq!(error.operation.name(), "remove_file");
/// assert_eq!(error.operation.path(), Path::new(r"C:\file"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ApplyError<P = PathBuf> {
    /// What was not done.
    pub operation: Operation<P>,
    /// Everything that was done before that, in order.
    pub applied: Vec<Operation<P>>,
    /// Why the operation failed.
    pub reason: Reason<P>,
}

impl<P> ApplyError<P> {
    /// Why something that was staged could not be applied.
    pub(crate) fn new(failure: common::Failure<P>) -> Self {
        Self {
            operation: Operation::new(failure.operation),
            applied: failure.applied.into_iter().map(Operation::new).collect(),
            reason: match failure.reason {
                common::Reason::Changed(path) => Reason::Changed(path),
                common::Reason::Failed(error) => Reason::Failed(error),
            },
        }
    }

    /// The same, with paths written another way.
    pub(crate) fn map<Q>(self, f: fn(P) -> Q) -> ApplyError<Q> {
        ApplyError {
            operation: self.operation.map(f),
            applied: self
                .applied
                .into_iter()
                .map(|operation| operation.map(f))
                .collect(),
            reason: match self.reason {
                Reason::Changed(path) => Reason::Changed(f(path)),
                Reason::Failed(error) => Reason::Failed(error),
            },
        }
    }
}

/// The reason an apply operation failed.
///
/// # Examples
///
/// On Unix:
///
#[cfg_attr(unix, doc = "```")]
#[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
/// use std::path::Path;
/// use terrarium::{Memory, Reason, Staged};
///
/// let base = Memory::new();
/// base.put("/file", b"before")?;
/// let staged = Staged::new(base.clone());
/// staged.remove_file(Path::new("/file"))?;
/// base.put("/file", b"after")?;
/// let error = staged.apply().unwrap_err();
/// assert!(matches!(
///     error.reason,
///     Reason::Changed(path) if path == Path::new("/file")
/// ));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// On Windows:
///
#[cfg_attr(windows, doc = "```")]
#[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
/// use std::path::Path;
/// use terrarium::{Memory, Reason, Staged};
///
/// let base = Memory::new();
/// base.put(r"C:\file", b"before")?;
/// let staged = Staged::new(base.clone());
/// staged.remove_file(Path::new(r"C:\file"))?;
/// base.put(r"C:\file", b"after")?;
/// let error = staged.apply().unwrap_err();
/// assert!(matches!(
///     error.reason,
///     Reason::Changed(path) if path == Path::new(r"C:\file")
/// ));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub enum Reason<P = PathBuf> {
    /// Something else has changed what is at this path since it was staged.
    Changed(P),
    /// An operation on the base filesystem returned an error.
    Failed(io::Error),
}

#[cfg(any(unix, windows))]
impl Contents<PathBuf> {
    /// What is known about it.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let base = Memory::new();
    /// let staged = Staged::new(base);
    /// staged.create_new(Path::new("/file"))?.write_all(b"hello")?;
    /// let metadata = staged.changes()?[0].after.as_ref().unwrap().metadata();
    /// assert!(metadata.is_file());
    /// assert_eq!(metadata.len(), 5);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn metadata(&self) -> Metadata {
        Metadata::from(self.metadata)
    }
}

impl Contents<unix::PathBuf> {
    /// What is known about it, staged by a [`unix::Staged`].
    ///
    /// [`unix::Staged`]: crate::unix::Staged
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// drop(staged.create_new(b"/program")?);
    /// staged.set_permissions(b"/program", unix::Permissions::from_mode(0o755))?;
    /// let metadata = staged.changes()?[0].after.as_ref().unwrap().metadata();
    /// assert!(metadata.is_file());
    /// assert!(metadata.executable());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn metadata(&self) -> unix::Metadata {
        unix::Metadata::from(self.metadata)
    }
}

impl Contents<windows::PathBuf> {
    /// What is known about it, staged by a [`windows::Staged`].
    ///
    /// [`windows::Staged`]: crate::windows::Staged
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let staged = windows::Staged::new(windows::Memory::new());
    /// staged.create_dir_all(&w(r"C:\dir"))?;
    /// let metadata = staged.changes()?[0].after.as_ref().unwrap().metadata();
    /// assert!(metadata.is_dir());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn metadata(&self) -> windows::Metadata {
        windows::Metadata::from(self.metadata)
    }
}

impl<P> Contents<P> {
    /// Open a file.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::{Read, Write};
    /// use std::path::Path;
    /// use terrarium::{Memory, Staged};
    ///
    /// let base = Memory::new();
    /// let staged = Staged::new(base);
    /// staged.create_new(Path::new("/file"))?.write_all(b"hello")?;
    /// let mut file = staged.changes()?[0].after.as_ref().unwrap().open()?;
    /// let mut text = String::new();
    /// file.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn open(&self) -> io::Result<File>
    where
        P: Clone,
    {
        let contents = common::Contents {
            metadata: self.metadata,
            source: self.source.clone(),
        };

        common::open(&contents, self.below.platform, |path| {
            (self.below.open)(path)
        })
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
    /// use terrarium::{Memory, Staged};
    ///
    /// let base = Memory::new();
    /// let staged = Staged::new(base);
    /// staged.symlink(Path::new("target"), Path::new("/link"))?;
    /// let contents = &staged.changes()?[0].after;
    /// assert_eq!(
    ///     contents.as_ref().unwrap().target()?,
    ///     Path::new("target"),
    /// );
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn target(&self) -> io::Result<P>
    where
        P: Clone,
    {
        match &self.source {
            Source::Symlink(target) => Ok(target.clone()),
            Source::Base(path) => (self.below.read_link)(path),
            _ => error(io::ErrorKind::InvalidInput),
        }
    }

    pub(crate) fn new(contents: common::Contents<P>, below: &Arc<Below<P>>) -> Self {
        Self {
            metadata: contents.metadata,
            source: contents.source,
            below: below.clone(),
        }
    }

    /// The same, with paths written another way.
    #[cfg_attr(
        not(any(unix, windows)),
        expect(
            dead_code,
            reason = "only the paths of this platform are written as those of std"
        )
    )]
    fn map<Q>(self, f: fn(P) -> Q, below: Arc<Below<Q>>) -> Contents<Q> {
        Contents {
            metadata: self.metadata,
            source: self.source.map(f),
            below,
        }
    }
}

impl<P> Change<P> {
    /// What is staged, as it is to the filesystem below.
    pub(crate) fn new(change: common::Change<P>, below: &Arc<Below<P>>) -> Self {
        Self {
            path: change.path,
            change: match change.diff {
                Diff::Created => ChangeKind::Created,
                Diff::Changed => ChangeKind::Changed,
                Diff::Removed => ChangeKind::Removed,
                Diff::Moved(from) => ChangeKind::Moved(from),
            },
            before: change.before.map(|c| Contents::new(c, below)),
            after: change.after.map(|c| Contents::new(c, below)),
        }
    }

    /// The same, with paths written another way.
    /// Contents are dropped if there is nothing to read them with, which there
    /// always is when there are any.
    #[cfg_attr(
        not(any(unix, windows)),
        expect(
            dead_code,
            reason = "only the paths of this platform are written as those of std"
        )
    )]
    fn map<Q>(self, f: fn(P) -> Q, below: Option<&Arc<Below<Q>>>) -> Change<Q> {
        Change {
            path: f(self.path),
            change: match self.change {
                ChangeKind::Created => ChangeKind::Created,
                ChangeKind::Changed => ChangeKind::Changed,
                ChangeKind::Removed => ChangeKind::Removed,
                ChangeKind::Moved(from) => ChangeKind::Moved(f(from)),
            },
            before: self.before.and_then(|c| Some(c.map(f, below?.clone()))),
            after: self.after.and_then(|c| Some(c.map(f, below?.clone()))),
        }
    }

    /// Whether it is a directory, or was if it is removed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Memory, Staged};
    ///
    /// let staged = Staged::new(Memory::new());
    /// staged.create_dir_all("/dir")?;
    /// assert!(staged.changes()?[0].is_dir());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn is_dir(&self) -> bool {
        self.kind() == Some(Kind::Dir)
    }

    /// Whether it is a regular file, or was if it is removed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Memory, Staged};
    ///
    /// let staged = Staged::new(Memory::new());
    /// staged.create_new("/file")?;
    /// assert!(staged.changes()?[0].is_file());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn is_file(&self) -> bool {
        self.kind() == Some(Kind::File)
    }

    /// Whether it is a symbolic link, or was if it is removed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Memory, Staged};
    ///
    /// let staged = Staged::new(Memory::new());
    /// staged.symlink("file", "/link")?;
    /// assert!(staged.changes()?[0].is_symlink());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn is_symlink(&self) -> bool {
        self.kind() == Some(Kind::Symlink)
    }

    fn kind(&self) -> Option<Kind> {
        let contents = self.after.as_ref().or(self.before.as_ref())?;
        Some(contents.metadata.kind())
    }
}

/// Show an operation, whose paths are shown with `show`.
fn operation<P>(
    kind: &OperationKind<P>,
    f: &mut fmt::Formatter<'_>,
    show: impl Fn(&P) -> String,
) -> fmt::Result {
    match kind {
        OperationKind::CreateDir { path, .. } | OperationKind::Create { path, .. } => {
            write!(f, "creating {}", show(path))
        }
        OperationKind::CreateDirWithMode { path, mode }
        | OperationKind::CreateWithMode { path, mode } => {
            write!(f, "creating {} with mode {mode:o}", show(path))
        }
        OperationKind::Write { path } => {
            write!(f, "writing to {}", show(path))
        }
        OperationKind::SetMode { path, mode } => {
            write!(f, "setting the mode of {} to {mode:o}", show(path))
        }
        OperationKind::SetOnlyRead { path, only_read } => match only_read {
            true => write!(f, "making {} read-only", show(path)),
            false => write!(f, "making {} writable", show(path)),
        },
        OperationKind::SetTimes { path, times } => {
            write!(f, "setting the times of {}", show(path))?;

            if let Some(modified) = times.modified {
                write!(f, ", modified to {}", crate::time::seconds(modified))?;
            }

            if let Some(created) = times.created {
                write!(f, ", created to {}", crate::time::seconds(created))?;
            }

            Ok(())
        }
        OperationKind::Symlink { target, path } => {
            write!(f, "linking {} to {}", show(path), show(target))
        }
        OperationKind::HardLink { original, path } => {
            write!(f, "linking {} to {}", show(path), show(original))
        }
        OperationKind::Copy { from, to } => {
            write!(f, "copying {} to {}", show(from), show(to))
        }
        OperationKind::Rename { from, to } => {
            write!(f, "moving {} to {}", show(from), show(to))
        }
        OperationKind::RemoveFile { path } | OperationKind::RemoveDir { path } => {
            write!(f, "removing {}", show(path))
        }
    }
}

/// Show why something failed, whose path is shown with `show`.
fn reason<P>(
    reason: &Reason<P>,
    f: &mut fmt::Formatter<'_>,
    show: impl Fn(&P) -> String,
) -> fmt::Result {
    match reason {
        Reason::Changed(path) => write!(f, "{} was changed in the meantime", show(path)),
        Reason::Failed(error) => fmt::Display::fmt(error, f),
    }
}

/// A path that behaves like on Unix as it is shown.
fn show_unix(path: &unix::PathBuf) -> String {
    String::from_utf8_lossy(path.as_bytes()).into_owned()
}

/// A path that behaves like on Windows as it is shown.
fn show_windows(path: &windows::PathBuf) -> String {
    String::from_utf16_lossy(path.as_wide())
}

impl fmt::Display for Operation<PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        operation(&self.kind, f, |path| path.display().to_string())
    }
}

impl fmt::Display for ApplyError<PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.operation.fmt(f)
    }
}

impl std::error::Error for ApplyError<PathBuf> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.reason {
            Reason::Failed(error) => Some(error),
            reason @ Reason::Changed(_) => Some(reason),
        }
    }
}

impl fmt::Display for Reason<PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        reason(self, f, |path| path.display().to_string())
    }
}

impl std::error::Error for Reason<PathBuf> {}

impl fmt::Display for Operation<unix::PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        operation(&self.kind, f, show_unix)
    }
}

impl fmt::Display for ApplyError<unix::PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.operation.fmt(f)
    }
}

impl std::error::Error for ApplyError<unix::PathBuf> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.reason {
            Reason::Failed(error) => Some(error),
            reason @ Reason::Changed(_) => Some(reason),
        }
    }
}

impl fmt::Display for Reason<unix::PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        reason(self, f, show_unix)
    }
}

impl std::error::Error for Reason<unix::PathBuf> {}

impl fmt::Display for Operation<windows::PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        operation(&self.kind, f, show_windows)
    }
}

impl fmt::Display for ApplyError<windows::PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.operation.fmt(f)
    }
}

impl std::error::Error for ApplyError<windows::PathBuf> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.reason {
            Reason::Failed(error) => Some(error),
            reason @ Reason::Changed(_) => Some(reason),
        }
    }
}

impl fmt::Display for Reason<windows::PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        reason(self, f, show_windows)
    }
}

impl std::error::Error for Reason<windows::PathBuf> {}
