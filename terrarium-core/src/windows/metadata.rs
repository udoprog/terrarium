//! What is known about something in a filesystem that behaves like one on
//! Windows.

use crate::FileId;
use crate::metadata::Stat;
use crate::windows::SystemTime;
use crate::windows::{FileType, Permissions};

const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// The attributes of something, which are those that the filesystem says that
/// it has, if any, made to go with what else is known about it.
const fn attributes(stat: &Stat, file_type: FileType) -> u32 {
    // Which it only has when there is nothing else.
    const OTHERS: u32 = !(FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_NORMAL);

    let mut attributes = match stat.attributes() {
        Some(attributes) => attributes & OTHERS,
        None => 0,
    };

    if stat.only_read() {
        attributes |= FILE_ATTRIBUTE_READONLY;
    }

    if file_type.directory() {
        attributes |= FILE_ATTRIBUTE_DIRECTORY;
    }

    if file_type.is_symlink() {
        attributes |= FILE_ATTRIBUTE_REPARSE_POINT;
    }

    if attributes == 0 {
        return FILE_ATTRIBUTE_NORMAL;
    }

    attributes
}

/// What is known about something in a filesystem that behaves like one on
/// Windows, which is what a [`windows::Filesystem`] says. Windows has no
/// permission bits, only whether something can only be read, which is what
/// [`Self::permissions`] has.
///
/// [`windows::Filesystem`]: crate::windows::Filesystem
///
/// # Examples
///
/// ```
/// use terrarium::windows;
///
/// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// let fs = windows::Memory::new();
/// fs.put(&w(r"C:\file"), b"hello")?;
/// let metadata = fs.metadata(&w(r"C:\file"))?;
/// assert!(metadata.is_file());
/// assert_eq!(metadata.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    file_type: FileType,
    len: u64,
    /// How many names it has, if that is known.
    nlink: Option<u64>,
    permissions: Permissions,
    changed: SystemTime,
    modified: SystemTime,
    created: SystemTime,
    id: FileId,
    attributes: u32,
}

impl Metadata {
    #[doc(hidden)]
    #[must_use]
    pub fn from_stat(stat: Stat) -> Self {
        let file_type = FileType::from_kind(stat.kind()).with_directory(stat.directory());

        Self {
            file_type,
            len: stat.len(),
            nlink: stat.nlink(),
            permissions: Permissions::from_readonly(stat.only_read()),
            changed: SystemTime::from_unix(stat.changed()),
            modified: SystemTime::from_unix(stat.modified()),
            created: stat
                .created()
                .map_or(SystemTime::UNIX_EPOCH, SystemTime::from_unix),
            id: stat.id(),
            attributes: attributes(&stat, file_type),
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn stat(&self) -> Stat {
        Stat::new(self.file_type.kind(), self.id)
            .with_directory(self.file_type.directory())
            .with_len(self.len)
            .with_nlink(self.nlink)
            .with_only_read(self.permissions.readonly())
            .with_changed(self.changed.to_unix())
            .with_modified(self.modified.to_unix())
            .with_created(Some(self.created.to_unix()))
            .with_attributes(Some(self.attributes))
    }

    /// What type it is, like [`std::fs::Metadata::file_type`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// let file_type = fs.metadata(&w(r"C:\dir"))?.file_type();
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// assert!(fs.metadata(&w(r"C:\dir"))?.is_dir());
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// assert!(fs.metadata(&w(r"C:\file"))?.is_file());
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// fs.symlink(&w("file"), &w(r"C:\link"))?;
    /// assert!(fs.symlink_metadata(&w(r"C:\link"))?.is_symlink());
    /// assert!(!fs.metadata(&w(r"C:\link"))?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_symlink(&self) -> bool {
        self.file_type.is_symlink()
    }

    /// What may be done with it, like [`std::fs::Metadata::permissions`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// assert!(!fs.metadata(&w(r"C:\file"))?.permissions().readonly());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn permissions(&self) -> Permissions {
        self.permissions
    }

    /// Its attributes, like
    /// [`std::os::windows::fs::MetadataExt::file_attributes`], which are the
    /// `FILE_ATTRIBUTE_*` constants of Windows. Where a filesystem does not say
    /// what they are, they say whether it is a directory, whether it is a link,
    /// and whether it can only be read.
    ///
    /// [`std::os::windows::fs::MetadataExt::file_attributes`]: https://doc.rust-lang.org/std/os/windows/fs/trait.MetadataExt.html#tymethod.file_attributes
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    /// const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// assert_eq!(fs.metadata(&w(r"C:\file"))?.file_attributes(), FILE_ATTRIBUTE_NORMAL);
    /// fs.set_hidden(&w(r"C:\file"), true)?;
    /// assert_eq!(fs.metadata(&w(r"C:\file"))?.file_attributes(), FILE_ATTRIBUTE_HIDDEN);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn file_attributes(&self) -> u32 {
        self.attributes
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

    /// When anything about a file was last changed. This goes by the clock and not by what programs claim, so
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
    pub const fn modified(&self) -> SystemTime {
        self.modified
    }

    /// When it was created, which every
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
    /// assert_eq!(fs.metadata(&w(r"C:\file"))?.created(), windows::SystemTime::UNIX_EPOCH);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn created(&self) -> SystemTime {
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
