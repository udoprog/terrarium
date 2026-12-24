//! Everything that goes with filesystems that behave like they do on Windows,
//! whose paths are 16-bit units. All of it is there on every platform, but for what
//! gives more to the types for the platform that this is built for.

mod dir_builder;
mod file_times;
pub(crate) mod file_type;
mod filesystem;
mod metadata;
mod open_options;
mod path;
mod permissions;
mod read_dir;
pub(crate) mod rules;
mod time;
pub(crate) mod vtable;

pub use self::dir_builder::DirBuilder;
pub use self::file_times::FileTimes;
pub use self::file_type::FileType;
pub use self::filesystem::Filesystem;
pub use self::metadata::Metadata;
pub use self::open_options::OpenOptions;
pub use self::path::{Path, PathBuf};
pub use self::permissions::Permissions;
pub use self::read_dir::{DirEntry, ReadDir};
pub use self::time::SystemTime;

/// What only Windows can say about the type of something in a directory,
/// for [`FileType`](crate::FileType), like
/// `std::os::windows::fs::FileTypeExt`. It can't be implemented outside of
/// this crate.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, Memory};
/// use terrarium::windows::FileTypeExt;
///
/// let fs = Memory::new();
/// fs.create_dir_all(Path::new(r"C:\dir"))?;
/// fs.symlink(Path::new(r"C:\dir"), Path::new(r"C:\link"))?;
/// let link = fs
///     .read_dir(Path::new(r"C:\"))?
///     .find(|entry| entry.as_ref().is_ok_and(|entry| entry.file_name() == "link"))
///     .unwrap()?;
/// assert!(link.file_type()?.is_symlink_dir());
/// assert!(!link.file_type()?.is_symlink_file());
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(windows)]
pub trait FileTypeExt: sealed::Sealed {
    /// Whether it is a symbolic link that is made to be to a directory.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    /// use terrarium::windows::FileTypeExt;
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all(Path::new(r"C:\dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new(r"C:\link"))?;
    /// let link = fs
    ///     .read_dir(Path::new(r"C:\"))?
    ///     .find(|entry| entry.as_ref().is_ok_and(|entry| entry.file_name() == "link"))
    ///     .unwrap()?;
    /// assert!(link.file_type()?.is_symlink_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn is_symlink_dir(&self) -> bool;

    /// Whether it is a symbolic link that is made to be to a file.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    /// use terrarium::windows::FileTypeExt;
    ///
    /// let fs = Memory::new();
    /// fs.put(r"C:\file", b"hello")?;
    /// fs.symlink(Path::new("file"), Path::new(r"C:\link"))?;
    /// let link = fs
    ///     .read_dir(Path::new(r"C:\"))?
    ///     .find(|entry| entry.as_ref().is_ok_and(|entry| entry.file_name() == "link"))
    ///     .unwrap()?;
    /// assert!(link.file_type()?.is_symlink_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn is_symlink_file(&self) -> bool;
}

#[cfg(windows)]
impl FileTypeExt for crate::FileType {
    #[inline]
    fn is_symlink_dir(&self) -> bool {
        self.inner.is_symlink_dir()
    }

    #[inline]
    fn is_symlink_file(&self) -> bool {
        self.inner.is_symlink_file()
    }
}

/// What only Windows has for setting times, for
/// [`FileTimes`](crate::FileTimes), like [`std::os::windows::fs::FileTimesExt`].
/// It can't be implemented outside of this crate.
///
/// [`std::os::windows::fs::FileTimesExt`]: https://doc.rust-lang.org/std/os/windows/fs/trait.FileTimesExt.html
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::time::{Duration, UNIX_EPOCH};
/// use terrarium::{FileTimes, Filesystem, Memory};
/// use terrarium::windows::FileTimesExt;
///
/// let fs = Memory::new();
/// fs.put(r"C:\file", b"hello")?;
/// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
/// fs.set_times(Path::new(r"C:\file"), FileTimes::new().set_created(time))?;
/// assert_eq!(fs.metadata(Path::new(r"C:\file"))?.created()?, time);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(windows)]
pub trait FileTimesExt: sealed::Sealed {
    /// Set when it was created, like
    /// [`std::os::windows::fs::FileTimesExt::set_created`], which is kept in
    /// steps of 100 nanoseconds.
    ///
    /// [`std::os::windows::fs::FileTimesExt::set_created`]: https://doc.rust-lang.org/std/os/windows/fs/trait.FileTimesExt.html#tymethod.set_created
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Memory};
    /// use terrarium::windows::FileTimesExt;
    ///
    /// let fs = Memory::new();
    /// fs.put(r"C:\file", b"hello")?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// fs.set_times(Path::new(r"C:\file"), FileTimes::new().set_created(time))?;
    /// assert_eq!(fs.metadata(Path::new(r"C:\file"))?.created()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use = "it has to be given to `set_times` to do anything"]
    fn set_created(self, time: impl Into<crate::SystemTime>) -> Self;
}

#[cfg(windows)]
impl FileTimesExt for crate::FileTimes {
    #[inline]
    fn set_created(self, time: impl Into<crate::SystemTime>) -> Self {
        self.created(time.into())
    }
}

/// What only Windows can say about something, for
/// [`Metadata`](crate::Metadata), like [`std::os::windows::fs::MetadataExt`].
/// It can't be implemented outside of this crate.
///
/// [`std::os::windows::fs::MetadataExt`]: https://doc.rust-lang.org/std/os/windows/fs/trait.MetadataExt.html
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::Memory;
/// use terrarium::windows::MetadataExt;
///
/// const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
///
/// let fs = Memory::new();
/// fs.create_dir_all(Path::new(r"C:\dir"))?;
/// let metadata = fs.metadata(Path::new(r"C:\dir"))?;
/// assert_eq!(metadata.file_attributes(), FILE_ATTRIBUTE_DIRECTORY);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(windows)]
pub trait MetadataExt: sealed::Sealed {
    /// Its attributes, see
    /// [`windows::Metadata::file_attributes`](Metadata::file_attributes).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    /// use terrarium::windows::MetadataExt;
    ///
    /// const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    ///
    /// let fs = Memory::new();
    /// fs.put(r"C:\file", b"hello")?;
    /// let metadata = fs.metadata(Path::new(r"C:\file"))?;
    /// assert_eq!(metadata.file_attributes(), FILE_ATTRIBUTE_NORMAL);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn file_attributes(&self) -> u32;
}

#[cfg(windows)]
impl MetadataExt for crate::Metadata {
    #[inline]
    fn file_attributes(&self) -> u32 {
        self.inner.file_attributes()
    }
}

/// What only Windows can say about something in a directory, for
/// [`DirEntry`](crate::DirEntry). It can't be implemented outside of this
/// crate.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::Memory;
/// use terrarium::windows::DirEntryExt;
///
/// const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
///
/// let fs = Memory::new();
/// fs.create_dir_all(Path::new(r"C:\dir\sub"))?;
/// let entry = fs.read_dir(Path::new(r"C:\dir"))?.next().unwrap()?;
/// assert_eq!(entry.file_attributes()?, FILE_ATTRIBUTE_DIRECTORY);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(windows)]
pub trait DirEntryExt: sealed::Sealed {
    /// Its attributes, without following it if it is a symbolic link, see
    /// [`windows::DirEntry::file_attributes`](DirEntry::file_attributes).
    ///
    /// # Errors
    ///
    /// These are usually known as the directory is read, and then it does not
    /// fail. Where they are not, the entry is looked up, which can fail.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    /// use terrarium::windows::DirEntryExt;
    ///
    /// const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    ///
    /// let fs = Memory::new();
    /// fs.put(r"C:\dir\file", b"hello")?;
    /// let entry = fs.read_dir(Path::new(r"C:\dir"))?.next().unwrap()?;
    /// assert_eq!(entry.file_attributes()?, FILE_ATTRIBUTE_NORMAL);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn file_attributes(&self) -> std::io::Result<u32>;
}

#[cfg(windows)]
impl DirEntryExt for crate::DirEntry {
    #[inline]
    fn file_attributes(&self) -> std::io::Result<u32> {
        self.inner.file_attributes()
    }
}

#[cfg(windows)]
mod sealed {
    /// What only this crate can implement.
    pub trait Sealed {}
    impl Sealed for crate::FileType {}
    impl Sealed for crate::FileTimes {}
    impl Sealed for crate::Metadata {}
    impl Sealed for crate::DirEntry {}
}
