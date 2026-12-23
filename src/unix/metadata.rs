//! What is known about something in a filesystem that behaves like one on
//! Unix.

use crate::metadata::{Owner, Stat};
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
    pub(crate) owner: Owner,
    pub(crate) nlink: u64,
    pub(crate) blocks: u64,
    pub(crate) changed: i64,
    pub(crate) modified: i64,
    pub(crate) created: Option<i64>,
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

    /// The user that it belongs to, like
    /// [`std::os::unix::fs::MetadataExt::uid`]. Nothing is denied by it in memory.
    ///
    /// What is made in memory belongs to the effective user of this process,
    /// or to `0` when this is not built for Unix, until it is given to another
    /// with `unix::Memory::set_owner`. What is staged says who has it once it
    /// is applied: a file below that is written to is replaced by a new one,
    /// which belongs to this process.
    ///
    /// [`std::os::unix::fs::MetadataExt::uid`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.uid
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// fs.set_owner(b"/file", 1000, 100)?;
    /// assert_eq!(fs.metadata(b"/file")?.uid(), 1000);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn uid(&self) -> u32 {
        self.owner.uid
    }

    /// The group that it belongs to, like
    /// [`std::os::unix::fs::MetadataExt::gid`]. What is made in memory gets
    /// that of this process like for [`Self::uid`], where a real filesystem can
    /// give it that of the directory it is made in.
    ///
    /// [`std::os::unix::fs::MetadataExt::gid`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.gid
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// fs.set_owner(b"/file", 1000, 100)?;
    /// assert_eq!(fs.metadata(b"/file")?.gid(), 100);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn gid(&self) -> u32 {
        self.owner.gid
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

    /// When it was created, in nanoseconds since the Unix epoch, if the
    /// filesystem keeps that. Those in memory always do, as do the real ones
    /// on macOS and the BSDs, and on Linux those that `statx` gives it for.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Clock, unix};
    ///
    /// let fs = unix::Memory::new();
    /// fs.set_clock(Clock::frozen());
    /// fs.put(b"/file", b"hello")?;
    /// assert_eq!(fs.metadata(b"/file")?.created(), Some(0));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn created(&self) -> Option<i64> {
        self.created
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

    /// The device it is on, like [`std::os::unix::fs::MetadataExt::dev`].
    /// Together with [`Self::ino`] it is what it is, and it can be saved:
    /// unlike [`Self::id`], it says the same from one build to the next.
    ///
    /// Real ones give `st_dev`, and those in memory `0`. Something that is
    /// staged and not yet applied is on a device of its own, `u64::MAX`,
    /// which no real filesystem has; what is not staged says what is below.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// fs.put(b"/other", b"hello")?;
    /// assert_eq!(fs.metadata(b"/file")?.dev(), fs.metadata(b"/other")?.dev());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// [`std::os::unix::fs::MetadataExt::dev`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.dev
    #[must_use]
    pub const fn dev(&self) -> u64 {
        self.id.dev()
    }

    /// The inode number, like [`std::os::unix::fs::MetadataExt::ino`], which
    /// is the same for every hard link to a file and different for every
    /// other file on the same [`Self::dev`]. Like a real one, it can be used
    /// again once nothing has it.
    ///
    /// Something that is staged and not yet applied has one which only means
    /// something while it is staged, and becomes the one of what it is applied
    /// as.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// fs.put(b"/other", b"hello")?;
    /// fs.hard_link(b"/file", b"/link")?;
    /// assert_eq!(fs.metadata(b"/file")?.ino(), fs.metadata(b"/link")?.ino());
    /// assert_ne!(fs.metadata(b"/file")?.ino(), fs.metadata(b"/other")?.ino());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// [`std::os::unix::fs::MetadataExt::ino`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.ino
    #[must_use]
    pub const fn ino(&self) -> u64 {
        self.id.ino()
    }

    /// How many names it has, like [`std::os::unix::fs::MetadataExt::nlink`],
    /// which is none for a file that is open once the last one is gone. A
    /// directory that is made in memory always says `1`, like on btrfs.
    ///
    /// What is staged says how many it has once it is applied, as far as is
    /// known: a file below that is written to is replaced by a new one, which
    /// has only the names that it was given by what is staged.
    ///
    /// [`std::os::unix::fs::MetadataExt::nlink`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.nlink
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// fs.hard_link(b"/file", b"/link")?;
    /// assert_eq!(fs.metadata(b"/file")?.nlink(), 2);
    /// fs.remove_file(b"/file")?;
    /// assert_eq!(fs.metadata(b"/link")?.nlink(), 1);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn nlink(&self) -> u64 {
        self.nlink
    }

    /// How many blocks of 512 bytes it takes, like
    /// [`std::os::unix::fs::MetadataExt::blocks`]. What a real filesystem says is
    /// up to how it keeps things. In memory it is what the length fills, and
    /// none for a directory.
    ///
    /// [`std::os::unix::fs::MetadataExt::blocks`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.blocks
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", &[0; 513])?;
    /// assert_eq!(fs.metadata(b"/file")?.blocks(), 2);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn blocks(&self) -> u64 {
        self.blocks
    }
}

impl From<Metadata> for Stat {
    fn from(metadata: Metadata) -> Self {
        Self {
            kind: metadata.kind,
            len: metadata.len,
            mode: Some(metadata.mode),
            owner: Some(metadata.owner),
            nlink: Some(metadata.nlink),
            blocks: Some(metadata.blocks),
            only_read: false,
            changed: metadata.changed,
            modified: metadata.modified,
            created: metadata.created,
            id: metadata.id,
        }
    }
}

impl From<Stat> for Metadata {
    /// Those that behave like on Unix always give what they go by permission
    /// bits, an owner, and how many names and blocks it has.
    fn from(stat: Stat) -> Self {
        Self {
            kind: stat.kind,
            len: stat.len,
            mode: stat.mode.unwrap_or_default(),
            owner: stat.owner.unwrap_or_default(),
            nlink: stat.nlink.unwrap_or_default(),
            blocks: stat.blocks.unwrap_or_default(),
            changed: stat.changed,
            modified: stat.modified,
            created: stat.created,
            id: stat.id,
        }
    }
}
