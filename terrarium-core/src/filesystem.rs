use std::io::{self, Read, Seek, Write};
#[cfg(any(unix, windows))]
use std::path::{Path, PathBuf};
#[cfg(any(unix, windows))]
use std::string::String;

#[cfg(any(unix, windows))]
use alloc::vec::Vec;

use core::fmt;
use core::ptr::{self, NonNull};

use crate::metadata::Stat;
#[cfg(any(unix, windows))]
use crate::native::{
    self, NativeDirBuilder, NativeFileTimes, NativeFilesystem, NativeMetadata, NativeOpenOptions,
};
use crate::permissions::AnyPermissions;
#[cfg(any(unix, windows))]
use crate::time::SystemTime;
use crate::time::Times;
use crate::vtable::{FileVTable, LockVTable, call};
#[cfg(any(unix, windows))]
use crate::{Metadata, Permissions, ReadDir};

/// What something is, no matter what it is called. Two names that have the
/// same are names of the same file.
///
/// This only tells things apart. It is not unique across different
/// filesystems, it can be used again once nothing has it, and what it is made
/// of is up to the filesystem.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::Memory;
///
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// fs.put("/other", b"hello")?;
/// let first = fs.metadata(Path::new("/file"))?.id();
/// fs.hard_link(Path::new("/file"), Path::new("/link"))?;
/// assert_eq!(fs.metadata(Path::new("/link"))?.id(), first);
/// assert_ne!(fs.metadata(Path::new("/other"))?.id(), first);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId {
    staged: bool,
    device: u64,
    file: u64,
}

impl FileId {
    #[doc(hidden)]
    #[must_use]
    pub const fn new(device: u64, file: u64) -> Self {
        Self {
            staged: false,
            device,
            file,
        }
    }

    /// One for something that is staged, which is never one that a
    /// filesystem has.
    #[doc(hidden)]
    #[must_use]
    pub const fn new_staged(file: u64) -> Self {
        Self {
            staged: true,
            device: 0,
            file,
        }
    }

    /// What it is on its device.
    #[doc(hidden)]
    #[must_use]
    pub const fn file(self) -> u64 {
        self.file
    }

    /// The device it is on, like `st_dev`. What is staged is on one of its
    /// own, [`STAGED_DEVICE`].
    pub(crate) const fn dev(self) -> u64 {
        if self.staged {
            STAGED_DEVICE
        } else {
            self.device
        }
    }

    /// What it is on its device, like `st_ino`.
    pub(crate) const fn ino(self) -> u64 {
        self.file
    }
}

/// The device that what is staged says that it is on, which no real one is
/// expected to be.
const STAGED_DEVICE: u64 = u64::MAX;

/// An open file with erased concrete storage.
///
/// Files implement [`Read`], [`Write`], and [`Seek`], and so does `&File`, as
/// with [`std::fs::File`]: there is one position where the next read or write
/// happens, whichever way it is used. Files are obtained from
/// [`Filesystem::open`], [`Filesystem::create_new`], and
/// [`Filesystem::open_with`].
///
/// # Examples
///
/// ```
/// use std::io::{Read, Write};
/// use std::path::Path;
/// use terrarium::Memory;
///
/// let fs = Memory::new();
/// let mut file = fs.create_new(Path::new("/file"))?;
/// file.write_all(b"hello")?;
/// drop(file);
/// let mut text = String::new();
/// fs.open(Path::new("/file"))?.read_to_string(&mut text)?;
/// assert_eq!(text, "hello");
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// Threads can share a file, and read it in turns:
///
/// ```
/// use std::io::Read;
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::Memory;
///
/// let fs = Memory::new();
/// fs.put("/log", b"onetwo")?;
/// let file = Arc::new(fs.open(Path::new("/log"))?);
///
/// let other = Arc::clone(&file);
/// let thread = std::thread::spawn(move || {
///     let mut first = [0; 3];
///     (&*other).read_exact(&mut first).map(|()| first)
/// });
/// let first = thread.join().unwrap()?;
///
/// let mut rest = [0; 3];
/// (&*file).read_exact(&mut rest)?;
/// assert_eq!((&first, &rest), (b"one", b"two"));
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct File {
    pointer: NonNull<()>,
    vtable: &'static FileVTable,
}

impl File {
    /// The file that `pointer` and `vtable` are, which takes over what
    /// `pointer` is to.
    ///
    /// # Safety
    ///
    /// `vtable` must be for what `pointer` is to, see [`FileVTable::builder`],
    /// and nothing else may use `pointer` after this.
    #[doc(hidden)]
    #[must_use]
    pub const unsafe fn from_raw(pointer: NonNull<()>, vtable: &'static FileVTable) -> Self {
        Self { pointer, vtable }
    }

    #[doc(hidden)]
    pub fn raw_metadata(&self) -> io::Result<Stat> {
        call!(self.metadata())
    }

    #[doc(hidden)]
    pub fn raw_set_times(&self, times: Times) -> io::Result<()> {
        call!(self.set_times(times))
    }

    #[doc(hidden)]
    pub fn raw_set_permissions(&self, permissions: AnyPermissions) -> io::Result<()> {
        let Some(set_permissions) = self.vtable.set_permissions else {
            return Err(io::ErrorKind::Unsupported.into());
        };

        // SAFETY: The vtable is for what the pointer is to, which is kept
        // alive for as long as this is.
        unsafe { set_permissions(self.pointer, permissions) }
    }

    /// Read from `offset` into `buf`, like `read_at` on Unix and `seek_read`
    /// on Windows in std's `FileExt`, returning how much was read, which is
    /// nothing past the end. On Unix, where the next read or write happens
    /// does not change; on Windows, it is where this read stopped. Filesystems
    /// in memory do what the platform they behave like does.
    ///
    /// # Errors
    ///
    /// Returns an error if the file is not open for reading, or if it can't
    /// be read.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let file = fs.open(Path::new("/file"))?;
    /// let mut buf = [0; 3];
    /// assert_eq!(file.read_at(&mut buf, 2)?, 3);
    /// assert_eq!(&buf, b"llo");
    /// assert_eq!(file.read_at(&mut buf, 10)?, 0);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    pub fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        call!(self.read_at(buf, offset))
    }

    /// What is known about the file, like [`std::fs::File::metadata`]. It is
    /// what [`Filesystem::metadata`] says about the path the file was opened
    /// at, as long as it is still there, and it is still known once it is
    /// not. Where the next read or write happens does not change.
    ///
    /// # Errors
    ///
    /// Returns an error if it can't be looked up.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::{Seek, Write};
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let mut file = fs.create_new(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// file.seek(std::io::SeekFrom::Start(1))?;
    /// assert_eq!(file.metadata()?.len(), 5);
    /// assert_eq!(file.stream_position()?, 1);
    /// assert_eq!(file.metadata()?, fs.metadata(Path::new("/file"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(any(unix, windows))]
    #[inline]
    pub fn metadata(&self) -> io::Result<Metadata> {
        let stat = self.raw_metadata()?;
        Ok(Metadata::from_native(NativeMetadata::from_stat(stat)))
    }

    /// Wait until the contents and metadata of the file are on disk, like
    /// [`std::fs::File::sync_all`]. There is no disk to wait for in memory.
    /// For a directory opened on Unix, that is which names are in it.
    ///
    /// # Errors
    ///
    /// Returns an error if they can't be written, or on Windows if the file is
    /// only open for reading.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let mut file = fs.create_new(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// file.sync_all()?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    pub fn sync_all(&self) -> io::Result<()> {
        call!(self.sync_all())
    }

    /// Like [`Self::sync_all`], but metadata which is not needed to read the
    /// contents does not have to be on disk, see
    /// [`std::fs::File::sync_data`].
    ///
    /// # Errors
    ///
    /// Returns an error if the contents can't be written, or on Windows if the
    /// file is only open for reading.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let mut file = fs.create_new(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// file.sync_data()?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    pub fn sync_data(&self) -> io::Result<()> {
        call!(self.sync_data())
    }

    /// Truncate the file, or extend it with zeros, so that it is `size` bytes,
    /// like [`std::fs::File::set_len`]. Where the next read or write happens
    /// does not change.
    ///
    /// # Errors
    ///
    /// Returns an error if the file is only open for reading, or if it can't be
    /// that long.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let mut file = fs.create_new(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// file.set_len(2)?;
    /// assert_eq!(fs.read(Path::new("/file"))?, b"he");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    pub fn set_len(&self, size: u64) -> io::Result<()> {
        call!(self.set_len(size))
    }

    /// Set the times of the file, like [`std::fs::File::set_times`]. Those
    /// that `times` does not have are left as they are.
    ///
    /// # Errors
    ///
    /// Returns an error if they can't be set, such as on Windows if the file
    /// is only open for reading, and [`io::ErrorKind::Unsupported`] if one of
    /// them can't be set there.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Memory};
    ///
    /// let fs = Memory::new();
    /// let mut file = fs.create_new(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// file.set_times(FileTimes::new().set_modified(time))?;
    /// assert_eq!(file.metadata()?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(any(unix, windows))]
    pub fn set_times(&self, times: FileTimes) -> io::Result<()> {
        self.raw_set_times(times.native().times())
    }

    /// Set when the contents of the file were last modified, like
    /// [`std::fs::File::set_modified`], which is
    /// `set_times(FileTimes::new().set_modified(time))`.
    ///
    /// # Errors
    ///
    /// Like [`Self::set_times`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let file = fs.create_new(Path::new("/file"))?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// file.set_modified(time)?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(any(unix, windows))]
    #[inline]
    pub fn set_modified(&self, time: impl Into<SystemTime>) -> io::Result<()> {
        self.set_times(FileTimes::new().set_modified(time))
    }

    /// Set what may be done with the file, like
    /// [`std::fs::File::set_permissions`]. That is the file that is open,
    /// whatever is at the path that it was opened at by now, where
    /// [`Filesystem::set_permissions`] looks the path up again.
    ///
    /// # Errors
    ///
    /// Returns an error if they can't be set, such as on Windows if the file
    /// is only open for reading, and [`io::ErrorKind::Unsupported`] if the
    /// filesystem that it is from can't do this.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let file = fs.create_new(Path::new("/file"))?;
    /// fs.rename("/file", "/moved")?;
    ///
    /// let mut permissions = file.metadata()?.permissions();
    /// permissions.set_readonly(true);
    /// file.set_permissions(permissions)?;
    /// assert!(fs.metadata("/moved")?.permissions().readonly());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(any(unix, windows))]
    pub fn set_permissions(&self, permissions: Permissions) -> io::Result<()> {
        self.raw_set_permissions(permissions.into_native().into())
    }

    /// Copy what is left to read of this file to where the next write to `to`
    /// happens, like [`std::io::copy`], returning how many bytes that was.
    /// Where the next read or write happens moves in both.
    ///
    /// Between two files of the operating system this is done the way that std
    /// does it between its own, which on Linux leaves it to the system. That
    /// can be faster, and can share what is copied on filesystems that support
    /// it.
    ///
    /// # Errors
    ///
    /// Returns an error if this can't be read from or `to` can't be written to,
    /// by which time some of it can have been copied.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::{Seek, SeekFrom};
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/from", b"hello world")?;
    ///
    /// let mut from = fs.open(Path::new("/from"))?;
    /// from.seek(SeekFrom::Start(6))?;
    /// let to = fs.create_new(Path::new("/to"))?;
    /// assert_eq!(from.copy_to(&to)?, 5);
    /// assert_eq!(fs.read("/to")?, b"world");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn copy_to(&self, to: &Self) -> io::Result<u64> {
        // What another vtable is for is not known to the entry, so it can't be
        // given what is behind it.
        if ptr::eq(self.vtable, to.vtable)
            && let Some(copy_to) = self.vtable.copy_to
        {
            // SAFETY: The vtable is for what both pointers are to, which are
            // kept alive for as long as the files are.
            return unsafe { copy_to(self.pointer, to.pointer) };
        }

        io::copy(&mut &*self, &mut &*to)
    }
}

impl Read for &File {
    #[inline]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        call!(self.read(buf))
    }
}

impl Write for &File {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        call!(self.write(buf))
    }

    #[inline]
    fn flush(&mut self) -> io::Result<()> {
        call!(self.flush())
    }
}

impl Seek for &File {
    #[inline]
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        call!(self.seek(pos))
    }
}

impl Read for File {
    #[inline]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
}

impl Write for File {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self).write(buf)
    }

    #[inline]
    fn flush(&mut self) -> io::Result<()> {
        (&*self).flush()
    }
}

impl Seek for File {
    #[inline]
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        (&*self).seek(pos)
    }
}

impl Drop for File {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: The vtable is for what the pointer is to, which nothing uses
        // after this.
        unsafe { (self.vtable.drop)(self.pointer) };
    }
}

impl fmt::Debug for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("File").finish_non_exhaustive()
    }
}

// SAFETY: What makes a vtable promises that it works from any thread, and from
// several at once.
unsafe impl Send for File {}
// SAFETY: See above.
unsafe impl Sync for File {}

/// How a file is opened with [`Filesystem::open_with`], which is the same as
/// with [`std::fs::OpenOptions`].
///
/// Opening fails with [`InvalidInput`] if it asks for neither reading, writing
/// nor appending, if it asks to create or truncate without writing or
/// appending, or if it asks to both truncate and append without `create_new`.
///
/// On Unix, a file which is created gets the permission bits that
/// [`Filesystem::create_new`] gives it.
///
/// [`InvalidInput`]: io::ErrorKind::InvalidInput
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use std::path::Path;
/// use terrarium::{Memory, OpenOptions};
///
/// let fs = Memory::new();
/// let path = Path::new("/log");
///
/// for line in ["one\n", "two\n"] {
///     let mut file = fs.open_with(path, OpenOptions::new().append(true).create(true))?;
///     file.write_all(line.as_bytes())?;
/// }
///
/// assert_eq!(fs.read(path)?, b"one\ntwo\n");
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(unix, windows))]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenOptions {
    pub(crate) inner: NativeOpenOptions,
}

#[cfg(any(unix, windows))]
impl OpenOptions {
    #[doc(hidden)]
    #[must_use]
    pub const fn native(&self) -> &NativeOpenOptions {
        &self.inner
    }

    /// Options which ask for nothing, see [`std::fs::OpenOptions::new`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Memory, OpenOptions};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let error = fs.open_with(Path::new("/file"), &OpenOptions::new()).map(drop).unwrap_err();
    /// assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self {
            inner: NativeOpenOptions::new(),
        }
    }

    /// Whether the file can be read from.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use std::path::Path;
    /// use terrarium::{Memory, OpenOptions};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let mut data = String::new();
    /// fs.open_with(Path::new("/file"), OpenOptions::new().read(true))?
    ///     .read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn read(&mut self, read: bool) -> &mut Self {
        self.inner.read(read);
        self
    }

    /// Whether the file can be written to.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Memory, OpenOptions};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.open_with(Path::new("/file"), OpenOptions::new().write(true))?
    ///     .write_all(b"j")?;
    /// assert_eq!(fs.read(Path::new("/file"))?, b"jello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn write(&mut self, write: bool) -> &mut Self {
        self.inner.write(write);
        self
    }

    /// Whether everything that is written goes at the end of the file, wherever
    /// it is read from. This implies writing.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Memory, OpenOptions};
    ///
    /// let fs = Memory::new();
    /// fs.put("/log", b"one\n")?;
    /// fs.open_with(Path::new("/log"), OpenOptions::new().append(true))?
    ///     .write_all(b"two\n")?;
    /// assert_eq!(fs.read(Path::new("/log"))?, b"one\ntwo\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn append(&mut self, append: bool) -> &mut Self {
        self.inner.append(append);
        self
    }

    /// Whether the file is emptied if it is there.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Memory, OpenOptions};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.open_with(Path::new("/file"), OpenOptions::new().write(true).truncate(true))?;
    /// assert_eq!(fs.read(Path::new("/file"))?, b"");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn truncate(&mut self, truncate: bool) -> &mut Self {
        self.inner.truncate(truncate);
        self
    }

    /// Whether the file is created if it is not there.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Memory, OpenOptions};
    ///
    /// let fs = Memory::new();
    /// fs.open_with(Path::new("/file"), OpenOptions::new().write(true).create(true))?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.len(), 0);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn create(&mut self, create: bool) -> &mut Self {
        self.inner.create(create);
        self
    }

    /// Whether the file is created, failing if something is there. This
    /// overrides `create` and `truncate`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Memory, OpenOptions};
    ///
    /// let fs = Memory::new();
    /// let options = OpenOptions::new().write(true).create_new(true).clone();
    /// fs.open_with(Path::new("/file"), &options)?;
    /// let error = fs.open_with(Path::new("/file"), &options).map(drop).unwrap_err();
    /// assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn create_new(&mut self, create_new: bool) -> &mut Self {
        self.inner.create_new(create_new);
        self
    }
}

/// Options for creating directories through [`Filesystem::create_dir_with`],
/// like [`std::fs::DirBuilder`]. The permission bits of what is created are
/// there through `unix::DirBuilderExt`, which is only there on Unix.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{DirBuilder, Memory};
///
/// let fs = Memory::new();
/// assert!(fs.create_dir_with(Path::new("/a/b"), &DirBuilder::new()).is_err());
/// fs.create_dir_with(Path::new("/a/b"), DirBuilder::new().recursive(true))?;
/// assert!(fs.metadata(Path::new("/a/b")).is_ok());
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(unix, windows))]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirBuilder {
    pub(crate) inner: NativeDirBuilder,
}

#[cfg(any(unix, windows))]
impl DirBuilder {
    #[doc(hidden)]
    #[must_use]
    pub const fn native(&self) -> &NativeDirBuilder {
        &self.inner
    }

    /// Options which create one directory, whose parent has to be there, see
    /// [`std::fs::DirBuilder::new`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{DirBuilder, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_with(Path::new("/dir"), &DirBuilder::new())?;
    /// assert!(fs.create_dir_with(Path::new("/dir"), &DirBuilder::new()).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self {
            inner: NativeDirBuilder::new(),
        }
    }

    /// Whether the directories that lead to it are created too if they are
    /// not there, in which case it is no error if it is there already, like
    /// [`std::fs::DirBuilder::recursive`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{DirBuilder, Memory};
    ///
    /// let fs = Memory::new();
    /// let builder = DirBuilder::new().recursive(true).clone();
    /// fs.create_dir_with(Path::new("/a/b"), &builder)?;
    /// fs.create_dir_with(Path::new("/a/b"), &builder)?;
    /// assert!(fs.metadata(Path::new("/a/b")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn recursive(&mut self, recursive: bool) -> &mut Self {
        self.inner.recursive(recursive);
        self
    }
}

/// Which times to set on something, like [`std::fs::FileTimes`], which is
/// given to [`Filesystem::set_times`] or [`File::set_times`]. Those that are
/// not set are left as they are, and when it was last accessed always is.
/// When it was created can be set through `windows::FileTimesExt` on Windows
/// and `unix::FileTimesExt` on macOS.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::time::{Duration, UNIX_EPOCH};
/// use terrarium::{FileTimes, Memory};
///
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
/// fs.set_times(Path::new("/file"), FileTimes::new().set_modified(time))?;
/// assert_eq!(fs.metadata(Path::new("/file"))?.modified()?, time);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(unix, windows))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[must_use = "it has to be given to `set_times` to do anything"]
pub struct FileTimes {
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
}

#[cfg(any(unix, windows))]
impl FileTimes {
    /// Set none of the times, so that nothing is changed, like
    /// [`std::fs::FileTimes::new`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let before = fs.metadata(Path::new("/file"))?.modified()?;
    /// fs.set_times(Path::new("/file"), FileTimes::new())?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.modified()?, before);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn new() -> Self {
        Self {
            modified: None,
            created: None,
        }
    }

    /// Set when the contents were last modified, like
    /// [`std::fs::FileTimes::set_modified`], which is what
    /// [`Metadata::modified`] gives.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// fs.set_times(Path::new("/file"), FileTimes::new().set_modified(time))?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_modified(mut self, time: impl Into<SystemTime>) -> Self {
        self.modified = Some(time.into());
        self
    }

    /// Set when it was created, which `windows::FileTimesExt` and
    /// `unix::FileTimesExt` do.
    #[cfg(any(windows, target_vendor = "apple"))]
    pub(crate) const fn created(mut self, time: SystemTime) -> Self {
        self.created = Some(time);
        self
    }

    #[doc(hidden)]
    pub fn native(&self) -> NativeFileTimes {
        let mut times = NativeFileTimes::new();

        if let Some(modified) = self.modified {
            times = times.set_modified(modified.inner);
        }

        #[cfg(any(windows, target_vendor = "apple"))]
        if let Some(created) = self.created {
            times = times.set_created(created.inner);
        }

        times
    }
}

/// Holds a lock for as long as it is kept around.
///
/// On Windows, nothing can read or write what is in a file while it is locked,
/// not even what holds the lock, except that it can be read while the lock is
/// shared. On Unix only other locks are kept out.
///
/// Dropping the [`Lock`] releases it.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::Memory;
///
/// let fs = Memory::new();
/// let lock = fs.lock(Path::new("/lock"))?;
/// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
/// drop(lock);
/// assert!(fs.try_lock(Path::new("/lock"))?.is_some());
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct Lock {
    pointer: NonNull<()>,
    vtable: &'static LockVTable,
}

impl Lock {
    /// The lock that `pointer` and `vtable` are, which takes over what
    /// `pointer` is to.
    ///
    /// # Safety
    ///
    /// `vtable` must be for what `pointer` is to, see [`LockVTable::new`],
    /// and nothing else may use `pointer` after this.
    #[doc(hidden)]
    #[must_use]
    pub const unsafe fn from_raw(pointer: NonNull<()>, vtable: &'static LockVTable) -> Self {
        Self { pointer, vtable }
    }
}

impl Drop for Lock {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: The vtable is for what the pointer is to, which nothing uses
        // after this.
        unsafe { (self.vtable.drop)(self.pointer) };
    }
}

impl fmt::Debug for Lock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Lock").finish_non_exhaustive()
    }
}

// SAFETY: What is erased can be used from any thread, as the vtable says.
unsafe impl Send for Lock {}
// SAFETY: A shared reference gives other threads nothing to use it with.
unsafe impl Sync for Lock {}

/// A filesystem, with shared ownership of whichever one it is, erased behind
/// a pointer and a vtable rather than a trait object, so that it can be held
/// and passed around on its own instead of behind an `Arc<dyn Filesystem>`.
///
/// Clones refer to the same filesystem, the same way as the concrete
/// filesystems that are turned into one do.
///
/// Underneath it is always the filesystem for this platform, a
/// [`unix::Filesystem`](crate::unix::Filesystem) on Unix and a
/// [`windows::Filesystem`](crate::windows::Filesystem) on Windows, which it
/// turns into and is made from with `From`, as the same filesystem.
///
#[cfg_attr(unix, doc = "```")]
#[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
/// use terrarium::{Filesystem, unix};
///
/// let fs = Filesystem::from(unix::Filesystem::from(unix::Memory::new_apfs()));
/// fs.create_dir_all("/Dir")?;
/// let fs = unix::Filesystem::from(fs);
/// assert!(fs.metadata("/dir").is_ok());
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// Everything here blocks, so it is to be used from a thread where that is
/// fine.
///
/// Unless mentioned, symbolic links are followed everywhere except for in the
/// last component of a path. Errors are the same as those of [`std::fs`].
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use std::path::Path;
/// use terrarium::{Filesystem, Memory};
///
/// let fs = Memory::new();
/// let path = Path::new("/hello.txt");
/// fs.create_dir_all(Path::new("/"))?;
/// fs.create_new(path)?.write_all(b"hello")?;
/// assert_eq!(fs.read_to_string(path)?, "hello");
///
/// // The same filesystem, which code that works with any of them can use.
/// let erased: Filesystem = fs.into();
/// assert_eq!(erased.read_to_string(path)?, "hello");
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(unix, windows))]
#[derive(Clone)]
pub struct Filesystem {
    pub(crate) inner: NativeFilesystem,
}

#[cfg(any(unix, windows))]
impl fmt::Debug for Filesystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Filesystem").finish_non_exhaustive()
    }
}

/// The same filesystem, given paths.
#[cfg(any(unix, windows))]
impl From<NativeFilesystem> for Filesystem {
    #[inline]
    fn from(value: NativeFilesystem) -> Self {
        Self { inner: value }
    }
}

/// The filesystem that one given paths is.
#[cfg(any(unix, windows))]
impl From<Filesystem> for NativeFilesystem {
    #[inline]
    fn from(value: Filesystem) -> Self {
        value.inner
    }
}

#[cfg(any(unix, windows))]
impl Filesystem {
    /// Get the process-style current directory used to resolve relative paths.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// assert!(fs.current_dir()?.is_absolute());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn current_dir(&self) -> io::Result<PathBuf> {
        self.inner.current_dir().map(PathBuf::from)
    }

    /// Set the process-style current directory used to resolve relative paths.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::NotADirectory`] if it is not a directory. It can fail
    /// for other reasons as well.
    ///
    /// # Examples
    ///
    /// On Unix:
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_all(Path::new("/work"))?;
    /// fs.set_current_dir(Path::new("/work"))?;
    /// assert_eq!(fs.current_dir()?, Path::new("/work"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows:
    ///
    #[cfg_attr(windows, doc = "```")]
    #[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_all(Path::new(r"C:\work"))?;
    /// fs.set_current_dir(Path::new(r"C:\work"))?;
    /// assert_eq!(fs.current_dir()?, Path::new(r"C:\work"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_current_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.set_current_dir(&*native::path(path.as_ref()))
    }

    /// Look up what is at a path, following symbolic links.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, or if it is a
    /// symbolic link that leads to nothing. It can fail for other reasons as
    /// well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// assert!(fs.metadata(Path::new("/file"))?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<Metadata> {
        self.inner
            .metadata(&*native::path(path.as_ref()))
            .map(Metadata::from_native)
    }

    /// Look up what is at a path without following the final symbolic link.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
    /// other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.symlink(Path::new("/file"), Path::new("/link"))?;
    /// assert!(fs.metadata(Path::new("/link"))?.is_file());
    /// assert!(fs.symlink_metadata(Path::new("/link"))?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<Metadata> {
        self.inner
            .symlink_metadata(&*native::path(path.as_ref()))
            .map(Metadata::from_native)
    }

    /// Whether a path leads to a regular file, following symbolic links, like
    /// [`std::path::Path::is_file`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::metadata`] to find out
    /// why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.symlink("file", "/link")?;
    /// assert!(fs.is_file("/link"));
    /// assert!(!fs.is_file("/missing"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_file(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok_and(|metadata| metadata.is_file())
    }

    /// Whether a path leads to a directory, following symbolic links, like
    /// [`std::path::Path::is_dir`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::metadata`] to find out
    /// why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.create_dir_all("/dir")?;
    /// assert!(fs.is_dir("/dir"));
    /// assert!(!fs.is_dir("/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_dir(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok_and(|metadata| metadata.is_dir())
    }

    /// Whether what is at a path is a symbolic link, wherever it leads, like
    /// [`std::path::Path::is_symlink`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::symlink_metadata`] to
    /// find out why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.symlink("missing", "/link")?;
    /// assert!(fs.is_symlink("/link"));
    /// assert!(!fs.is_symlink("/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_symlink(&self, path: impl AsRef<Path>) -> bool {
        self.symlink_metadata(path)
            .is_ok_and(|metadata| metadata.is_symlink())
    }

    /// Whether a path leads to anything, following symbolic links, like
    /// [`std::path::Path::exists`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::try_exists`] to tell
    /// that apart from there being nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.symlink("missing", "/link")?;
    /// assert!(fs.exists("/file"));
    /// assert!(!fs.exists("/link"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn exists(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok()
    }

    /// Whether a path leads to anything, following symbolic links, like
    /// [`std::path::Path::try_exists`]. It is `false` for a link that leads to
    /// nothing.
    ///
    /// # Errors
    ///
    /// Returns an error if it can't be found out whether there is anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// assert!(fs.try_exists("/file")?);
    /// assert!(!fs.try_exists("/missing")?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_exists(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        crate::metadata::found(self.metadata(path))
    }

    /// Read where a symbolic link leads.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::InvalidInput`] if it is not a symbolic link on Unix.
    /// It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.symlink(Path::new("target"), Path::new("/link"))?;
    /// assert_eq!(fs.read_link(Path::new("/link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_link(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        self.inner
            .read_link(&*native::path(path.as_ref()))
            .map(PathBuf::from)
    }

    /// Determine a path without any symbolic links in it.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
    /// other reasons as well.
    ///
    /// # Examples
    ///
    /// On Unix:
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_all(Path::new("/dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new("/link"))?;
    /// assert_eq!(fs.canonicalize(Path::new("/link"))?, Path::new("/dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, where the result is a verbatim path:
    ///
    #[cfg_attr(windows, doc = "```")]
    #[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_all(Path::new(r"C:\dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new(r"C:\link"))?;
    /// assert_eq!(fs.canonicalize(Path::new(r"C:\link"))?, Path::new(r"\\?\C:\dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        self.inner
            .canonicalize(&*native::path(path.as_ref()))
            .map(PathBuf::from)
    }

    /// Make a path absolute without looking at what is there, like
    /// [`std::path::absolute`], from the [current directory] of this filesystem.
    /// So it does not have to lead to anything, and symbolic links stay in it,
    /// unlike with [`Self::canonicalize`].
    ///
    /// [current directory]: Self::current_dir
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::InvalidInput`] if the path is empty, and
    /// [`io::ErrorKind::Unsupported`] if the filesystem can't do this. It can fail
    /// for other reasons as well.
    ///
    /// # Examples
    ///
    /// On Unix, where `..` stays:
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_all("/dir")?;
    /// fs.set_current_dir("/dir")?;
    /// assert_eq!(fs.absolute("link/../file")?, Path::new("/dir/link/../file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, where it does not:
    ///
    #[cfg_attr(windows, doc = "```")]
    #[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_all(r"C:\dir")?;
    /// fs.set_current_dir(r"C:\dir")?;
    /// assert_eq!(fs.absolute(r"C:link\..\file")?, Path::new(r"C:\dir\file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn absolute(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        self.inner
            .absolute(&*native::path(path.as_ref()))
            .map(PathBuf::from)
    }

    /// Iterate over the entries in a directory, in no particular order.
    ///
    /// Reading individual entries can fail after the directory is opened.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::NotADirectory`] if it is not a directory. It can fail
    /// for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// let mut entries = fs.read_dir(Path::new("/"))?;
    /// assert_eq!(entries.next().unwrap()?.path(), Path::new("/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<ReadDir> {
        self.inner
            .read_dir(&*native::path(path.as_ref()))
            .map(ReadDir::from_native)
    }

    /// Create a directory and all missing parent directories.
    ///
    /// What is created gets the permission bits that the filesystem gives it,
    /// which on Unix is `0o777` less the umask. To create directories with
    /// others, use [`Self::create_dir_with`] with `unix::DirBuilderExt::mode`
    /// rather than setting them afterwards, which leaves a moment where others
    /// can put something in them.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if something is there that is not
    /// a directory. Those that were made before something went wrong are left.
    /// It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_all(Path::new("/one/two"))?;
    /// assert!(fs.metadata(Path::new("/one/two")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.create_dir_all(&*native::path(path.as_ref()))
    }

    /// Create a directory as `builder` says, like [`std::fs::DirBuilder::create`].
    /// Only the directory is created unless the builder is recursive, and it
    /// is an error if it is there already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, with
    /// [`io::ErrorKind::NotFound`] if what it is to be in is not there and the
    /// builder is not recursive, and with [`io::ErrorKind::AlreadyExists`] if
    /// something is there and the builder is not recursive.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{DirBuilder, Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_with(Path::new("/one"), &DirBuilder::new())?;
    /// assert!(fs.create_dir_with(Path::new("/one"), &DirBuilder::new()).is_err());
    /// assert!(fs.metadata(Path::new("/one")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_with(&self, path: impl AsRef<Path>, builder: &DirBuilder) -> io::Result<()> {
        self.inner
            .create_dir_with(&*native::path(path.as_ref()), builder.native())
    }

    /// Set what may be done with what is at a path, like
    /// [`std::fs::set_permissions`]. As with std, what a symbolic link leads
    /// to is what gets them on Unix, and the link itself on Windows.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, with
    /// [`io::ErrorKind::NotFound`] if nothing is there.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.write("/file", "hello")?;
    /// let mut permissions = fs.metadata("/file")?.permissions();
    /// permissions.set_readonly(true);
    /// fs.set_permissions("/file", permissions)?;
    /// assert!(fs.metadata("/file")?.permissions().readonly());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_permissions(
        &self,
        path: impl AsRef<Path>,
        permissions: Permissions,
    ) -> io::Result<()> {
        self.inner
            .set_permissions(&*native::path(path.as_ref()), permissions.into_native())
    }

    /// Set the times of what a path leads to, following symbolic links, like
    /// [`std::fs::set_times`]. Those that `times` does not have are left as
    /// they are, and when it was last accessed always is.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, with
    /// [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::Unsupported`] if one of the
    /// times can't be set there.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// fs.set_times(Path::new("/file"), FileTimes::new().set_modified(time))?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times(&self, path: impl AsRef<Path>, times: FileTimes) -> io::Result<()> {
        self.inner
            .set_times(&*native::path(path.as_ref()), times.native())
    }

    /// Set the times of what is at a path, which is not followed if it is a
    /// symbolic link, like [`std::fs::set_times_nofollow`].
    ///
    /// # Errors
    ///
    /// Like [`Self::set_times`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.symlink(Path::new("file"), Path::new("/link"))?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// let times = FileTimes::new().set_modified(time);
    /// fs.set_times_nofollow(Path::new("/link"), times)?;
    /// assert_eq!(fs.symlink_metadata(Path::new("/link"))?.modified()?, time);
    /// assert_ne!(fs.metadata(Path::new("/link"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times_nofollow(&self, path: impl AsRef<Path>, times: FileTimes) -> io::Result<()> {
        self.inner
            .set_times_nofollow(&*native::path(path.as_ref()), times.native())
    }

    /// Open a file for reading, following symbolic links.
    ///
    /// Like [`std::fs::File::open`], a directory can be opened on Unix,
    /// though not read, so that it can be synced with [`File::sync_all`] to
    /// make the names that were created, renamed or removed in it durable.
    /// Windows refuses to open a directory.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::PermissionDenied`] if it is a directory on Windows. It
    /// can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// let mut text = String::new();
    /// fs.open(Path::new("/file"))?.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// Making a rename durable on Unix:
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/dir/new", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.rename(Path::new("/dir/new"), Path::new("/dir/file"))?;
    /// fs.open(Path::new("/dir"))?.sync_all()?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        self.inner.open(&*native::path(path.as_ref()))
    }

    /// Open a file to read it, write to it, or append to it, which is created
    /// or truncated as `options` say, like [`std::fs::OpenOptions::open`].
    /// Symbolic links are followed. A directory can only be opened to read
    /// it, and only on Unix, as with [`Self::open`].
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there and the options do
    /// not make it, [`io::ErrorKind::AlreadyExists`] if something is there and
    /// they only make a new one, and [`io::ErrorKind::InvalidInput`] if they
    /// make no sense, see [`OpenOptions`]. It can fail for other reasons as
    /// well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::{Read, Seek, SeekFrom, Write};
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory, OpenOptions};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello world")?;
    /// let fs = Filesystem::from(memory);
    ///
    /// let mut file = fs.open_with(Path::new("/file"), OpenOptions::new().read(true).write(true))?;
    /// file.seek(SeekFrom::Start(6))?;
    /// file.write_all(b"there")?;
    /// file.rewind()?;
    /// let mut text = String::new();
    /// file.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello there");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open_with(&self, path: impl AsRef<Path>, options: &OpenOptions) -> io::Result<File> {
        self.inner
            .open_with(&*native::path(path.as_ref()), options.native())
    }

    /// Create a file, failing if something is already at the path.
    ///
    /// On Unix it gets `0o666` less what the umask takes away, like
    /// [`std::fs::File::create_new`]. The umask is `0o022` in memory.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if something is there, which is
    /// [`io::ErrorKind::PermissionDenied`] if it is a directory on Windows,
    /// and [`io::ErrorKind::NotFound`] if the directory that it is to be in is
    /// not. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// let mut file = fs.create_new(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// drop(file);
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_new(&self, path: impl AsRef<Path>) -> io::Result<File> {
        self.inner.create_new(&*native::path(path.as_ref()))
    }

    /// Create a symbolic link at `path` which leads to `target`.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if something is at `path`, and
    /// [`io::ErrorKind::NotFound`] if the directory that it is to be in is not
    /// there. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.symlink(Path::new("target"), Path::new("/link"))?;
    /// assert_eq!(fs.read_link(Path::new("/link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.symlink(
            &*native::path(target.as_ref()),
            &*native::path(path.as_ref()),
        )
    }

    /// Create another name at `path` for the file at `original`.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is at `original`, and
    /// [`io::ErrorKind::AlreadyExists`] if something is at `path`. It can fail
    /// for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/original", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.hard_link(Path::new("/original"), Path::new("/other"))?;
    /// assert_eq!(fs.read(Path::new("/other"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn hard_link(&self, original: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.hard_link(
            &*native::path(original.as_ref()),
            &*native::path(path.as_ref()),
        )
    }

    /// Copy the file at `from` to `to`, which fails if there is something at that
    /// path. The data can be shared between them, where the filesystem supports it.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is at `from`, and
    /// [`io::ErrorKind::AlreadyExists`] if something is at `to`, which is
    /// never replaced. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/from", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.copy(Path::new("/from"), Path::new("/to"))?;
    /// assert_eq!(fs.read(Path::new("/to"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn copy(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        self.inner
            .copy(&*native::path(from.as_ref()), &*native::path(to.as_ref()))
    }

    /// Move something, replacing a file or a symbolic link at `to`, which
    /// [`rename_new`](Self::rename_new) does not.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is at `from`, and
    /// [`io::ErrorKind::DirectoryNotEmpty`] if both are directories and there
    /// is something in the one at `to` on Unix. It can fail for other reasons
    /// as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/from", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.rename(Path::new("/from"), Path::new("/to"))?;
    /// assert_eq!(fs.read(Path::new("/to"))?, b"hello");
    /// assert!(fs.metadata(Path::new("/from")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        self.inner
            .rename(&*native::path(from.as_ref()), &*native::path(to.as_ref()))
    }

    /// Move something in one step to where nothing is. Unlike with
    /// [`rename`](Self::rename), what another program has put at `to` in the
    /// meantime is not replaced.
    ///
    /// Where case does not matter on Windows and macOS, something can still be
    /// moved to its own name, which changes how that is written. On Windows, if
    /// `to` is another hard link to the same file, only the name `from` is
    /// removed.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if anything is at `to`, also if it
    /// is an empty directory or a symbolic link that leads nowhere,
    /// [`io::ErrorKind::NotFound`] if nothing is at `from`, and
    /// [`io::ErrorKind::Unsupported`] where the system or the filesystem can't
    /// do this in one step. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::ErrorKind;
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/new", b"new")?;
    /// memory.put("/file", b"old")?;
    /// let fs = Filesystem::from(memory);
    ///
    /// let error = fs.rename_new(Path::new("/new"), Path::new("/file")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    /// assert_eq!(fs.read(Path::new("/file"))?, b"old");
    ///
    /// fs.rename_new(Path::new("/new"), Path::new("/other"))?;
    /// assert_eq!(fs.read(Path::new("/other"))?, b"new");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename_new(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        self.inner
            .rename_new(&*native::path(from.as_ref()), &*native::path(to.as_ref()))
    }

    /// Swap what is at two paths in one go. This is [`Unsupported`] if the
    /// filesystem can't.
    ///
    /// [`Unsupported`]: io::ErrorKind::Unsupported
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is at one of them, and
    /// [`io::ErrorKind::Unsupported`] where this can't be done, which includes
    /// all of Windows. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// On Unix:
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/a", b"a")?;
    /// memory.put("/b", b"b")?;
    /// let fs = Filesystem::from(memory);
    /// fs.exchange(Path::new("/a"), Path::new("/b"))?;
    /// assert_eq!(fs.read(Path::new("/a"))?, b"b");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, which cannot do this:
    ///
    #[cfg_attr(windows, doc = "```")]
    #[cfg_attr(not(windows), doc = "```ignore (needs windows)")]
    /// use std::io::ErrorKind;
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put(r"C:\a", b"a")?;
    /// memory.put(r"C:\b", b"b")?;
    /// let fs = Filesystem::from(memory);
    /// let error = fs.exchange(Path::new(r"C:\a"), Path::new(r"C:\b")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::Unsupported);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn exchange(&self, a: impl AsRef<Path>, b: impl AsRef<Path>) -> io::Result<()> {
        self.inner
            .exchange(&*native::path(a.as_ref()), &*native::path(b.as_ref()))
    }

    /// Remove a file or a symbolic link.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. What it is for a
    /// directory depends on the platform. It can fail for other reasons as
    /// well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.remove_file(Path::new("/file"))?;
    /// assert!(fs.metadata(Path::new("/file")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.remove_file(&*native::path(path.as_ref()))
    }

    /// Remove an empty directory.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there,
    /// [`io::ErrorKind::NotADirectory`] if it is not a directory, and
    /// [`io::ErrorKind::DirectoryNotEmpty`] if there is something in it. It
    /// can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_all(Path::new("/empty"))?;
    /// fs.remove_dir(Path::new("/empty"))?;
    /// assert!(fs.metadata(Path::new("/empty")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.remove_dir(&*native::path(path.as_ref()))
    }

    /// Remove a directory and everything in it.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. What was removed
    /// before something went wrong stays removed. It can fail for other
    /// reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/dir/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.remove_dir_all(Path::new("/dir"))?;
    /// assert!(fs.metadata(Path::new("/dir")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.remove_dir_all(&*native::path(path.as_ref()))
    }

    /// Lock a file, which is created if it is missing. This is `None` if it is
    /// already locked.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// let lock = fs.try_lock(Path::new("/lock"))?.unwrap();
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        self.inner.try_lock(&*native::path(path.as_ref()))
    }

    /// Lock a file, waiting for as long as it takes.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// let lock = fs.lock(Path::new("/lock"))?;
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(lock);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        self.inner.lock(&*native::path(path.as_ref()))
    }

    /// Share a lock on a file, which is made if it is not there, unless something
    /// holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// On Unix this needs permission to both read and write the file.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// let one = fs.try_lock_shared(Path::new("/lock"))?;
    /// let two = fs.try_lock_shared(Path::new("/lock"))?;
    /// assert!(one.is_some() && two.is_some());
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        self.inner.try_lock_shared(&*native::path(path.as_ref()))
    }

    /// Share a lock on a file, which is made if it is not there, waiting until
    /// nothing holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// On Unix this needs permission to both read and write the file.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// let one = fs.lock_shared(Path::new("/lock"))?;
    /// let two = fs.lock_shared(Path::new("/lock"))?;
    /// drop(one);
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(two);
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        self.inner.lock_shared(&*native::path(path.as_ref()))
    }

    /// Read an entire file.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
    /// other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read(&self, path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        let mut contents = Vec::new();
        self.open(path)?.read_to_end(&mut contents)?;
        Ok(contents)
    }

    /// Read an entire file as text.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::InvalidData`] if it is not UTF-8. It can fail for
    /// other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// assert_eq!(fs.read_to_string(Path::new("/file"))?, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_to_string(&self, path: impl AsRef<Path>) -> io::Result<String> {
        let mut contents = String::new();
        self.open(path)?.read_to_string(&mut contents)?;
        Ok(contents)
    }

    /// Write an entire file, which is made if there is none and has what is in
    /// it replaced if there is, like [`std::fs::write`]. Symbolic links are
    /// followed, and a file that is there keeps its permissions.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, in
    /// which case some of `contents` might have been written.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.write(Path::new("/file"), b"hello world")?;
    /// fs.write(Path::new("/file"), "hello")?;
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn write(&self, path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        self.open_with(path, &options)?.write_all(contents.as_ref())
    }

    /// Whether `this` and `other` refer to the same filesystem, like
    /// [`Arc::ptr_eq`](alloc::sync::Arc::ptr_eq). This is only `true` for
    /// clones of the same erased value, not merely equal ones.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let base: Filesystem = Memory::new().into();
    /// let other = base.clone();
    /// assert!(Filesystem::ptr_eq(&base, &other));
    /// assert!(!Filesystem::ptr_eq(&base, &Memory::new().into()));
    /// ```
    #[must_use]
    pub fn ptr_eq(this: &Self, other: &Self) -> bool {
        NativeFilesystem::ptr_eq(&this.inner, &other.inner)
    }
}
