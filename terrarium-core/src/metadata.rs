//! What is known about something in a filesystem: [`Metadata`], which is the
//! one for this platform, and [`Stat`], which is what either platform's is
//! made from. Each platform has its own in its module, [`unix::Metadata`] and
//! [`windows::Metadata`].
//!
//! [`unix::Metadata`]: crate::unix::Metadata
//! [`windows::Metadata`]: crate::windows::Metadata

use std::io;

#[cfg(any(unix, windows))]
use crate::SystemTime;
use crate::kind::Kind;
#[cfg(any(unix, windows))]
use crate::native::NativeMetadata;
use crate::{FileId, unix};
#[cfg(any(unix, windows))]
use crate::{FileType, Permissions};

/// Whether something was there when it was looked up, which is an error if that
/// failed for any other reason than there being nothing.
pub(crate) fn found<T>(looked_up: io::Result<T>) -> io::Result<bool> {
    match looked_up {
        Ok(..) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// What is known about something, which the `Metadata` of either platform is
/// made from. What is not set is what a filesystem does not have. Times are
/// what they are on Unix, which can keep every time that there is on Windows.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    kind: Kind,
    directory: bool,
    id: FileId,
    len: u64,
    mode: Option<u32>,
    owner: Option<(u32, u32)>,
    nlink: Option<u64>,
    blocks: Option<u64>,
    only_read: bool,
    changed: unix::SystemTime,
    modified: unix::SystemTime,
    created: Option<unix::SystemTime>,
    attributes: Option<u32>,
}

impl Stat {
    #[must_use]
    pub const fn new(kind: Kind, id: FileId) -> Self {
        Self {
            kind,
            directory: false,
            id,
            len: 0,
            mode: None,
            owner: None,
            nlink: None,
            blocks: None,
            only_read: false,
            changed: unix::SystemTime::UNIX_EPOCH,
            modified: unix::SystemTime::UNIX_EPOCH,
            created: None,
            attributes: None,
        }
    }

    /// Whether it is to a directory if it is a link, which only Windows has.
    #[must_use]
    pub const fn with_directory(mut self, directory: bool) -> Self {
        self.directory = directory;
        self
    }

    #[must_use]
    pub const fn with_len(mut self, len: u64) -> Self {
        self.len = len;
        self
    }

    /// The permission bits, which only Unix has.
    #[must_use]
    pub const fn with_mode(mut self, mode: Option<u32>) -> Self {
        self.mode = mode;
        self
    }

    /// The user and the group, which only Unix has.
    #[must_use]
    pub const fn with_owner(mut self, owner: Option<(u32, u32)>) -> Self {
        self.owner = owner;
        self
    }

    #[must_use]
    pub const fn with_nlink(mut self, nlink: Option<u64>) -> Self {
        self.nlink = nlink;
        self
    }

    #[must_use]
    pub const fn with_blocks(mut self, blocks: Option<u64>) -> Self {
        self.blocks = blocks;
        self
    }

    /// Whether it has the attribute for that, which only Windows has.
    #[must_use]
    pub const fn with_only_read(mut self, only_read: bool) -> Self {
        self.only_read = only_read;
        self
    }

    #[must_use]
    pub const fn with_changed(mut self, changed: unix::SystemTime) -> Self {
        self.changed = changed;
        self
    }

    #[must_use]
    pub const fn with_modified(mut self, modified: unix::SystemTime) -> Self {
        self.modified = modified;
        self
    }

    #[must_use]
    pub const fn with_created(mut self, created: Option<unix::SystemTime>) -> Self {
        self.created = created;
        self
    }

    /// The attributes that the filesystem says that it has, which only Windows
    /// has. They do not need to have those that anything else here says.
    #[must_use]
    pub const fn with_attributes(mut self, attributes: Option<u32>) -> Self {
        self.attributes = attributes;
        self
    }

    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    #[must_use]
    pub const fn directory(&self) -> bool {
        self.directory
    }

    #[must_use]
    pub const fn id(&self) -> FileId {
        self.id
    }

    #[must_use]
    #[allow(
        clippy::len_without_is_empty,
        reason = "it is the length of what it is about"
    )]
    pub const fn len(&self) -> u64 {
        self.len
    }

    #[must_use]
    pub const fn mode(&self) -> Option<u32> {
        self.mode
    }

    #[must_use]
    pub const fn owner(&self) -> Option<(u32, u32)> {
        self.owner
    }

    #[must_use]
    pub const fn nlink(&self) -> Option<u64> {
        self.nlink
    }

    #[must_use]
    pub const fn blocks(&self) -> Option<u64> {
        self.blocks
    }

    #[must_use]
    pub const fn only_read(&self) -> bool {
        self.only_read
    }

    #[must_use]
    pub const fn changed(&self) -> unix::SystemTime {
        self.changed
    }

    #[must_use]
    pub const fn modified(&self) -> unix::SystemTime {
        self.modified
    }

    #[must_use]
    pub const fn created(&self) -> Option<unix::SystemTime> {
        self.created
    }

    #[must_use]
    pub const fn attributes(&self) -> Option<u32> {
        self.attributes
    }
}

/// What is known about something in a filesystem, which is what a
/// [`Filesystem`] says. It is what a [`unix::Metadata`] or a
/// [`windows::Metadata`] is, whichever this is built for. The mode and the
/// owner that only Unix has are there through `unix::MetadataExt`,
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
/// use terrarium::{Filesystem, Memory};
///
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// let metadata = fs.metadata(Path::new("/file"))?;
/// assert!(metadata.is_file());
/// assert_eq!(metadata.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(unix, windows))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    pub(crate) inner: NativeMetadata,
}

#[cfg(any(unix, windows))]
impl Metadata {
    #[doc(hidden)]
    #[must_use]
    pub const fn from_native(metadata: NativeMetadata) -> Self {
        Self { inner: metadata }
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn into_native(self) -> NativeMetadata {
        self.inner
    }

    /// What type it is, like [`std::fs::Metadata::file_type`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all("/dir")?;
    /// let file_type = fs.metadata("/dir")?.file_type();
    /// assert!(file_type.is_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn file_type(&self) -> FileType {
        FileType::from_native(self.inner.file_type())
    }

    /// Whether it is a directory, like [`std::fs::Metadata::is_dir`]. A
    /// symbolic link is not, even if it leads to one.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all("/dir")?;
    /// assert!(fs.metadata("/dir")?.is_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_dir(&self) -> bool {
        self.inner.is_dir()
    }

    /// Whether it is a regular file, like [`std::fs::Metadata::is_file`]. A
    /// symbolic link is not, even if it leads to one.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// assert!(fs.metadata("/file")?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_file(&self) -> bool {
        self.inner.is_file()
    }

    /// Whether it is a symbolic link, like [`std::fs::Metadata::is_symlink`],
    /// which it only is if it was looked up without following it.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.symlink("file", "/link")?;
    /// assert!(fs.symlink_metadata("/link")?.is_symlink());
    /// assert!(!fs.metadata("/link")?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_symlink(&self) -> bool {
        self.inner.is_symlink()
    }

    /// What may be done with it, like [`std::fs::Metadata::permissions`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// assert!(!fs.metadata("/file")?.permissions().readonly());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn permissions(&self) -> Permissions {
        Permissions::from_native(self.inner.permissions())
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
        self.inner.len()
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
        Ok(SystemTime::from_native(self.inner.modified()))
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
        // Which everything has there.
        #[cfg(windows)]
        let created = Some(self.inner.created());
        #[cfg(unix)]
        let created = self.inner.created();

        match created {
            Some(created) => Ok(SystemTime::from_native(created)),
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
        self.inner.id()
    }
}
