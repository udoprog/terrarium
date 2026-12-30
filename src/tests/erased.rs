//! Anything that is given paths as a [`Filesystem`], which the ones that this
//! crate has are without: they are made of the units that paths are made of
//! on this platform, which is turned back into paths here.

use std::io;
use std::path::{Path, PathBuf};

use alloc::vec::Vec;

use crate::time::Times;
use crate::{
    DirBuilder, File, FileTimes, Filesystem, Lock, Metadata, OpenOptions, Permissions, ReadDir,
};

#[cfg(unix)]
use crate::Capabilities;
#[cfg(unix)]
use crate::unix::filesystem::{Dispatch as NativeDispatch, erase as erase_native, sealed::Sealed};
#[cfg(unix)]
use crate::unix::{self as native, DirBuilderExt, DiskQuota, OpenOptionsExt, StatFs, StatVfs};
#[cfg(windows)]
use crate::windows::filesystem::{
    Dispatch as NativeDispatch, erase as erase_native, sealed::Sealed,
};
#[cfg(windows)]
use crate::windows::{self as native};

/// Erase something that is given paths.
pub(super) fn erase<T>(value: T) -> Filesystem
where
    T: Dispatch,
{
    erase_native(Paths { inner: value }).into()
}

/// What a filesystem that is given paths does, for those that only the tests
/// have.
pub(super) trait Dispatch: Send + Sync + 'static {
    fn current_dir(&self) -> io::Result<PathBuf>;

    fn set_current_dir(&self, path: &Path) -> io::Result<()>;

    fn metadata(&self, path: &Path) -> io::Result<Metadata>;

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata>;

    fn read_link(&self, path: &Path) -> io::Result<PathBuf>;

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;

    #[cfg(windows)]
    fn absolute(&self, _: &Path) -> io::Result<PathBuf> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn read_dir(&self, path: &Path) -> io::Result<ReadDir>;

    #[cfg(unix)]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities>;

    fn create_dir_all(&self, path: &Path) -> io::Result<()>;

    fn create_dir_with(&self, path: &Path, builder: &DirBuilder) -> io::Result<()>;

    fn set_permissions(&self, path: &Path, permissions: Permissions) -> io::Result<()>;

    fn set_times(&self, path: &Path, times: FileTimes) -> io::Result<()>;

    fn set_times_nofollow(&self, path: &Path, times: FileTimes) -> io::Result<()>;

    fn open(&self, path: &Path) -> io::Result<File>;

    fn open_with(&self, path: &Path, options: &OpenOptions) -> io::Result<File>;

    fn create_new(&self, path: &Path) -> io::Result<File>;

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

/// What is given paths, given what they are made of.
struct Paths<T> {
    inner: T,
}

fn std(path: &native::Path) -> PathBuf {
    PathBuf::from(path.to_path_buf())
}

fn options(from: &native::OpenOptions) -> OpenOptions {
    let mut options = OpenOptions::new();

    options
        .read(from.reads())
        .write(from.writes())
        .append(from.appends())
        .truncate(from.truncates())
        .create(from.creates())
        .create_new(from.creates_new());

    #[cfg(unix)]
    options.mode(from.given_mode());
    options
}

fn builder(from: &native::DirBuilder) -> DirBuilder {
    let mut builder = DirBuilder::new();
    builder.recursive(from.is_recursive());
    #[cfg(unix)]
    builder.mode(from.given_mode());
    builder
}

fn times(from: native::FileTimes) -> io::Result<FileTimes> {
    let from = Times::try_from(from)?;
    let mut times = FileTimes::new();

    if let Some(modified) = from.modified {
        times = times.set_modified(crate::time::to_std(modified)?);
    }

    if let Some(created) = from.created {
        #[cfg(target_vendor = "apple")]
        use crate::unix::FileTimesExt as _;
        #[cfg(windows)]
        use crate::windows::FileTimesExt as _;

        #[cfg(any(windows, target_vendor = "apple"))]
        {
            times = times.set_created(crate::time::to_std(created)?);
        }

        // Which paths have no way to ask for elsewhere.
        #[cfg(not(any(windows, target_vendor = "apple")))]
        {
            let _ = created;
            return Err(io::ErrorKind::Unsupported.into());
        }
    }

    Ok(times)
}

/// Nothing is staged on top of these, so how they are does not matter.
impl<T> Sealed for Paths<T>
where
    T: Dispatch,
{
    #[cfg(unix)]
    fn rules(&self) -> terrarium_core::backend::unix::Rules {
        terrarium_core::backend::unix::Rules::new()
    }
}

impl<T> NativeDispatch for Paths<T>
where
    T: Dispatch,
{
    #[cfg(unix)]
    fn capabilities(&self, path: &native::Path) -> io::Result<Capabilities> {
        self.inner.capabilities(&std(path))
    }

    #[cfg(unix)]
    fn statvfs(&self, _: &native::Path) -> io::Result<StatVfs> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(unix)]
    fn statfs(&self, _: &native::Path) -> io::Result<StatFs> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(unix)]
    fn user_quota(&self, _: &native::Path, _: u32) -> io::Result<DiskQuota> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn set_permissions(
        &self,
        path: &native::Path,
        permissions: native::Permissions,
    ) -> io::Result<()> {
        let permissions = Permissions::from_native(permissions);
        self.inner.set_permissions(&std(path), permissions)
    }

    #[cfg(unix)]
    fn create_dir(&self, path: &native::Path, mode: u32) -> io::Result<()> {
        self.create_dir_with(path, native::DirBuilder::new().mode(mode))
    }

    #[cfg(unix)]
    fn file_name(&self, _: &native::Path) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(windows)]
    fn create_dir(&self, path: &native::Path) -> io::Result<()> {
        self.create_dir_with(path, &native::DirBuilder::new())
    }

    #[cfg(windows)]
    fn file_name(&self, _: &native::Path) -> io::Result<Vec<u16>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(windows)]
    fn current_dir_of(&self, _: u8) -> io::Result<native::PathBuf> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(windows)]
    fn absolute(&self, path: &native::Path) -> io::Result<native::PathBuf> {
        self.inner.absolute(&std(path)).map(native::PathBuf::from)
    }

    #[cfg(windows)]
    fn is_symlink_dir(&self, _: &native::Path) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(windows)]
    fn symlink_dir(&self, _: &native::Path, _: &native::Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(windows)]
    fn symlink_file(&self, _: &native::Path, _: &native::Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn current_dir(&self) -> io::Result<native::PathBuf> {
        self.inner.current_dir().map(native::PathBuf::from)
    }

    fn read_link(&self, path: &native::Path) -> io::Result<native::PathBuf> {
        self.inner.read_link(&std(path)).map(native::PathBuf::from)
    }

    fn canonicalize(&self, path: &native::Path) -> io::Result<native::PathBuf> {
        self.inner
            .canonicalize(&std(path))
            .map(native::PathBuf::from)
    }

    fn metadata(&self, path: &native::Path) -> io::Result<native::Metadata> {
        Ok(self.inner.metadata(&std(path))?.into_native())
    }

    fn symlink_metadata(&self, path: &native::Path) -> io::Result<native::Metadata> {
        Ok(self.inner.symlink_metadata(&std(path))?.into_native())
    }

    fn read_dir(&self, path: &native::Path) -> io::Result<native::ReadDir> {
        Ok(self.inner.read_dir(&std(path))?.into_native())
    }

    fn set_current_dir(&self, path: &native::Path) -> io::Result<()> {
        self.inner.set_current_dir(&std(path))
    }

    fn create_dir_all(&self, path: &native::Path) -> io::Result<()> {
        self.inner.create_dir_all(&std(path))
    }

    fn remove_file(&self, path: &native::Path) -> io::Result<()> {
        self.inner.remove_file(&std(path))
    }

    fn remove_dir(&self, path: &native::Path) -> io::Result<()> {
        self.inner.remove_dir(&std(path))
    }

    fn remove_dir_all(&self, path: &native::Path) -> io::Result<()> {
        self.inner.remove_dir_all(&std(path))
    }

    fn create_dir_with(&self, path: &native::Path, from: &native::DirBuilder) -> io::Result<()> {
        self.inner.create_dir_with(&std(path), &builder(from))
    }

    fn set_times(&self, path: &native::Path, from: native::FileTimes) -> io::Result<()> {
        self.inner.set_times(&std(path), times(from)?)
    }

    fn set_times_nofollow(&self, path: &native::Path, from: native::FileTimes) -> io::Result<()> {
        self.inner.set_times_nofollow(&std(path), times(from)?)
    }

    fn open(&self, path: &native::Path) -> io::Result<File> {
        self.inner.open(&std(path))
    }

    fn create_new(&self, path: &native::Path) -> io::Result<File> {
        self.inner.create_new(&std(path))
    }

    fn open_with(&self, path: &native::Path, from: &native::OpenOptions) -> io::Result<File> {
        self.inner.open_with(&std(path), &options(from))
    }

    fn symlink(&self, target: &native::Path, path: &native::Path) -> io::Result<()> {
        self.inner.symlink(&std(target), &std(path))
    }

    fn hard_link(&self, original: &native::Path, path: &native::Path) -> io::Result<()> {
        self.inner.hard_link(&std(original), &std(path))
    }

    fn copy(&self, from: &native::Path, to: &native::Path) -> io::Result<()> {
        self.inner.copy(&std(from), &std(to))
    }

    fn rename(&self, from: &native::Path, to: &native::Path) -> io::Result<()> {
        self.inner.rename(&std(from), &std(to))
    }

    fn exchange(&self, a: &native::Path, b: &native::Path) -> io::Result<()> {
        self.inner.exchange(&std(a), &std(b))
    }

    fn try_lock(&self, path: &native::Path) -> io::Result<Option<Lock>> {
        self.inner.try_lock(&std(path))
    }

    fn lock(&self, path: &native::Path) -> io::Result<Lock> {
        self.inner.lock(&std(path))
    }

    fn try_lock_shared(&self, path: &native::Path) -> io::Result<Option<Lock>> {
        self.inner.try_lock_shared(&std(path))
    }

    fn lock_shared(&self, path: &native::Path) -> io::Result<Lock> {
        self.inner.lock_shared(&std(path))
    }
}
