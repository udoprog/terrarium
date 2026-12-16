//! [`UnixReal`], which is given paths as the bytes that they are on Unix.
//!
//! These are given to [`std::fs`] as they are, which is also what it does with
//! them: nothing is changed, and a path is only copied to the stack to end it
//! the way the operating system wants, unless it is long.

use std::ffi::OsStr;
use std::fs::{self, File as StdFile, FileType, TryLockError};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::Capabilities;
use crate::{File, FileId, Kind, Lock, Metadata, UnixFilesystem};

/// The filesystem of the operating system on Unix, which is given paths as
/// bytes. [`RealFs`] is this one on Unix, with paths.
///
/// [`RealFs`]: crate::RealFs
///
/// # Examples
///
/// ```
/// use std::os::unix::ffi::OsStrExt;
/// use terrarium::{Kind, UnixFilesystem, UnixReal};
///
/// let dir = tempfile::tempdir()?;
/// let mut path = dir.path().as_os_str().as_bytes().to_vec();
/// path.extend_from_slice(b"/dir");
///
/// let fs = UnixReal;
/// fs.create_dir_all(&path)?;
/// assert_eq!(fs.metadata(&path)?.kind, Kind::Dir);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct UnixReal;

/// A path that is made of bytes, which it is on Unix.
fn path(units: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(units))
}

/// What a path is made of.
fn units(path: PathBuf) -> Vec<u8> {
    path.into_os_string().into_vec()
}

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

/// Nanoseconds since the Unix epoch.
fn nanos(seconds: i64, nanos: i64) -> i64 {
    seconds.saturating_mul(1_000_000_000).saturating_add(nanos)
}

fn metadata(metadata: &fs::Metadata) -> Metadata {
    Metadata {
        kind: kind(metadata.file_type()),
        size: metadata.len(),
        executable: metadata.permissions().mode() & 0o100 != 0,
        changed: nanos(metadata.ctime(), metadata.ctime_nsec()),
        modified: nanos(metadata.mtime(), metadata.mtime_nsec()),
        id: FileId::new(metadata.dev(), metadata.ino()),
    }
}

fn create(path: &[u8], mode: u32) -> io::Result<File> {
    let mut options = StdFile::options();
    options.write(true).create_new(true).mode(mode);
    Ok(File::from_std(options.open(self::path(path))?))
}

fn lock_file(path: &[u8]) -> io::Result<StdFile> {
    StdFile::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(self::path(path))
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn exchange(a: &[u8], b: &[u8]) -> io::Result<()> {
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
fn exchange(_: &[u8], _: &[u8]) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(target_os = "linux")]
fn capabilities(path: &[u8]) -> io::Result<Capabilities> {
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
#[allow(clippy::unnecessary_wraps, reason = "it can fail on Linux")]
fn capabilities(_: &[u8]) -> io::Result<Capabilities> {
    Ok(Capabilities::NONE)
}

impl crate::unix::sealed::Sealed for UnixReal {}

impl UnixFilesystem for UnixReal {
    fn current_dir(&self) -> io::Result<Vec<u8>> {
        Ok(units(std::env::current_dir()?))
    }

    fn set_current_dir(&self, path: &[u8]) -> io::Result<()> {
        std::env::set_current_dir(self::path(path))
    }

    fn metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        Ok(metadata(&fs::metadata(self::path(path))?))
    }

    fn symlink_metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        Ok(metadata(&fs::symlink_metadata(self::path(path))?))
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        Ok(units(fs::read_link(self::path(path))?))
    }

    fn canonicalize(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        Ok(units(fs::canonicalize(self::path(path))?))
    }

    fn read_dir(&self, path: &[u8]) -> io::Result<Vec<(Box<[u8]>, Kind)>> {
        fs::read_dir(self::path(path))?
            .map(|entry| {
                let entry = entry?;
                let name = entry.file_name().into_vec().into_boxed_slice();
                Ok((name, kind(entry.file_type()?)))
            })
            .collect()
    }

    fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities> {
        capabilities(path)
    }

    fn create_dir_all(&self, path: &[u8]) -> io::Result<()> {
        fs::create_dir_all(self::path(path))
    }

    fn open(&self, path: &[u8]) -> io::Result<File> {
        let file = StdFile::open(self::path(path))?;

        // Opening a directory works, while reading from it does not.
        if file.metadata()?.is_dir() {
            return Err(io::ErrorKind::IsADirectory.into());
        }

        Ok(File::from_std(file))
    }

    fn create(&self, path: &[u8]) -> io::Result<File> {
        create(path, 0o644)
    }

    fn create_executable(&self, path: &[u8]) -> io::Result<File> {
        create(path, 0o755)
    }

    fn create_private(&self, path: &[u8]) -> io::Result<File> {
        create(path, 0o600)
    }

    fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()> {
        std::os::unix::fs::symlink(self::path(target), self::path(path))
    }

    fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()> {
        fs::hard_link(self::path(original), self::path(path))
    }

    fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        let (from, to) = (path(from), path(to));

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

    fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        fs::rename(path(from), path(to))
    }

    fn exchange(&self, a: &[u8], b: &[u8]) -> io::Result<()> {
        exchange(a, b)
    }

    fn remove_file(&self, path: &[u8]) -> io::Result<()> {
        fs::remove_file(self::path(path))
    }

    fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
        fs::remove_dir(self::path(path))
    }

    fn remove_dir_all(&self, path: &[u8]) -> io::Result<()> {
        fs::remove_dir_all(self::path(path))
    }

    fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>> {
        let file = lock_file(path)?;

        match file.try_lock() {
            Ok(()) => Ok(Some(Lock::new(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    fn lock(&self, path: &[u8]) -> io::Result<Lock> {
        let file = lock_file(path)?;
        file.lock()?;
        Ok(Lock::new(file))
    }
}
