//! Reading directories of a filesystem that behaves like one on Windows.

use core::fmt;
use core::iter::FusedIterator;
use std::io;

use alloc::boxed::Box;
use alloc::sync::Arc;

use crate::Kind;
use crate::read_dir::{Directory, Entries};

use super::{FileType, Filesystem, Metadata, Path, PathBuf};

/// Directory entries returned by [`Filesystem`](crate::windows::Filesystem).
///
/// Each is a [`DirEntry`], whose name is in the platform's path
/// units. Entries are yielded in no particular order, are read from the
/// filesystem as the iterator advances, and can fail individually while
/// being read. This iterator can be used on every host platform.
///
/// # Examples
///
/// ```
/// use terrarium::windows;
///
/// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// let fs = windows::Memory::new();
/// fs.put(&w(r"C:\dir\file"), b"hello")?;
/// let mut entries = fs.read_dir(&w(r"C:\dir"))?;
/// assert_eq!(entries.next().unwrap()?.file_name(), w("file"));
/// assert!(entries.next().is_none());
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct ReadDir {
    entries: Entries<u16, FileType>,
    dir: Arc<Directory<PathBuf, Filesystem>>,
}

impl ReadDir {
    /// Read the directory at `path` with `entries`, which ends for
    /// good once it has ended. What is known about each entry is
    /// looked up in `fs`.
    #[doc(hidden)]
    pub fn new<T>(path: &Path, entries: T, fs: Filesystem) -> Self
    where
        T: FusedIterator<Item = io::Result<(Box<[u16]>, FileType)>> + Send + 'static,
    {
        Self {
            entries: Entries::new(entries),
            dir: Arc::new(Directory {
                path: path.to_path_buf(),
                fs,
            }),
        }
    }
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.entries.next()?.map(|(name, file_type)| DirEntry {
            dir: self.dir.clone(),
            name,
            file_type,
        });

        Some(entry)
    }
}

impl FusedIterator for ReadDir {}

impl fmt::Debug for ReadDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadDir").finish_non_exhaustive()
    }
}

/// Something in a directory, read by [`ReadDir`], like
/// [`std::fs::DirEntry`] but with a name and path made of what they are
/// made of on the platform. It keeps what it needs to look itself up, so
/// it can be used after what read it is gone. It can be used on every
/// host platform.
///
/// # Examples
///
/// ```
/// use terrarium::windows;
///
/// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// let fs = windows::Memory::new();
/// fs.put(&w(r"C:\dir\file"), b"hello")?;
/// let entry = fs.read_dir(&w(r"C:\dir"))?.next().unwrap()?;
/// assert_eq!(entry.path(), windows::Path::new(&w(r"C:\dir\file")));
/// assert_eq!(entry.file_name(), w("file"));
/// assert!(entry.file_type()?.is_file());
/// assert_eq!(entry.metadata()?.len(), 5);
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct DirEntry {
    dir: Arc<Directory<PathBuf, Filesystem>>,
    name: Box<[u16]>,
    file_type: FileType,
}

impl DirEntry {
    /// The path of the entry, which is the path of the directory that
    /// was read with the name of the entry after it.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\dir\file"), b"hello")?;
    /// let entry = fs.read_dir(&w(r"C:\dir"))?.next().unwrap()?;
    /// assert_eq!(entry.path(), windows::Path::new(&w(r"C:\dir\file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.dir.path.join_name(&self.name)
    }

    /// The name of the entry, without the directory it is in.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\dir\file"), b"hello")?;
    /// let entry = fs.read_dir(&w(r"C:\dir"))?.next().unwrap()?;
    /// assert_eq!(entry.file_name(), w("file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn file_name(&self) -> &[u16] {
        &self.name
    }

    /// What is known about the entry, without following it if it is a
    /// symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the entry can't be looked up, such as if it
    /// has been removed since it was read.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\dir\file"), b"hello")?;
    /// let entry = fs.read_dir(&w(r"C:\dir"))?.next().unwrap()?;
    /// fs.remove_file(&w(r"C:\dir\file"))?;
    /// assert!(entry.metadata().is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self) -> io::Result<Metadata> {
        self.dir.fs.symlink_metadata(self.path())
    }

    /// What type the entry is, without following it if it is a symbolic
    /// link.
    ///
    /// # Errors
    ///
    /// This is known as the directory is read, so it does not fail, but
    /// it returns a result like [`std::fs::DirEntry::file_type`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\dir\file"), b"hello")?;
    /// let entry = fs.read_dir(&w(r"C:\dir"))?.next().unwrap()?;
    /// fs.remove_file(&w(r"C:\dir\file"))?;
    /// assert!(entry.file_type()?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn file_type(&self) -> io::Result<FileType> {
        Ok(self.file_type)
    }

    /// The name and kind of the entry.
    #[doc(hidden)]
    #[must_use]
    pub fn into_parts(self) -> (Box<[u16]>, Kind) {
        (self.name, self.file_type.kind())
    }
}

impl fmt::Debug for DirEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirEntry")
            .field("path", &self.path())
            .field("file_type", &self.file_type)
            .finish_non_exhaustive()
    }
}
