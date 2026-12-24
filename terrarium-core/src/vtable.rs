//! What a [`File`](crate::File) and a [`Lock`](crate::Lock) do with what they
//! have erased, and what every vtable shares.

use std::io;

use core::ptr::NonNull;

use crate::metadata::Stat;
use crate::permissions::AnyPermissions;
use crate::time::Times;

/// Call an entry that has to be there of the vtable of something that has erased
/// what it is.
macro_rules! call {
    ($this:ident.$name:ident($($arg:ident),*)) => {
        // SAFETY: The vtable is for what the pointer is to, which is kept
        // alive for as long as there is something to call this on.
        unsafe { ($this.vtable.$name)($this.pointer $(, $arg)*) }
    };
}

pub(crate) use call;

/// What can be done with an open file, which is built with
/// [`FileVTable::builder`].
///
/// Every entry has to be there. One that is added after 1.0 is an `Option`,
/// like for a filesystem.
#[doc(hidden)]
#[allow(
    clippy::type_complexity,
    reason = "each entry is the method it stands for"
)]
pub struct FileVTable {
    pub(crate) drop: unsafe fn(NonNull<()>),
    pub(crate) read: unsafe fn(NonNull<()>, &mut [u8]) -> io::Result<usize>,
    pub(crate) read_at: unsafe fn(NonNull<()>, &mut [u8], u64) -> io::Result<usize>,
    pub(crate) write: unsafe fn(NonNull<()>, &[u8]) -> io::Result<usize>,
    pub(crate) flush: unsafe fn(NonNull<()>) -> io::Result<()>,
    pub(crate) seek: unsafe fn(NonNull<()>, io::SeekFrom) -> io::Result<u64>,
    pub(crate) sync_all: unsafe fn(NonNull<()>) -> io::Result<()>,
    pub(crate) sync_data: unsafe fn(NonNull<()>) -> io::Result<()>,
    pub(crate) set_len: unsafe fn(NonNull<()>, u64) -> io::Result<()>,
    pub(crate) metadata: unsafe fn(NonNull<()>) -> io::Result<Stat>,
    pub(crate) set_times: unsafe fn(NonNull<()>, Times) -> io::Result<()>,
    pub(crate) set_permissions: Option<unsafe fn(NonNull<()>, AnyPermissions) -> io::Result<()>>,
    pub(crate) copy_to: Option<unsafe fn(NonNull<()>, NonNull<()>) -> io::Result<u64>>,
}

impl FileVTable {
    /// What builds a vtable, with nothing but how to drop what is erased.
    ///
    /// # Safety
    ///
    /// This, and every entry that is set, must work with each pointer that is
    /// given to [`File::from_raw`] along with this, from any thread and, but
    /// for `drop`, from several at once.
    ///
    /// [`File::from_raw`]: crate::File::from_raw
    #[must_use]
    pub const unsafe fn builder(drop: unsafe fn(NonNull<()>)) -> FileVTableBuilder {
        FileVTableBuilder {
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
            set_permissions: None,
            copy_to: None,
        }
    }
}

/// What a [`FileVTable`] is built with, see [`FileVTable::builder`].
#[doc(hidden)]
#[allow(
    clippy::type_complexity,
    reason = "each entry is the method it stands for"
)]
pub struct FileVTableBuilder {
    drop: unsafe fn(NonNull<()>),
    read: Option<unsafe fn(NonNull<()>, &mut [u8]) -> io::Result<usize>>,
    read_at: Option<unsafe fn(NonNull<()>, &mut [u8], u64) -> io::Result<usize>>,
    write: Option<unsafe fn(NonNull<()>, &[u8]) -> io::Result<usize>>,
    flush: Option<unsafe fn(NonNull<()>) -> io::Result<()>>,
    seek: Option<unsafe fn(NonNull<()>, io::SeekFrom) -> io::Result<u64>>,
    sync_all: Option<unsafe fn(NonNull<()>) -> io::Result<()>>,
    sync_data: Option<unsafe fn(NonNull<()>) -> io::Result<()>>,
    set_len: Option<unsafe fn(NonNull<()>, u64) -> io::Result<()>>,
    metadata: Option<unsafe fn(NonNull<()>) -> io::Result<Stat>>,
    set_times: Option<unsafe fn(NonNull<()>, Times) -> io::Result<()>>,
    set_permissions: Option<unsafe fn(NonNull<()>, AnyPermissions) -> io::Result<()>>,
    copy_to: Option<unsafe fn(NonNull<()>, NonNull<()>) -> io::Result<u64>>,
}

#[allow(
    clippy::type_complexity,
    reason = "each entry is the method it stands for"
)]
impl FileVTableBuilder {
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

    /// Without it, setting them fails with [`io::ErrorKind::Unsupported`].
    #[must_use]
    pub const fn set_permissions(
        mut self,
        f: unsafe fn(NonNull<()>, AnyPermissions) -> io::Result<()>,
    ) -> Self {
        self.set_permissions = Some(f);
        self
    }

    /// Copy from where the first is to where the second is, until the end of
    /// the first. It is only called with two that have this very vtable, and
    /// without it what is read from one is written to the other.
    #[must_use]
    pub const fn copy_to(
        mut self,
        f: unsafe fn(NonNull<()>, NonNull<()>) -> io::Result<u64>,
    ) -> Self {
        self.copy_to = Some(f);
        self
    }

    /// The vtable, which is to be built in a `const` or a `static`, where one
    /// that something is missing from does not compile.
    ///
    /// # Panics
    ///
    /// If an entry that has to be there is not set.
    ///
    /// ```compile_fail,E0080
    /// use terrarium_core::backend::FileVTable;
    ///
    /// static VTABLE: FileVTable = unsafe { FileVTable::builder(|_| ()) }.build();
    /// ```
    #[must_use]
    #[expect(
        clippy::expect_used,
        reason = "it is built where that is an error when compiling"
    )]
    pub const fn build(self) -> FileVTable {
        FileVTable {
            drop: self.drop,
            read: self.read.expect("`read` is not set"),
            read_at: self.read_at.expect("`read_at` is not set"),
            write: self.write.expect("`write` is not set"),
            flush: self.flush.expect("`flush` is not set"),
            seek: self.seek.expect("`seek` is not set"),
            sync_all: self.sync_all.expect("`sync_all` is not set"),
            sync_data: self.sync_data.expect("`sync_data` is not set"),
            set_len: self.set_len.expect("`set_len` is not set"),
            metadata: self.metadata.expect("`metadata` is not set"),
            set_times: self.set_times.expect("`set_times` is not set"),
            set_permissions: self.set_permissions,
            copy_to: self.copy_to,
        }
    }
}

/// What a lock is held with, which is built with [`LockVTable::new`].
///
/// All that a lock has to do is to be released when it is dropped. Any entry
/// that is added later is an `Option`, like for a [`FileVTable`].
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
