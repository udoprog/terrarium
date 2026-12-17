//! What type something in a directory is, for either platform and for the
//! one that this is built for, like [`std::fs::FileType`].

use core::fmt;

use crate::Kind;
use crate::native::NativeFileType;

/// What type something in a directory is, like [`std::fs::FileType`]. It is
/// what a [`UnixFileType`] or a [`WindowsFileType`] is, whichever this is
/// built for, and what only one platform can say is there through
/// `unix::FileTypeExt` or `windows::FileTypeExt`, like it is with std.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, MemoryFs};
///
/// let fs = MemoryFs::new();
/// fs.put("/file", b"hello")?;
/// let file_type = fs.read_dir(Path::new("/"))?.next().unwrap()?.file_type()?;
/// assert!(file_type.is_file());
/// assert!(!file_type.is_dir());
/// assert!(!file_type.is_symlink());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileType(pub(crate) NativeFileType);

impl FileType {
    /// Whether it is a directory, which a symbolic link is not.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.create_dir_all(Path::new("/dir"))?;
    /// let file_type = fs.read_dir(Path::new("/"))?.next().unwrap()?.file_type()?;
    /// assert!(file_type.is_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_dir(&self) -> bool {
        self.0.is_dir()
    }

    /// Whether it is a regular file, which a symbolic link is not.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// let file_type = fs.read_dir(Path::new("/"))?.next().unwrap()?.file_type()?;
    /// assert!(file_type.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_file(&self) -> bool {
        self.0.is_file()
    }

    /// Whether it is a symbolic link, which is not followed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// fs.symlink(Path::new("/file"), Path::new("/link"))?;
    /// let link = fs
    ///     .read_dir(Path::new("/"))?
    ///     .find(|entry| entry.as_ref().is_ok_and(|entry| entry.file_name() == "link"))
    ///     .unwrap()?;
    /// assert!(link.file_type()?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_symlink(&self) -> bool {
        self.0.is_symlink()
    }
}

impl fmt::Debug for FileType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// What type something is on Unix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    not(unix),
    allow(
        dead_code,
        reason = "only what is real on Unix has devices, pipes and sockets"
    )
)]
pub(crate) enum UnixKind {
    File,
    Dir,
    Symlink,
    BlockDevice,
    CharDevice,
    Fifo,
    Socket,
    /// What none of the others are.
    Other,
}

/// What type something in a directory is in a filesystem that behaves like
/// one on Unix, like [`std::fs::FileType`] with what
/// [`std::os::unix::fs::FileTypeExt`] adds. It can be used on every host
/// platform.
///
/// [`std::os::unix::fs::FileTypeExt`]: https://doc.rust-lang.org/std/os/unix/fs/trait.FileTypeExt.html
///
/// # Examples
///
/// ```
/// use terrarium::UnixMemory;
///
/// let fs = UnixMemory::new();
/// fs.put(b"/file", b"hello")?;
/// let file_type = fs.read_dir(b"/")?.next().unwrap()?.file_type()?;
/// assert!(file_type.is_file());
/// assert!(!file_type.is_dir());
/// assert!(!file_type.is_symlink());
/// assert!(!file_type.is_fifo());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct UnixFileType(pub(crate) UnixKind);

impl UnixFileType {
    /// The type of something of `kind`, which is none of those that only
    /// Unix has if it is [`Kind::Other`].
    #[cfg_attr(
        not(any(feature = "memory", feature = "staged")),
        allow(dead_code, reason = "only what is in memory has no more than a kind")
    )]
    pub(crate) const fn from_kind(kind: Kind) -> Self {
        Self(match kind {
            Kind::File => UnixKind::File,
            Kind::Dir => UnixKind::Dir,
            Kind::Symlink => UnixKind::Symlink,
            Kind::Other => UnixKind::Other,
        })
    }

    /// What kind of thing it is, where everything that only Unix has is
    /// [`Kind::Other`].
    pub(crate) const fn kind(self) -> Kind {
        match self.0 {
            UnixKind::File => Kind::File,
            UnixKind::Dir => Kind::Dir,
            UnixKind::Symlink => Kind::Symlink,
            _ => Kind::Other,
        }
    }

    /// Whether it is a directory, which a symbolic link is not.
    #[must_use]
    pub const fn is_dir(&self) -> bool {
        matches!(self.0, UnixKind::Dir)
    }

    /// Whether it is a regular file, which a symbolic link is not.
    #[must_use]
    pub const fn is_file(&self) -> bool {
        matches!(self.0, UnixKind::File)
    }

    /// Whether it is a symbolic link, which is not followed.
    #[must_use]
    pub const fn is_symlink(&self) -> bool {
        matches!(self.0, UnixKind::Symlink)
    }

    /// Whether it is a block device.
    #[must_use]
    pub const fn is_block_device(&self) -> bool {
        matches!(self.0, UnixKind::BlockDevice)
    }

    /// Whether it is a character device.
    #[must_use]
    pub const fn is_char_device(&self) -> bool {
        matches!(self.0, UnixKind::CharDevice)
    }

    /// Whether it is a named pipe.
    #[must_use]
    pub const fn is_fifo(&self) -> bool {
        matches!(self.0, UnixKind::Fifo)
    }

    /// Whether it is a socket.
    #[must_use]
    pub const fn is_socket(&self) -> bool {
        matches!(self.0, UnixKind::Socket)
    }
}

impl fmt::Debug for UnixFileType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FileType").field(&self.0).finish()
    }
}

/// What type something in a directory is in a filesystem that behaves like
/// one on Windows, like [`std::fs::FileType`] with what
/// `std::os::windows::fs::FileTypeExt` adds. It can be used on every host
/// platform.
///
/// A symbolic link on Windows is made to be to a directory or to a file, and
/// is either way not a directory or a file itself.
///
/// # Examples
///
/// ```
/// use terrarium::WindowsMemory;
///
/// let units = |path: &str| path.encode_utf16().collect::<Vec<_>>();
/// let fs = WindowsMemory::new();
/// fs.create_dir_all(&units(r"C:\dir"))?;
/// fs.symlink(&units(r"C:\dir"), &units(r"C:\link"))?;
/// let link = fs
///     .read_dir(&units(r"C:\"))?
///     .find(|entry| entry.as_ref().is_ok_and(|entry| entry.file_name() == units("link")))
///     .unwrap()?;
/// let file_type = link.file_type()?;
/// assert!(file_type.is_symlink());
/// assert!(file_type.is_symlink_dir());
/// assert!(!file_type.is_symlink_file());
/// assert!(!file_type.is_dir());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowsFileType {
    kind: Kind,
    /// Whether it is a directory, or a symbolic link made to be to one.
    directory: bool,
}

impl WindowsFileType {
    /// The type of something of `kind`, which is a link to a directory if
    /// `directory` is set.
    #[cfg_attr(
        not(any(windows, feature = "memory", feature = "staged")),
        allow(
            dead_code,
            reason = "only the corresponding platform backends read directories"
        )
    )]
    pub(crate) const fn new(kind: Kind, directory: bool) -> Self {
        Self {
            kind,
            directory: directory || matches!(kind, Kind::Dir),
        }
    }

    /// What kind of thing it is.
    pub(crate) const fn kind(self) -> Kind {
        self.kind
    }

    /// Whether it is a directory, which a symbolic link is not.
    #[must_use]
    pub const fn is_dir(&self) -> bool {
        matches!(self.kind, Kind::Dir)
    }

    /// Whether it is a regular file, which a symbolic link is not.
    #[must_use]
    pub const fn is_file(&self) -> bool {
        matches!(self.kind, Kind::File)
    }

    /// Whether it is a symbolic link, which is not followed, whether it is
    /// to a directory or to a file.
    #[must_use]
    pub const fn is_symlink(&self) -> bool {
        matches!(self.kind, Kind::Symlink)
    }

    /// Whether it is a symbolic link that is made to be to a directory.
    #[must_use]
    pub const fn is_symlink_dir(&self) -> bool {
        self.is_symlink() && self.directory
    }

    /// Whether it is a symbolic link that is made to be to a file.
    #[must_use]
    pub const fn is_symlink_file(&self) -> bool {
        self.is_symlink() && !self.directory
    }
}

impl fmt::Debug for WindowsFileType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileType")
            .field("kind", &self.kind)
            .field("directory", &self.directory)
            .finish()
    }
}
