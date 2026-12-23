use std::io::{self, Read, Seek, Write};
#[cfg(any(unix, windows))]
use std::path::{Path, PathBuf};
#[cfg(any(unix, windows))]
use std::time::SystemTime;

use alloc::boxed::Box;
use alloc::vec::Vec;
#[cfg(any(unix, windows))]
use std::string::String;

#[cfg(any(unix, windows))]
use core::marker::PhantomData;
use core::ptr::NonNull;

#[cfg(unix)]
use crate::capabilities::Capabilities;
#[cfg(test)]
use crate::erased;
use crate::metadata::Stat;
#[cfg(any(unix, windows))]
use crate::native::NativeFilesystem;
#[cfg(any(feature = "memory", feature = "staged"))]
use crate::shared::{Platform, guard};
use crate::time::Times;
#[cfg(any(unix, windows))]
use crate::{Metadata, ReadDir};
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
pub(crate) const STAGED_DEVICE: u64 = u64::MAX;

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
    set_times: fn(NonNull<()>, Times) -> io::Result<()>,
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

    /// Set the times of the file.
    fn set_times(&self, times: Times) -> io::Result<()>;
}

#[cfg(any(unix, windows))]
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

    fn set_times(&self, times: Times) -> io::Result<()> {
        let mut out = std::fs::FileTimes::new();

        if let Some(modified) = times.modified {
            out = out.set_modified(crate::time::system_time(modified));
        }

        if let Some(created) = times.created {
            #[cfg(windows)]
            use std::os::windows::fs::FileTimesExt;

            #[cfg(target_vendor = "apple")]
            use std::os::darwin::fs::FileTimesExt;

            #[cfg(any(windows, target_vendor = "apple"))]
            {
                out = out.set_created(crate::time::system_time(created));
            }

            #[cfg(not(any(windows, target_vendor = "apple")))]
            {
                _ = created;
                return Err(io::ErrorKind::Unsupported.into());
            }
        }

        std::fs::File::set_times(self, out)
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
/// use terrarium::Memory;
///
/// let fs = Memory::new();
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
            set_times: |pointer, times| {
                let file = unsafe { pointer.cast::<T>().as_ref() };
                file.set_times(times)
            },
        };

        Self { pointer, vtable }
    }

    #[cfg(any(unix, windows))]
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

    /// The same file, but its times are set by `set_times`.
    #[cfg(any(feature = "memory", feature = "staged"))]
    pub(super) fn with_times<T>(self, set_times: T) -> Self
    where
        T: Fn(Times) -> io::Result<()> + Send + Sync + 'static,
    {
        Self::new(Timed {
            file: self,
            set_times,
        })
    }

    /// Set the times of the file.
    pub(crate) fn stamp(&self, times: Times) -> io::Result<()> {
        (self.vtable.set_times)(self.pointer, times)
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let mut file = fs.create(Path::new("/file"))?;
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let mut file = fs.create(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// file.set_len(2)?;
    /// assert_eq!(fs.read(Path::new("/file"))?, b"he");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    pub fn set_len(&self, size: u64) -> io::Result<()> {
        (self.vtable.set_len)(self.pointer, size)
    }

    /// Set the times of the file, like [`std::fs::File::set_times`]. Those
    /// that `times` does not have are left as they are.
    ///
    /// # Errors
    ///
    /// Returns an error if they can't be set, such as on Windows if the file
    /// is only open for reading, [`io::ErrorKind::InvalidInput`] if a time is
    /// more than about 292 years from the Unix epoch, and
    /// [`io::ErrorKind::Unsupported`] if one of them can't be set there.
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
    /// let mut file = fs.create(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// file.set_times(FileTimes::new().set_modified(time))?;
    /// assert_eq!(file.metadata()?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(any(unix, windows))]
    pub fn set_times(&self, times: FileTimes) -> io::Result<()> {
        self.stamp(times.times()?)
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
    /// let file = fs.create(Path::new("/file"))?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// file.set_modified(time)?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(any(unix, windows))]
    #[inline]
    pub fn set_modified(&self, time: SystemTime) -> io::Result<()> {
        self.set_times(FileTimes::new().set_modified(time))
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
        io::SeekFrom::Current(offset) => i128::from(position).saturating_add(offset.into()),
        io::SeekFrom::End(offset) => i128::from(len()?).saturating_add(offset.into()),
    };

    // Where something is in a file is signed on both platforms.
    i64::try_from(position)
        .and_then(u64::try_from)
        .map_err(|_| io::ErrorKind::InvalidInput.into())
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

    /// Which a file that is only open to read can't do, unless it is
    /// made to with [`File::with_times`].
    fn set_times(&self, _: Times) -> io::Result<()> {
        Err(io::ErrorKind::PermissionDenied.into())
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

    /// Never on the file itself, which is somewhere else than where it is
    /// known to be, unless it is made to with [`File::with_times`].
    fn set_times(&self, _: Times) -> io::Result<()> {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

/// A file whose times something else sets.
#[cfg(any(feature = "memory", feature = "staged"))]
struct Timed<T> {
    file: File,
    set_times: T,
}

#[cfg(any(feature = "memory", feature = "staged"))]
impl<T> Io for Timed<T>
where
    T: Fn(Times) -> io::Result<()> + Send + Sync,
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
        self.file.stat()
    }

    #[inline]
    fn set_times(&self, times: Times) -> io::Result<()> {
        (self.set_times)(times)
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
pub struct OpenOptions(pub(crate) crate::native::NativeOpenOptions);

#[cfg(any(unix, windows))]
impl OpenOptions {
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
        Self(crate::native::NativeOpenOptions::new())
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
        self.0.read(read);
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
        self.0.write(write);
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
        self.0.append(append);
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
        self.0.truncate(truncate);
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
        self.0.create(create);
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
        self.0.create_new(create_new);
        self
    }

    #[cfg(test)]
    pub(crate) const fn writes(&self) -> bool {
        self.0.writes()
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
pub struct DirBuilder(pub(crate) crate::native::NativeDirBuilder);

#[cfg(any(unix, windows))]
impl DirBuilder {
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
        Self(crate::native::NativeDirBuilder::new())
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
        self.0.recursive(recursive);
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
    pub const fn set_modified(mut self, time: SystemTime) -> Self {
        self.modified = Some(time);
        self
    }

    /// Set when it was created, which `windows::FileTimesExt` and
    /// `unix::FileTimesExt` do.
    #[cfg(any(windows, target_vendor = "apple", test))]
    pub(crate) const fn created(mut self, time: SystemTime) -> Self {
        self.created = Some(time);
        self
    }

    /// The times in nanoseconds since the Unix epoch.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::InvalidInput`] if one is more than about 292
    /// years from the epoch.
    pub(crate) fn times(&self) -> io::Result<Times> {
        Ok(Times {
            modified: self.modified.map(crate::time::nanos).transpose()?,
            created: self.created.map(crate::time::nanos).transpose()?,
        })
    }
}

/// Holds a lock for as long as it is kept around.
///
/// On Windows, nothing can read or write what is in a file while it is locked,
/// not even what holds the lock, except that it can be read while the lock is
/// shared. On Unix only other locks are kept out.
///
/// The wrapped value is dropped with the [`Lock`], allowing its destructor to
/// release whichever lock it represents.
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

/// What every filesystem with paths does, through a shared reference, which
/// [`Filesystem`] erases behind a pointer and a vtable instead of a trait
/// object, so that it can be used directly without wrapping it in an `Arc`.
///
/// This cannot be implemented outside of this crate.
#[cfg(any(unix, windows))]
pub(crate) trait Dispatch: Send + Sync + 'static {
    fn current_dir(&self) -> io::Result<PathBuf>;

    fn set_current_dir(&self, path: &Path) -> io::Result<()>;

    fn metadata(&self, path: &Path) -> io::Result<Metadata>;

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata>;

    fn read_link(&self, path: &Path) -> io::Result<PathBuf>;

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;

    fn read_dir(&self, path: &Path) -> io::Result<ReadDir>;

    #[cfg(unix)]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities>;

    fn create_dir_all(&self, path: &Path) -> io::Result<()>;

    fn create_dir_with(&self, path: &Path, builder: &DirBuilder) -> io::Result<()>;

    #[cfg(unix)]
    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()>;

    fn set_times(&self, path: &Path, times: FileTimes) -> io::Result<()>;

    fn set_times_nofollow(&self, path: &Path, times: FileTimes) -> io::Result<()>;

    fn open(&self, path: &Path) -> io::Result<File>;

    fn open_with(&self, path: &Path, options: &OpenOptions) -> io::Result<File>;

    fn create(&self, path: &Path) -> io::Result<File>;

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()>;

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()>;

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()>;

    fn remove_file(&self, path: &Path) -> io::Result<()>;

    fn remove_dir(&self, path: &Path) -> io::Result<()>;

    fn remove_dir_all(&self, path: &Path) -> io::Result<()>;

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>>;

    fn lock(&self, path: &Path) -> io::Result<Lock>;

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>>;

    fn lock_shared(&self, path: &Path) -> io::Result<Lock>;
}

/// Read an entire file of whichever [`Dispatch`] says.
#[cfg(any(unix, windows))]
pub(crate) fn read(fs: &impl Dispatch, path: &Path) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    fs.open(path)?.read_to_end(&mut out)?;
    Ok(out)
}

/// Read an entire file of whichever [`Dispatch`] says, as text.
#[cfg(any(unix, windows))]
pub(crate) fn read_to_string(fs: &impl Dispatch, path: &Path) -> io::Result<String> {
    let mut out = String::new();
    fs.open(path)?.read_to_string(&mut out)?;
    Ok(out)
}

/// Write an entire file of whichever [`Dispatch`] says, replacing what is in
/// it.
#[cfg(any(unix, windows))]
pub(crate) fn write(fs: &impl Dispatch, path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    fs.open_with(path, &options)?.write_all(contents)
}

/// What a [`Filesystem`] does with its erased value, for every operation.
#[cfg(any(unix, windows))]
pub(crate) struct FilesystemVTable {
    drop: unsafe fn(NonNull<()>),
    clone: unsafe fn(NonNull<()>) -> NonNull<()>,
    current_dir: fn(NonNull<()>) -> io::Result<PathBuf>,
    set_current_dir: fn(NonNull<()>, &Path) -> io::Result<()>,
    metadata: fn(NonNull<()>, &Path) -> io::Result<Metadata>,
    symlink_metadata: fn(NonNull<()>, &Path) -> io::Result<Metadata>,
    read_link: fn(NonNull<()>, &Path) -> io::Result<PathBuf>,
    canonicalize: fn(NonNull<()>, &Path) -> io::Result<PathBuf>,
    read_dir: fn(NonNull<()>, &Path) -> io::Result<ReadDir>,
    #[cfg(unix)]
    capabilities: fn(NonNull<()>, &Path) -> io::Result<Capabilities>,
    create_dir_all: fn(NonNull<()>, &Path) -> io::Result<()>,
    create_dir_with: fn(NonNull<()>, &Path, &DirBuilder) -> io::Result<()>,
    #[cfg(unix)]
    set_mode: fn(NonNull<()>, &Path, u32) -> io::Result<()>,
    set_times: fn(NonNull<()>, &Path, FileTimes) -> io::Result<()>,
    set_times_nofollow: fn(NonNull<()>, &Path, FileTimes) -> io::Result<()>,
    open: fn(NonNull<()>, &Path) -> io::Result<File>,
    open_with: fn(NonNull<()>, &Path, &OpenOptions) -> io::Result<File>,
    create: fn(NonNull<()>, &Path) -> io::Result<File>,
    symlink: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    hard_link: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    copy: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    rename: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    exchange: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    remove_file: fn(NonNull<()>, &Path) -> io::Result<()>,
    remove_dir: fn(NonNull<()>, &Path) -> io::Result<()>,
    remove_dir_all: fn(NonNull<()>, &Path) -> io::Result<()>,
    try_lock: fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>,
    lock: fn(NonNull<()>, &Path) -> io::Result<Lock>,
    try_lock_shared: fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>,
    lock_shared: fn(NonNull<()>, &Path) -> io::Result<Lock>,
    into_native: unsafe fn(NonNull<()>) -> NativeFilesystem,
}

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
/// ```
/// # #[cfg(unix)] {
/// use terrarium::{Filesystem, unix};
///
/// let fs = Filesystem::from(unix::Filesystem::from(unix::Memory::new_apfs()));
/// fs.create_dir_all("/Dir")?;
/// let fs = unix::Filesystem::from(fs);
/// assert!(fs.metadata("/dir").is_ok());
/// # }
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
/// fs.create(path)?.write_all(b"hello")?;
/// assert_eq!(fs.read_to_string(path)?, "hello");
///
/// // The same filesystem, which code that works with any of them can use.
/// let erased: Filesystem = fs.into();
/// assert_eq!(erased.read_to_string(path)?, "hello");
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(unix, windows))]
pub struct Filesystem {
    pointer: NonNull<()>,
    vtable: &'static FilesystemVTable,
}

#[cfg(any(unix, windows))]
impl Filesystem {
    /// Erase `value` behind a pointer and the vtable for `T`. Everything
    /// else is a bridge to a filesystem for this platform.
    #[cfg(test)]
    pub(crate) fn erase<T>(value: T) -> Self
    where
        T: Dispatch,
    {
        Self {
            pointer: erased::into_raw(value),
            vtable: VTable::<Owned<T>>::VTABLE,
        }
    }

    /// The filesystem that `pointer` and `vtable` are, which takes over the
    /// strong reference that `pointer` is.
    ///
    /// # Safety
    ///
    /// `vtable` must be for what `pointer` is to, and the strong reference
    /// must not be given back by anything else.
    pub(crate) unsafe fn from_raw(pointer: NonNull<()>, vtable: &'static FilesystemVTable) -> Self {
        Self { pointer, vtable }
    }
}

/// How the entries of a vtable get at what its pointer is to: either the
/// value that was erased, or a filesystem for this platform that it is a
/// bridge to.
#[cfg(any(unix, windows))]
pub(crate) trait Access: 'static {
    /// What the entries are given.
    type Value: Dispatch;

    /// Give back the strong reference that `pointer` is.
    ///
    /// # Safety
    ///
    /// `pointer` must be one this is for, and is not used again after this.
    unsafe fn drop(pointer: NonNull<()>);

    /// Take another strong reference to what `pointer` is to.
    ///
    /// # Safety
    ///
    /// `pointer` must be one this is for, which is alive.
    unsafe fn clone(pointer: NonNull<()>) -> NonNull<()>;

    /// Call `f` with what `pointer` is to.
    ///
    /// # Safety
    ///
    /// `pointer` must be one this is for, which is alive while `f` runs.
    unsafe fn with<R>(pointer: NonNull<()>, f: impl FnOnce(&Self::Value) -> R) -> R;

    /// The filesystem for this platform that `pointer` is, which takes over
    /// its strong reference.
    ///
    /// # Safety
    ///
    /// `pointer` must be one this is for, and is not used again after this.
    unsafe fn into_native(pointer: NonNull<()>) -> NativeFilesystem;
}

/// The value that was erased.
#[cfg(test)]
struct Owned<T>(PhantomData<T>);

#[cfg(test)]
impl<T> Access for Owned<T>
where
    T: Dispatch,
{
    type Value = T;

    #[inline]
    unsafe fn drop(pointer: NonNull<()>) {
        // SAFETY: Upheld by the caller.
        unsafe { erased::drop::<T>(pointer) }
    }

    #[inline]
    unsafe fn clone(pointer: NonNull<()>) -> NonNull<()> {
        // SAFETY: Upheld by the caller.
        unsafe { erased::clone::<T>(pointer) }
    }

    #[inline]
    unsafe fn with<R>(pointer: NonNull<()>, f: impl FnOnce(&T) -> R) -> R {
        // SAFETY: Upheld by the caller.
        f(unsafe { erased::get::<T>(pointer) })
    }

    unsafe fn into_native(_: NonNull<()>) -> NativeFilesystem {
        panic!("only what a filesystem for this platform turned into turns back into one")
    }
}

/// The vtable for what `A` gets at.
#[cfg(any(unix, windows))]
pub(crate) struct VTable<A>(PhantomData<A>);

#[cfg(any(unix, windows))]
impl<A> VTable<A>
where
    A: Access,
{
    // SAFETY: Each entry is only called by a `Filesystem` with a pointer that
    // `A` is for, which is alive for as long as the `Filesystem` is.
    pub(crate) const VTABLE: &'static FilesystemVTable = &FilesystemVTable {
        drop: A::drop,
        clone: A::clone,
        into_native: A::into_native,
        current_dir: |pointer| unsafe { A::with(pointer, Dispatch::current_dir) },
        set_current_dir: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::set_current_dir(value, path))
        },
        metadata: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::metadata(value, path))
        },
        symlink_metadata: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::symlink_metadata(value, path))
        },
        read_link: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::read_link(value, path))
        },
        canonicalize: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::canonicalize(value, path))
        },
        read_dir: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::read_dir(value, path))
        },
        #[cfg(unix)]
        capabilities: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::capabilities(value, path))
        },
        create_dir_all: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::create_dir_all(value, path))
        },
        create_dir_with: |pointer, path, builder| unsafe {
            A::with(pointer, |value| {
                Dispatch::create_dir_with(value, path, builder)
            })
        },
        #[cfg(unix)]
        set_mode: |pointer, path, mode| unsafe {
            A::with(pointer, |value| Dispatch::set_mode(value, path, mode))
        },
        set_times: |pointer, path, times| unsafe {
            A::with(pointer, |value| Dispatch::set_times(value, path, times))
        },
        set_times_nofollow: |pointer, path, times| unsafe {
            A::with(pointer, |value| {
                Dispatch::set_times_nofollow(value, path, times)
            })
        },
        open: |pointer, path| unsafe { A::with(pointer, |value| Dispatch::open(value, path)) },
        open_with: |pointer, path, options| unsafe {
            A::with(pointer, |value| Dispatch::open_with(value, path, options))
        },
        create: |pointer, path| unsafe { A::with(pointer, |value| Dispatch::create(value, path)) },
        symlink: |pointer, target, path| unsafe {
            A::with(pointer, |value| Dispatch::symlink(value, target, path))
        },
        hard_link: |pointer, original, path| unsafe {
            A::with(pointer, |value| Dispatch::hard_link(value, original, path))
        },
        copy: |pointer, from, to| unsafe {
            A::with(pointer, |value| Dispatch::copy(value, from, to))
        },
        rename: |pointer, from, to| unsafe {
            A::with(pointer, |value| Dispatch::rename(value, from, to))
        },
        exchange: |pointer, a, b| unsafe {
            A::with(pointer, |value| Dispatch::exchange(value, a, b))
        },
        remove_file: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::remove_file(value, path))
        },
        remove_dir: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::remove_dir(value, path))
        },
        remove_dir_all: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::remove_dir_all(value, path))
        },
        try_lock: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::try_lock(value, path))
        },
        lock: |pointer, path| unsafe { A::with(pointer, |value| Dispatch::lock(value, path)) },
        try_lock_shared: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::try_lock_shared(value, path))
        },
        lock_shared: |pointer, path| unsafe {
            A::with(pointer, |value| Dispatch::lock_shared(value, path))
        },
    };
}

#[cfg(any(unix, windows))]
impl Dispatch for Filesystem {
    #[inline]
    fn current_dir(&self) -> io::Result<PathBuf> {
        (self.vtable.current_dir)(self.pointer)
    }

    #[inline]
    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        (self.vtable.set_current_dir)(self.pointer, path)
    }

    #[inline]
    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        (self.vtable.metadata)(self.pointer, path)
    }

    #[inline]
    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        (self.vtable.symlink_metadata)(self.pointer, path)
    }

    #[inline]
    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        (self.vtable.read_link)(self.pointer, path)
    }

    #[inline]
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        (self.vtable.canonicalize)(self.pointer, path)
    }

    #[inline]
    fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
        (self.vtable.read_dir)(self.pointer, path)
    }

    #[cfg(unix)]
    #[inline]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        (self.vtable.capabilities)(self.pointer, path)
    }

    #[inline]
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        (self.vtable.create_dir_all)(self.pointer, path)
    }

    #[inline]
    fn create_dir_with(&self, path: &Path, builder: &DirBuilder) -> io::Result<()> {
        (self.vtable.create_dir_with)(self.pointer, path, builder)
    }

    #[cfg(unix)]
    #[inline]
    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        (self.vtable.set_mode)(self.pointer, path, mode)
    }

    #[inline]
    fn set_times(&self, path: &Path, times: FileTimes) -> io::Result<()> {
        (self.vtable.set_times)(self.pointer, path, times)
    }

    #[inline]
    fn set_times_nofollow(&self, path: &Path, times: FileTimes) -> io::Result<()> {
        (self.vtable.set_times_nofollow)(self.pointer, path, times)
    }

    #[inline]
    fn open(&self, path: &Path) -> io::Result<File> {
        (self.vtable.open)(self.pointer, path)
    }

    #[inline]
    fn open_with(&self, path: &Path, options: &OpenOptions) -> io::Result<File> {
        (self.vtable.open_with)(self.pointer, path, options)
    }

    #[inline]
    fn create(&self, path: &Path) -> io::Result<File> {
        (self.vtable.create)(self.pointer, path)
    }

    #[inline]
    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        (self.vtable.symlink)(self.pointer, target, path)
    }

    #[inline]
    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        (self.vtable.hard_link)(self.pointer, original, path)
    }

    #[inline]
    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        (self.vtable.copy)(self.pointer, from, to)
    }

    #[inline]
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        (self.vtable.rename)(self.pointer, from, to)
    }

    #[inline]
    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        (self.vtable.exchange)(self.pointer, a, b)
    }

    #[inline]
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        (self.vtable.remove_file)(self.pointer, path)
    }

    #[inline]
    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        (self.vtable.remove_dir)(self.pointer, path)
    }

    #[inline]
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        (self.vtable.remove_dir_all)(self.pointer, path)
    }

    #[inline]
    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        (self.vtable.try_lock)(self.pointer, path)
    }

    #[inline]
    fn lock(&self, path: &Path) -> io::Result<Lock> {
        (self.vtable.lock)(self.pointer, path)
    }

    #[inline]
    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        (self.vtable.try_lock_shared)(self.pointer, path)
    }

    #[inline]
    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        (self.vtable.lock_shared)(self.pointer, path)
    }
}

#[cfg(any(unix, windows))]
impl Clone for Filesystem {
    fn clone(&self) -> Self {
        Self {
            // SAFETY: This holds a strong reference to what it erased.
            pointer: unsafe { (self.vtable.clone)(self.pointer) },
            vtable: self.vtable,
        }
    }
}

#[cfg(any(unix, windows))]
impl Drop for Filesystem {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: This gives back the strong reference that it holds.
        unsafe { (self.vtable.drop)(self.pointer) };
    }
}

// The erased value is required to be `Send` and `Sync` by every constructor,
// through `Dispatch`, and the vtable only ever reaches it through a shared
// reference until the last clone is dropped.
#[cfg(any(unix, windows))]
unsafe impl Send for Filesystem {}
#[cfg(any(unix, windows))]
unsafe impl Sync for Filesystem {}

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
        Dispatch::current_dir(self)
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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_all(Path::new(r"C:\work"))?;
    /// fs.set_current_dir(Path::new(r"C:\work"))?;
    /// assert_eq!(fs.current_dir()?, Path::new(r"C:\work"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_current_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::set_current_dir(self, path.as_ref())
    }

    /// Look up what is at a path, following symbolic links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Kind, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// assert_eq!(fs.metadata(Path::new("/file"))?.kind(), Kind::File);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<Metadata> {
        Dispatch::metadata(self, path.as_ref())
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
    /// use terrarium::{Filesystem, Kind, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.symlink(Path::new("/file"), Path::new("/link"))?;
    /// assert_eq!(fs.metadata(Path::new("/link"))?.kind(), Kind::File);
    /// assert_eq!(fs.symlink_metadata(Path::new("/link"))?.kind(), Kind::Symlink);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<Metadata> {
        Dispatch::symlink_metadata(self, path.as_ref())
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
        self.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::File)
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
        self.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Dir)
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
            .is_ok_and(|metadata| metadata.kind() == Kind::Symlink)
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
    /// Returns an error if the filesystem operation cannot be completed.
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
        Dispatch::read_link(self, path.as_ref())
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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_all(Path::new(r"C:\dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new(r"C:\link"))?;
    /// assert_eq!(fs.canonicalize(Path::new(r"C:\link"))?, Path::new(r"\\?\C:\dir"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        Dispatch::canonicalize(self, path.as_ref())
    }

    /// Iterate over the entries in a directory, in no particular order.
    ///
    /// Reading individual entries can fail after the directory is opened.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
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
        Dispatch::read_dir(self, path.as_ref())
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
    /// use terrarium::{Capabilities, Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/program", b"binary")?;
    /// let fs = Filesystem::from(memory);
    /// assert_eq!(fs.capabilities(Path::new("/program"))?, Capabilities::NONE);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(unix)]
    pub fn capabilities(&self, path: impl AsRef<Path>) -> io::Result<Capabilities> {
        Dispatch::capabilities(self, path.as_ref())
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
    /// Returns an error if the filesystem operation cannot be completed.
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
        Dispatch::create_dir_all(self, path.as_ref())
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
        Dispatch::create_dir_with(self, path.as_ref(), builder)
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
    /// use terrarium::{Filesystem, Memory};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let memory = Memory::new();
    /// memory.put("/secret", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.set_mode(Path::new("/secret"), 0o600)?;
    /// assert_eq!(fs.metadata(Path::new("/secret"))?.mode(), 0o600);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(unix)]
    pub fn set_mode(&self, path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
        Dispatch::set_mode(self, path.as_ref(), mode)
    }

    /// Set the times of what a path leads to, following symbolic links, like
    /// [`std::fs::set_times`]. Those that `times` does not have are left as
    /// they are, and when it was last accessed always is.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, with
    /// [`io::ErrorKind::NotFound`] if nothing is there,
    /// [`io::ErrorKind::InvalidInput`] if a time is more than about 292 years
    /// from the Unix epoch, and [`io::ErrorKind::Unsupported`] if one of the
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
        Dispatch::set_times(self, path.as_ref(), times)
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
        Dispatch::set_times_nofollow(self, path.as_ref(), times)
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
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/dir/new", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// fs.rename(Path::new("/dir/new"), Path::new("/dir/file"))?;
    /// fs.open(Path::new("/dir"))?.sync_all()?;
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        Dispatch::open(self, path.as_ref())
    }

    /// Open a file to read it, write to it, or append to it, which is created
    /// or truncated as `options` say, like [`std::fs::OpenOptions::open`].
    /// Symbolic links are followed. A directory can only be opened to read
    /// it, and only on Unix, as with [`Self::open`].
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
        Dispatch::open_with(self, path.as_ref(), options)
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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// let mut file = fs.create(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// drop(file);
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create(&self, path: impl AsRef<Path>) -> io::Result<File> {
        Dispatch::create(self, path.as_ref())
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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.symlink(Path::new("target"), Path::new("/link"))?;
    /// assert_eq!(fs.read_link(Path::new("/link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink(self, target.as_ref(), path.as_ref())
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
        Dispatch::hard_link(self, original.as_ref(), path.as_ref())
    }

    /// Copy the file at `from` to `to`, which fails if there is something at that
    /// path. The data can be shared between them, where the filesystem supports it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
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
        Dispatch::copy(self, from.as_ref(), to.as_ref())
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
        Dispatch::rename(self, from.as_ref(), to.as_ref())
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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/a", b"a")?;
    /// memory.put("/b", b"b")?;
    /// let fs = Filesystem::from(memory);
    /// fs.exchange(Path::new("/a"), Path::new("/b"))?;
    /// assert_eq!(fs.read(Path::new("/a"))?, b"b");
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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put(r"C:\a", b"a")?;
    /// memory.put(r"C:\b", b"b")?;
    /// let fs = Filesystem::from(memory);
    /// let error = fs.exchange(Path::new(r"C:\a"), Path::new(r"C:\b")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::Unsupported);
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn exchange(&self, a: impl AsRef<Path>, b: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::exchange(self, a.as_ref(), b.as_ref())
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
        Dispatch::remove_file(self, path.as_ref())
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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// fs.create_dir_all(Path::new("/empty"))?;
    /// fs.remove_dir(Path::new("/empty"))?;
    /// assert!(fs.metadata(Path::new("/empty")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_dir(self, path.as_ref())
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
        Dispatch::remove_dir_all(self, path.as_ref())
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
        Dispatch::try_lock(self, path.as_ref())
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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Filesystem::from(Memory::new());
    /// let lock = fs.lock(Path::new("/lock"))?;
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(lock);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        Dispatch::lock(self, path.as_ref())
    }

    /// Share a lock on a file, which is made if it is not there, unless something
    /// holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// On Unix this needs permission to both read and write the file.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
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
        Dispatch::try_lock_shared(self, path.as_ref())
    }

    /// Share a lock on a file, which is made if it is not there, waiting until
    /// nothing holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// On Unix this needs permission to both read and write the file.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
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
        Dispatch::lock_shared(self, path.as_ref())
    }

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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read(&self, path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        read(self, path.as_ref())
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
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let memory = Memory::new();
    /// memory.put("/file", b"hello")?;
    /// let fs = Filesystem::from(memory);
    /// assert_eq!(fs.read_to_string(Path::new("/file"))?, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_to_string(&self, path: impl AsRef<Path>) -> io::Result<String> {
        read_to_string(self, path.as_ref())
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
        write(self, path.as_ref(), contents.as_ref())
    }

    /// The filesystem for this platform that this is, keeping what it has.
    pub(crate) fn into_native(self) -> NativeFilesystem {
        let this = core::mem::ManuallyDrop::new(self);
        // SAFETY: The strong reference of `this`, which is not dropped, is
        // taken over.
        unsafe { (this.vtable.into_native)(this.pointer) }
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
        this.pointer == other.pointer
    }
}

/// Give `$ty`, which [`Dispatch`] is implemented for, the same ergonomic API
/// that [`Filesystem`] has, so that it can be used directly, without erasing
/// it first.
#[cfg(any(unix, windows))]
macro_rules! impl_dispatch_api {
    (
        $ty:ty;
        $(#[$current_dir:meta])* current_dir;
        $(#[$set_current_dir:meta])* set_current_dir;
        $(#[$metadata:meta])* metadata;
        $(#[$symlink_metadata:meta])* symlink_metadata;
        $(#[$is_file:meta])* is_file;
        $(#[$is_dir:meta])* is_dir;
        $(#[$is_symlink:meta])* is_symlink;
        $(#[$exists:meta])* exists;
        $(#[$try_exists:meta])* try_exists;
        $(#[$read_link:meta])* read_link;
        $(#[$canonicalize:meta])* canonicalize;
        $(#[$read_dir:meta])* read_dir;
        $(#[$capabilities:meta])* capabilities;
        $(#[$create_dir_all:meta])* create_dir_all;
        $(#[$create_dir_with:meta])* create_dir_with;
        $(#[$set_mode:meta])* set_mode;
        $(#[$set_times:meta])* set_times;
        $(#[$set_times_nofollow:meta])* set_times_nofollow;
        $(#[$open:meta])* open;
        $(#[$open_with:meta])* open_with;
        $(#[$create:meta])* create;
        $(#[$symlink:meta])* symlink;
        $(#[$hard_link:meta])* hard_link;
        $(#[$copy:meta])* copy;
        $(#[$rename:meta])* rename;
        $(#[$exchange:meta])* exchange;
        $(#[$remove_file:meta])* remove_file;
        $(#[$remove_dir:meta])* remove_dir;
        $(#[$remove_dir_all:meta])* remove_dir_all;
        $(#[$try_lock:meta])* try_lock;
        $(#[$lock:meta])* lock;
        $(#[$try_lock_shared:meta])* try_lock_shared;
        $(#[$lock_shared:meta])* lock_shared;
        $(#[$read:meta])* read;
        $(#[$read_to_string:meta])* read_to_string;
        $(#[$write:meta])* write;
    ) => {
        impl $ty {
            $(#[$current_dir])*
            pub fn current_dir(&self) -> std::io::Result<std::path::PathBuf> {
                $crate::filesystem::Dispatch::current_dir(self)
            }

            $(#[$set_current_dir])*
            pub fn set_current_dir(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::set_current_dir(self, path.as_ref())
            }

            $(#[$metadata])*
            pub fn metadata(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::Metadata> {
                $crate::filesystem::Dispatch::metadata(self, path.as_ref())
            }

            $(#[$symlink_metadata])*
            pub fn symlink_metadata(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::Metadata> {
                $crate::filesystem::Dispatch::symlink_metadata(self, path.as_ref())
            }

            $(#[$is_file])*
            #[must_use]
            pub fn is_file(&self, path: impl AsRef<std::path::Path>) -> bool {
                self.metadata(path)
                    .is_ok_and(|metadata| metadata.kind() == $crate::Kind::File)
            }

            $(#[$is_dir])*
            #[must_use]
            pub fn is_dir(&self, path: impl AsRef<std::path::Path>) -> bool {
                self.metadata(path)
                    .is_ok_and(|metadata| metadata.kind() == $crate::Kind::Dir)
            }

            $(#[$is_symlink])*
            #[must_use]
            pub fn is_symlink(&self, path: impl AsRef<std::path::Path>) -> bool {
                self.symlink_metadata(path)
                    .is_ok_and(|metadata| metadata.kind() == $crate::Kind::Symlink)
            }

            $(#[$exists])*
            #[must_use]
            pub fn exists(&self, path: impl AsRef<std::path::Path>) -> bool {
                self.metadata(path).is_ok()
            }

            $(#[$try_exists])*
            pub fn try_exists(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<bool> {
                $crate::metadata::found(self.metadata(path))
            }

            $(#[$read_link])*
            pub fn read_link(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<std::path::PathBuf> {
                $crate::filesystem::Dispatch::read_link(self, path.as_ref())
            }

            $(#[$canonicalize])*
            pub fn canonicalize(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<std::path::PathBuf> {
                $crate::filesystem::Dispatch::canonicalize(self, path.as_ref())
            }

            $(#[$read_dir])*
            pub fn read_dir(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::ReadDir> {
                $crate::filesystem::Dispatch::read_dir(self, path.as_ref())
            }

            $(#[$capabilities])*
            #[cfg(unix)]
            pub fn capabilities(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::Capabilities> {
                $crate::filesystem::Dispatch::capabilities(self, path.as_ref())
            }

            $(#[$create_dir_all])*
            pub fn create_dir_all(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::create_dir_all(self, path.as_ref())
            }

            $(#[$create_dir_with])*
            pub fn create_dir_with(
                &self,
                path: impl AsRef<std::path::Path>,
                builder: &$crate::DirBuilder,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::create_dir_with(self, path.as_ref(), builder)
            }

            $(#[$set_mode])*
            #[cfg(unix)]
            pub fn set_mode(
                &self,
                path: impl AsRef<std::path::Path>,
                mode: u32,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::set_mode(self, path.as_ref(), mode)
            }

            $(#[$set_times])*
            pub fn set_times(
                &self,
                path: impl AsRef<std::path::Path>,
                times: $crate::FileTimes,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::set_times(self, path.as_ref(), times)
            }

            $(#[$set_times_nofollow])*
            pub fn set_times_nofollow(
                &self,
                path: impl AsRef<std::path::Path>,
                times: $crate::FileTimes,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::set_times_nofollow(self, path.as_ref(), times)
            }

            $(#[$open])*
            pub fn open(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<$crate::File> {
                $crate::filesystem::Dispatch::open(self, path.as_ref())
            }

            $(#[$open_with])*
            pub fn open_with(
                &self,
                path: impl AsRef<std::path::Path>,
                options: &$crate::OpenOptions,
            ) -> std::io::Result<$crate::File> {
                $crate::filesystem::Dispatch::open_with(self, path.as_ref(), options)
            }

            $(#[$create])*
            pub fn create(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::File> {
                $crate::filesystem::Dispatch::create(self, path.as_ref())
            }

            $(#[$symlink])*
            pub fn symlink(
                &self,
                target: impl AsRef<std::path::Path>,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::symlink(self, target.as_ref(), path.as_ref())
            }

            $(#[$hard_link])*
            pub fn hard_link(
                &self,
                original: impl AsRef<std::path::Path>,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::hard_link(self, original.as_ref(), path.as_ref())
            }

            $(#[$copy])*
            pub fn copy(
                &self,
                from: impl AsRef<std::path::Path>,
                to: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::copy(self, from.as_ref(), to.as_ref())
            }

            $(#[$rename])*
            pub fn rename(
                &self,
                from: impl AsRef<std::path::Path>,
                to: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::rename(self, from.as_ref(), to.as_ref())
            }

            $(#[$exchange])*
            pub fn exchange(
                &self,
                a: impl AsRef<std::path::Path>,
                b: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::exchange(self, a.as_ref(), b.as_ref())
            }

            $(#[$remove_file])*
            pub fn remove_file(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::remove_file(self, path.as_ref())
            }

            $(#[$remove_dir])*
            pub fn remove_dir(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::remove_dir(self, path.as_ref())
            }

            $(#[$remove_dir_all])*
            pub fn remove_dir_all(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::remove_dir_all(self, path.as_ref())
            }

            $(#[$try_lock])*
            pub fn try_lock(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<Option<$crate::Lock>> {
                $crate::filesystem::Dispatch::try_lock(self, path.as_ref())
            }

            $(#[$lock])*
            pub fn lock(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<$crate::Lock> {
                $crate::filesystem::Dispatch::lock(self, path.as_ref())
            }

            $(#[$try_lock_shared])*
            pub fn try_lock_shared(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<Option<$crate::Lock>> {
                $crate::filesystem::Dispatch::try_lock_shared(self, path.as_ref())
            }

            $(#[$lock_shared])*
            pub fn lock_shared(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::Lock> {
                $crate::filesystem::Dispatch::lock_shared(self, path.as_ref())
            }

            $(#[$read])*
            pub fn read(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<alloc::vec::Vec<u8>> {
                $crate::filesystem::read(self, path.as_ref())
            }

            $(#[$read_to_string])*
            pub fn read_to_string(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<std::string::String> {
                $crate::filesystem::read_to_string(self, path.as_ref())
            }

            $(#[$write])*
            pub fn write(
                &self,
                path: impl AsRef<std::path::Path>,
                contents: impl AsRef<[u8]>,
            ) -> std::io::Result<()> {
                $crate::filesystem::write(self, path.as_ref(), contents.as_ref())
            }
        }
    };
}

#[cfg(any(unix, windows))]
pub(crate) use impl_dispatch_api;
