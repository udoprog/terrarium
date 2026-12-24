//! What is known about something in a filesystem that behaves like one on
//! Unix.

use crate::FileId;
use crate::kind::Kind;
use crate::metadata::Stat;
use crate::unix::SystemTime;
use crate::unix::{FileType, Permissions};

/// What is known about something in a filesystem that behaves like one on
/// Unix, which is what a [`unix::Filesystem`] says.
///
/// [`unix::Filesystem`]: crate::unix::Filesystem
///
/// # Examples
///
/// ```
/// use terrarium::unix;
///
/// let fs = unix::Memory::new();
/// fs.put(b"/file", b"hello")?;
/// let metadata = fs.metadata(b"/file")?;
/// assert!(metadata.is_file());
/// assert_eq!(metadata.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    file_type: FileType,
    len: u64,
    permissions: Permissions,
    owner: (u32, u32),
    nlink: u64,
    blocks: u64,
    changed: SystemTime,
    modified: SystemTime,
    created: Option<SystemTime>,
    id: FileId,
}

impl Metadata {
    /// The permission bits, the owner, and how many names and blocks it has
    /// are zero where they are not there.
    #[doc(hidden)]
    #[must_use]
    pub fn from_stat(stat: Stat) -> Self {
        Self {
            file_type: FileType::from_kind(stat.kind()),
            len: stat.len(),
            permissions: Permissions::from_mode(stat.mode().unwrap_or_default()),
            owner: stat.owner().unwrap_or_default(),
            nlink: stat.nlink().unwrap_or_default(),
            blocks: stat.blocks().unwrap_or_default(),
            changed: stat.changed(),
            modified: stat.modified(),
            created: stat.created(),
            id: stat.id(),
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn stat(&self) -> Stat {
        Stat::new(self.file_type.kind(), self.id)
            .with_len(self.len)
            .with_mode(Some(self.permissions.mode()))
            .with_owner(Some(self.owner))
            .with_nlink(Some(self.nlink))
            .with_blocks(Some(self.blocks))
            .with_changed(self.changed)
            .with_modified(self.modified)
            .with_created(self.created)
    }

    /// What type it is, like [`std::fs::Metadata::file_type`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.create_dir_all(b"/dir")?;
    /// let file_type = fs.metadata(b"/dir")?.file_type();
    /// assert!(file_type.is_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn file_type(&self) -> FileType {
        self.file_type
    }

    /// Whether it is a directory, like [`std::fs::Metadata::is_dir`]. A
    /// symbolic link is not, even if it leads to one.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.create_dir_all(b"/dir")?;
    /// assert!(fs.metadata(b"/dir")?.is_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_dir(&self) -> bool {
        self.file_type.is_dir()
    }

    /// Whether it is a regular file, like [`std::fs::Metadata::is_file`]. A
    /// symbolic link is not, even if it leads to one.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// assert!(fs.metadata(b"/file")?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_file(&self) -> bool {
        self.file_type.is_file()
    }

    /// Whether it is a symbolic link, like [`std::fs::Metadata::is_symlink`],
    /// which it only is if it was looked up without following it.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// fs.symlink(b"file", b"/link")?;
    /// assert!(fs.symlink_metadata(b"/link")?.is_symlink());
    /// assert!(!fs.metadata(b"/link")?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_symlink(&self) -> bool {
        self.file_type.is_symlink()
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

    /// What may be done with it, like [`std::fs::Metadata::permissions`]. They
    /// are kept in memory, but nothing is denied by them there.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// let permissions = fs.metadata(b"/file")?.permissions();
    /// assert_eq!(permissions, unix::Permissions::from_mode(0o644));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn permissions(&self) -> Permissions {
        self.permissions
    }

    /// What type it is along with its permission bits, as `st_mode` has them,
    /// like [`std::os::unix::fs::MetadataExt::mode`]. The permission bits alone
    /// are those of [`Self::permissions`].
    ///
    /// [`std::os::unix::fs::MetadataExt::mode`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.mode
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// fs.create_dir_all(b"/dir")?;
    /// assert_eq!(fs.metadata(b"/file")?.mode(), 0o100644);
    /// assert_eq!(fs.metadata(b"/dir")?.mode(), 0o040755);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn mode(&self) -> u32 {
        // Which are the same on every Unix.
        let file_type = match self.file_type.kind() {
            Kind::Fifo => 0o010_000,
            Kind::CharDevice => 0o020_000,
            Kind::Dir => 0o040_000,
            Kind::BlockDevice => 0o060_000,
            Kind::File => 0o100_000,
            Kind::Symlink => 0o120_000,
            Kind::Socket => 0o140_000,
            Kind::Other => 0,
        };

        file_type | self.permissions.mode()
    }

    /// Whether the owner of a file is allowed to execute it, which is the
    /// owner's execute bit of [`Self::permissions`].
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
        self.permissions.mode() & 0o100 != 0
    }

    /// The user that it belongs to, like
    /// [`std::os::unix::fs::MetadataExt::uid`]. Nothing is denied by it in memory.
    ///
    /// What is made in memory belongs to the effective user of this process,
    /// or to `0` when this is not built for Unix, until it is given to another
    /// with [`unix::Memory::set_owner`](https://docs.rs/terrarium/latest/terrarium/unix/struct.Memory.html#method.set_owner). What is staged says who has it once it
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
        self.owner.0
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
        self.owner.1
    }

    /// When anything about a file was last changed. This goes by the clock and not by what programs claim, so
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
    pub const fn changed(&self) -> SystemTime {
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
    pub const fn modified(&self) -> SystemTime {
        self.modified
    }

    /// When it was created, if the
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
    /// assert_eq!(fs.metadata(b"/file")?.created(), Some(unix::SystemTime::UNIX_EPOCH));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn created(&self) -> Option<SystemTime> {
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
    /// Real ones give `st_dev`, and those in memory `0`, or another one on a
    /// filesystem that has been added to it. Something that is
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
