//! What is known about something in a filesystem: [`UnixMetadata`] from
//! those that behave like on Unix, [`WindowsMetadata`] from those that behave
//! like on Windows, and [`Metadata`], which is the one for this platform.

use crate::{FileId, Kind};

/// The metadata of this platform.
#[cfg(unix)]
type Native = UnixMetadata;

/// The metadata of this platform.
#[cfg(windows)]
type Native = WindowsMetadata;

/// What the memory and staged filesystems of either platform go by, which
/// is never seen outside of them. Only those that behave like on Unix give it
/// permission bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stat {
    pub(crate) kind: Kind,
    pub(crate) len: u64,
    pub(crate) mode: Option<u32>,
    pub(crate) changed: i64,
    pub(crate) modified: i64,
    pub(crate) id: FileId,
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

    pub(crate) const fn id(&self) -> FileId {
        self.id
    }
}

/// What is known about something in a filesystem that behaves like one on
/// Unix, which is what a [`UnixFilesystem`] says.
///
/// [`UnixFilesystem`]: crate::UnixFilesystem
///
/// # Examples
///
/// ```
/// use terrarium::{Kind, UnixMemory};
///
/// let fs = UnixMemory::new();
/// fs.put(b"/file", b"hello")?;
/// let metadata = fs.metadata(b"/file")?;
/// assert_eq!(metadata.kind(), Kind::File);
/// assert_eq!(metadata.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnixMetadata {
    pub(crate) kind: Kind,
    pub(crate) len: u64,
    pub(crate) mode: u32,
    pub(crate) changed: i64,
    pub(crate) modified: i64,
    pub(crate) id: FileId,
}

impl UnixMetadata {
    /// What it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Kind, UnixMemory};
    ///
    /// let fs = UnixMemory::new();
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
    /// use terrarium::UnixMemory;
    ///
    /// let fs = UnixMemory::new();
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
    /// use terrarium::UnixMemory;
    ///
    /// let fs = UnixMemory::new();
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
    /// use terrarium::UnixMemory;
    ///
    /// let fs = UnixMemory::new();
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
    /// it can't be set to something else. Means nothing for anything but a
    /// file.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::UnixMemory;
    ///
    /// let fs = UnixMemory::new();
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
    /// use terrarium::UnixMemory;
    ///
    /// let fs = UnixMemory::new();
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
    /// use terrarium::UnixMemory;
    ///
    /// let fs = UnixMemory::new();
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

impl From<UnixMetadata> for Stat {
    fn from(metadata: UnixMetadata) -> Self {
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

impl From<Stat> for UnixMetadata {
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

/// What is known about something in a filesystem that behaves like one on
/// Windows, which is what a [`WindowsFilesystem`] says. Windows has no
/// permission bits, so there are none here.
///
/// [`WindowsFilesystem`]: crate::WindowsFilesystem
///
/// # Examples
///
/// ```
/// use terrarium::{Kind, WindowsMemory};
///
/// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// let fs = WindowsMemory::new();
/// fs.put(&w(r"C:\file"), b"hello")?;
/// let metadata = fs.metadata(&w(r"C:\file"))?;
/// assert_eq!(metadata.kind(), Kind::File);
/// assert_eq!(metadata.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsMetadata {
    pub(crate) kind: Kind,
    pub(crate) len: u64,
    pub(crate) changed: i64,
    pub(crate) modified: i64,
    pub(crate) id: FileId,
}

impl WindowsMetadata {
    /// What it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Kind, WindowsMemory};
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = WindowsMemory::new();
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
    /// use terrarium::WindowsMemory;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = WindowsMemory::new();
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
    /// it can't be set to something else. Means nothing for anything but a
    /// file.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::WindowsMemory;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = WindowsMemory::new();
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
    /// use terrarium::WindowsMemory;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = WindowsMemory::new();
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

    /// The same for every hard link to an entry while that entry is live.
    /// This identity is scoped to the filesystem that produced the metadata,
    /// see [`FileId`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::WindowsMemory;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = WindowsMemory::new();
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

impl From<WindowsMetadata> for Stat {
    fn from(metadata: WindowsMetadata) -> Self {
        Self {
            kind: metadata.kind,
            len: metadata.len,
            mode: None,
            changed: metadata.changed,
            modified: metadata.modified,
            id: metadata.id,
        }
    }
}

impl From<Stat> for WindowsMetadata {
    fn from(stat: Stat) -> Self {
        Self {
            kind: stat.kind,
            len: stat.len,
            changed: stat.changed,
            modified: stat.modified,
            id: stat.id,
        }
    }
}

/// What is known about something in a filesystem, which is what a
/// [`Filesystem`] says. It is what a [`UnixMetadata`] or a
/// [`WindowsMetadata`] is, whichever this is built for. The permission bits
/// that only Unix has are there through `MetadataExt`, which is only there on
/// Unix.
///
/// [`Filesystem`]: crate::Filesystem
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, Kind, MemoryFs};
///
/// let fs = MemoryFs::new();
/// fs.put("/file", b"hello")?;
/// let metadata = fs.metadata(Path::new("/file"))?;
/// assert_eq!(metadata.kind(), Kind::File);
/// assert_eq!(metadata.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata(pub(crate) Native);

impl Metadata {
    /// What it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Kind, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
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
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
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

    /// When anything about a file was last changed, in nanoseconds since the
    /// Unix epoch. This goes by the clock and not by what programs claim, so
    /// it can't be set to something else. Means nothing for anything but a
    /// file.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// let before = fs.metadata(Path::new("/file"))?.changed();
    /// fs.put("/file", b"there")?;
    /// assert!(fs.metadata(Path::new("/file"))?.changed() > before);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn changed(&self) -> i64 {
        self.0.changed()
    }

    /// When the contents of a file were last changed, like
    /// [`Self::changed`]. Giving it another name or taking one away does not
    /// count, but programs can set it to anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// let before = fs.metadata(Path::new("/file"))?.modified();
    /// fs.rename(Path::new("/file"), Path::new("/other"))?;
    /// assert_eq!(fs.metadata(Path::new("/other"))?.modified(), before);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn modified(&self) -> i64 {
        self.0.modified()
    }

    /// The same for every hard link to an entry while that entry is live.
    /// This identity is scoped to the filesystem that produced the metadata,
    /// see [`FileId`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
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

impl From<Stat> for Metadata {
    fn from(stat: Stat) -> Self {
        Self(Native::from(stat))
    }
}

/// The permission bits of [`Metadata`], which only Unix has, like
/// [`std::os::unix::fs::MetadataExt`]. It can't be implemented outside of
/// this crate.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, MemoryFs, MetadataExt};
///
/// let fs = MemoryFs::new();
/// fs.put("/file", b"hello")?;
/// assert_eq!(fs.metadata(Path::new("/file"))?.mode(), 0o644);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(unix)]
pub trait MetadataExt: sealed::Sealed {
    /// The permission bits (`0o7777`), like [`PermissionsExt::mode`] without
    /// the kind. They are kept in memory, but nothing is denied by them
    /// there.
    ///
    /// [`PermissionsExt::mode`]: https://doc.rust-lang.org/std/os/unix/fs/trait.PermissionsExt.html#tymethod.mode
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs, MetadataExt};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.mode(), 0o644);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn mode(&self) -> u32;

    /// Whether the owner of a file is allowed to execute it, which is the
    /// owner's execute bit of [`Self::mode`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs, MetadataExt};
    ///
    /// let fs = MemoryFs::new();
    /// drop(fs.create_executable(Path::new("/program"))?);
    /// assert!(fs.metadata(Path::new("/program"))?.executable());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn executable(&self) -> bool;
}

#[cfg(unix)]
impl MetadataExt for Metadata {
    #[inline]
    fn mode(&self) -> u32 {
        self.0.mode()
    }

    #[inline]
    fn executable(&self) -> bool {
        self.0.executable()
    }
}

#[cfg(unix)]
mod sealed {
    pub trait Sealed {}
    impl Sealed for super::Metadata {}
}
