#[cfg(windows)]
use std::borrow::ToOwned;
use std::fs::{self, File as StdFile, FileType, TryLockError};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::time::{SystemTime, UNIX_EPOCH};

use alloc::vec::Vec;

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

#[cfg(windows)]
fn system_time_nanos(time: io::Result<SystemTime>) -> io::Result<i64> {
    let time = time?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    Ok(i64::try_from(time).unwrap_or(i64::MAX))
}

#[cfg(unix)]
fn metadata_changed(metadata: &fs::Metadata) -> io::Result<i64> {
    let nanos =
        |seconds: i64, nanos: i64| seconds.saturating_mul(1_000_000_000).saturating_add(nanos);
    Ok(nanos(metadata.ctime(), metadata.ctime_nsec()))
}

#[cfg(windows)]
fn metadata_changed(metadata: &fs::Metadata) -> io::Result<i64> {
    system_time_nanos(metadata.created())
}

#[cfg(unix)]
fn metadata_modified(metadata: &fs::Metadata) -> io::Result<i64> {
    let nanos =
        |seconds: i64, nanos: i64| seconds.saturating_mul(1_000_000_000).saturating_add(nanos);
    Ok(nanos(metadata.mtime(), metadata.mtime_nsec()))
}

#[cfg(not(unix))]
fn metadata_modified(metadata: &fs::Metadata) -> io::Result<i64> {
    system_time_nanos(metadata.modified())
}

#[cfg(unix)]
fn metadata_id(metadata: &fs::Metadata, _: &Path) -> io::Result<FileId> {
    Ok(FileId::new(metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn metadata_id(_: &fs::Metadata, path: &Path) -> io::Result<FileId> {
    use std::mem::MaybeUninit;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        GetFileInformationByHandle,
    };

    let file = StdFile::options()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut information = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();

    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), information.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }

    let information = unsafe { information.assume_init() };
    let index = u64::from(information.nFileIndexHigh) << 32 | u64::from(information.nFileIndexLow);
    Ok(FileId::new(
        u64::from(information.dwVolumeSerialNumber),
        index,
    ))
}

#[cfg(unix)]
fn executable(metadata: &fs::Metadata) -> bool {
    metadata.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn executable(_: &fs::Metadata) -> bool {
    true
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
        target.to_owned()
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

#[cfg(not(target_os = "linux"))]
fn capabilities(_: &Path) -> io::Result<Capabilities> {
    Ok(Capabilities::NONE)
}

impl Filesystem for RealFs {
    fn current_dir(&self) -> io::Result<PathBuf> {
        std::env::current_dir()
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        std::env::set_current_dir(path)
    }

    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        capabilities(path)
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        let metadata = fs::symlink_metadata(path)?;

        Ok(Metadata {
            kind: kind(metadata.file_type()),
            size: metadata.len(),
            executable: executable(&metadata),
            changed: metadata_changed(&metadata)?,
            modified: metadata_modified(&metadata)?,
            id: metadata_id(&metadata, path)?,
        })
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        fs::read_link(path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        // On macOS, `realpath(3)` can succeed on paths that traverse `..`
        // through a non-directory (or a symlink to one), whereas `stat(2)`
        // enforces `ENOTDIR` on every intermediate component.
        fs::metadata(path)?;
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

    fn create(&self, path: &Path, executable: bool) -> io::Result<File> {
        let file = create_options(path, if executable { 0o755 } else { 0o644 })?;

        Ok(File::from_std(file))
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
