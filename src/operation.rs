//! What is done to a filesystem, with paths written as `P`, which is what is
//! done when what is staged is applied, and what a filesystem in memory says
//! that it is about to do.

use std::path::PathBuf;

use alloc::string::{String, ToString};

use core::fmt;
use core::ops::Deref;

#[cfg(any(unix, windows))]
use crate::Permissions;
use crate::time::Times;
use crate::{unix, windows};

/// What is done to a filesystem, at paths written as `P`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OperationKind<P> {
    CreateDir {
        path: P,
    },
    /// A directory created with no more than `mode`, less the umask, which
    /// only those on Unix have.
    CreateDirWithMode {
        path: P,
        mode: u32,
    },
    Create {
        path: P,
    },
    /// A file created with no more than `mode`, less the umask, which only
    /// those on Unix have.
    CreateWithMode {
        path: P,
        mode: u32,
    },
    /// What is in a file that is there is replaced, and it still is the same
    /// file.
    Write {
        path: P,
    },
    SetMode {
        path: P,
        mode: u32,
    },
    /// Whether what is at a path can only be read, not what it leads to if it
    /// is a symbolic link, which only those on Windows have.
    SetOnlyRead {
        path: P,
        only_read: bool,
    },
    /// The times of what is at a path, not what it leads to if it is a
    /// symbolic link, which are set once everything else is done.
    SetTimes {
        path: P,
        times: Times,
    },
    Symlink {
        target: P,
        path: P,
    },
    HardLink {
        original: P,
        path: P,
    },
    Copy {
        from: P,
        to: P,
    },
    Rename {
        from: P,
        to: P,
    },
    /// Which is never done to apply what is staged.
    Exchange {
        a: P,
        b: P,
    },
    RemoveFile {
        path: P,
    },
    RemoveDir {
        path: P,
    },
}

impl<P> OperationKind<P> {
    /// Where it is done.
    pub(crate) fn path(&self) -> &P {
        match self {
            Self::CreateDir { path, .. }
            | Self::CreateDirWithMode { path, .. }
            | Self::Create { path, .. }
            | Self::CreateWithMode { path, .. }
            | Self::Write { path, .. }
            | Self::SetMode { path, .. }
            | Self::SetOnlyRead { path, .. }
            | Self::SetTimes { path, .. }
            | Self::Symlink { path, .. }
            | Self::HardLink { path, .. }
            | Self::Copy { to: path, .. }
            | Self::Rename { to: path, .. }
            | Self::Exchange { b: path, .. }
            | Self::RemoveFile { path }
            | Self::RemoveDir { path } => path,
        }
    }

    /// The same, with paths written in another way.
    #[cfg(any(feature = "staged", unix, windows))]
    pub(crate) fn map<Q>(self, mut f: impl FnMut(P) -> Q) -> OperationKind<Q> {
        match self {
            Self::CreateDir { path } => OperationKind::CreateDir { path: f(path) },
            Self::CreateDirWithMode { path, mode } => OperationKind::CreateDirWithMode {
                path: f(path),
                mode,
            },
            Self::Create { path } => OperationKind::Create { path: f(path) },
            Self::CreateWithMode { path, mode } => OperationKind::CreateWithMode {
                path: f(path),
                mode,
            },
            Self::Write { path } => OperationKind::Write { path: f(path) },
            Self::SetMode { path, mode } => OperationKind::SetMode {
                path: f(path),
                mode,
            },
            Self::SetOnlyRead { path, only_read } => OperationKind::SetOnlyRead {
                path: f(path),
                only_read,
            },
            Self::SetTimes { path, times } => OperationKind::SetTimes {
                path: f(path),
                times,
            },
            Self::Symlink { target, path } => OperationKind::Symlink {
                target: f(target),
                path: f(path),
            },
            Self::HardLink { original, path } => OperationKind::HardLink {
                original: f(original),
                path: f(path),
            },
            Self::Copy { from, to } => OperationKind::Copy {
                from: f(from),
                to: f(to),
            },
            Self::Rename { from, to } => OperationKind::Rename {
                from: f(from),
                to: f(to),
            },
            Self::Exchange { a, b } => OperationKind::Exchange { a: f(a), b: f(b) },
            Self::RemoveFile { path } => OperationKind::RemoveFile { path: f(path) },
            Self::RemoveDir { path } => OperationKind::RemoveDir { path: f(path) },
        }
    }
}

/// Something that is done to a filesystem, which is what applying what is staged
/// does, and what a filesystem in memory says that it is about to do, see
/// [`Memory::before_change`].
///
/// [`Memory::before_change`]: crate::unix::Memory::before_change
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
    #[cfg(any(feature = "staged", unix, windows))]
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
            OperationKind::Exchange { .. } => "exchange",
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
        self.kind.path()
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
            OperationKind::Exchange { a, .. } => Some(a),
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
        OperationKind::Exchange { a, b } => {
            write!(f, "exchanging {} and {}", show(a), show(b))
        }
        OperationKind::RemoveFile { path } | OperationKind::RemoveDir { path } => {
            write!(f, "removing {}", show(path))
        }
    }
}

/// A path that behaves like on Unix as it is shown.
pub(crate) fn show_unix(path: &unix::PathBuf) -> String {
    String::from_utf8_lossy(path.as_bytes()).into_owned()
}

/// A path that behaves like on Windows as it is shown.
pub(crate) fn show_windows(path: &windows::PathBuf) -> String {
    String::from_utf16_lossy(path.as_wide())
}

impl fmt::Display for Operation<PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        operation(&self.kind, f, |path| path.display().to_string())
    }
}

impl fmt::Display for Operation<unix::PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        operation(&self.kind, f, show_unix)
    }
}

impl fmt::Display for Operation<windows::PathBuf> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        operation(&self.kind, f, show_windows)
    }
}
