//! What is known about something in a filesystem: [`Metadata`], which is the
//! one for this platform, and [`Stat`], which is what the filesystems of either
//! platform go by. Each platform has its own in its module,
//! [`unix::Metadata`] and [`windows::Metadata`].
//!
//! [`unix::Metadata`]: crate::unix::Metadata
//! [`windows::Metadata`]: crate::windows::Metadata

use std::io;
#[cfg(any(unix, windows))]
use std::time::SystemTime;

#[cfg(any(unix, windows))]
use crate::native::NativeMetadata;
#[cfg(any(unix, windows))]
use crate::time;
use crate::{FileId, Kind};

/// Whether something was there when it was looked up, which is an error if that
/// failed for any other reason than there being nothing.
pub(crate) fn found<T>(looked_up: io::Result<T>) -> io::Result<bool> {
    match looked_up {
        Ok(..) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// What the memory and staged filesystems of either platform go by, which
/// is never seen outside of them. Only those that behave like on Unix give it
/// permission bits, an owner, and how many blocks it has. On Windows only files
/// have how many names they have, and whether they can only be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stat {
    pub(crate) kind: Kind,
    pub(crate) len: u64,
    pub(crate) mode: Option<u32>,
    pub(crate) owner: Option<Owner>,
    pub(crate) nlink: Option<u64>,
    pub(crate) blocks: Option<u64>,
    pub(crate) only_read: bool,
    pub(crate) changed: i64,
    pub(crate) modified: i64,
    pub(crate) created: Option<i64>,
    pub(crate) id: FileId,
}

/// The user and group that something belongs to on Unix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Owner {
    pub(crate) uid: u32,
    pub(crate) gid: u32,
}

/// How many blocks something in memory takes, which are 512 bytes each.
#[cfg(any(feature = "memory", feature = "staged"))]
pub(crate) const fn blocks(len: u64) -> u64 {
    len.div_ceil(512)
}

#[cfg(any(feature = "memory", feature = "staged"))]
impl Owner {
    /// Who has what this process makes, which is the superuser where there are
    /// no users, or where Miri can't ask for them.
    pub(crate) fn process() -> Self {
        #[cfg(all(unix, not(miri)))]
        // SAFETY: Neither takes anything, and they can't fail.
        return unsafe {
            Self {
                uid: libc::geteuid(),
                gid: libc::getegid(),
            }
        };

        #[cfg(any(not(unix), miri))]
        return Self::default();
    }
}

#[cfg_attr(
    not(feature = "staged"),
    allow(dead_code, reason = "staging is what looks at it this way")
)]
impl Stat {
    pub(crate) const fn kind(&self) -> Kind {
        self.kind
    }

    pub(crate) const fn len(&self) -> u64 {
        self.len
    }

    pub(crate) const fn changed(&self) -> i64 {
        self.changed
    }

    pub(crate) const fn modified(&self) -> i64 {
        self.modified
    }

    pub(crate) const fn created(&self) -> Option<i64> {
        self.created
    }

    pub(crate) const fn id(&self) -> FileId {
        self.id
    }
}

/// What is known about something in a filesystem, which is what a
/// [`Filesystem`] says. It is what a [`unix::Metadata`] or a
/// [`windows::Metadata`] is, whichever this is built for. The permission bits
/// and the owner that only Unix has are there through `unix::MetadataExt`,
/// which is only there on Unix.
///
/// [`Filesystem`]: crate::Filesystem
/// [`unix::Metadata`]: crate::unix::Metadata
/// [`windows::Metadata`]: crate::windows::Metadata
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, Kind, Memory};
///
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// let metadata = fs.metadata(Path::new("/file"))?;
/// assert_eq!(metadata.kind(), Kind::File);
/// assert_eq!(metadata.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(unix, windows))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata(pub(crate) NativeMetadata);

#[cfg(any(unix, windows))]
impl Metadata {
    /// What it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Kind, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all(Path::new("/dir"))?;
    /// assert_eq!(fs.metadata(Path::new("/dir"))?.kind(), Kind::Dir);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.0.kind()
    }

    /// The size of a file in bytes, like [`std::fs::Metadata::len`], which
    /// means nothing for anything else.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    #[allow(
        clippy::len_without_is_empty,
        reason = "like std::fs::Metadata, it is the length of what it is about"
    )]
    pub const fn len(&self) -> u64 {
        self.0.len()
    }

    /// When the contents of a file were last changed, like
    /// [`std::fs::Metadata::modified`]. Giving it another name or taking one
    /// away does not count, but programs can set it to anything, such as with
    /// [`Filesystem::set_times`]. A directory's moves forward whenever
    /// something in it gets or loses a name.
    ///
    /// [`Filesystem::set_times`]: crate::Filesystem::set_times
    ///
    /// # Errors
    ///
    /// Like [`std::fs::Metadata::modified`], if it is not there on this
    /// platform, which it always is on those this is built for today.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let before = fs.metadata(Path::new("/file"))?.modified()?;
    /// fs.rename(Path::new("/file"), Path::new("/other"))?;
    /// assert_eq!(fs.metadata(Path::new("/other"))?.modified()?, before);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn modified(&self) -> io::Result<SystemTime> {
        Ok(time::system_time(self.0.modified()))
    }

    /// When it was created, like [`std::fs::Metadata::created`].
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] if the filesystem does not keep
    /// that. Those in memory always do, as do the real ones on Windows, macOS
    /// and the BSDs. On Linux it is there if `statx` gives it, which depends
    /// on the kernel and the filesystem.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let created = fs.metadata(Path::new("/file"))?.created()?;
    /// fs.put("/file", b"there")?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.created()?, created);
    /// assert!(fs.metadata(Path::new("/file"))?.modified()? > created);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn created(&self) -> io::Result<SystemTime> {
        match self.0.created() {
            Some(created) => Ok(time::system_time(created)),
            None => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "creation time is not available for the filesystem",
            )),
        }
    }

    /// The same for every hard link to an entry while that entry is live.
    /// This identity is scoped to the filesystem that produced the metadata,
    /// see [`FileId`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.hard_link(Path::new("/file"), Path::new("/link"))?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.id(), fs.metadata(Path::new("/link"))?.id());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn id(&self) -> FileId {
        self.0.id()
    }
}

#[cfg(any(unix, windows))]
impl From<Stat> for Metadata {
    fn from(stat: Stat) -> Self {
        Self(NativeMetadata::from(stat))
    }
}
