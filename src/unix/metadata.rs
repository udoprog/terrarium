//! What is known about something in a filesystem that behaves like one on
//! Unix.

use crate::metadata::Stat;
use crate::{FileId, Kind};

/// What is known about something in a filesystem that behaves like one on
/// Unix, which is what a [`unix::Filesystem`] says.
///
/// [`unix::Filesystem`]: crate::unix::Filesystem
///
/// # Examples
///
/// ```
/// use terrarium::{Kind, unix};
///
/// let fs = unix::Memory::new();
/// fs.put(b"/file", b"hello")?;
/// let metadata = fs.metadata(b"/file")?;
/// assert_eq!(metadata.kind(), Kind::File);
/// assert_eq!(metadata.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    pub(crate) kind: Kind,
    pub(crate) len: u64,
    pub(crate) mode: u32,
    pub(crate) changed: i64,
    pub(crate) modified: i64,
    pub(crate) id: FileId,
}

impl Metadata {
    /// What it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Kind, unix};
    ///
    /// let fs = unix::Memory::new();
    /// fs.create_dir_all(b"/dir")?;
    /// assert_eq!(fs.metadata(b"/dir")?.kind(), Kind::Dir);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// The size of a file in bytes, like [`std::fs::Metadata::len`], which
    /// means nothing for anything else.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// assert_eq!(fs.metadata(b"/file")?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    #[allow(
        clippy::len_without_is_empty,
        reason = "like std::fs::Metadata, it is the length of what it is about"
    )]
    pub const fn len(&self) -> u64 {
        self.len
    }

    /// The permission bits (`0o7777`), like [`PermissionsExt::mode`] without
    /// the kind. They are kept in memory, but nothing is denied by them
    /// there.
    ///
    /// [`PermissionsExt::mode`]: https://doc.rust-lang.org/std/os/unix/fs/trait.PermissionsExt.html#tymethod.mode
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// assert_eq!(fs.metadata(b"/file")?.mode(), 0o644);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn mode(&self) -> u32 {
        self.mode
    }

    /// Whether the owner of a file is allowed to execute it, which is the
    /// owner's execute bit of [`Self::mode`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// assert!(!fs.metadata(b"/file")?.executable());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn executable(&self) -> bool {
        self.mode & 0o100 != 0
    }

    /// When anything about a file was last changed, in nanoseconds since the
    /// Unix epoch. This goes by the clock and not by what programs claim, so
    /// it can't be set to something else. A directory's moves forward whenever
    /// something in it is given or loses a name, as does its
    /// [`modified`](Self::modified).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// let before = fs.metadata(b"/file")?.changed();
    /// fs.put(b"/file", b"there")?;
    /// assert!(fs.metadata(b"/file")?.changed() > before);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn changed(&self) -> i64 {
        self.changed
    }

    /// When the contents of a file were last changed, like
    /// [`Self::changed`]. Giving it another name or taking one away does not
    /// count, but programs can set it to anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// let before = fs.metadata(b"/file")?.modified();
    /// fs.rename(b"/file", b"/other")?;
    /// assert_eq!(fs.metadata(b"/other")?.modified(), before);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn modified(&self) -> i64 {
        self.modified
    }

    /// The same for every hard link to an entry while that entry is live.
    /// This identity is scoped to the filesystem that produced the metadata,
    /// see [`FileId`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// fs.hard_link(b"/file", b"/link")?;
    /// assert_eq!(fs.metadata(b"/file")?.id(), fs.metadata(b"/link")?.id());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn id(&self) -> FileId {
        self.id
    }
}

impl From<Metadata> for Stat {
    fn from(metadata: Metadata) -> Self {
        Self {
            kind: metadata.kind,
            len: metadata.len,
            mode: Some(metadata.mode),
            changed: metadata.changed,
            modified: metadata.modified,
            id: metadata.id,
        }
    }
}

impl From<Stat> for Metadata {
    /// Those that behave like on Unix always give what they go by permission
    /// bits.
    fn from(stat: Stat) -> Self {
        Self {
            kind: stat.kind,
            len: stat.len,
            mode: stat.mode.unwrap_or_default(),
            changed: stat.changed,
            modified: stat.modified,
            id: stat.id,
        }
    }
}
