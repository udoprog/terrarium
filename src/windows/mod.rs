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
//! When this is built for Windows, `MetadataExt`, `DirEntryExt` and
//! `FileTypeExt` say what only Windows has about something in a filesystem with
//! paths.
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

#[cfg(any(windows, feature = "memory", feature = "staged"))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub(crate) mod filesystem;
#[cfg(any(feature = "memory", feature = "staged"))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
#[cfg_attr(
    not(all(feature = "staged", feature = "memory")),
    allow(
        dead_code,
        reason = "only staging is on top of something, and only plain memory is on top of nothing"
    )
)]
pub(crate) mod memory;
#[cfg(any(windows, feature = "memory", feature = "staged"))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub(crate) mod path;
#[cfg(any(windows, feature = "memory", feature = "staged"))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub(crate) mod read_dir;
#[cfg(windows)]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub(crate) mod real;
#[cfg(feature = "staged")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub(crate) mod staged;

#[cfg(feature = "memory")]
#[cfg_attr(docsrs, doc(cfg(feature = "memory")))]
pub use self::memory::Memory;
#[cfg(windows)]
pub use self::real::Real;
#[cfg(feature = "staged")]
#[cfg_attr(docsrs, doc(cfg(feature = "staged")))]
pub use self::staged::Staged;

#[doc(inline)]
pub use terrarium_core::windows::{
    DirBuilder, DirEntry, FileTimes, FileType, Filesystem, Metadata, OpenOptions, Path, PathBuf,
    Permissions, ReadDir, SystemTime,
};
#[cfg(windows)]
#[doc(inline)]
pub use terrarium_core::windows::{DirEntryExt, FileTimesExt, FileTypeExt, MetadataExt};
