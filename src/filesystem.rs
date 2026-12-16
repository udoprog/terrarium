use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

use alloc::boxed::Box;
use alloc::vec::Vec;
use std::string::String;

use core::ptr::NonNull;

use crate::Metadata;
#[cfg(unix)]
use crate::capabilities::Capabilities;
use crate::metadata::Stat;
use crate::native::{self, units};
#[cfg(any(feature = "memory", feature = "staged"))]
use crate::shared::{Platform, guard};
#[cfg(any(feature = "memory", feature = "staged"))]
use alloc::sync::Arc;
#[cfg(any(feature = "memory", feature = "staged"))]
use std::sync::Mutex;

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
/// use terrarium::{Filesystem, MemoryFs};
///
/// let fs = MemoryFs::new();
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
    pub(crate) const fn new(device: u64, file: u64) -> Self {
        Self {
            staged: false,
            device,
            file,
        }
    }

    /// One for something that is staged, which is never one that a
    /// filesystem has.
    #[cfg(feature = "staged")]
    pub(crate) const fn new_staged(file: u64) -> Self {
        Self {
            staged: true,
            device: 0,
            file,
        }
    }

    /// What it is on its device.
    #[cfg(any(feature = "memory", feature = "staged"))]
    pub(crate) const fn file(self) -> u64 {
        self.file
    }
}

struct FileVTable {
    drop: fn(NonNull<()>),
    read: fn(NonNull<()>, &mut [u8]) -> io::Result<usize>,
    read_at: fn(NonNull<()>, &mut [u8], u64) -> io::Result<usize>,
    write: fn(NonNull<()>, &[u8]) -> io::Result<usize>,
    flush: fn(NonNull<()>) -> io::Result<()>,
    seek: fn(NonNull<()>, io::SeekFrom) -> io::Result<u64>,
    sync_all: fn(NonNull<()>) -> io::Result<()>,
    sync_data: fn(NonNull<()>) -> io::Result<()>,
    set_len: fn(NonNull<()>, u64) -> io::Result<()>,
    metadata: fn(NonNull<()>) -> io::Result<Stat>,
}

/// What a file does, through a shared reference, so that it can be used from
/// several threads at once. Where the next read or write happens is kept by
/// the file, which moves it in the same step as it reads or writes.
pub(crate) trait Io: Send + Sync {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize>;

    /// Read from `offset`, which moves where the next read or write happens
    /// only on Windows.
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;

    fn write(&self, buf: &[u8]) -> io::Result<usize>;

    fn flush(&self) -> io::Result<()>;

    fn seek(&self, pos: io::SeekFrom) -> io::Result<u64>;

    fn sync_all(&self) -> io::Result<()>;

    fn sync_data(&self) -> io::Result<()>;

    fn set_len(&self, size: u64) -> io::Result<()>;

    /// What is known about the file, without moving where the next read or
    /// write happens.
    fn metadata(&self) -> io::Result<Stat>;
}

impl Io for std::fs::File {
    #[inline]
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        Read::read(&mut &*self, buf)
    }

    #[inline]
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        crate::real::read_at(self, buf, offset)
    }

    #[inline]
    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        Write::write(&mut &*self, buf)
    }

    #[inline]
    fn flush(&self) -> io::Result<()> {
        Write::flush(&mut &*self)
    }

    #[inline]
    fn seek(&self, pos: io::SeekFrom) -> io::Result<u64> {
        Seek::seek(&mut &*self, pos)
    }

    #[inline]
    fn sync_all(&self) -> io::Result<()> {
        std::fs::File::sync_all(self)
    }

    #[inline]
    fn sync_data(&self) -> io::Result<()> {
        std::fs::File::sync_data(self)
    }

    #[inline]
    fn set_len(&self, size: u64) -> io::Result<()> {
        std::fs::File::set_len(self, size)
    }

    #[inline]
    fn metadata(&self) -> io::Result<Stat> {
        crate::real::file_metadata(self)
    }
}

/// An open file with erased concrete storage.
///
/// Files implement [`Read`], [`Write`], and [`Seek`], and so does `&File`, as
/// with [`std::fs::File`]: there is one position where the next read or write
/// happens, whichever way it is used. Files are obtained from
/// [`Filesystem::open`], [`Filesystem::create`], and
/// [`Filesystem::open_with`].
///
/// # Examples
///
/// ```
/// use std::io::{Read, Write};
/// use std::path::Path;
/// use terrarium::{Filesystem, MemoryFs};
///
/// let fs = MemoryFs::new();
/// let mut file = fs.create(Path::new("/file"))?;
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
/// use terrarium::{Filesystem, MemoryFs};
///
/// let fs = MemoryFs::new();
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
    vtable: FileVTable,
}

impl File {
    /// Wrap a value which does what a file does as a file.
    pub(super) fn new<T>(file: T) -> Self
    where
        T: Io + 'static,
    {
        let pointer = NonNull::from(Box::leak(Box::new(file))).cast();

        let vtable = FileVTable {
            drop: |pointer| unsafe {
                drop(Box::from_raw(pointer.cast::<T>().as_ptr()));
            },
            read: |pointer, buf| {
                let file = unsafe { pointer.cast::<T>().as_ref() };
                file.read(buf)
            },
            read_at: |pointer, buf, offset| {
                let file = unsafe { pointer.cast::<T>().as_ref() };
                file.read_at(buf, offset)
            },
            write: |pointer, buf| {
                let file = unsafe { pointer.cast::<T>().as_ref() };
                file.write(buf)
            },
            flush: |pointer| {
                let file = unsafe { pointer.cast::<T>().as_ref() };
                file.flush()
            },
            seek: |pointer, pos| {
                let file = unsafe { pointer.cast::<T>().as_ref() };
                file.seek(pos)
            },
            sync_all: |pointer| {
                let file = unsafe { pointer.cast::<T>().as_ref() };
                file.sync_all()
            },
            sync_data: |pointer| {
                let file = unsafe { pointer.cast::<T>().as_ref() };
                file.sync_data()
            },
            set_len: |pointer, size| {
                let file = unsafe { pointer.cast::<T>().as_ref() };
                file.set_len(size)
            },
            metadata: |pointer| {
                let file = unsafe { pointer.cast::<T>().as_ref() };
                file.metadata()
            },
        };

        Self { pointer, vtable }
    }

    pub(super) fn from_std(file: std::fs::File) -> Self {
        Self::new(file)
    }

    /// Wrap what is read from as a read-only file, which behaves like one on
    /// `platform`, and which `metadata` says what is known about.
    #[cfg(any(feature = "memory", feature = "staged"))]
    pub(super) fn from_reader<S, M>(source: S, platform: Platform, metadata: M) -> Self
    where
        S: Source + 'static,
        M: Fn() -> io::Result<Stat> + Send + Sync + 'static,
    {
        Self::new(Reader {
            source,
            position: Mutex::new(0),
            platform,
            metadata,
        })
    }

    /// The same file, but what is known about it is what `metadata` says,
    /// which is given the file.
    #[cfg(any(feature = "memory", feature = "staged"))]
    pub(super) fn with_metadata<M>(self, metadata: M) -> Self
    where
        M: Fn(&File) -> io::Result<Stat> + Send + Sync + 'static,
    {
        Self::new(Described {
            file: self,
            metadata,
        })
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
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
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
        (self.vtable.read_at)(self.pointer, buf, offset)
    }

    /// What is known about the file, the way that the filesystems go by.
    pub(crate) fn stat(&self) -> io::Result<Stat> {
        (self.vtable.metadata)(self.pointer)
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
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let mut file = fs.create(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// file.seek(std::io::SeekFrom::Start(1))?;
    /// assert_eq!(file.metadata()?.len(), 5);
    /// assert_eq!(file.stream_position()?, 1);
    /// assert_eq!(file.metadata()?, fs.metadata(Path::new("/file"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    pub fn metadata(&self) -> io::Result<Metadata> {
        self.stat().map(Metadata::from)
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
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let mut file = fs.create(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// file.sync_all()?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    pub fn sync_all(&self) -> io::Result<()> {
        (self.vtable.sync_all)(self.pointer)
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
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let mut file = fs.create(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// file.sync_data()?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    pub fn sync_data(&self) -> io::Result<()> {
        (self.vtable.sync_data)(self.pointer)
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
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let mut file = fs.create(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// file.set_len(2)?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/file"))?, b"he");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    pub fn set_len(&self, size: u64) -> io::Result<()> {
        (self.vtable.set_len)(self.pointer, size)
    }
}

/// What a read-only file reads from.
#[cfg(any(feature = "memory", feature = "staged"))]
pub(crate) trait Source: Send + Sync {
    /// Read from `offset`, which is nothing past the end.
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;

    /// How much there is to read.
    fn size(&self) -> io::Result<u64>;
}

/// Read from `offset` in `data`, which is nothing past the end.
#[cfg(any(feature = "memory", feature = "staged"))]
pub(crate) fn read_slice(data: &[u8], buf: &mut [u8], offset: u64) -> usize {
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    let rest = data.get(start..).unwrap_or_default();

    for (to, from) in buf.iter_mut().zip(rest) {
        *to = *from;
    }

    buf.len().min(rest.len())
}

#[cfg(any(feature = "memory", feature = "staged"))]
impl Source for Vec<u8> {
    #[inline]
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        Ok(read_slice(self, buf, offset))
    }

    #[inline]
    fn size(&self) -> io::Result<u64> {
        Ok(self.len() as u64)
    }
}

#[cfg(any(feature = "memory", feature = "staged"))]
impl Source for Arc<Vec<u8>> {
    #[inline]
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        Ok(read_slice(self, buf, offset))
    }

    #[inline]
    fn size(&self) -> io::Result<u64> {
        Ok(self.len() as u64)
    }
}

/// Where a seek from `position` ends up, in something that is `len` long.
#[cfg(any(feature = "memory", feature = "staged"))]
pub(crate) fn seek(
    position: u64,
    from: io::SeekFrom,
    len: impl FnOnce() -> io::Result<u64>,
) -> io::Result<u64> {
    let position = match from {
        io::SeekFrom::Start(position) => i128::from(position),
        io::SeekFrom::Current(offset) => i128::from(position) + i128::from(offset),
        io::SeekFrom::End(offset) => i128::from(len()?) + i128::from(offset),
    };

    u64::try_from(position).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

#[cfg(any(feature = "memory", feature = "staged"))]
struct Reader<S, M> {
    source: S,
    /// Where the next read happens, which can be past the end.
    position: Mutex<u64>,
    platform: Platform,
    metadata: M,
}

#[cfg(any(feature = "memory", feature = "staged"))]
impl<S, M> Reader<S, M> {
    /// Windows only flushes what can be written to.
    fn sync(&self) -> io::Result<()> {
        match self.platform {
            Platform::Unix => Ok(()),
            Platform::Windows => Err(io::ErrorKind::PermissionDenied.into()),
        }
    }
}

#[cfg(any(feature = "memory", feature = "staged"))]
impl<S, M> Io for Reader<S, M>
where
    S: Source,
    M: Fn() -> io::Result<Stat> + Send + Sync,
{
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut position = guard(&self.position);
        let count = self.source.read_at(buf, *position)?;
        *position = position.saturating_add(count as u64);
        Ok(count)
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let Platform::Windows = self.platform else {
            return self.source.read_at(buf, offset);
        };

        let mut position = guard(&self.position);
        let count = self.source.read_at(buf, offset)?;
        *position = offset.saturating_add(count as u64);
        Ok(count)
    }

    #[inline]
    fn write(&self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::PermissionDenied.into())
    }

    #[inline]
    fn flush(&self) -> io::Result<()> {
        Ok(())
    }

    fn seek(&self, pos: io::SeekFrom) -> io::Result<u64> {
        let mut position = guard(&self.position);
        *position = seek(*position, pos, || self.source.size())?;
        Ok(*position)
    }

    #[inline]
    fn sync_all(&self) -> io::Result<()> {
        self.sync()
    }

    #[inline]
    fn sync_data(&self) -> io::Result<()> {
        self.sync()
    }

    fn set_len(&self, _: u64) -> io::Result<()> {
        Err(match self.platform {
            Platform::Unix => io::ErrorKind::InvalidInput,
            Platform::Windows => io::ErrorKind::PermissionDenied,
        }
        .into())
    }

    #[inline]
    fn metadata(&self) -> io::Result<Stat> {
        (self.metadata)()
    }
}

/// A file which something else says what is known about.
#[cfg(any(feature = "memory", feature = "staged"))]
struct Described<M> {
    file: File,
    metadata: M,
}

#[cfg(any(feature = "memory", feature = "staged"))]
impl<M> Io for Described<M>
where
    M: Fn(&File) -> io::Result<Stat> + Send + Sync,
{
    #[inline]
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.file).read(buf)
    }

    #[inline]
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.file.read_at(buf, offset)
    }

    #[inline]
    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        (&self.file).write(buf)
    }

    #[inline]
    fn flush(&self) -> io::Result<()> {
        (&self.file).flush()
    }

    #[inline]
    fn seek(&self, pos: io::SeekFrom) -> io::Result<u64> {
        (&self.file).seek(pos)
    }

    #[inline]
    fn sync_all(&self) -> io::Result<()> {
        self.file.sync_all()
    }

    #[inline]
    fn sync_data(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    #[inline]
    fn set_len(&self, size: u64) -> io::Result<()> {
        self.file.set_len(size)
    }

    #[inline]
    fn metadata(&self) -> io::Result<Stat> {
        (self.metadata)(&self.file)
    }
}

impl Read for &File {
    #[inline]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (self.vtable.read)(self.pointer, buf)
    }
}

impl Write for &File {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (self.vtable.write)(self.pointer, buf)
    }

    #[inline]
    fn flush(&mut self) -> io::Result<()> {
        (self.vtable.flush)(self.pointer)
    }
}

impl Seek for &File {
    #[inline]
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        (self.vtable.seek)(self.pointer, pos)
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
        (self.vtable.drop)(self.pointer);
    }
}

// The erased value is required to be `Send` and `Sync` by every constructor,
// through `Io`, and the vtable only ever reaches it through a shared reference
// until it is dropped.
unsafe impl Send for File {}
unsafe impl Sync for File {}

/// How a file is opened with [`Filesystem::open_with`], which is the same as
/// with [`std::fs::OpenOptions`].
///
/// Opening fails with [`InvalidInput`] if it asks for neither reading, writing
/// nor appending, if it asks to create or truncate without writing or
/// appending, or if it asks to both truncate and append without `create_new`.
///
/// On Unix, a file which is created gets the permission bits that
/// [`Filesystem::create`] gives it.
///
/// [`InvalidInput`]: io::ErrorKind::InvalidInput
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use std::path::Path;
/// use terrarium::{Filesystem, MemoryFs, OpenOptions};
///
/// let fs = MemoryFs::new();
/// let path = Path::new("/log");
///
/// for line in ["one\n", "two\n"] {
///     let mut file = fs.open_with(path, OpenOptions::new().append(true).create(true))?;
///     file.write_all(line.as_bytes())?;
/// }
///
/// assert_eq!((&fs as &dyn Filesystem).read(path)?, b"one\ntwo\n");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "they are the switches of std::fs::OpenOptions"
)]
pub struct OpenOptions {
    pub(crate) read: bool,
    pub(crate) write: bool,
    pub(crate) append: bool,
    pub(crate) truncate: bool,
    pub(crate) create: bool,
    pub(crate) create_new: bool,
}

impl OpenOptions {
    /// Options which ask for nothing, see [`std::fs::OpenOptions::new`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            read: false,
            write: false,
            append: false,
            truncate: false,
            create: false,
            create_new: false,
        }
    }

    /// Whether the file can be read from.
    pub const fn read(&mut self, read: bool) -> &mut Self {
        self.read = read;
        self
    }

    /// Whether the file can be written to.
    pub const fn write(&mut self, write: bool) -> &mut Self {
        self.write = write;
        self
    }

    /// Whether everything that is written goes at the end of the file, wherever
    /// it is read from. This implies writing.
    pub const fn append(&mut self, append: bool) -> &mut Self {
        self.append = append;
        self
    }

    /// Whether the file is emptied if it is there.
    pub const fn truncate(&mut self, truncate: bool) -> &mut Self {
        self.truncate = truncate;
        self
    }

    /// Whether the file is created if it is not there.
    pub const fn create(&mut self, create: bool) -> &mut Self {
        self.create = create;
        self
    }

    /// Whether the file is created, failing if something is there. This
    /// overrides `create` and `truncate`.
    pub const fn create_new(&mut self, create_new: bool) -> &mut Self {
        self.create_new = create_new;
        self
    }

    /// Whether the file is opened to be written to, in any way.
    pub(crate) const fn writes(&self) -> bool {
        self.write || self.append
    }

    /// Whether this asks for something that can be done, like std does.
    pub(crate) fn check(&self) -> io::Result<()> {
        let valid = if self.writes() {
            !self.append || !self.truncate || self.create_new
        } else {
            self.read && !self.truncate && !self.create && !self.create_new
        };

        if valid {
            Ok(())
        } else {
            Err(io::ErrorKind::InvalidInput.into())
        }
    }
}

/// Holds a lock for as long as it is kept around.
///
/// The wrapped value is dropped with the [`Lock`], allowing its destructor to
/// release whichever lock it represents.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, MemoryFs};
///
/// let fs = MemoryFs::new();
/// let lock = fs.lock(Path::new("/lock"))?;
/// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
/// drop(lock);
/// assert!(fs.try_lock(Path::new("/lock"))?.is_some());
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct Lock {
    pointer: NonNull<()>,
    drop: fn(NonNull<()>),
}

impl Lock {
    /// Wrap a value whose lifetime represents a held lock.
    pub(super) fn new<T>(lock: T) -> Self
    where
        T: Send + 'static,
    {
        let pointer = NonNull::from(Box::leak(Box::new(lock))).cast();

        Self {
            pointer,
            drop: |pointer| unsafe {
                drop(Box::from_raw(pointer.cast::<T>().as_ptr()));
            },
        }
    }
}

impl Drop for Lock {
    #[inline]
    fn drop(&mut self) {
        (self.drop)(self.pointer);
    }
}

// The erased value is required to be `Send` by the constructor.
unsafe impl Send for Lock {}

/// What something in a filesystem is.
///
/// # Examples
///
/// ```
/// use terrarium::Kind;
///
/// assert_ne!(Kind::File, Kind::Dir);
/// assert_ne!(Kind::Symlink, Kind::Other);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    /// A regular file.
    File,
    /// A directory.
    Dir,
    /// A symbolic link.
    Symlink,
    /// Such as a socket or a device.
    Other,
}

/// Something in a directory.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, Kind, MemoryFs};
///
/// let fs = MemoryFs::new();
/// fs.put("/file", b"hello")?;
/// let entry = fs.read_dir(Path::new("/"))?.pop().unwrap();
/// assert_eq!(entry.path, Path::new("/file"));
/// assert_eq!(entry.kind, Kind::File);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    /// The path of the entry.
    pub path: PathBuf,
    /// The kind of the entry.
    pub kind: Kind,
}

/// A filesystem.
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
/// use terrarium::{Filesystem, MemoryFs};
///
/// let fs = MemoryFs::new();
/// let path = Path::new("/hello.txt");
/// fs.create_dir_all(Path::new("/"))?;
/// (&fs as &dyn Filesystem).write_new(path, b"hello")?;
/// assert_eq!((&fs as &dyn Filesystem).read_to_string(path)?, "hello");
/// # Ok::<(), std::io::Error>(())
/// ```
pub trait Filesystem: sealed::FilesystemSealed + Send + Sync + 'static {
    /// Get the process-style current directory used to resolve relative paths.
    ///
    /// ```
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// assert!(fs.current_dir()?.is_absolute());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    fn current_dir(&self) -> io::Result<PathBuf> {
        Ok(native::path(self.native().current_dir()?))
    }

    /// Set the process-style current directory used to resolve relative paths.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// On Unix:
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.create_dir_all(Path::new("/work"))?;
    /// fs.set_current_dir(Path::new("/work"))?;
    /// assert_eq!(fs.current_dir()?, Path::new("/work"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows:
    ///
    /// ```
    /// # #[cfg(windows)] {
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.create_dir_all(Path::new(r"C:\work"))?;
    /// fs.set_current_dir(Path::new(r"C:\work"))?;
    /// assert_eq!(fs.current_dir()?, Path::new(r"C:\work"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        self.native().set_current_dir(&units(path))
    }

    /// Look up what is at a path without following the final symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Kind, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.kind(), Kind::File);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.native().metadata(&units(path)).map(Metadata)
    }

    /// Look up what is at a path without following the final symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem entry cannot be looked up.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Kind, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// fs.symlink(Path::new("/file"), Path::new("/link"))?;
    /// assert_eq!(fs.metadata(Path::new("/link"))?.kind(), Kind::File);
    /// assert_eq!(fs.symlink_metadata(Path::new("/link"))?.kind(), Kind::Symlink);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.native().symlink_metadata(&units(path)).map(Metadata)
    }

    /// Read where a symbolic link leads.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.symlink(Path::new("target"), Path::new("/link"))?;
    /// assert_eq!(fs.read_link(Path::new("/link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(native::path(self.native().read_link(&units(path))?))
    }

    /// Determine a path without any symbolic links in it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// On Unix:
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.create_dir_all(Path::new("/dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new("/link"))?;
    /// assert_eq!(fs.canonicalize(Path::new("/link"))?, Path::new("/dir"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, where the result is a verbatim path:
    ///
    /// ```
    /// # #[cfg(windows)] {
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.create_dir_all(Path::new(r"C:\dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new(r"C:\link"))?;
    /// assert_eq!(fs.canonicalize(Path::new(r"C:\link"))?, Path::new(r"\\?\C:\dir"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(native::path(self.native().canonicalize(&units(path))?))
    }

    /// List what is in a directory, in no particular order.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// let entries = fs.read_dir(Path::new("/"))?;
    /// assert_eq!(entries[0].path, Path::new("/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let entries = self.native().read_dir(&units(path))?.into_iter();

        let entries = entries.map(|(name, kind)| DirEntry {
            path: path.join(native::name(name)),
            kind,
        });

        Ok(entries.collect())
    }

    /// Get the capabilities associated with running a file.
    ///
    /// Symbolic links are followed. Filesystems without capability support
    /// return [`Capabilities::NONE`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Capabilities, Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/program", b"binary")?;
    /// assert_eq!(fs.capabilities(Path::new("/program"))?, Capabilities::NONE);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(unix)]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        self.native().capabilities(&units(path))
    }

    /// Create a directory and all missing parent directories.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.create_dir_all(Path::new("/one/two"))?;
    /// assert!(fs.metadata(Path::new("/one/two")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.native().create_dir_all(&units(path))
    }

    /// Create a directory and all missing parent directories, like
    /// [`Self::create_dir_all`], where those that are created get `mode` less
    /// what the umask takes away, like [`std::os::unix::fs::DirBuilderExt`].
    /// The umask is `0o022` in memory. Directories that are already there are
    /// left as they are. Only Unix has this.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let fs = MemoryFs::new();
    /// fs.create_dir_all_with_mode(Path::new("/private/dir"), 0o700)?;
    /// assert_eq!(fs.metadata(Path::new("/private"))?.mode(), 0o700);
    /// assert_eq!(fs.metadata(Path::new("/private/dir"))?.mode(), 0o700);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(unix)]
    fn create_dir_all_with_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.native().create_dir_all_with_mode(&units(path), mode)
    }

    /// Set the permission bits (`0o7777`) of what a path leads to, following
    /// symbolic links, like [`std::fs::set_permissions`]. Only Unix has this.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/secret", b"hello")?;
    /// fs.set_mode(Path::new("/secret"), 0o600)?;
    /// assert_eq!(fs.metadata(Path::new("/secret"))?.mode(), 0o600);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(unix)]
    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.native().set_mode(&units(path), mode)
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
    /// Returns an error if the filesystem operation cannot be completed, or
    /// with [`io::ErrorKind::PermissionDenied`] if it is a directory on
    /// Windows.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// let mut text = String::new();
    /// fs.open(Path::new("/file"))?.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// Making a rename durable on Unix:
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/dir/new", b"hello")?;
    /// fs.rename(Path::new("/dir/new"), Path::new("/dir/file"))?;
    /// fs.open(Path::new("/dir"))?.sync_all()?;
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn open(&self, path: &Path) -> io::Result<File> {
        self.native().open(&units(path))
    }

    /// Open a file to read it, write to it, or append to it, which is created
    /// or truncated as `options` say, like [`std::fs::OpenOptions::open`].
    /// Symbolic links are followed. A directory can only be opened to read
    /// it, and only on Unix, as with [`Filesystem::open`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or
    /// with [`io::ErrorKind::InvalidInput`] if the options make no sense, see
    /// [`OpenOptions`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::{Read, Seek, SeekFrom, Write};
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs, OpenOptions};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello world")?;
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
    fn open_with(&self, path: &Path, options: &OpenOptions) -> io::Result<File> {
        self.native().open_with(&units(path), options)
    }

    /// Create a file, failing if something is already at the path.
    ///
    /// On Unix it gets `0o666` less what the umask takes away, like
    /// [`std::fs::File::create_new`]. The umask is `0o022` in memory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let mut file = fs.create(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// drop(file);
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn create(&self, path: &Path) -> io::Result<File> {
        self.native().create(&units(path))
    }

    /// Create a file that its owner is allowed to execute, failing if something
    /// is already at the path. Only Unix has this, like
    /// [`std::os::unix::fs::OpenOptionsExt::mode`].
    ///
    /// It gets `0o777` less what the umask takes away. The umask is `0o022` in
    /// memory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let fs = MemoryFs::new();
    /// drop(fs.create_executable(Path::new("/program"))?);
    /// assert!(fs.metadata(Path::new("/program"))?.executable());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(unix)]
    fn create_executable(&self, path: &Path) -> io::Result<File> {
        self.native().create_executable(&units(path))
    }

    /// Create a file readable and writable only by its owner (`0o600`).
    ///
    /// This fails if something is already at the path. On Windows, which has no
    /// permission bits, this is the same as [`Filesystem::create`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let mut file = fs.create_private(Path::new("/private"))?;
    /// file.write_all(b"secret")?;
    /// # #[cfg(unix)] {
    /// use terrarium::unix::MetadataExt;
    /// assert_eq!(fs.metadata(Path::new("/private"))?.mode(), 0o600);
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn create_private(&self, path: &Path) -> io::Result<File> {
        self.native().create_private(&units(path))
    }

    /// Create a symbolic link at `path` which leads to `target`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.symlink(Path::new("target"), Path::new("/link"))?;
    /// assert_eq!(fs.read_link(Path::new("/link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        self.native().symlink(&units(target), &units(path))
    }

    /// Create another name at `path` for the file at `original`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/original", b"hello")?;
    /// fs.hard_link(Path::new("/original"), Path::new("/other"))?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/other"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        self.native().hard_link(&units(original), &units(path))
    }

    /// Copy the file at `from` to `to`, which fails if there is something at that
    /// path. The data is shared between them if the filesystem can.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/from", b"hello")?;
    /// fs.copy(Path::new("/from"), Path::new("/to"))?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/to"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.native().copy(&units(from), &units(to))
    }

    /// Move something, replacing a file or a symbolic link at `to`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/from", b"hello")?;
    /// fs.rename(Path::new("/from"), Path::new("/to"))?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/to"))?, b"hello");
    /// assert!(fs.metadata(Path::new("/from")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.native().rename(&units(from), &units(to))
    }

    /// Swap what is at two paths in one go. This is [`Unsupported`] if the
    /// filesystem can't.
    ///
    /// [`Unsupported`]: io::ErrorKind::Unsupported
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// On Unix:
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/a", b"a")?;
    /// fs.put("/b", b"b")?;
    /// fs.exchange(Path::new("/a"), Path::new("/b"))?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/a"))?, b"b");
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, which cannot do this:
    ///
    /// ```
    /// # #[cfg(windows)] {
    /// use std::io::ErrorKind;
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put(r"C:\a", b"a")?;
    /// fs.put(r"C:\b", b"b")?;
    /// let error = fs.exchange(Path::new(r"C:\a"), Path::new(r"C:\b")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::Unsupported);
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        self.native().exchange(&units(a), &units(b))
    }

    /// Remove a file or a symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// fs.remove_file(Path::new("/file"))?;
    /// assert!(fs.metadata(Path::new("/file")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.native().remove_file(&units(path))
    }

    /// Remove an empty directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.create_dir_all(Path::new("/empty"))?;
    /// fs.remove_dir(Path::new("/empty"))?;
    /// assert!(fs.metadata(Path::new("/empty")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.native().remove_dir(&units(path))
    }

    /// Remove a directory and everything in it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/dir/file", b"hello")?;
    /// fs.remove_dir_all(Path::new("/dir"))?;
    /// assert!(fs.metadata(Path::new("/dir")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        self.native().remove_dir_all(&units(path))
    }

    /// Lock a file, which is created if it is missing. This is `None` if it is
    /// already locked.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let lock = fs.try_lock(Path::new("/lock"))?.unwrap();
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        self.native().try_lock(&units(path))
    }

    /// Lock a file, waiting for as long as it takes.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let lock = fs.lock(Path::new("/lock"))?;
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(lock);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn lock(&self, path: &Path) -> io::Result<Lock> {
        self.native().lock(&units(path))
    }
}

pub(crate) mod sealed {
    #[cfg(any(test, feature = "staged"))]
    use alloc::sync::Arc;

    use crate::native::Native;

    /// What only this crate can implement or call: the filesystem that does
    /// everything, with paths made of what they are made of on this platform.
    pub trait FilesystemSealed {
        /// The filesystem that does everything.
        fn native(&self) -> &dyn Native;

        /// The same, which can be kept. That is the same filesystem.
        #[cfg(feature = "staged")]
        fn to_native(&self) -> Arc<dyn Native>;

        /// The filesystem that behaves like on Unix that this is, which is
        /// how tests stage on top of it on any platform.
        #[cfg(test)]
        fn unix(&self) -> Option<Arc<dyn crate::UnixFilesystem>> {
            None
        }

        /// The filesystem that behaves like on Windows that this is, see
        /// [`Self::unix`].
        #[cfg(test)]
        fn windows(&self) -> Option<Arc<dyn crate::WindowsFilesystem>> {
            None
        }
    }
}

impl dyn Filesystem {
    /// Read an entire file.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.open(path)?.read_to_end(&mut out)?;
        Ok(out)
    }

    /// Read an entire file as text.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// assert_eq!((&fs as &dyn Filesystem).read_to_string(Path::new("/file"))?, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let mut out = String::new();
        self.open(path)?.read_to_string(&mut out)?;
        Ok(out)
    }

    /// Create a file with the given contents.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// (&fs as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn write_new(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let mut file = self.create(path)?;
        file.write_all(data)?;
        file.flush()
    }

    /// Create a file with the given contents, which its owner is allowed to
    /// execute. Only Unix has this.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let fs: &dyn Filesystem = &MemoryFs::new();
    /// fs.write_new_executable(Path::new("/program"), b"binary")?;
    /// assert!(fs.metadata(Path::new("/program"))?.executable());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(unix)]
    pub fn write_new_executable(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let mut file = self.create_executable(path)?;
        file.write_all(data)?;
        file.flush()
    }
}
