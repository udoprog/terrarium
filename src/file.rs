//! What files are made from: [`Io`], which [`FileExt::new`] erases as a
//! [`File`], and what reads from something that is not a file.

use std::io::{self, Read, Seek, Write};

use core::marker::PhantomData;
use core::ptr::NonNull;

use alloc::boxed::Box;
#[cfg(any(feature = "memory", feature = "staged"))]
use alloc::sync::Arc;
#[cfg(any(feature = "memory", feature = "staged"))]
use alloc::vec::Vec;
#[cfg(any(feature = "memory", feature = "staged"))]
use std::sync::Mutex;

use terrarium_core::backend::FileVTable;

use crate::File;
use crate::metadata::Stat;
#[cfg(any(feature = "memory", feature = "staged"))]
use crate::shared::{Platform, guard};
use crate::time::Times;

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

/// The vtable of a `T`, of which there is only the one.
struct VTableOf<T> {
    _value: PhantomData<T>,
}

impl<T> VTableOf<T>
where
    T: Io + 'static,
{
    /// The file behind `pointer`.
    ///
    /// # Safety
    ///
    /// `pointer` must be to a `T` which is alive for as long as `'a`.
    unsafe fn get<'a>(pointer: NonNull<()>) -> &'a T {
        // SAFETY: Upheld by the caller.
        unsafe { pointer.cast::<T>().as_ref() }
    }

    // SAFETY: Each entry is only called with a pointer to the `T` that was
    // leaked in `FileExt::new`, which is alive until `drop` is called with it,
    // and which can be used from any thread and several at once, as `Io` says.
    const VTABLE: &'static FileVTable = &unsafe {
        FileVTable::new(|pointer| drop(Box::from_raw(pointer.cast::<T>().as_ptr())))
            .read(|pointer, buf| Self::get(pointer).read(buf))
            .read_at(|pointer, buf, offset| Self::get(pointer).read_at(buf, offset))
            .write(|pointer, buf| Self::get(pointer).write(buf))
            .flush(|pointer| Self::get(pointer).flush())
            .seek(|pointer, pos| Self::get(pointer).seek(pos))
            .sync_all(|pointer| Self::get(pointer).sync_all())
            .sync_data(|pointer| Self::get(pointer).sync_data())
            .set_len(|pointer, size| Self::get(pointer).set_len(size))
            .metadata(|pointer| Self::get(pointer).metadata().map(Stat::into))
            .set_times(|pointer, times| Self::get(pointer).set_times(times.into()))
    };
}

/// How the filesystems here make files and use them.
pub(crate) trait FileExt: Sized {
    /// Wrap a value which does what a file does as a file.
    fn new<T>(file: T) -> Self
    where
        T: Io + 'static;

    /// Wrap what is read from as a read-only file, which behaves like one on
    /// `platform`, and which `metadata` says what is known about.
    #[cfg(any(feature = "memory", feature = "staged"))]
    fn from_reader<S, M>(source: S, platform: Platform, metadata: M) -> Self
    where
        S: Source + 'static,
        M: Fn() -> io::Result<Stat> + Send + Sync + 'static;

    /// The same file, but what is known about it is what `metadata` says,
    /// which is given the file.
    #[cfg(any(feature = "memory", feature = "staged"))]
    fn with_metadata<M>(self, metadata: M) -> Self
    where
        M: Fn(&File) -> io::Result<Stat> + Send + Sync + 'static;

    /// The same file, but its times are set by `set_times`.
    #[cfg(any(feature = "memory", feature = "staged"))]
    fn with_times<T>(self, set_times: T) -> Self
    where
        T: Fn(Times) -> io::Result<()> + Send + Sync + 'static;

    /// What is known about the file, the way that the filesystems go by.
    #[cfg(any(feature = "memory", feature = "staged"))]
    fn stat(&self) -> io::Result<Stat>;

    /// Set the times of the file.
    #[cfg(any(feature = "memory", feature = "staged"))]
    fn stamp(&self, times: Times) -> io::Result<()>;
}

impl FileExt for File {
    fn new<T>(file: T) -> Self
    where
        T: Io + 'static,
    {
        let pointer = NonNull::from(Box::leak(Box::new(file))).cast();
        // SAFETY: The vtable is the one for what was just leaked, which only
        // the file has the pointer to.
        unsafe { File::from_raw(pointer, VTableOf::<T>::VTABLE) }
    }

    #[cfg(any(feature = "memory", feature = "staged"))]
    fn from_reader<S, M>(source: S, platform: Platform, metadata: M) -> Self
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

    #[cfg(any(feature = "memory", feature = "staged"))]
    fn with_metadata<M>(self, metadata: M) -> Self
    where
        M: Fn(&File) -> io::Result<Stat> + Send + Sync + 'static,
    {
        Self::new(Described {
            file: self,
            metadata,
        })
    }

    #[cfg(any(feature = "memory", feature = "staged"))]
    fn with_times<T>(self, set_times: T) -> Self
    where
        T: Fn(Times) -> io::Result<()> + Send + Sync + 'static,
    {
        Self::new(Timed {
            file: self,
            set_times,
        })
    }

    #[cfg(any(feature = "memory", feature = "staged"))]
    fn stat(&self) -> io::Result<Stat> {
        self.raw_metadata().map(Stat::from)
    }

    #[cfg(any(feature = "memory", feature = "staged"))]
    fn stamp(&self, times: Times) -> io::Result<()> {
        self.raw_set_times(times.into())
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
    /// made to with [`FileExt::with_times`].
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
    /// known to be, unless it is made to with [`FileExt::with_times`].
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
