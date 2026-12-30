//! Everything for filesystems that behave like they do on Unix, whose paths
//! are bytes.
//!
//! Each of them turns into a [`Filesystem`] with `From`, which code that
//! works with any of them takes, and takes paths as a [`Path`]:
//!
//! * [`Memory`] only exists in memory, and [`Staged`] holds on to changes to
//!   another one until they are applied. Both of them are there on every
//!   platform, so how something behaves on Unix can be tested anywhere.
//! * `Real` is the filesystem of the operating system, which is only there
//!   when this is built for Unix. It calls the C library directly, so that a
//!   path does not have to be allocated to be used.
//!
//! A [`Memory`] can also have a structured `/proc` and `/sys` that a test
//! changes as it goes, with [`Memory::add_procfs`] and [`Memory::add_sysfs`].
//!
//! What they say about what is in them is a [`Metadata`], a [`FileType`], a
//! [`ReadDir`] and a [`DirEntry`], and files are opened with
//! [`OpenOptions`].
//!
//! When this is built for Unix, `MetadataExt` and `FileTypeExt` say what
//! only Unix has about what is in a filesystem with paths, like
//! [`std::os::unix::fs::MetadataExt`] does, and `OpenOptionsExt` and
//! `DirBuilderExt` give files and directories that are created their
//! permission bits. `FilesystemExt` sets those of what is there already.
//!
//! [`std::os::unix::fs::MetadataExt`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html
//!
//! # Examples
//!
//! ```
//! use terrarium::unix;
//!
//! let fs = unix::Memory::new();
//! fs.put(b"/dir/file", b"hello")?;
//! assert_eq!(fs.metadata(b"/dir/file")?.len(), 5);
//! # Ok::<(), std::io::Error>(())
//! ```

#[cfg(any(unix, feature = "memory", feature = "staged"))]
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
#[cfg(any(unix, feature = "memory", feature = "staged"))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub(crate) mod path;
#[cfg(feature = "memory")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub(crate) mod procfs;
#[cfg(any(unix, feature = "memory", feature = "staged"))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub(crate) mod read_dir;
#[cfg(unix)]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub(crate) mod real;
#[cfg(feature = "staged")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub(crate) mod staged;
#[cfg(feature = "memory")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub(crate) mod sysfs;

#[cfg(feature = "memory")]
#[cfg_attr(docsrs, doc(cfg(feature = "memory")))]
pub use self::memory::{CaseFolding, Memory, QuotaConfig, TrailingSeparators};
#[cfg(feature = "memory")]
#[cfg_attr(docsrs, doc(cfg(feature = "memory")))]
pub use self::procfs::{
    LoadAverage, LockAccess, LockKind, LockMode, MemoryInfo, MemoryPressure, ProcFs, ProcLock,
    ProcStat, Process, Stall, Tcp6Entry, TcpEntry,
};
#[cfg(unix)]
pub use self::real::Real;
#[cfg(feature = "staged")]
#[cfg_attr(docsrs, doc(cfg(feature = "staged")))]
pub use self::staged::Staged;
#[cfg(feature = "memory")]
#[cfg_attr(docsrs, doc(cfg(feature = "memory")))]
pub use self::sysfs::{Cgroup, MemoryEvents, MemoryLimit, MemoryStat, SysFs};

#[cfg(target_vendor = "apple")]
#[doc(inline)]
pub use terrarium_core::unix::FileTimesExt;
#[doc(inline)]
pub use terrarium_core::unix::{
    DirBuilder, DirEntry, DiskQuota, FileTimes, FileType, Filesystem, Metadata, OpenOptions, Path,
    PathBuf, Permissions, ReadDir, StatFs, StatVfs, SystemTime,
};
#[cfg(unix)]
#[doc(inline)]
pub use terrarium_core::unix::{
    DirBuilderExt, FileTypeExt, FilesystemExt, MetadataExt, OpenOptionsExt, PermissionsExt,
};
