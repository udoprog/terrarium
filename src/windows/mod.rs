//! Everything for filesystems that behave like they do on Windows, whose paths
//! are 16-bit units which do not have to be valid UTF-16.
//!
//! Each of them turns into a [`Filesystem`] with `From`, which code that
//! works with any of them takes, and takes paths as a [`Path`]:
//!
//! * [`Memory`] only exists in memory, and [`Staged`] holds on to changes to
//!   another one until they are applied. Both of them are there on every
//!   platform, so how something behaves on Windows can be tested anywhere.
//! * `Real` is the filesystem of the operating system, which is only there
//!   when this is built for Windows. It calls the Windows API directly, so
//!   that a path does not have to be allocated to be used.
//!
//! What they say about what is in them is a [`Metadata`], a [`FileType`], a
//! [`ReadDir`] and a [`DirEntry`], and files are opened with
//! [`OpenOptions`].
//!
//! When this is built for Windows, `FileTypeExt` says what only Windows has
//! about the type of something in a filesystem with paths.
//!
//! # Examples
//!
//! ```
//! use terrarium::windows;
//!
//! let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
//!
//! let fs = windows::Memory::new();
//! fs.put(&w(r"C:\Dir\File"), b"hello")?;
//! assert_eq!(fs.metadata(&w(r"c:\dir\file"))?.len(), 5);
//! # Ok::<(), std::io::Error>(())
//! ```

mod dir_builder;
mod file_times;
mod file_type;
pub(crate) mod filesystem;
#[cfg(any(feature = "memory", feature = "staged"))]
#[cfg_attr(
    not(all(feature = "staged", feature = "memory")),
    allow(
        dead_code,
        reason = "only staging is on top of something, and only plain memory is on top of nothing"
    )
)]
pub(crate) mod memory;
mod metadata;
mod open_options;
pub(crate) mod path;
pub(crate) mod read_dir;
#[cfg(windows)]
pub(crate) mod real;
#[cfg(feature = "staged")]
pub(crate) mod staged;

pub use self::dir_builder::DirBuilder;
pub use self::file_times::FileTimes;
pub use self::file_type::FileType;
pub use self::filesystem::Filesystem;
#[cfg(feature = "memory")]
pub use self::memory::Memory;
pub use self::metadata::Metadata;
pub use self::open_options::OpenOptions;
pub use self::path::{Path, PathBuf};
pub use self::read_dir::{DirEntry, ReadDir};
#[cfg(windows)]
pub use self::real::Real;
#[cfg(feature = "staged")]
pub use self::staged::Staged;

#[cfg(windows)]
use std::time::SystemTime;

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
pub trait FileTypeExt: ext::Sealed {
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
        self.0.is_symlink_dir()
    }

    #[inline]
    fn is_symlink_file(&self) -> bool {
        self.0.is_symlink_file()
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
pub trait FileTimesExt: ext::Sealed {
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
    fn set_created(self, time: SystemTime) -> Self;
}

#[cfg(windows)]
impl FileTimesExt for crate::FileTimes {
    #[inline]
    fn set_created(self, time: SystemTime) -> Self {
        self.created(time)
    }
}

#[cfg(windows)]
mod ext {
    /// What only this crate can implement.
    pub trait Sealed {}
    impl Sealed for crate::FileType {}
    impl Sealed for crate::FileTimes {}
}
