//! What a [`File`](crate::File) and a [`Lock`](crate::Lock) do with what they
//! have erased, and what every vtable shares.

use std::io;

use core::ptr::NonNull;

use crate::metadata::Stat;
use crate::time::Times;

/// What something that a vtable has no entry for does.
pub(crate) fn missing<T>() -> io::Result<T> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Call an entry of the vtable of something that has erased what it is, which
/// fails if the entry is not there.
macro_rules! call {
    ($this:ident.$name:ident($($arg:ident),*)) => {
        match $this.vtable.$name {
            // SAFETY: The vtable is for what the pointer is to, which is kept
            // alive for as long as there is something to call this on.
            Some(f) => unsafe { f($this.pointer $(, $arg)*) },
            None => $crate::vtable::missing(),
        }
    };
}

pub(crate) use call;

/// What can be done with an open file, which is built with
/// [`FileVTable::new`] and what sets each entry.
///
/// Every entry but `drop` can be missing, in which case what it is for fails
/// with [`io::ErrorKind::Unsupported`], like for a filesystem.
#[doc(hidden)]
#[allow(
    clippy::type_complexity,
    reason = "each entry is the method it stands for"
)]
pub struct FileVTable {
    pub(crate) drop: unsafe fn(NonNull<()>),
    pub(crate) read: Option<unsafe fn(NonNull<()>, &mut [u8]) -> io::Result<usize>>,
    pub(crate) read_at: Option<unsafe fn(NonNull<()>, &mut [u8], u64) -> io::Result<usize>>,
    pub(crate) write: Option<unsafe fn(NonNull<()>, &[u8]) -> io::Result<usize>>,
    pub(crate) flush: Option<unsafe fn(NonNull<()>) -> io::Result<()>>,
    pub(crate) seek: Option<unsafe fn(NonNull<()>, io::SeekFrom) -> io::Result<u64>>,
    pub(crate) sync_all: Option<unsafe fn(NonNull<()>) -> io::Result<()>>,
    pub(crate) sync_data: Option<unsafe fn(NonNull<()>) -> io::Result<()>>,
    pub(crate) set_len: Option<unsafe fn(NonNull<()>, u64) -> io::Result<()>>,
    pub(crate) metadata: Option<unsafe fn(NonNull<()>) -> io::Result<Stat>>,
    pub(crate) set_times: Option<unsafe fn(NonNull<()>, Times) -> io::Result<()>>,
}

#[allow(
    clippy::type_complexity,
    reason = "each entry is the method it stands for"
)]
impl FileVTable {
    /// A vtable with nothing but how to drop what is erased.
    ///
    /// # Safety
    ///
    /// This, and every entry that is set, must work with each pointer that is
    /// given to [`File::from_raw`] along with this, from any thread and, but
    /// for `drop`, from several at once.
    ///
    /// [`File::from_raw`]: crate::File::from_raw
    #[must_use]
    pub const unsafe fn new(drop: unsafe fn(NonNull<()>)) -> Self {
        Self {
            drop,
            read: None,
            read_at: None,
            write: None,
            flush: None,
            seek: None,
            sync_all: None,
            sync_data: None,
            set_len: None,
            metadata: None,
            set_times: None,
        }
    }

    #[must_use]
    pub const fn read(mut self, f: unsafe fn(NonNull<()>, &mut [u8]) -> io::Result<usize>) -> Self {
        self.read = Some(f);
        self
    }

    #[must_use]
    pub const fn read_at(
        mut self,
        f: unsafe fn(NonNull<()>, &mut [u8], u64) -> io::Result<usize>,
    ) -> Self {
        self.read_at = Some(f);
        self
    }

    #[must_use]
    pub const fn write(mut self, f: unsafe fn(NonNull<()>, &[u8]) -> io::Result<usize>) -> Self {
        self.write = Some(f);
        self
    }

    #[must_use]
    pub const fn flush(mut self, f: unsafe fn(NonNull<()>) -> io::Result<()>) -> Self {
        self.flush = Some(f);
        self
    }

    #[must_use]
    pub const fn seek(
        mut self,
        f: unsafe fn(NonNull<()>, io::SeekFrom) -> io::Result<u64>,
    ) -> Self {
        self.seek = Some(f);
        self
    }

    #[must_use]
    pub const fn sync_all(mut self, f: unsafe fn(NonNull<()>) -> io::Result<()>) -> Self {
        self.sync_all = Some(f);
        self
    }

    #[must_use]
    pub const fn sync_data(mut self, f: unsafe fn(NonNull<()>) -> io::Result<()>) -> Self {
        self.sync_data = Some(f);
        self
    }

    #[must_use]
    pub const fn set_len(mut self, f: unsafe fn(NonNull<()>, u64) -> io::Result<()>) -> Self {
        self.set_len = Some(f);
        self
    }

    #[must_use]
    pub const fn metadata(mut self, f: unsafe fn(NonNull<()>) -> io::Result<Stat>) -> Self {
        self.metadata = Some(f);
        self
    }

    #[must_use]
    pub const fn set_times(mut self, f: unsafe fn(NonNull<()>, Times) -> io::Result<()>) -> Self {
        self.set_times = Some(f);
        self
    }
}

/// What a lock is held with, which is built with [`LockVTable::new`].
///
/// All that a lock has to do is to be released when it is dropped. Any entry
/// that is added later can be missing, like those of a [`FileVTable`].
#[doc(hidden)]
pub struct LockVTable {
    pub(crate) drop: unsafe fn(NonNull<()>),
}

impl LockVTable {
    /// A vtable with nothing but how to drop what is erased, which releases
    /// the lock.
    ///
    /// # Safety
    ///
    /// This must work with each pointer that is given to [`Lock::from_raw`]
    /// along with this, from any thread but only ever one at a time.
    ///
    /// [`Lock::from_raw`]: crate::Lock::from_raw
    #[must_use]
    pub const unsafe fn new(drop: unsafe fn(NonNull<()>)) -> Self {
        Self { drop }
    }
}
