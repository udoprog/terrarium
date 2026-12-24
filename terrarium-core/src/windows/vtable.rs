//! What a [`Filesystem`] and a [`ReadDir`] do with what they have erased.
//!
//! [`Filesystem`]: crate::windows::Filesystem

use std::io;

use core::ptr::NonNull;

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::windows::SystemTime;
use crate::windows::rules::Rules;
use crate::windows::{
    DirBuilder, FileTimes, FileType, Metadata, OpenOptions, Path, PathBuf, Permissions, ReadDir,
};
use crate::{File, Lock};

/// What can be done with a filesystem that behaves like on Windows, which is
/// built with [`VTable::builder`].
///
/// Every entry has to be there. One that is added after 1.0 is an `Option`,
/// since it is missing from what was built before it was, and something else is
/// used in its place or it fails with [`io::ErrorKind::Unsupported`].
#[doc(hidden)]
#[allow(
    clippy::type_complexity,
    reason = "each entry is the method it stands for"
)]
pub struct VTable {
    pub(crate) clone: unsafe fn(NonNull<()>) -> NonNull<()>,
    pub(crate) drop: unsafe fn(NonNull<()>),
    pub(crate) rules: unsafe fn(NonNull<()>) -> Rules,
    pub(crate) now: unsafe fn(NonNull<()>) -> SystemTime,
    pub(crate) current_dir: unsafe fn(NonNull<()>) -> io::Result<PathBuf>,
    pub(crate) current_dir_of: unsafe fn(NonNull<()>, u8) -> io::Result<PathBuf>,
    pub(crate) set_current_dir: unsafe fn(NonNull<()>, &Path) -> io::Result<()>,
    pub(crate) metadata: unsafe fn(NonNull<()>, &Path) -> io::Result<Metadata>,
    pub(crate) symlink_metadata: unsafe fn(NonNull<()>, &Path) -> io::Result<Metadata>,
    pub(crate) file_name: unsafe fn(NonNull<()>, &Path) -> io::Result<Vec<u16>>,
    pub(crate) read_link: unsafe fn(NonNull<()>, &Path) -> io::Result<PathBuf>,
    pub(crate) canonicalize: unsafe fn(NonNull<()>, &Path) -> io::Result<PathBuf>,
    pub(crate) read_dir: unsafe fn(NonNull<()>, &Path) -> io::Result<ReadDir>,
    pub(crate) create_dir_with: unsafe fn(NonNull<()>, &Path, &DirBuilder) -> io::Result<()>,
    pub(crate) set_permissions: unsafe fn(NonNull<()>, &Path, Permissions) -> io::Result<()>,
    pub(crate) set_times: unsafe fn(NonNull<()>, &Path, FileTimes) -> io::Result<()>,
    pub(crate) set_times_nofollow: unsafe fn(NonNull<()>, &Path, FileTimes) -> io::Result<()>,
    pub(crate) open: unsafe fn(NonNull<()>, &Path) -> io::Result<File>,
    pub(crate) open_with: unsafe fn(NonNull<()>, &Path, &OpenOptions) -> io::Result<File>,
    pub(crate) create_new: unsafe fn(NonNull<()>, &Path) -> io::Result<File>,
    pub(crate) symlink: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    pub(crate) hard_link: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    pub(crate) copy: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    pub(crate) rename: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    pub(crate) exchange: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    pub(crate) remove_file: unsafe fn(NonNull<()>, &Path) -> io::Result<()>,
    pub(crate) remove_dir: unsafe fn(NonNull<()>, &Path) -> io::Result<()>,
    pub(crate) remove_dir_all: unsafe fn(NonNull<()>, &Path) -> io::Result<()>,
    pub(crate) try_lock: unsafe fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>,
    pub(crate) lock: unsafe fn(NonNull<()>, &Path) -> io::Result<Lock>,
    pub(crate) try_lock_shared: unsafe fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>,
    pub(crate) lock_shared: unsafe fn(NonNull<()>, &Path) -> io::Result<Lock>,
    pub(crate) is_symlink_dir: unsafe fn(NonNull<()>, &Path) -> io::Result<bool>,
    pub(crate) symlink_dir: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    pub(crate) symlink_file: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    pub(crate) replace: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    pub(crate) absolute: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<PathBuf>>,
    pub(crate) rename_new: Option<unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>>,
}

impl VTable {
    /// What builds a vtable, with nothing but how to take another reference to what is
    /// erased, and how to give one back.
    ///
    /// # Safety
    ///
    /// These, and every entry that is set, must work with each pointer that
    /// is given to [`Filesystem::from_raw`] along with this, from any thread
    /// and from several at once. `clone` gives a pointer to the same thing,
    /// which is alive until `drop` has been called once for each.
    ///
    /// [`Filesystem::from_raw`]: crate::windows::Filesystem::from_raw
    #[must_use]
    pub const unsafe fn builder(
        clone: unsafe fn(NonNull<()>) -> NonNull<()>,
        drop: unsafe fn(NonNull<()>),
    ) -> VTableBuilder {
        VTableBuilder {
            clone,
            drop,
            rules: None,
            now: None,
            current_dir: None,
            current_dir_of: None,
            set_current_dir: None,
            metadata: None,
            symlink_metadata: None,
            file_name: None,
            read_link: None,
            canonicalize: None,
            read_dir: None,
            create_dir_with: None,
            set_permissions: None,
            set_times: None,
            set_times_nofollow: None,
            open: None,
            open_with: None,
            create_new: None,
            symlink: None,
            hard_link: None,
            copy: None,
            rename: None,
            exchange: None,
            remove_file: None,
            remove_dir: None,
            remove_dir_all: None,
            try_lock: None,
            lock: None,
            try_lock_shared: None,
            lock_shared: None,
            is_symlink_dir: None,
            symlink_dir: None,
            symlink_file: None,
            replace: None,
            absolute: None,
            rename_new: None,
        }
    }
}

/// What a [`VTable`] is built with, see [`VTable::builder`].
#[doc(hidden)]
#[allow(
    clippy::type_complexity,
    reason = "each entry is the method it stands for"
)]
pub struct VTableBuilder {
    clone: unsafe fn(NonNull<()>) -> NonNull<()>,
    drop: unsafe fn(NonNull<()>),
    rules: Option<unsafe fn(NonNull<()>) -> Rules>,
    now: Option<unsafe fn(NonNull<()>) -> SystemTime>,
    current_dir: Option<unsafe fn(NonNull<()>) -> io::Result<PathBuf>>,
    current_dir_of: Option<unsafe fn(NonNull<()>, u8) -> io::Result<PathBuf>>,
    set_current_dir: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<()>>,
    metadata: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<Metadata>>,
    symlink_metadata: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<Metadata>>,
    file_name: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<Vec<u16>>>,
    read_link: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<PathBuf>>,
    canonicalize: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<PathBuf>>,
    read_dir: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<ReadDir>>,
    create_dir_with: Option<unsafe fn(NonNull<()>, &Path, &DirBuilder) -> io::Result<()>>,
    set_permissions: Option<unsafe fn(NonNull<()>, &Path, Permissions) -> io::Result<()>>,
    set_times: Option<unsafe fn(NonNull<()>, &Path, FileTimes) -> io::Result<()>>,
    set_times_nofollow: Option<unsafe fn(NonNull<()>, &Path, FileTimes) -> io::Result<()>>,
    open: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<File>>,
    open_with: Option<unsafe fn(NonNull<()>, &Path, &OpenOptions) -> io::Result<File>>,
    create_new: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<File>>,
    symlink: Option<unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>>,
    hard_link: Option<unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>>,
    copy: Option<unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>>,
    rename: Option<unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>>,
    exchange: Option<unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>>,
    remove_file: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<()>>,
    remove_dir: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<()>>,
    remove_dir_all: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<()>>,
    try_lock: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>>,
    lock: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<Lock>>,
    try_lock_shared: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>>,
    lock_shared: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<Lock>>,
    is_symlink_dir: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<bool>>,
    symlink_dir: Option<unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>>,
    symlink_file: Option<unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>>,
    replace: Option<unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>>,
    absolute: Option<unsafe fn(NonNull<()>, &Path) -> io::Result<PathBuf>>,
    rename_new: Option<unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>>,
}

#[allow(
    clippy::type_complexity,
    reason = "each entry is the method it stands for"
)]
impl VTableBuilder {
    #[must_use]
    pub const fn rules(mut self, f: unsafe fn(NonNull<()>) -> Rules) -> Self {
        self.rules = Some(f);
        self
    }

    /// Set what gives the time that a change gets, which is later than any that it gave before.
    #[must_use]
    pub const fn now(mut self, f: unsafe fn(NonNull<()>) -> SystemTime) -> Self {
        self.now = Some(f);
        self
    }

    #[must_use]
    pub const fn current_dir(mut self, f: unsafe fn(NonNull<()>) -> io::Result<PathBuf>) -> Self {
        self.current_dir = Some(f);
        self
    }

    #[must_use]
    pub const fn current_dir_of(
        mut self,
        f: unsafe fn(NonNull<()>, u8) -> io::Result<PathBuf>,
    ) -> Self {
        self.current_dir_of = Some(f);
        self
    }

    #[must_use]
    pub const fn set_current_dir(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<()>,
    ) -> Self {
        self.set_current_dir = Some(f);
        self
    }

    #[must_use]
    pub const fn metadata(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<Metadata>,
    ) -> Self {
        self.metadata = Some(f);
        self
    }

    #[must_use]
    pub const fn symlink_metadata(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<Metadata>,
    ) -> Self {
        self.symlink_metadata = Some(f);
        self
    }

    #[must_use]
    pub const fn file_name(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<Vec<u16>>,
    ) -> Self {
        self.file_name = Some(f);
        self
    }

    #[must_use]
    pub const fn read_link(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<PathBuf>,
    ) -> Self {
        self.read_link = Some(f);
        self
    }

    #[must_use]
    pub const fn canonicalize(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<PathBuf>,
    ) -> Self {
        self.canonicalize = Some(f);
        self
    }

    #[must_use]
    pub const fn read_dir(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<ReadDir>,
    ) -> Self {
        self.read_dir = Some(f);
        self
    }

    #[must_use]
    pub const fn create_dir_with(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, &DirBuilder) -> io::Result<()>,
    ) -> Self {
        self.create_dir_with = Some(f);
        self
    }

    #[must_use]
    pub const fn set_permissions(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, Permissions) -> io::Result<()>,
    ) -> Self {
        self.set_permissions = Some(f);
        self
    }

    #[must_use]
    pub const fn set_times(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, FileTimes) -> io::Result<()>,
    ) -> Self {
        self.set_times = Some(f);
        self
    }

    #[must_use]
    pub const fn set_times_nofollow(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, FileTimes) -> io::Result<()>,
    ) -> Self {
        self.set_times_nofollow = Some(f);
        self
    }

    #[must_use]
    pub const fn open(mut self, f: unsafe fn(NonNull<()>, &Path) -> io::Result<File>) -> Self {
        self.open = Some(f);
        self
    }

    #[must_use]
    pub const fn open_with(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, &OpenOptions) -> io::Result<File>,
    ) -> Self {
        self.open_with = Some(f);
        self
    }

    #[must_use]
    pub const fn create_new(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<File>,
    ) -> Self {
        self.create_new = Some(f);
        self
    }

    #[must_use]
    pub const fn symlink(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    ) -> Self {
        self.symlink = Some(f);
        self
    }

    #[must_use]
    pub const fn hard_link(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    ) -> Self {
        self.hard_link = Some(f);
        self
    }

    #[must_use]
    pub const fn copy(mut self, f: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>) -> Self {
        self.copy = Some(f);
        self
    }

    #[must_use]
    pub const fn rename(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    ) -> Self {
        self.rename = Some(f);
        self
    }

    #[must_use]
    pub const fn exchange(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    ) -> Self {
        self.exchange = Some(f);
        self
    }

    #[must_use]
    pub const fn remove_file(mut self, f: unsafe fn(NonNull<()>, &Path) -> io::Result<()>) -> Self {
        self.remove_file = Some(f);
        self
    }

    #[must_use]
    pub const fn remove_dir(mut self, f: unsafe fn(NonNull<()>, &Path) -> io::Result<()>) -> Self {
        self.remove_dir = Some(f);
        self
    }

    #[must_use]
    pub const fn remove_dir_all(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<()>,
    ) -> Self {
        self.remove_dir_all = Some(f);
        self
    }

    #[must_use]
    pub const fn try_lock(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>,
    ) -> Self {
        self.try_lock = Some(f);
        self
    }

    #[must_use]
    pub const fn lock(mut self, f: unsafe fn(NonNull<()>, &Path) -> io::Result<Lock>) -> Self {
        self.lock = Some(f);
        self
    }

    #[must_use]
    pub const fn try_lock_shared(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>,
    ) -> Self {
        self.try_lock_shared = Some(f);
        self
    }

    #[must_use]
    pub const fn lock_shared(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<Lock>,
    ) -> Self {
        self.lock_shared = Some(f);
        self
    }

    #[must_use]
    pub const fn is_symlink_dir(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<bool>,
    ) -> Self {
        self.is_symlink_dir = Some(f);
        self
    }

    #[must_use]
    pub const fn symlink_dir(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    ) -> Self {
        self.symlink_dir = Some(f);
        self
    }

    #[must_use]
    pub const fn symlink_file(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    ) -> Self {
        self.symlink_file = Some(f);
        self
    }

    #[must_use]
    pub const fn replace(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    ) -> Self {
        self.replace = Some(f);
        self
    }

    /// Without it, making a path absolute fails with
    /// [`io::ErrorKind::Unsupported`].
    #[must_use]
    pub const fn absolute(
        mut self,
        f: unsafe fn(NonNull<()>, &Path) -> io::Result<PathBuf>,
    ) -> Self {
        self.absolute = Some(f);
        self
    }

    /// Without it, moving something only to where nothing is fails with
    /// [`io::ErrorKind::Unsupported`].
    #[must_use]
    pub const fn rename_new(
        mut self,
        f: unsafe fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    ) -> Self {
        self.rename_new = Some(f);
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
    /// use terrarium_core::backend::windows::VTable;
    ///
    /// static VTABLE: VTable = unsafe { VTable::builder(|pointer| pointer, |_| ()) }.build();
    /// ```
    #[must_use]
    #[expect(
        clippy::expect_used,
        reason = "it is built where that is an error when compiling"
    )]
    pub const fn build(self) -> VTable {
        VTable {
            clone: self.clone,
            drop: self.drop,
            rules: self.rules.expect("`rules` is not set"),
            now: self.now.expect("`now` is not set"),
            current_dir: self.current_dir.expect("`current_dir` is not set"),
            current_dir_of: self.current_dir_of.expect("`current_dir_of` is not set"),
            set_current_dir: self.set_current_dir.expect("`set_current_dir` is not set"),
            metadata: self.metadata.expect("`metadata` is not set"),
            symlink_metadata: self
                .symlink_metadata
                .expect("`symlink_metadata` is not set"),
            file_name: self.file_name.expect("`file_name` is not set"),
            read_link: self.read_link.expect("`read_link` is not set"),
            canonicalize: self.canonicalize.expect("`canonicalize` is not set"),
            read_dir: self.read_dir.expect("`read_dir` is not set"),
            create_dir_with: self.create_dir_with.expect("`create_dir_with` is not set"),
            set_permissions: self.set_permissions.expect("`set_permissions` is not set"),
            set_times: self.set_times.expect("`set_times` is not set"),
            set_times_nofollow: self
                .set_times_nofollow
                .expect("`set_times_nofollow` is not set"),
            open: self.open.expect("`open` is not set"),
            open_with: self.open_with.expect("`open_with` is not set"),
            create_new: self.create_new.expect("`create_new` is not set"),
            symlink: self.symlink.expect("`symlink` is not set"),
            hard_link: self.hard_link.expect("`hard_link` is not set"),
            copy: self.copy.expect("`copy` is not set"),
            rename: self.rename.expect("`rename` is not set"),
            exchange: self.exchange.expect("`exchange` is not set"),
            remove_file: self.remove_file.expect("`remove_file` is not set"),
            remove_dir: self.remove_dir.expect("`remove_dir` is not set"),
            remove_dir_all: self.remove_dir_all.expect("`remove_dir_all` is not set"),
            try_lock: self.try_lock.expect("`try_lock` is not set"),
            lock: self.lock.expect("`lock` is not set"),
            try_lock_shared: self.try_lock_shared.expect("`try_lock_shared` is not set"),
            lock_shared: self.lock_shared.expect("`lock_shared` is not set"),
            is_symlink_dir: self.is_symlink_dir.expect("`is_symlink_dir` is not set"),
            symlink_dir: self.symlink_dir.expect("`symlink_dir` is not set"),
            symlink_file: self.symlink_file.expect("`symlink_file` is not set"),
            replace: self.replace.expect("`replace` is not set"),
            absolute: self.absolute,
            rename_new: self.rename_new,
        }
    }
}

/// What a directory is read with, which is built with [`ReadDirVTable::new`].
///
/// There is no reading without `next`, so it has to be there. Any entry that
/// is added later is an `Option`, like for a [`VTable`].
#[doc(hidden)]
pub struct ReadDirVTable {
    pub(crate) drop: unsafe fn(NonNull<()>),
    pub(crate) next: unsafe fn(NonNull<()>) -> Option<io::Result<Entry>>,
}

impl ReadDirVTable {
    /// A vtable with how to drop what is erased, and how to read the next
    /// entry with it, which there is none of ever again once it has given
    /// `None`.
    ///
    /// # Safety
    ///
    /// These must work with each pointer that is given to
    /// [`ReadDir::from_raw`] along with this, from any thread but only ever
    /// one at a time.
    #[must_use]
    pub const unsafe fn new(
        drop: unsafe fn(NonNull<()>),
        next: unsafe fn(NonNull<()>) -> Option<io::Result<Entry>>,
    ) -> Self {
        Self { drop, next }
    }
}

/// What is read about something in a directory, which is built with
/// [`Entry::new`] and what sets each thing that is known about it.
///
/// Only the name is always known. Anything else is an `Option`, which is
/// looked up in the filesystem where it is missing, so what is added later is
/// missing from those that do not know of it.
#[doc(hidden)]
pub struct Entry {
    pub(crate) name: Box<[u16]>,
    pub(crate) file_type: Option<FileType>,
    pub(crate) attributes: Option<u32>,
}

impl Entry {
    /// An entry with nothing known about it but its name.
    #[must_use]
    pub const fn new(name: Box<[u16]>) -> Self {
        Self {
            name,
            file_type: None,
            attributes: None,
        }
    }

    #[must_use]
    pub const fn with_file_type(mut self, file_type: FileType) -> Self {
        self.file_type = Some(file_type);
        self
    }

    /// Every attribute that it has, as [`Metadata::file_attributes`] has them.
    #[must_use]
    pub const fn with_attributes(mut self, attributes: u32) -> Self {
        self.attributes = Some(attributes);
        self
    }
}
