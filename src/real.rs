use std::fs::{self, File as StdFile, FileType, TryLockError};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use alloc::vec::Vec;

#[cfg(unix)]
use crate::capabilities::Capabilities;

use super::{DirEntry, File, FileId, Filesystem, Kind, Lock, Metadata};

/// The filesystem of the operating system.
///
/// `RealFs` is a zero-sized value and performs operations with the usual
/// [`std::fs`] semantics.
///
/// # Examples
///
/// ```
/// use terrarium::RealFs;
///
/// let fs = RealFs;
/// let _copy = fs;
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct RealFs;

fn kind(ty: FileType) -> Kind {
    if ty.is_symlink() {
        Kind::Symlink
    } else if ty.is_dir() {
        Kind::Dir
    } else if ty.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

fn lock_file(path: &Path) -> io::Result<StdFile> {
    StdFile::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
}

fn nanos(duration: Duration) -> i64 {
    i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX)
}

/// Nanoseconds since the Unix epoch, which is before it for earlier times.
fn since_epoch(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => nanos(after),
        Err(before) => nanos(before.duration()).saturating_neg(),
    }
}

/// What only the platform can tell about something: which one it is, and when
/// anything about it last changed. `follow` is whether that is what a symbolic
/// link leads to, rather than the link.
#[cfg(unix)]
#[allow(clippy::unnecessary_wraps, reason = "it can fail on other platforms")]
fn identity(metadata: &fs::Metadata, _: &Path, _: bool) -> io::Result<(FileId, i64)> {
    let changed = metadata
        .ctime()
        .saturating_mul(1_000_000_000)
        .saturating_add(metadata.ctime_nsec());

    Ok((FileId::new(metadata.dev(), metadata.ino()), changed))
}

#[cfg(windows)]
fn identity(_: &fs::Metadata, path: &Path, follow: bool) -> io::Result<(FileId, i64)> {
    use std::mem::{MaybeUninit, size_of};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FileBasicInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx,
    };

    /// The difference between when Windows counts from, which is 1601, and the
    /// Unix epoch, in the 100 nanoseconds that it counts in.
    const EPOCH: i64 = 116_444_736_000_000_000;

    let mut flags = FILE_FLAG_BACKUP_SEMANTICS;

    if !follow {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    }

    // Which is what both of them need, and nothing more.
    let file = StdFile::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(flags)
        .open(path)?;

    let handle = file.as_raw_handle();
    let mut information = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();

    // SAFETY: The handle is open, and what is written to fits.
    if unsafe { GetFileInformationByHandle(handle, information.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: It was written to.
    let information = unsafe { information.assume_init() };
    let mut basic = MaybeUninit::<FILE_BASIC_INFO>::uninit();
    let size = u32::try_from(size_of::<FILE_BASIC_INFO>()).unwrap_or(u32::MAX);

    // SAFETY: The handle is open, and what is written to has the size given.
    if unsafe {
        GetFileInformationByHandleEx(handle, FileBasicInfo, basic.as_mut_ptr().cast(), size)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: It was written to.
    let basic = unsafe { basic.assume_init() };
    let index = u64::from(information.nFileIndexHigh) << 32 | u64::from(information.nFileIndexLow);
    let id = FileId::new(u64::from(information.dwVolumeSerialNumber), index);
    let changed = basic.ChangeTime.saturating_sub(EPOCH).saturating_mul(100);
    Ok((id, changed))
}

#[cfg(unix)]
fn executable(metadata: &fs::Metadata) -> bool {
    metadata.permissions().mode() & 0o100 != 0
}

fn create_options(path: &Path, mode: u32) -> io::Result<StdFile> {
    let mut options = StdFile::options();
    options.write(true).create_new(true);

    #[cfg(unix)]
    options.mode(mode);

    #[cfg(not(unix))]
    let _ = mode;

    options.open(path)
}

#[cfg(unix)]
fn symlink(target: &Path, path: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

#[cfg(windows)]
fn symlink(target: &Path, path: &Path) -> io::Result<()> {
    let resolved = if target.is_absolute() {
        target.to_path_buf()
    } else {
        path.parent().unwrap_or_else(|| Path::new(".")).join(target)
    };

    if fs::metadata(resolved).is_ok_and(|metadata| metadata.is_dir()) {
        std::os::windows::fs::symlink_dir(target, path)
    } else {
        std::os::windows::fs::symlink_file(target, path)
    }
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;

    // Which one it is depends on if it is the kernel or the filesystem.
    const UNSUPPORTED: &[Errno] = &[Errno::INVAL, Errno::NOSYS, Errno::NOTSUP, Errno::OPNOTSUPP];

    renameat_with(CWD, a, CWD, b, RenameFlags::EXCHANGE).map_err(|e| {
        if UNSUPPORTED.contains(&e) {
            io::ErrorKind::Unsupported.into()
        } else {
            e.into()
        }
    })
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn exchange(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(target_os = "linux")]
fn capabilities(path: &Path) -> io::Result<Capabilities> {
    use rustix::fs::getxattr;
    use rustix::io::Errno;

    const NAME: &str = "security.capability";
    /// The size of the largest one that there is.
    const SIZE: usize = 24;

    let mut data = [0; SIZE];

    match getxattr(path, NAME, &mut data[..]) {
        Ok(len) => Ok(Capabilities::from_file(data.get(..len).unwrap_or_default())),
        Err(Errno::NODATA | Errno::NOTSUP) => Ok(Capabilities::NONE),
        Err(e) => Err(e.into()),
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
#[allow(clippy::unnecessary_wraps, reason = "it can fail on other platforms")]
fn capabilities(_: &Path) -> io::Result<Capabilities> {
    Ok(Capabilities::NONE)
}

impl RealFs {
    fn metadata_from(path: &Path, symlink: bool) -> io::Result<Metadata> {
        let metadata = if symlink {
            fs::symlink_metadata(path)?
        } else {
            fs::metadata(path)?
        };
        let (id, changed) = identity(&metadata, path, !symlink)?;
        // This is only not there on platforms that this does not support.
        let modified = metadata.modified().map_or(0, since_epoch);

        Ok(Metadata {
            kind: kind(metadata.file_type()),
            size: metadata.len(),
            #[cfg(unix)]
            executable: executable(&metadata),
            changed,
            modified,
            id,
        })
    }
}

impl crate::filesystem::sealed::FilesystemSealed for RealFs {
    #[cfg(windows)]
    fn is_dir_link(&self, path: &Path) -> io::Result<bool> {
        use std::os::windows::fs::FileTypeExt;
        Ok(fs::symlink_metadata(path)?.file_type().is_symlink_dir())
    }

    #[cfg(not(windows))]
    fn is_dir_link(&self, path: &Path) -> io::Result<bool> {
        fs::symlink_metadata(path).map(|_| false)
    }

    #[cfg(windows)]
    fn symlink_as(&self, target: &Path, path: &Path, dir: bool) -> io::Result<()> {
        if dir {
            std::os::windows::fs::symlink_dir(target, path)
        } else {
            std::os::windows::fs::symlink_file(target, path)
        }
    }

    #[cfg(not(windows))]
    fn symlink_as(&self, target: &Path, path: &Path, _: bool) -> io::Result<()> {
        symlink(target, path)
    }
}

impl Filesystem for RealFs {
    fn current_dir(&self) -> io::Result<PathBuf> {
        std::env::current_dir()
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        std::env::set_current_dir(path)
    }

    #[cfg(unix)]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        capabilities(path)
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        Self::metadata_from(path, false)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        Self::metadata_from(path, true)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        fs::read_link(path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        fs::canonicalize(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        fs::read_dir(path)?
            .map(|entry| {
                let entry = entry?;

                Ok(DirEntry {
                    path: entry.path(),
                    kind: kind(entry.file_type()?),
                })
            })
            .collect()
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path)
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        let file = StdFile::open(path)?;

        // Opening a directory works, while reading from it does not.
        if file.metadata()?.is_dir() {
            return Err(io::ErrorKind::IsADirectory.into());
        }

        Ok(File::from_std(file))
    }

    fn create(&self, path: &Path) -> io::Result<File> {
        Ok(File::from_std(create_options(path, 0o644)?))
    }

    #[cfg(unix)]
    fn create_executable(&self, path: &Path) -> io::Result<File> {
        Ok(File::from_std(create_options(path, 0o755)?))
    }

    fn create_private(&self, path: &Path) -> io::Result<File> {
        let file = create_options(path, 0o600)?;

        Ok(File::from_std(file))
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        symlink(target, path)
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        fs::hard_link(original, path)
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        // What this uses replaces files, and writes through links.
        match fs::symlink_metadata(to) {
            Ok(..) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }

        if fs::metadata(from)?.is_dir() {
            return Err(io::ErrorKind::IsADirectory.into());
        }

        if let Err(e) = fs::copy(from, to) {
            // There is no use for only a part of it.
            _ = fs::remove_file(to);
            return Err(e);
        }

        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        exchange(a, b)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        fs::remove_dir(path)
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        fs::remove_dir_all(path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        let file = lock_file(path)?;

        match file.try_lock() {
            Ok(()) => Ok(Some(Lock::new(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        let file = lock_file(path)?;
        file.lock()?;
        Ok(Lock::new(file))
    }
}
