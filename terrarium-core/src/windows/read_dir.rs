//! Reading directories of a filesystem that behaves like one on Windows.

use core::fmt;
use core::iter::FusedIterator;
use core::ptr::NonNull;
use std::io;

use alloc::boxed::Box;
use alloc::sync::Arc;

use crate::read_dir::Directory;

use super::vtable::{Entry, ReadDirVTable};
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
    pointer: NonNull<()>,
    vtable: &'static ReadDirVTable,
    dir: Arc<Directory<PathBuf, Filesystem>>,
}

impl ReadDir {
    /// What `pointer` and `vtable` read of the directory at `path`, which
    /// takes over what `pointer` is to. What is known about each entry is
    /// looked up in `fs`.
    ///
    /// # Safety
    ///
    /// `vtable` must be for what `pointer` is to, see [`ReadDirVTable::new`],
    /// and nothing else may use `pointer` after this.
    #[doc(hidden)]
    #[must_use]
    pub unsafe fn from_raw(
        pointer: NonNull<()>,
        vtable: &'static ReadDirVTable,
        path: &Path,
        fs: Filesystem,
    ) -> Self {
        Self {
            pointer,
            vtable,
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
        // SAFETY: The vtable is for what the pointer is to, which is only
        // reached through this exclusive reference.
        let entry = unsafe { (self.vtable.next)(self.pointer) }?;

        Some(entry.map(|entry| DirEntry {
            dir: self.dir.clone(),
            entry,
        }))
    }
}

impl FusedIterator for ReadDir {}

impl Drop for ReadDir {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: The vtable is for what the pointer is to, which is not used
        // again after this.
        unsafe { (self.vtable.drop)(self.pointer) };
    }
}

// SAFETY: What is erased can be used from any thread, as the vtable says, and
// is only reached through an exclusive reference, so a shared reference gives
// other threads nothing to use it with.
unsafe impl Send for ReadDir {}
unsafe impl Sync for ReadDir {}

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
    entry: Entry,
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
        self.dir.path.join_name(&self.entry.name)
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
        &self.entry.name
    }

    /// What is known about the entry, without following it if it is a
    /// symbolic link.
    ///
    /// It is looked up by its path again, so one that was read from a relative
    /// path is not found once the current directory is another one.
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
    /// This is usually known as the directory is read, in which case it does
    /// not fail. Where it is not, it is looked up like [`DirEntry::metadata`]
    /// and fails if that does.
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
        if let Some(file_type) = self.entry.file_type {
            return Ok(file_type);
        }

        Ok(self.metadata()?.file_type())
    }

    /// The attributes of the entry, without following it if it is a symbolic
    /// link, see [`Metadata::file_attributes`].
    ///
    /// # Errors
    ///
    /// These are usually known as the directory is read, in which case it does
    /// not fail. Where they are not, they are looked up like
    /// [`DirEntry::metadata`] and fail if that does.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\dir\file"), b"hello")?;
    /// fs.set_hidden(&w(r"C:\dir\file"), true)?;
    /// let entry = fs.read_dir(&w(r"C:\dir"))?.next().unwrap()?;
    /// assert_ne!(entry.file_attributes()? & FILE_ATTRIBUTE_HIDDEN, 0);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn file_attributes(&self) -> io::Result<u32> {
        if let Some(attributes) = self.entry.attributes {
            return Ok(attributes);
        }

        Ok(self.metadata()?.file_attributes())
    }

    /// The name of the entry, without a copy of it.
    #[doc(hidden)]
    #[must_use]
    pub fn into_file_name(self) -> Box<[u16]> {
        self.entry.name
    }
}

impl fmt::Debug for DirEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirEntry")
            .field("path", &self.path())
            .field("file_type", &self.entry.file_type)
            .finish_non_exhaustive()
    }
}
