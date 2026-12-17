//! Directory iterators for native paths and for either platform's path units,
//! and the entries that they read.
//!
//! None of them keep a listing of their own. Each one is what the filesystem
//! that is read reads a directory with, such as a directory stream of the
//! operating system, or a place in a directory of a filesystem in memory,
//! which is looked up again as each entry is read. Which one it is, is erased
//! behind a pointer and a table of what can be done with it, like [`File`].
//!
//! [`File`]: crate::File

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::iter::FusedIterator;
use core::ptr::NonNull;

use crate::native::{self, NativeDirEntry, NativeReadDir};
use crate::{FileType, Kind, Metadata, UnixFileType, UnixFilesystem, UnixMetadata};
use crate::{WindowsFileType, WindowsFilesystem, WindowsMetadata};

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
/// assert_eq!(entries.next().unwrap()?.path(), Path::new("/dir/file"));
/// assert!(entries.next().is_none());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug)]
pub struct ReadDir {
    entries: NativeReadDir,
}

impl ReadDir {
    pub(crate) fn new(entries: NativeReadDir) -> Self {
        Self { entries }
    }
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        Some(self.entries.next()?.map(DirEntry))
    }
}

impl FusedIterator for ReadDir {}

/// Something in a directory, read by [`ReadDir`], like
/// [`std::fs::DirEntry`]. It is what a [`UnixDirEntry`] or a
/// [`WindowsDirEntry`] is, whichever this is built for.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, MemoryFs};
///
/// let fs = MemoryFs::new();
/// fs.put("/file", b"hello")?;
/// let entry = fs.read_dir(Path::new("/"))?.next().unwrap()?;
/// assert_eq!(entry.path(), Path::new("/file"));
/// assert_eq!(entry.file_name(), "file");
/// assert!(entry.file_type()?.is_file());
/// assert_eq!(entry.metadata()?.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct DirEntry(NativeDirEntry);

impl DirEntry {
    /// The path of the entry, which is the path of the directory that was read
    /// with the name of the entry after it.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/dir/file", b"hello")?;
    /// let entry = fs.read_dir(Path::new("/dir"))?.next().unwrap()?;
    /// assert_eq!(entry.path(), Path::new("/dir/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn path(&self) -> PathBuf {
        native::path(self.0.path())
    }

    /// The name of the entry, without the directory it is in.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/dir/file", b"hello")?;
    /// let entry = fs.read_dir(Path::new("/dir"))?.next().unwrap()?;
    /// assert_eq!(entry.file_name(), "file");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn file_name(&self) -> OsString {
        native::name(self.0.file_name().into())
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
    /// use terrarium::{Filesystem, Kind, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// let entry = fs.read_dir(Path::new("/"))?.next().unwrap()?;
    /// let metadata = entry.metadata()?;
    /// assert_eq!(metadata.kind(), Kind::File);
    /// assert_eq!(metadata.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self) -> io::Result<Metadata> {
        self.0.metadata().map(Metadata)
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
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.create_dir_all(Path::new("/dir/sub"))?;
    /// let entry = fs.read_dir(Path::new("/dir"))?.next().unwrap()?;
    /// assert!(entry.file_type()?.is_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn file_type(&self) -> io::Result<FileType> {
        self.0.file_type().map(FileType)
    }
}

impl fmt::Debug for DirEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("DirEntry").field(&self.path()).finish()
    }
}

/// The name of an entry in a directory, made of `U`, and its type `F`.
type Entry<U, F> = io::Result<(Box<[U]>, F)>;

struct EntriesVTable<U, F> {
    drop: fn(NonNull<()>),
    next: fn(NonNull<()>) -> Option<Entry<U, F>>,
}

/// The name and kind of each entry in a directory, read by whatever the
/// filesystem reads it with.
struct Entries<U, F> {
    pointer: NonNull<()>,
    vtable: EntriesVTable<U, F>,
}

impl<U, F> Entries<U, F> {
    fn new<T>(entries: T) -> Self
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
    fn next(&mut self) -> Option<Entry<U, F>> {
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

/// What is known about a name in a directory, without following it if it is a
/// symbolic link.
pub(crate) trait Lookup<U, M>: Send + Sync + 'static {
    fn symlink_metadata(&self, path: &[U]) -> io::Result<M>;
}

/// Looks up what is in a directory through a filesystem that behaves like
/// one on Unix, which is a cheap clone of the one that read it.
#[cfg_attr(
    not(any(unix, feature = "memory", feature = "staged")),
    allow(
        dead_code,
        reason = "only the corresponding platform backends read directories"
    )
)]
pub(crate) struct ByUnix<F>(pub(crate) F);

impl<F> Lookup<u8, UnixMetadata> for ByUnix<F>
where
    F: UnixFilesystem,
{
    #[inline]
    fn symlink_metadata(&self, path: &[u8]) -> io::Result<UnixMetadata> {
        self.0.symlink_metadata(path)
    }
}

/// Looks up what is in a directory through a filesystem that behaves like
/// one on Windows, which is a cheap clone of the one that read it.
#[cfg_attr(
    not(any(windows, feature = "memory", feature = "staged")),
    allow(
        dead_code,
        reason = "only the corresponding platform backends read directories"
    )
)]
pub(crate) struct ByWindows<F>(pub(crate) F);

impl<F> Lookup<u16, WindowsMetadata> for ByWindows<F>
where
    F: WindowsFilesystem,
{
    #[inline]
    fn symlink_metadata(&self, path: &[u16]) -> io::Result<WindowsMetadata> {
        self.0.symlink_metadata(path)
    }
}

/// The directory that entries were read from, which they share.
struct Directory<U, M> {
    /// The path that the directory was read with.
    path: Box<[U]>,
    lookup: Box<dyn Lookup<U, M>>,
}

/// The path of a name in a directory on Unix.
fn join_unix(dir: &[u8], name: &[u8]) -> Vec<u8> {
    let mut path = Vec::with_capacity(dir.len() + name.len() + 1);
    path.extend_from_slice(dir);

    if dir.last().is_some_and(|&unit| unit != b'/') {
        path.push(b'/');
    }

    path.extend_from_slice(name);
    path
}

/// The path of a name in a directory on Windows, which is written like
/// [`Path::join`] writes it, so `C:` and a name is `C:name`.
///
/// [`Path::join`]: std::path::Path::join
#[cfg_attr(
    not(any(windows, feature = "memory", feature = "staged")),
    allow(
        dead_code,
        reason = "only the corresponding platform backends read directories"
    )
)]
pub(crate) fn join_windows(dir: &[u16], name: &[u16]) -> Vec<u16> {
    let separator = |unit: u16| unit == u16::from(b'\\') || unit == u16::from(b'/');
    let drive = matches!(dir, [letter, colon] if u8::try_from(*letter).is_ok_and(|letter| letter.is_ascii_alphabetic()) && *colon == u16::from(b':'));

    let mut path = Vec::with_capacity(dir.len() + name.len() + 1);
    path.extend_from_slice(dir);

    if !drive && dir.last().is_some_and(|&unit| !separator(unit)) {
        path.push(u16::from(b'\\'));
    }

    path.extend_from_slice(name);
    path
}

macro_rules! read_dir {
    (
        $name:ident, $entry:ident, $unit:ty, $file_type:ident, $metadata:ident,
        $filesystem:ident, $join:ident, $platform:ident, $example:literal
    ) => {
        #[doc = concat!("Directory entries returned by [`", stringify!($filesystem), "`](crate::", stringify!($filesystem), ").")]
        ///
        #[doc = concat!("Each is a [`", stringify!($entry), "`], whose name is in the platform's path")]
        /// units. Entries are yielded in no particular order, are read from the
        /// filesystem as the iterator advances, and can fail individually while
        /// being read. This iterator can be used on every host platform.
        pub struct $name {
            entries: Entries<$unit, $file_type>,
            dir: Arc<Directory<$unit, $metadata>>,
        }

        impl $name {
            /// Read the directory at `path` with `entries`, which ends for
            /// good once it has ended. What is known about each entry is
            /// looked up with `lookup`.
            #[cfg_attr(
                not(any($platform, feature = "memory", feature = "staged")),
                allow(dead_code, reason = "only the corresponding platform backends read directories")
            )]
            pub(crate) fn new<T, L>(path: &[$unit], entries: T, lookup: L) -> Self
            where
                T: FusedIterator<Item = Entry<$unit, $file_type>> + Send + 'static,
                L: Lookup<$unit, $metadata>,
            {
                Self {
                    entries: Entries::new(entries),
                    dir: Arc::new(Directory {
                        path: path.into(),
                        lookup: Box::new(lookup),
                    }),
                }
            }
        }

        impl Iterator for $name {
            type Item = io::Result<$entry>;

            #[inline]
            fn next(&mut self) -> Option<Self::Item> {
                let entry = self.entries.next()?.map(|(name, file_type)| $entry {
                    dir: self.dir.clone(),
                    name,
                    file_type,
                });

                Some(entry)
            }
        }

        impl FusedIterator for $name {}

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }

        #[doc = concat!("Something in a directory, read by [`", stringify!($name), "`], like")]
        /// [`std::fs::DirEntry`] but with a name and path made of what they are
        /// made of on the platform. It keeps what it needs to look itself up, so
        /// it can be used after what read it is gone. It can be used on every
        /// host platform.
        ///
        /// # Examples
        ///
        /// ```
        #[doc = $example]
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub struct $entry {
            dir: Arc<Directory<$unit, $metadata>>,
            name: Box<[$unit]>,
            file_type: $file_type,
        }

        impl $entry {
            /// The path of the entry, which is the path of the directory that
            /// was read with the name of the entry after it.
            #[must_use]
            pub fn path(&self) -> Vec<$unit> {
                $join(&self.dir.path, &self.name)
            }

            /// The name of the entry, without the directory it is in.
            #[must_use]
            pub fn file_name(&self) -> &[$unit] {
                &self.name
            }

            /// What is known about the entry, without following it if it is a
            /// symbolic link.
            ///
            /// # Errors
            ///
            /// Returns an error if the entry can't be looked up, such as if it
            /// has been removed since it was read.
            pub fn metadata(&self) -> io::Result<$metadata> {
                self.dir.lookup.symlink_metadata(&self.path())
            }

            /// What type the entry is, without following it if it is a symbolic
            /// link.
            ///
            /// # Errors
            ///
            /// This is known as the directory is read, so it does not fail, but
            /// it returns a result like [`std::fs::DirEntry::file_type`] does.
            pub fn file_type(&self) -> io::Result<$file_type> {
                Ok(self.file_type)
            }

            /// The name and kind of the entry.
            #[cfg_attr(
                not(feature = "staged"),
                allow(dead_code, reason = "what is staged reads what is below with it")
            )]
            pub(crate) fn into_parts(self) -> (Box<[$unit]>, Kind) {
                (self.name, self.file_type.kind())
            }
        }

        impl fmt::Debug for $entry {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($entry))
                    .field("path", &self.path())
                    .field("file_type", &self.file_type)
                    .finish()
            }
        }
    };
}

read_dir!(
    UnixReadDir,
    UnixDirEntry,
    u8,
    UnixFileType,
    UnixMetadata,
    UnixFilesystem,
    join_unix,
    unix,
    "use terrarium::UnixMemory;\n\nlet fs = UnixMemory::new();\nfs.put(b\"/dir/file\", b\"hello\")?;\nlet entry = fs.read_dir(b\"/dir\")?.next().unwrap()?;\nassert_eq!(entry.path(), b\"/dir/file\");\nassert_eq!(entry.file_name(), b\"file\");\nassert!(entry.file_type()?.is_file());\nassert_eq!(entry.metadata()?.len(), 5);"
);
read_dir!(
    WindowsReadDir,
    WindowsDirEntry,
    u16,
    WindowsFileType,
    WindowsMetadata,
    WindowsFilesystem,
    join_windows,
    windows,
    "use terrarium::WindowsMemory;\n\nlet units = |path: &str| path.encode_utf16().collect::<Vec<_>>();\nlet fs = WindowsMemory::new();\nfs.put(&units(\"C:\\\\dir\\\\file\"), b\"hello\")?;\nlet entry = fs.read_dir(&units(\"C:\\\\dir\"))?.next().unwrap()?;\nassert_eq!(entry.path(), units(\"C:\\\\dir\\\\file\"));\nassert_eq!(entry.file_name(), units(\"file\"));\nassert!(entry.file_type()?.is_file());\nassert_eq!(entry.metadata()?.len(), 5);"
);
