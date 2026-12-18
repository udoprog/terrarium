//! What type something in a directory is in a filesystem that behaves like
//! one on Unix.

use core::fmt;

use crate::Kind;

/// What type something is on Unix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    not(unix),
    allow(
        dead_code,
        reason = "only what is real on Unix has devices, pipes and sockets"
    )
)]
pub(crate) enum RawKind {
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
/// use terrarium::unix;
///
/// let fs = unix::MemoryFs::new();
/// fs.put(b"/file", b"hello")?;
/// let file_type = fs.read_dir(b"/")?.next().unwrap()?.file_type()?;
/// assert!(file_type.is_file());
/// assert!(!file_type.is_dir());
/// assert!(!file_type.is_symlink());
/// assert!(!file_type.is_fifo());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileType(pub(crate) RawKind);

impl FileType {
    /// The type of something of `kind`, which is none of those that only
    /// Unix has if it is [`Kind::Other`].
    #[cfg_attr(
        not(any(feature = "memory", feature = "staged")),
        allow(dead_code, reason = "only what is in memory has no more than a kind")
    )]
    pub(crate) const fn from_kind(kind: Kind) -> Self {
        Self(match kind {
            Kind::File => RawKind::File,
            Kind::Dir => RawKind::Dir,
            Kind::Symlink => RawKind::Symlink,
            Kind::Other => RawKind::Other,
        })
    }

    /// What kind of thing it is, where everything that only Unix has is
    /// [`Kind::Other`].
    pub(crate) const fn kind(self) -> Kind {
        match self.0 {
            RawKind::File => Kind::File,
            RawKind::Dir => Kind::Dir,
            RawKind::Symlink => Kind::Symlink,
            _ => Kind::Other,
        }
    }

    /// Whether it is a directory, which a symbolic link is not.
    #[must_use]
    pub const fn is_dir(&self) -> bool {
        matches!(self.0, RawKind::Dir)
    }

    /// Whether it is a regular file, which a symbolic link is not.
    #[must_use]
    pub const fn is_file(&self) -> bool {
        matches!(self.0, RawKind::File)
    }

    /// Whether it is a symbolic link, which is not followed.
    #[must_use]
    pub const fn is_symlink(&self) -> bool {
        matches!(self.0, RawKind::Symlink)
    }

    /// Whether it is a block device.
    #[must_use]
    pub const fn is_block_device(&self) -> bool {
        matches!(self.0, RawKind::BlockDevice)
    }

    /// Whether it is a character device.
    #[must_use]
    pub const fn is_char_device(&self) -> bool {
        matches!(self.0, RawKind::CharDevice)
    }

    /// Whether it is a named pipe.
    #[must_use]
    pub const fn is_fifo(&self) -> bool {
        matches!(self.0, RawKind::Fifo)
    }

    /// Whether it is a socket.
    #[must_use]
    pub const fn is_socket(&self) -> bool {
        matches!(self.0, RawKind::Socket)
    }
}

impl fmt::Debug for FileType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FileType").field(&self.0).finish()
    }
}
