//! What is known about something in a filesystem that behaves like one on
//! Windows.

use crate::metadata::Stat;
use crate::{FileId, Kind};

/// What is known about something in a filesystem that behaves like one on
/// Windows, which is what a [`windows::Filesystem`] says. Windows has no
/// permission bits, so there are none here.
///
/// [`windows::Filesystem`]: crate::windows::Filesystem
///
/// # Examples
///
/// ```
/// use terrarium::{Kind, windows};
///
/// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// let fs = windows::Memory::new();
/// fs.put(&w(r"C:\file"), b"hello")?;
/// let metadata = fs.metadata(&w(r"C:\file"))?;
/// assert_eq!(metadata.kind(), Kind::File);
/// assert_eq!(metadata.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    kind: Kind,
    len: u64,
    /// How many names it has, if that is known.
    nlink: Option<u64>,
    /// Whether it is a file that can only be read.
    only_read: bool,
    changed: i64,
    modified: i64,
    created: Option<i64>,
    id: FileId,
}

impl Metadata {
    #[doc(hidden)]
    #[must_use]
    pub const fn from_stat(stat: Stat) -> Self {
        Self {
            kind: stat.kind(),
            len: stat.len(),
            nlink: stat.nlink(),
            only_read: stat.only_read(),
            changed: stat.changed(),
            modified: stat.modified(),
            created: stat.created(),
            id: stat.id(),
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn stat(&self) -> Stat {
        Stat::new(self.kind, self.id)
            .with_len(self.len)
            .with_nlink(self.nlink)
            .with_only_read(self.only_read)
            .with_changed(self.changed)
            .with_modified(self.modified)
            .with_created(self.created)
    }

    /// What it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Kind, windows};
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// assert_eq!(fs.metadata(&w(r"C:\dir"))?.kind(), Kind::Dir);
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// assert_eq!(fs.metadata(&w(r"C:\file"))?.len(), 5);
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

    /// When anything about a file was last changed, in nanoseconds since the
    /// Unix epoch. This goes by the clock and not by what programs claim, so
    /// it can't be set to something else. A directory's moves forward whenever
    /// something in it is given or loses a name, as does its
    /// [`modified`](Self::modified).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// let before = fs.metadata(&w(r"C:\file"))?.changed();
    /// fs.put(&w(r"C:\file"), b"there")?;
    /// assert!(fs.metadata(&w(r"C:\file"))?.changed() > before);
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// let before = fs.metadata(&w(r"C:\file"))?.modified();
    /// fs.rename(&w(r"C:\file"), &w(r"C:\other"))?;
    /// assert_eq!(fs.metadata(&w(r"C:\other"))?.modified(), before);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn modified(&self) -> i64 {
        self.modified
    }

    /// When it was created, in nanoseconds since the Unix epoch, which every
    /// filesystem on Windows keeps.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Clock, windows};
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.set_clock(Clock::frozen());
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// assert_eq!(fs.metadata(&w(r"C:\file"))?.created(), Some(0));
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// fs.hard_link(&w(r"C:\file"), &w(r"C:\link"))?;
    /// assert_eq!(fs.metadata(&w(r"C:\file"))?.id(), fs.metadata(&w(r"C:\link"))?.id());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn id(&self) -> FileId {
        self.id
    }
}
