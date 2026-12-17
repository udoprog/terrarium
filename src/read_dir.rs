//! Directory iterators for native paths and for either platform's path units.
//!
//! None of them keep a listing of their own. Each one is what the filesystem
//! that is read reads a directory with, such as a directory stream of the
//! operating system, or a place in a directory of a filesystem in memory,
//! which is looked up again as each entry is read. Which one it is, is erased
//! behind a pointer and a table of what can be done with it, like [`File`].
//!
//! [`File`]: crate::File

use std::io;
use std::path::{Path, PathBuf};

use alloc::boxed::Box;
use core::fmt;
use core::iter::FusedIterator;
use core::ptr::NonNull;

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
    path: PathBuf,
    entries: NativeReadDir,
}

impl ReadDir {
    pub(crate) fn new(path: &Path, entries: NativeReadDir) -> Self {
        Self {
            path: path.into(),
            entries,
        }
    }
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        let (name, kind) = match self.entries.next()? {
            Ok(entry) => entry,
            Err(error) => return Some(Err(error)),
        };

        Some(Ok(DirEntry {
            path: self.path.join(native::name(name)),
            kind,
        }))
    }
}

impl FusedIterator for ReadDir {}

/// The name of an entry in a directory, made of `U`, and its kind.
type Entry<U> = io::Result<(Box<[U]>, Kind)>;

struct EntriesVTable<U> {
    drop: fn(NonNull<()>),
    next: fn(NonNull<()>) -> Option<Entry<U>>,
}

/// The name and kind of each entry in a directory, read by whatever the
/// filesystem reads it with.
struct Entries<U> {
    pointer: NonNull<()>,
    vtable: EntriesVTable<U>,
}

impl<U> Entries<U> {
    fn new<T>(entries: T) -> Self
    where
        T: FusedIterator<Item = Entry<U>> + Send + 'static,
    {
        let pointer = NonNull::from(Box::leak(Box::new(entries))).cast();

        let vtable = EntriesVTable {
            // SAFETY: The pointer is the box that was leaked above, which is
            // only dropped here, once.
            drop: |pointer| unsafe {
                drop(Box::from_raw(pointer.cast::<T>().as_ptr()));
            },
            next: |pointer| {
                // SAFETY: The pointer is to a `T` which is live until it is
                // dropped, and is only reached through `&mut Entries`.
                let entries = unsafe { pointer.cast::<T>().as_mut() };
                entries.next()
            },
        };

        Self { pointer, vtable }
    }

    #[inline]
    fn next(&mut self) -> Option<Entry<U>> {
        (self.vtable.next)(self.pointer)
    }
}

impl<U> Drop for Entries<U> {
    #[inline]
    fn drop(&mut self) {
        (self.vtable.drop)(self.pointer);
    }
}

// SAFETY: The erased value is required to be `Send` by its constructor, and is
// only reached through an exclusive reference, so a shared reference to it
// gives other threads nothing to use it with.
unsafe impl<U> Send for Entries<U> {}
unsafe impl<U> Sync for Entries<U> {}

macro_rules! read_dir {
    ($name:ident, $unit:ty, $filesystem:ident, $platform:ident) => {
        #[doc = concat!("Directory entries returned by [`", stringify!($filesystem), "`](crate::", stringify!($filesystem), ").")]
        ///
        /// Each entry contains its name, in the platform's path units, and its
        /// kind. Names do not include the parent directory. Entries are yielded
        /// in no particular order, are read from the filesystem as the iterator
        /// advances, and can fail individually while being read. This iterator
        /// can be used on every host platform.
        pub struct $name {
            entries: Entries<$unit>,
        }

        impl $name {
            /// Read a directory with `entries`, which ends for good once it
            /// has ended.
            #[cfg_attr(
                not(any($platform, feature = "memory", feature = "staged")),
                allow(dead_code, reason = "only the corresponding platform backends read directories")
            )]
            pub(crate) fn new<T>(entries: T) -> Self
            where
                T: FusedIterator<Item = Entry<$unit>> + Send + 'static,
            {
                Self {
                    entries: Entries::new(entries),
                }
            }
        }

        impl Iterator for $name {
            type Item = Entry<$unit>;

            #[inline]
            fn next(&mut self) -> Option<Self::Item> {
                self.entries.next()
            }
        }

        impl FusedIterator for $name {}

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }
    };
}

read_dir!(UnixReadDir, u8, UnixFilesystem, unix);
read_dir!(WindowsReadDir, u16, WindowsFilesystem, windows);
