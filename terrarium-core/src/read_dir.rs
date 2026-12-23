//! The directory iterator for native paths and the entries that it reads, and
//! what the iterators of each platform share.
//!
//! None of them keep a listing of their own. Each one is what the filesystem
//! that is read reads a directory with, such as a directory stream of the
//! operating system, or a place in a directory of a filesystem in memory,
//! which is looked up again as each entry is read. Which one it is, is erased
//! behind a pointer and a table of what can be done with it, like [`File`].
//!
//! [`File`]: crate::File

#[cfg(any(unix, windows))]
use std::ffi::OsString;
use std::io;
#[cfg(any(unix, windows))]
use std::path::PathBuf;

use alloc::boxed::Box;
#[cfg(any(unix, windows))]
use core::fmt;
use core::iter::FusedIterator;
use core::ptr::NonNull;

#[cfg(any(unix, windows))]
use crate::native::{self, NativeDirEntry, NativeReadDir};
#[cfg(any(unix, windows))]
use crate::{FileType, Metadata};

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
/// use terrarium::{Filesystem, Memory};
///
/// let fs = Memory::new();
/// fs.put("/dir/file", b"hello")?;
/// let mut entries = fs.read_dir(Path::new("/dir"))?;
/// assert_eq!(entries.next().unwrap()?.path(), Path::new("/dir/file"));
/// assert!(entries.next().is_none());
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(unix, windows))]
#[derive(Debug)]
pub struct ReadDir {
    entries: NativeReadDir,
}

#[cfg(any(unix, windows))]
impl ReadDir {
    #[doc(hidden)]
    #[must_use]
    pub const fn from_native(entries: NativeReadDir) -> Self {
        Self { entries }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn into_native(self) -> NativeReadDir {
        self.entries
    }
}

#[cfg(any(unix, windows))]
impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        Some(self.entries.next()?.map(|inner| DirEntry { inner }))
    }
}

#[cfg(any(unix, windows))]
impl FusedIterator for ReadDir {}

/// Something in a directory, read by [`ReadDir`], like
/// [`std::fs::DirEntry`]. It is what a [`unix::DirEntry`] or a
/// [`windows::DirEntry`] is, whichever this is built for.
///
/// [`unix::DirEntry`]: crate::unix::DirEntry
/// [`windows::DirEntry`]: crate::windows::DirEntry
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, Memory};
///
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// let entry = fs.read_dir(Path::new("/"))?.next().unwrap()?;
/// assert_eq!(entry.path(), Path::new("/file"));
/// assert_eq!(entry.file_name(), "file");
/// assert!(entry.file_type()?.is_file());
/// assert_eq!(entry.metadata()?.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(unix, windows))]
pub struct DirEntry {
    inner: NativeDirEntry,
}

#[cfg(any(unix, windows))]
impl DirEntry {
    /// The path of the entry, which is the path of the directory that was read
    /// with the name of the entry after it.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/dir/file", b"hello")?;
    /// let entry = fs.read_dir(Path::new("/dir"))?.next().unwrap()?;
    /// assert_eq!(entry.path(), Path::new("/dir/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn path(&self) -> PathBuf {
        PathBuf::from(self.inner.path())
    }

    /// The name of the entry, without the directory it is in.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/dir/file", b"hello")?;
    /// let entry = fs.read_dir(Path::new("/dir"))?.next().unwrap()?;
    /// assert_eq!(entry.file_name(), "file");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn file_name(&self) -> OsString {
        native::name(self.inner.file_name().into())
    }

    /// What is known about the entry, without following it if it is a
    /// symbolic link, like [`Filesystem::symlink_metadata`].
    ///
    /// [`Filesystem::symlink_metadata`]: crate::Filesystem::symlink_metadata
    ///
    /// # Errors
    ///
    /// Returns an error if the entry can't be looked up, such as if it has
    /// been removed since it was read.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Kind, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let entry = fs.read_dir(Path::new("/"))?.next().unwrap()?;
    /// let metadata = entry.metadata()?;
    /// assert_eq!(metadata.kind(), Kind::File);
    /// assert_eq!(metadata.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self) -> io::Result<Metadata> {
        self.inner.metadata().map(Metadata::from_native)
    }

    /// What type the entry is, without following it if it is a symbolic link.
    ///
    /// # Errors
    ///
    /// This is known as the directory is read, so it does not fail, but it
    /// returns a result like [`std::fs::DirEntry::file_type`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all(Path::new("/dir/sub"))?;
    /// let entry = fs.read_dir(Path::new("/dir"))?.next().unwrap()?;
    /// assert!(entry.file_type()?.is_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn file_type(&self) -> io::Result<FileType> {
        self.inner.file_type().map(|inner| FileType { inner })
    }
}

#[cfg(any(unix, windows))]
impl fmt::Debug for DirEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("DirEntry").field(&self.path()).finish()
    }
}

/// The name of an entry in a directory, made of `U`, and its type `F`.
pub(crate) type Entry<U, F> = io::Result<(Box<[U]>, F)>;

struct EntriesVTable<U, F> {
    drop: fn(NonNull<()>),
    next: fn(NonNull<()>) -> Option<Entry<U, F>>,
}

/// The name and kind of each entry in a directory, read by whatever the
/// filesystem reads it with.
pub(crate) struct Entries<U, F> {
    pointer: NonNull<()>,
    vtable: EntriesVTable<U, F>,
}

impl<U, F> Entries<U, F> {
    pub(crate) fn new<T>(entries: T) -> Self
    where
        T: FusedIterator<Item = Entry<U, F>> + Send + 'static,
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
    pub(crate) fn next(&mut self) -> Option<Entry<U, F>> {
        (self.vtable.next)(self.pointer)
    }
}

impl<U, F> Drop for Entries<U, F> {
    #[inline]
    fn drop(&mut self) {
        (self.vtable.drop)(self.pointer);
    }
}

// SAFETY: The erased value is required to be `Send` by its constructor, and is
// only reached through an exclusive reference, so a shared reference to it
// gives other threads nothing to use it with.
unsafe impl<U, F> Send for Entries<U, F> {}
unsafe impl<U, F> Sync for Entries<U, F> {}

/// The directory that entries were read from, which they share.
pub(crate) struct Directory<P, F> {
    /// The path that the directory was read with.
    pub(crate) path: P,
    /// What it was read from, which entries are looked up in.
    pub(crate) fs: F,
}
