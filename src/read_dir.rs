//! Directory iterators for native paths and for either platform's path units.
//!
//! None of them keep a listing of their own. Each one is what the filesystem
//! that is read reads a directory with: a directory stream of the operating
//! system, or a place in a directory of a filesystem in memory, which is
//! looked up again as each entry is read.

use std::io;
use std::path::{Path, PathBuf};

use alloc::boxed::Box;
use core::fmt;
use core::iter::FusedIterator;

use crate::native::{self, NativeReadDir};
use crate::{DirEntry, Kind};

/// An iterator over the entries in a directory, returned by [`Filesystem::read_dir`].
///
/// Entries are yielded in no particular order. Opening the directory can fail,
/// and reading individual entries can fail after it has been opened. Entries
/// are read from the filesystem as the iterator advances, so what is added or
/// removed while it is being read might or might not be seen. Dropping the
/// iterator releases the directory resources it owns.
///
/// [`Filesystem::read_dir`]: crate::Filesystem::read_dir
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, MemoryFs};
///
/// let fs = MemoryFs::new();
/// fs.put("/dir/file", b"hello")?;
/// let mut entries = fs.read_dir(Path::new("/dir"))?;
/// assert_eq!(entries.next().unwrap()?.path, Path::new("/dir/file"));
/// assert!(entries.next().is_none());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug)]
pub struct ReadDir {
    inner: Inner,
}

enum Inner {
    Native {
        path: PathBuf,
        entries: NativeReadDir,
    },
    /// Entries of a filesystem of another platform, whose names are turned
    /// into those of this one, which only the tests do.
    #[cfg(test)]
    Converted(Box<dyn Iterator<Item = io::Result<DirEntry>> + Send + Sync>),
}

impl fmt::Debug for Inner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Native { path, entries } => f
                .debug_struct("Native")
                .field("path", path)
                .field("entries", entries)
                .finish(),
            #[cfg(test)]
            Self::Converted(..) => f.debug_struct("Converted").finish_non_exhaustive(),
        }
    }
}

impl ReadDir {
    pub(crate) fn new(path: &Path, entries: NativeReadDir) -> Self {
        Self {
            inner: Inner::Native {
                path: path.into(),
                entries,
            },
        }
    }

    #[cfg(test)]
    pub(crate) fn converted<I>(entries: I) -> Self
    where
        I: Iterator<Item = io::Result<DirEntry>> + Send + Sync + 'static,
    {
        Self {
            inner: Inner::Converted(Box::new(entries.fuse())),
        }
    }
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.inner {
            Inner::Native { path, entries } => entries.next().map(|entry| {
                entry.map(|(name, kind)| DirEntry {
                    path: path.join(native::name(name)),
                    kind,
                })
            }),
            #[cfg(test)]
            Inner::Converted(entries) => entries.next(),
        }
    }
}

impl FusedIterator for ReadDir {}

macro_rules! read_dir {
    (
        $name:ident, $inner:ident, $unit:ty, $filesystem:ident, $platform:ident
    ) => {
        #[doc = concat!("Directory entries returned by [`", stringify!($filesystem), "`](crate::", stringify!($filesystem), ").")]
        ///
        /// Each entry contains its name, in the platform's path units, and its
        /// kind. Names do not include the parent directory. Entries are yielded
        /// in no particular order, are read from the filesystem as the iterator
        /// advances, and can fail individually while being read. This iterator
        /// can be used on every host platform.
        pub struct $name {
            inner: $inner,
        }

        enum $inner {
            /// A directory stream of the operating system.
            #[cfg($platform)]
            Real(crate::real::$platform::ReadDir),
            /// A directory of a filesystem in memory.
            #[cfg(feature = "memory")]
            Memory(crate::memory::$platform::ReadDir<crate::memory::lower::NoLower<$unit>>),
            /// A directory of a filesystem in memory on top of another one.
            #[cfg(feature = "staged")]
            Staged(crate::memory::$platform::ReadDir<crate::staged::$platform::Staging>),
        }

        impl $name {
            #[cfg($platform)]
            pub(crate) fn real(entries: crate::real::$platform::ReadDir) -> Self {
                Self { inner: $inner::Real(entries) }
            }

            #[cfg(feature = "memory")]
            pub(crate) fn memory(
                entries: crate::memory::$platform::ReadDir<crate::memory::lower::NoLower<$unit>>,
            ) -> Self {
                Self { inner: $inner::Memory(entries) }
            }

            #[cfg(feature = "staged")]
            pub(crate) fn staged(
                entries: crate::memory::$platform::ReadDir<crate::staged::$platform::Staging>,
            ) -> Self {
                Self { inner: $inner::Staged(entries) }
            }
        }

        impl Iterator for $name {
            type Item = io::Result<(Box<[$unit]>, Kind)>;

            fn next(&mut self) -> Option<Self::Item> {
                // Matched by place, since there is nothing to match where no
                // filesystem of this platform is built.
                match self.inner {
                    #[cfg($platform)]
                    $inner::Real(ref mut entries) => entries.next(),
                    #[cfg(feature = "memory")]
                    $inner::Memory(ref mut entries) => entries.next(),
                    #[cfg(feature = "staged")]
                    $inner::Staged(ref mut entries) => entries.next(),
                }
            }
        }

        // Every one of them ends for good once it has ended.
        impl FusedIterator for $name {}

        impl fmt::Debug for $name {
            #[cfg_attr(
                not(any($platform, feature = "memory", feature = "staged")),
                allow(unused_variables, reason = "there is nothing to read without a filesystem of this platform")
            )]
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let name = stringify!($name);

                match self.inner {
                    #[cfg($platform)]
                    $inner::Real(ref entries) => f.debug_tuple(name).field(entries).finish(),
                    #[cfg(feature = "memory")]
                    $inner::Memory(ref entries) => f.debug_tuple(name).field(entries).finish(),
                    #[cfg(feature = "staged")]
                    $inner::Staged(ref entries) => f.debug_tuple(name).field(entries).finish(),
                }
            }
        }
    };
}

read_dir!(UnixReadDir, UnixInner, u8, UnixFilesystem, unix);
read_dir!(
    WindowsReadDir,
    WindowsInner,
    u16,
    WindowsFilesystem,
    windows
);
