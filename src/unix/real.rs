//! [`Real`], which is given paths as the bytes that they are on Unix.
//!
//! These are given to the C library as they are: a path is only copied to the
//! stack to put the NUL after it that the C library wants, or to the heap when
//! it is too long for that.

use core::ffi::{CStr, c_char, c_int, c_uint};
use core::mem::MaybeUninit;
#[cfg(target_os = "linux")]
use core::num::NonZero;
use core::ptr::{self, NonNull};

use std::ffi::CString;
use std::fs::File as StdFile;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};

use alloc::boxed::Box;
use alloc::vec::Vec;

use terrarium_core::backend::AnyPermissions;
use terrarium_core::backend::unix::Rules;

use crate::Capabilities;
use crate::metadata::{Owner, Stat};
use crate::time::Time;
use crate::unix;
use crate::unix::path::{self, Last};
use crate::unix::{DiskQuota, Path, PathBuf, StatFs, StatVfs};
use crate::{File, FileId, Kind, Lock};

// Where the C library has both, these are the ones which are not limited to
// 32 bits, which is what std uses too.
#[cfg(all(target_os = "linux", not(target_env = "gnu")))]
use libc::statfs;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
use libc::statfs64 as statfs;
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
use libc::{fstat, fstatat, lstat, open, openat, readdir, stat, statvfs};
#[cfg(all(target_os = "linux", target_env = "gnu"))]
use libc::{
    fstat64 as fstat, fstatat64 as fstatat, lstat64 as lstat, open64 as open, openat64 as openat,
    readdir64 as readdir, stat64 as stat, statvfs64 as statvfs,
};

/// The filesystem of the operating system on Unix, which is given paths as
/// bytes. [`Real`] is this one on Unix, with paths.
///
/// [`Real`]: crate::Real
///
/// # Examples
///
/// ```
/// use std::os::unix::ffi::OsStrExt;
/// use terrarium::unix::{self, Filesystem};
///
/// let dir = tempfile::tempdir()?;
/// let mut path = dir.path().as_os_str().as_bytes().to_vec();
/// path.extend_from_slice(b"/dir");
///
/// let fs = unix::Real::new();
/// fs.create_dir_all(&path)?;
/// assert!(fs.metadata(&path)?.is_dir());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct Real {
    _private: (),
}

impl Real {
    /// Make the filesystem of the operating system.
    #[inline]
    #[must_use]
    pub const fn new() -> Self {
        Self { _private: () }
    }
}

/// The longest path which is ended on the stack, with what ends it.
const STACK: usize = 512;

/// Call `f` with the path ended by a NUL, which is what the C library wants.
fn with_path<T>(path: &Path, f: impl FnOnce(*const c_char) -> io::Result<T>) -> io::Result<T> {
    let path = path.as_bytes();
    let mut buf = [0u8; STACK];

    let Some(to) = buf.get_mut(..path.len()) else {
        return with_long_path(path, f);
    };

    to.copy_from_slice(path);

    let Some(ended) = buf.get(..=path.len()) else {
        return with_long_path(path, f);
    };

    let path = CStr::from_bytes_with_nul(ended).map_err(|_| nul())?;
    f(path.as_ptr())
}

#[cold]
fn with_long_path<T>(path: &[u8], f: impl FnOnce(*const c_char) -> io::Result<T>) -> io::Result<T> {
    let path = CString::new(path).map_err(|_| nul())?;
    f(path.as_ptr())
}

/// Call `f` with both paths ended.
fn with_paths<T>(
    a: &Path,
    b: &Path,
    f: impl FnOnce(*const c_char, *const c_char) -> io::Result<T>,
) -> io::Result<T> {
    with_path(a, |a| with_path(b, |b| f(a, b)))
}

fn nul() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "path has a NUL in it")
}

/// What the C library says when it returns -1.
fn cvt<T>(result: T) -> io::Result<T>
where
    T: Copy + PartialEq + From<i8>,
{
    if result == T::from(-1) {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// Like [`cvt`], but tries again when it is interrupted.
fn cvt_r<T>(mut f: impl FnMut() -> T) -> io::Result<T>
where
    T: Copy + PartialEq + From<i8>,
{
    loop {
        match cvt(f()) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

fn kind(mode: libc::mode_t) -> Kind {
    file_type(mode).kind()
}

/// What type something is, by the bits of its mode that say so.
fn file_type(mode: libc::mode_t) -> unix::FileType {
    unix::FileType::from_kind(match mode & libc::S_IFMT {
        libc::S_IFLNK => Kind::Symlink,
        libc::S_IFDIR => Kind::Dir,
        libc::S_IFREG => Kind::File,
        libc::S_IFBLK => Kind::BlockDevice,
        libc::S_IFCHR => Kind::CharDevice,
        libc::S_IFIFO => Kind::Fifo,
        libc::S_IFSOCK => Kind::Socket,
        _ => Kind::Other,
    })
}

/// A time the way that the C library takes it.
#[allow(
    clippy::useless_conversion,
    clippy::unnecessary_fallible_conversions,
    reason = "what these are differs between platforms"
)]
fn timespec(time: Time) -> io::Result<libc::timespec> {
    // SAFETY: It is all integers, for which zero is a value, along with
    // padding on some platforms.
    let mut out = unsafe { core::mem::zeroed::<libc::timespec>() };
    let invalid = |_| io::Error::from(io::ErrorKind::InvalidInput);
    out.tv_sec = time.secs().try_into().map_err(invalid)?;
    out.tv_nsec = time.subsec_nanos().try_into().map_err(invalid)?;
    Ok(out)
}

/// Set the times of what is at a path, which is followed if it is a symbolic
/// link and `follow` says so.
fn set_times(path: &Path, times: crate::time::Times, follow: bool) -> io::Result<()> {
    if times.created.is_some() {
        return set_created(path, times, follow);
    }

    let modified = match times.modified {
        Some(modified) => timespec(modified)?,
        None => omitted(),
    };

    let times = [omitted(), modified];
    let flags = if follow { 0 } else { libc::AT_SYMLINK_NOFOLLOW };

    with_path(path, |path| {
        // SAFETY: The path is ended, and the times are two.
        cvt_r(|| unsafe { libc::utimensat(libc::AT_FDCWD, path, times.as_ptr(), flags) })?;
        Ok(())
    })
}

/// Set times along with when something was created, which only macOS can,
/// through `setattrlist` as std does.
#[cfg(target_vendor = "apple")]
fn set_created(path: &Path, times: crate::time::Times, follow: bool) -> io::Result<()> {
    use std::ffi::OsStr;
    use std::os::darwin::fs::FileTimesExt;
    use std::os::unix::ffi::OsStrExt;

    let mut out = std::fs::FileTimes::new();

    if let Some(modified) = times.modified {
        out = out.set_modified(crate::time::to_std(modified)?);
    }

    if let Some(created) = times.created {
        out = out.set_created(crate::time::to_std(created)?);
    }

    let path = std::path::Path::new(OsStr::from_bytes(path.as_bytes()));

    if follow {
        std::fs::set_times(path, out)
    } else {
        std::fs::set_times_nofollow(path, out)
    }
}

/// When something was created can't be set elsewhere.
#[cfg(not(target_vendor = "apple"))]
fn set_created(_: &Path, _: crate::time::Times, _: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// A time that is left as it is.
fn omitted() -> libc::timespec {
    // SAFETY: As in `timespec`.
    let mut out = unsafe { core::mem::zeroed::<libc::timespec>() };
    out.tv_nsec = libc::UTIME_OMIT;
    out
}

/// A time from what the system says it is.
fn time(seconds: i64, nanos: i64) -> Time {
    Time::from_timespec(seconds, nanos.try_into().unwrap_or_default())
}

#[allow(
    clippy::unnecessary_cast,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_lossless,
    clippy::useless_conversion,
    reason = "what these are differs between platforms, and this is what std does"
)]
fn metadata(stat: &stat) -> unix::Metadata {
    #[cfg(not(target_os = "netbsd"))]
    let (changed, modified) = (
        time(stat.st_ctime as i64, stat.st_ctime_nsec as i64),
        time(stat.st_mtime as i64, stat.st_mtime_nsec as i64),
    );

    #[cfg(target_os = "netbsd")]
    let (changed, modified) = (
        time(stat.st_ctime as i64, stat.st_ctimensec as i64),
        time(stat.st_mtime as i64, stat.st_mtimensec as i64),
    );

    #[cfg(any(target_vendor = "apple", target_os = "freebsd", target_os = "openbsd"))]
    let created = Some(time(
        stat.st_birthtime as i64,
        stat.st_birthtime_nsec as i64,
    ));

    #[cfg(target_os = "netbsd")]
    let created = Some(time(stat.st_birthtime as i64, stat.st_birthtimensec as i64));

    // Linux only says when something was created through `statx`.
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    let created = None;

    unix::Metadata::from(Stat {
        kind: kind(stat.st_mode),
        directory: false,
        len: stat.st_size as u64,
        mode: Some((stat.st_mode & 0o7777) as u32),
        owner: Some(Owner {
            uid: stat.st_uid as u32,
            gid: stat.st_gid as u32,
        }),
        nlink: Some(stat.st_nlink as u64),
        blocks: Some(stat.st_blocks as u64),
        only_read: false,
        attributes: None,
        changed,
        modified,
        created,
        id: FileId::new(stat.st_dev as u64, stat.st_ino as u64),
    })
}

/// What `statx` says, which is the only way that Linux says when something
/// was created, unless the kernel does not have it or it is not allowed.
#[cfg(any(target_os = "linux", target_os = "android"))]
mod statx {
    use core::ffi::{c_char, c_int};
    use core::mem::MaybeUninit;
    use core::ptr;
    use core::sync::atomic::{AtomicU8, Ordering};

    use std::io;

    use crate::FileId;
    use crate::metadata::{Owner, Stat};
    use crate::time::Time;
    use crate::unix;

    use super::{cvt, kind};

    const UNKNOWN: u8 = 0;
    const PRESENT: u8 = 1;
    const ABSENT: u8 = 2;

    /// Whether `statx` can be used, which is found out the first time that
    /// it fails, as std does.
    static STATE: AtomicU8 = AtomicU8::new(UNKNOWN);

    fn call(dir: c_int, path: *const c_char, flags: c_int, out: *mut libc::statx) -> c_int {
        let mask = libc::STATX_BASIC_STATS | libc::STATX_BTIME;

        // SAFETY: What it is given is what `statx` takes, which is checked by
        // the caller, and the kernel says if it does not have it. A result
        // that is not -1 is 0.
        #[allow(clippy::cast_possible_truncation, reason = "it is 0 or -1")]
        unsafe {
            libc::syscall(libc::SYS_statx, dir, path, flags, mask, out) as c_int
        }
    }

    /// What is known about `path` in `dir` with `flags`, or nothing if
    /// `stat` is to be used instead.
    ///
    /// # Safety
    ///
    /// The path has to be ended, and `dir` has to be a directory that is open
    /// or `AT_FDCWD`, or the file itself with `AT_EMPTY_PATH`.
    pub(super) unsafe fn metadata(
        dir: c_int,
        path: *const c_char,
        flags: c_int,
    ) -> Option<io::Result<unix::Metadata>> {
        if STATE.load(Ordering::Relaxed) == ABSENT {
            return None;
        }

        // Zeroed as std does, since what it writes beyond what was asked for
        // is up to whatever answers.
        let mut out = MaybeUninit::<libc::statx>::zeroed();

        if let Err(error) = cvt(call(dir, path, flags, out.as_mut_ptr())) {
            if STATE.load(Ordering::Relaxed) == PRESENT {
                return Some(Err(error));
            }

            // Something other than the kernel can say no, like seccomp. If
            // `statx` is there, being given nothing to write to is a fault.
            let probe = cvt(call(0, ptr::null(), 0, ptr::null_mut()));

            if probe.err().and_then(|e| e.raw_os_error()) == Some(libc::EFAULT) {
                STATE.store(PRESENT, Ordering::Relaxed);
                return Some(Err(error));
            }

            STATE.store(ABSENT, Ordering::Relaxed);
            return None;
        }

        STATE.store(PRESENT, Ordering::Relaxed);
        // SAFETY: Every field is an integer, which zero is, and it succeeded,
        // so what was asked for was written.
        let out = unsafe { out.assume_init() };
        Some(Ok(from(&out)))
    }

    #[allow(
        clippy::unnecessary_cast,
        clippy::cast_possible_wrap,
        clippy::useless_conversion,
        reason = "what these are differs between platforms, and this is what std does"
    )]
    fn from(out: &libc::statx) -> unix::Metadata {
        let time = |t: libc::statx_timestamp| Time::from_timespec(t.tv_sec, t.tv_nsec);
        let mode = libc::mode_t::from(out.stx_mode);
        let dev = libc::makedev(out.stx_dev_major, out.stx_dev_minor);

        unix::Metadata::from(Stat {
            kind: kind(mode),
            directory: false,
            len: out.stx_size,
            mode: Some(u32::from(out.stx_mode) & 0o7777),
            owner: Some(Owner {
                uid: out.stx_uid,
                gid: out.stx_gid,
            }),
            nlink: Some(u64::from(out.stx_nlink)),
            blocks: Some(out.stx_blocks),
            only_read: false,
            attributes: None,
            changed: time(out.stx_ctime),
            modified: time(out.stx_mtime),
            created: (out.stx_mask & libc::STATX_BTIME != 0).then(|| time(out.stx_btime)),
            id: FileId::new(dev as u64, out.stx_ino),
        })
    }
}

/// What a call which fills in a `stat` filled in.
fn stat_with(f: impl FnOnce(*mut stat) -> c_int) -> io::Result<stat> {
    let mut out = MaybeUninit::<stat>::uninit();
    cvt(f(out.as_mut_ptr()))?;
    // SAFETY: It succeeded, so it was written to.
    Ok(unsafe { out.assume_init() })
}

fn stat_path(path: &Path, follow: bool) -> io::Result<stat> {
    with_path(path, |path| {
        stat_with(|out| {
            // SAFETY: The path is ended, and `out` has room for a `stat`.
            unsafe {
                if follow {
                    stat(path, out)
                } else {
                    lstat(path, out)
                }
            }
        })
    })
}

fn stat_fd(fd: &impl AsRawFd) -> io::Result<stat> {
    // SAFETY: The descriptor is open, and `out` has room for a `stat`.
    stat_with(|out| unsafe { fstat(fd.as_raw_fd(), out) })
}

/// What is known about a path, following a symbolic link at the end of it
/// if it is to be followed.
fn path_metadata(path: &Path, follow: bool) -> io::Result<unix::Metadata> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let flags = if follow { 0 } else { libc::AT_SYMLINK_NOFOLLOW };

        // SAFETY: The path is ended.
        let found = with_path(path, |path| {
            Ok(unsafe { statx::metadata(libc::AT_FDCWD, path, flags) })
        })?;

        if let Some(found) = found {
            return found;
        }
    }

    Ok(metadata(&stat_path(path, follow)?))
}

/// What is known about an open file.
pub(crate) fn file_metadata(file: &StdFile) -> io::Result<unix::Metadata> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // SAFETY: The file is open, and the empty path is ended.
        let found = unsafe { statx::metadata(file.as_raw_fd(), c"".as_ptr(), libc::AT_EMPTY_PATH) };

        if let Some(found) = found {
            return found;
        }
    }

    Ok(metadata(&stat_fd(file)?))
}

/// Set the permission bits of an open file.
pub(crate) fn set_file_permissions(file: &StdFile, set: AnyPermissions) -> io::Result<()> {
    let set = set.on_unix(file_metadata(file)?.permissions());
    let mode = permissions(set.mode())?;
    // SAFETY: The file is open.
    cvt_r(|| unsafe { libc::fchmod(file.as_raw_fd(), mode) })?;
    Ok(())
}

/// Open a path with the given flags, and the mode which it is created with if
/// it is.
fn open_path(path: &Path, flags: c_int, mode: c_uint) -> io::Result<OwnedFd> {
    with_path(path, |path| {
        // SAFETY: The path is ended.
        let fd = cvt_r(|| unsafe { open(path, flags | libc::O_CLOEXEC, mode) })?;
        // SAFETY: It was just opened, and nothing else has it.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    })
}

fn create(path: &Path, mode: c_uint) -> io::Result<File> {
    let fd = open_path(path, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, mode)?;
    Ok(crate::file::erase(StdFile::from(fd)))
}

fn try_lock(path: &Path, access: c_int, how: c_int) -> io::Result<Option<Lock>> {
    match lock(path, access, how | libc::LOCK_NB) {
        Ok(lock) => Ok(Some(lock)),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e),
    }
}

fn lock(path: &Path, access: c_int, how: c_int) -> io::Result<Lock> {
    let fd = open_path(path, access | libc::O_CREAT, 0o666)?;
    // SAFETY: The descriptor is open.
    cvt_r(|| unsafe { libc::flock(fd.as_raw_fd(), how) })?;
    Ok(crate::lock::erase(StdFile::from(fd)))
}

/// Read what the C library writes into a buffer which it says is too small by
/// filling it, or by failing with `ERANGE`, until it is large enough.
fn grow(mut f: impl FnMut(&mut Vec<u8>) -> io::Result<Option<usize>>) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(256);

    loop {
        if let Some(len) = f(&mut buf)? {
            // SAFETY: This much was written to.
            unsafe { buf.set_len(len) };
            buf.shrink_to_fit();
            return Ok(buf);
        }

        // Nothing is in it, so this is how large it is made.
        let capacity = buf.capacity().saturating_mul(2);
        buf.reserve(capacity);
    }
}

/// A directory that is being read.
struct Dir {
    stream: NonNull<libc::DIR>,
}

// SAFETY: The directory owns its stream, has no thread affinity, and only
// advances it through an exclusive reference. Shared access only reads its fd.
unsafe impl Send for Dir {}
unsafe impl Sync for Dir {}

/// A directory stream that is read as entries are asked for, which is closed
/// once it has ended or failed to be read.
struct ReadDir {
    dir: Option<Dir>,
}

impl Iterator for ReadDir {
    type Item = io::Result<(Box<[u8]>, unix::FileType)>;

    fn next(&mut self) -> Option<Self::Item> {
        let dir = self.dir.as_mut()?;
        let fd = dir.fd();

        let entry = match dir.next() {
            Ok(Some(entry)) => entry_type(fd, &entry)
                .map(|file_type| (Box::from(entry.name.to_bytes()), file_type)),
            // Reading on after the stream failed could fail the same way for
            // ever, which is why it ends like std does.
            Ok(None) => {
                self.dir = None;
                return None;
            }
            Err(error) => {
                self.dir = None;
                Err(error)
            }
        };

        Some(entry)
    }
}

impl core::iter::FusedIterator for ReadDir {}

/// What is in a directory.
struct Entry<'a> {
    name: &'a CStr,
    /// What it is, where the C library says.
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd",
    ))]
    ty: u8,
}

impl Dir {
    fn open(path: &Path) -> io::Result<Self> {
        with_path(path, |path| {
            // SAFETY: The path is ended.
            let dir = unsafe { libc::opendir(path) };
            NonNull::new(dir)
                .map(|stream| Self { stream })
                .ok_or_else(io::Error::last_os_error)
        })
    }

    fn from_fd(fd: OwnedFd) -> io::Result<Self> {
        // SAFETY: The descriptor is open, and is only closed by the directory
        // from now on if this succeeds.
        let dir = unsafe { libc::fdopendir(fd.as_raw_fd()) };
        let dir = NonNull::new(dir).ok_or_else(io::Error::last_os_error)?;
        _ = fd.into_raw_fd();
        Ok(Self { stream: dir })
    }

    fn fd(&self) -> RawFd {
        // SAFETY: The directory is open.
        unsafe { libc::dirfd(self.stream.as_ptr()) }
    }

    /// What is next in the directory, other than `.` and `..`.
    fn next(&mut self) -> io::Result<Option<Entry<'_>>> {
        loop {
            let cleared = clear_errno();

            // SAFETY: The directory is open, and only this reads from it.
            let entry = unsafe { readdir(self.stream.as_ptr()) };

            let Some(entry) = NonNull::new(entry) else {
                let e = io::Error::last_os_error();

                return match e.raw_os_error() {
                    Some(code) if cleared && code != 0 => Err(e),
                    _ => Ok(None),
                };
            };

            // SAFETY: The entry stays as it is until the directory is read
            // again, which it is not for as long as `self` is borrowed. Its
            // name is ended, and might be shorter than the field it is in, so
            // no reference to the field is made.
            let name = unsafe { CStr::from_ptr((&raw const (*entry.as_ptr()).d_name).cast()) };

            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }

            return Ok(Some(Entry {
                name,
                // SAFETY: As above.
                #[cfg(any(
                    target_os = "linux",
                    target_os = "android",
                    target_vendor = "apple",
                    target_os = "freebsd",
                    target_os = "dragonfly",
                    target_os = "netbsd",
                    target_os = "openbsd",
                ))]
                ty: unsafe { (*entry.as_ptr()).d_type },
            }));
        }
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // SAFETY: It is open, and is not used again.
        unsafe { libc::closedir(self.stream.as_ptr()) };
    }
}

/// Make it possible to tell if a call which only fails by setting `errno`
/// failed, which is what `readdir` does. Returns `false` if that is not known
/// to be possible here.
fn clear_errno() -> bool {
    #[cfg(any(target_os = "linux", target_os = "dragonfly"))]
    // SAFETY: It is where `errno` is for this thread.
    unsafe {
        *libc::__errno_location() = 0;
    }

    #[cfg(any(target_os = "android", target_os = "netbsd", target_os = "openbsd"))]
    // SAFETY: It is where `errno` is for this thread.
    unsafe {
        *libc::__errno() = 0;
    }

    #[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
    // SAFETY: It is where `errno` is for this thread.
    unsafe {
        *libc::__error() = 0;
    }

    #[cfg(any(target_os = "solaris", target_os = "illumos"))]
    // SAFETY: It is where `errno` is for this thread.
    unsafe {
        *libc::___errno() = 0;
    }

    cfg!(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "android",
        target_os = "netbsd",
        target_os = "openbsd",
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "solaris",
        target_os = "illumos",
    ))
}

/// What is in a directory, without following it if it is a link.
fn entry_type(dir: RawFd, entry: &Entry<'_>) -> io::Result<unix::FileType> {
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd",
    ))]
    match entry.ty {
        // The filesystem does not say, so it is looked up.
        libc::DT_UNKNOWN => {}
        ty => {
            return Ok(unix::FileType::from_kind(match ty {
                libc::DT_LNK => Kind::Symlink,
                libc::DT_DIR => Kind::Dir,
                libc::DT_REG => Kind::File,
                libc::DT_BLK => Kind::BlockDevice,
                libc::DT_CHR => Kind::CharDevice,
                libc::DT_FIFO => Kind::Fifo,
                libc::DT_SOCK => Kind::Socket,
                _ => Kind::Other,
            }));
        }
    }

    let stat = stat_with(|out| {
        // SAFETY: The directory is open, the name is ended, and `out` has room
        // for a `stat`.
        unsafe { fstatat(dir, entry.name.as_ptr(), out, libc::AT_SYMLINK_NOFOLLOW) }
    })?;

    Ok(file_type(stat.st_mode))
}

fn mkdir(path: &Path, mode: libc::mode_t) -> io::Result<()> {
    with_path(path, |path| {
        // SAFETY: The path is ended.
        cvt(unsafe { libc::mkdir(path, mode) })?;
        Ok(())
    })
}

/// Remove everything in a directory, by what it is called in the one it is
/// in, so that links which are put in its way are not followed.
fn remove_contents(fd: OwnedFd) -> io::Result<()> {
    let mut dir = Dir::from_fd(fd)?;
    let parent = dir.fd();

    while let Some(entry) = dir.next()? {
        let result = match entry_type(parent, &entry) {
            Ok(file_type) if file_type.is_dir() => remove_child_dir(parent, entry.name),
            Ok(..) => unlinkat(parent, entry.name, 0),
            Err(e) => Err(e),
        };

        match result {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }

    Ok(())
}

fn remove_child_dir(parent: RawFd, name: &CStr) -> io::Result<()> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

    // SAFETY: The directory is open, and the name is ended.
    let fd = match cvt_r(|| unsafe { openat(parent, name.as_ptr(), flags) }) {
        // SAFETY: It was just opened, and nothing else has it.
        Ok(fd) => unsafe { OwnedFd::from_raw_fd(fd) },
        // It was replaced with something else after it was read.
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOTDIR | libc::ELOOP)) => {
            return unlinkat(parent, name, 0);
        }
        Err(e) => return Err(e),
    };

    remove_contents(fd)?;
    unlinkat(parent, name, libc::AT_REMOVEDIR)
}

fn unlinkat(parent: RawFd, name: &CStr, flags: c_int) -> io::Result<()> {
    // SAFETY: The directory is open, and the name is ended.
    cvt(unsafe { libc::unlinkat(parent, name.as_ptr(), flags) })?;
    Ok(())
}

/// Copy what is in a file, and its permissions.
fn copy_contents(from: OwnedFd, to: OwnedFd, mode: libc::mode_t) -> io::Result<()> {
    let mut from = StdFile::from(from);
    let mut to = StdFile::from(to);
    io::copy(&mut from, &mut to)?;
    // SAFETY: The descriptor is open.
    cvt(unsafe { libc::fchmod(to.as_raw_fd(), mode) })?;
    Ok(())
}

#[allow(
    clippy::useless_conversion,
    reason = "what a mode is differs between platforms"
)]
fn mode(mode: libc::mode_t) -> c_uint {
    c_uint::from(mode)
}

/// Permission bits as the C library takes them, which are only those that
/// can be set.
#[allow(
    clippy::unnecessary_fallible_conversions,
    reason = "what a mode is differs between platforms"
)]
fn permissions(mode: u32) -> io::Result<libc::mode_t> {
    libc::mode_t::try_from(mode & 0o7777).map_err(|_| io::ErrorKind::InvalidInput.into())
}

/// The kernel says `EINVAL` both where one path is somewhere in the other and
/// where the filesystem can't exchange, so the paths are looked at to tell which
/// it is.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    let exchanged = with_paths(a, b, |a, b| {
        // SAFETY: Both paths are ended. This is called directly, since what
        // calls it in the C library is not in all versions of it.
        let result = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                a,
                libc::AT_FDCWD,
                b,
                libc::RENAME_EXCHANGE,
            )
        };

        cvt(result)?;
        Ok(())
    });

    let nested = || Ok::<_, io::Error>(is_within(a, b)? || is_within(b, a)?);

    match exchanged {
        // If there is no telling which it is, it is left as it is.
        Err(e) if e.raw_os_error() == Some(libc::EINVAL) && nested().unwrap_or(true) => Err(e),
        exchanged => exchanged.map_err(unsupported),
    }
}

#[cfg(target_vendor = "apple")]
fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    with_paths(a, b, |a, b| {
        // SAFETY: Both paths are ended.
        let result = cvt(unsafe { libc::renamex_np(a, b, libc::RENAME_SWAP) });

        match result {
            Ok(..) => Ok(()),
            // Unlike on Linux, `EINVAL` is only for a directory and something
            // in it, and for `.` and `..`.
            Err(e) if e.raw_os_error() == Some(libc::EINVAL) => Err(e),
            Err(e) => Err(unsupported(e)),
        }
    })
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn exchange(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Whether `dir` is a directory that `path` is somewhere in.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn is_within(dir: &Path, path: &Path) -> io::Result<bool> {
    if kind(stat_path(dir, false)?.st_mode) != Kind::Dir {
        return Ok(false);
    }

    let (parent, ..) = path::last(path)?;

    let parent = if path::is_empty(parent) {
        Path::new(".")
    } else {
        parent
    };

    let dir = Real::new().canonicalize(dir)?;
    let parent = Real::new().canonicalize(parent)?;

    Ok(parent
        .as_bytes()
        .strip_prefix(dir.as_bytes())
        .is_some_and(|rest| matches!(rest.first(), None | Some(b'/'))))
}

/// Which error it is when exchanging is not supported depends on if it is the
/// kernel or the filesystem which does not.
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn unsupported(e: io::Error) -> io::Error {
    const UNSUPPORTED: &[c_int] = &[libc::EINVAL, libc::ENOSYS, libc::ENOTSUP, libc::EOPNOTSUPP];

    if e.raw_os_error()
        .is_some_and(|code| UNSUPPORTED.contains(&code))
    {
        io::ErrorKind::Unsupported.into()
    } else {
        e
    }
}

#[cfg(target_os = "linux")]
fn capabilities(path: &Path) -> io::Result<Capabilities> {
    /// The size of the largest one that there is.
    const SIZE: usize = 24;

    let mut data = [0u8; SIZE];

    let result = with_path(path, |path| {
        // SAFETY: The path and the name are ended, and `data` has the size
        // given.
        cvt(unsafe {
            libc::getxattr(
                path,
                c"security.capability".as_ptr(),
                data.as_mut_ptr().cast(),
                SIZE,
            )
        })
    });

    match result {
        Ok(len) => {
            let len = usize::try_from(len).unwrap_or_default();
            Ok(Capabilities::from_file(data.get(..len).unwrap_or_default()))
        }
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP)) => {
            Ok(Capabilities::NONE)
        }
        Err(e) => Err(e),
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(clippy::unnecessary_wraps, reason = "it can fail on Linux")]
fn capabilities(_: &Path) -> io::Result<Capabilities> {
    Ok(Capabilities::NONE)
}

/// How much room there is on the filesystem that a path is on.
#[allow(
    clippy::unnecessary_cast,
    clippy::cast_lossless,
    reason = "what these are differs between platforms"
)]
fn path_statvfs(path: &Path) -> io::Result<StatVfs> {
    let mut out = MaybeUninit::<statvfs>::uninit();

    with_path(path, |path| {
        // SAFETY: The path is ended, and `out` has room for a `statvfs`.
        cvt_r(|| unsafe { statvfs(path, out.as_mut_ptr()) })
    })?;

    // SAFETY: It succeeded, so it was written to.
    let out = unsafe { out.assume_init() };

    let fragment_size = match out.f_frsize as u64 {
        0 => out.f_bsize as u64,
        fragment_size => fragment_size,
    };

    Ok(StatVfs::new(fragment_size)
        .with_blocks(out.f_blocks as u64)
        .with_blocks_free(out.f_bfree as u64)
        .with_blocks_available(out.f_bavail as u64))
}

#[cfg(target_os = "linux")]
#[allow(
    clippy::unnecessary_cast,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    reason = "what this is differs between platforms"
)]
fn path_statfs(path: &Path) -> io::Result<StatFs> {
    let mut out = MaybeUninit::<statfs>::uninit();

    with_path(path, |path| {
        // SAFETY: The path is ended, and `out` has room for a `statfs`.
        cvt_r(|| unsafe { statfs(path, out.as_mut_ptr()) })
    })?;

    // SAFETY: It succeeded, so it was written to.
    let out = unsafe { out.assume_init() };

    // It is signed and as wide as a pointer on most platforms, so going by way
    // of one that is not keeps the highest of 32 bits from being a sign.
    Ok(StatFs::new(out.f_type as usize as u64))
}

#[cfg(not(target_os = "linux"))]
fn path_statfs(_: &Path) -> io::Result<StatFs> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(target_os = "linux")]
fn user_quota(path: &Path, uid: u32) -> io::Result<DiskQuota> {
    #[cfg(not(all(
        target_env = "musl",
        any(
            target_arch = "hexagon",
            target_arch = "riscv32",
            target_arch = "riscv64",
            target_arch = "s390x"
        )
    )))]
    use libc::SYS_quotactl_fd;

    // Which libc does not have for these.
    #[cfg(all(
        target_env = "musl",
        any(
            target_arch = "hexagon",
            target_arch = "riscv32",
            target_arch = "riscv64",
            target_arch = "s390x"
        )
    ))]
    #[allow(non_upper_case_globals, reason = "it is called this in libc")]
    const SYS_quotactl_fd: core::ffi::c_long = 443;

    /// Which libc does not have.
    const USRQUOTA: c_int = 0;

    /// What limits are counted in, in bytes, on any filesystem.
    const QUOTA_BLOCK: u64 = 1024;

    // This neither needs permission to read it, nor waits for the other end of a
    // FIFO.
    let fd = open_path(path, libc::O_PATH, 0)?;
    let mut out = MaybeUninit::<libc::dqblk>::zeroed();

    // SAFETY: The descriptor is open, and `out` has room for a `dqblk`, which is
    // what this command writes.
    cvt(unsafe {
        libc::syscall(
            SYS_quotactl_fd,
            fd.as_raw_fd(),
            libc::QCMD(libc::Q_GETQUOTA, USRQUOTA),
            uid,
            out.as_mut_ptr(),
        )
    })?;

    // SAFETY: Every field is an integer, which zero is, and it was written to.
    let out = unsafe { out.assume_init() };

    // There is no limit if it is zero.
    let limit = |blocks: u64| NonZero::new(blocks.saturating_mul(QUOTA_BLOCK));

    Ok(DiskQuota::new(out.dqb_curspace)
        .with_hard_limit(limit(out.dqb_bhardlimit))
        .with_soft_limit(limit(out.dqb_bsoftlimit)))
}

#[cfg(not(target_os = "linux"))]
fn user_quota(_: &Path, _: u32) -> io::Result<DiskQuota> {
    Err(io::ErrorKind::Unsupported.into())
}

/// How macOS treats what platforms differ on, where the filesystem at the
/// root ignores case as APFS and HFS+ do unless they are made not to.
#[cfg(target_vendor = "apple")]
fn rules() -> Rules {
    // SAFETY: the path is a C string.
    let sensitive = unsafe { libc::pathconf(c"/".as_ptr(), libc::_PC_CASE_SENSITIVE) };

    Rules::new()
        .with_case_sensitive(sensitive != 0)
        .with_full_case_folding(true)
        .with_keep_replaced_case(true)
        .with_deny_unlinking_dirs(true)
        .with_reject_renaming_dots(true)
        .with_follow_trailing_separators(true)
        .with_set_created(true)
}

/// Elsewhere it is how Linux does.
#[cfg(not(target_vendor = "apple"))]
fn rules() -> Rules {
    Rules::new()
}

/// What the last name of a path is called in its directory.
fn file_name(path: &Path) -> io::Result<Vec<u8>> {
    let (_, Last::Name(name), _) = path::last(path)? else {
        return Err(io::ErrorKind::InvalidInput.into());
    };

    // Without what comes after the name, which would follow a link.
    let path = path::trim_end_separators(path);
    stat_path(path, false)?;
    stored_name(path, name.to_vec())
}

/// What a name is stored as, which on macOS can differ by case from how it was
/// looked up.
#[cfg(target_vendor = "apple")]
fn stored_name(path: &Path, _: Vec<u8>) -> io::Result<Vec<u8>> {
    let mut list = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_NAME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };

    // How long what is written is, where the name is from the reference to it
    // and how long it is, and the name, which a name of any length fits in.
    let mut buf = [0u8; 4096];

    with_path(path, |path| {
        // SAFETY: The path is ended, and as much is written to the buffer as
        // it is said to hold.
        cvt(unsafe {
            libc::getattrlist(
                path,
                ptr::from_mut(&mut list).cast(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                libc::FSOPT_NOFOLLOW,
            )
        })
    })?;

    let word = |at: usize| -> Option<[u8; 4]> { buf.get(at..at.checked_add(4)?)?.try_into().ok() };

    let name = (|| {
        let offset = usize::try_from(i32::from_ne_bytes(word(4)?)).ok()?;
        let len = usize::try_from(u32::from_ne_bytes(word(8)?)).ok()?;
        let start = offset.checked_add(4)?;
        let name = buf.get(start..start.checked_add(len)?)?;
        name.split(|byte| *byte == 0).next()
    })();

    name.map(<[u8]>::to_vec)
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

/// Elsewhere it is the name that it was looked up by.
#[cfg(not(target_vendor = "apple"))]
#[allow(clippy::unnecessary_wraps, reason = "the same as on macOS")]
fn stored_name(_: &Path, name: Vec<u8>) -> io::Result<Vec<u8>> {
    Ok(name)
}

impl crate::unix::filesystem::sealed::Sealed for Real {
    fn rules(&self) -> Rules {
        rules()
    }
}

impl crate::unix::filesystem::Dispatch for Real {
    fn current_dir(&self) -> io::Result<PathBuf> {
        grow(|buf| {
            // SAFETY: `buf` has room for as much as is given.
            let dir = unsafe { libc::getcwd(buf.as_mut_ptr().cast(), buf.capacity()) };

            if dir.is_null() {
                let e = io::Error::last_os_error();

                return match e.raw_os_error() {
                    Some(libc::ERANGE) => Ok(None),
                    _ => Err(e),
                };
            }

            // SAFETY: It was written to, and ended.
            Ok(Some(unsafe { CStr::from_ptr(dir) }.count_bytes()))
        })
        .map(PathBuf::from)
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        with_path(path, |path| {
            // SAFETY: The path is ended.
            cvt(unsafe { libc::chdir(path) })?;
            Ok(())
        })
    }

    fn metadata(&self, path: &Path) -> io::Result<unix::Metadata> {
        path_metadata(path, true)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<unix::Metadata> {
        path_metadata(path, false)
    }

    fn file_name(&self, path: &Path) -> io::Result<Vec<u8>> {
        file_name(path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        with_path(path, |path| {
            grow(|buf| {
                // SAFETY: The path is ended, and `buf` has room for as much as
                // is given.
                let len =
                    cvt(unsafe { libc::readlink(path, buf.as_mut_ptr().cast(), buf.capacity()) })?;

                let len = usize::try_from(len).unwrap_or_default();

                // If it was filled, it might not all be there.
                Ok((len < buf.capacity()).then_some(len))
            })
        })
        .map(PathBuf::from)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        // realpath on macOS takes away the name before `..` without looking
        // at whether it is a directory, so `file/../other` is found there
        // when it is not anywhere else. Looking up the path first says what
        // the kernel says about it, which is the same everywhere.
        stat_path(path, true)?;

        with_path(path, |path| {
            // SAFETY: The path is ended, and what is returned is allocated
            // for it.
            let real = unsafe { libc::realpath(path, ptr::null_mut()) };

            if real.is_null() {
                return Err(io::Error::last_os_error());
            }

            // SAFETY: It is ended, and freed only after it is copied.
            let bytes = unsafe { CStr::from_ptr(real) }.to_bytes().to_vec();
            // SAFETY: It was allocated with malloc, and is not used again.
            unsafe { libc::free(real.cast()) };
            Ok(PathBuf::from(bytes))
        })
    }

    fn read_dir(&self, path: &Path) -> io::Result<unix::ReadDir> {
        let entries = ReadDir {
            dir: Some(Dir::open(path)?),
        };
        Ok(crate::unix::read_dir::erase(
            path,
            entries,
            Self::new().into(),
        ))
    }

    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        capabilities(path)
    }

    fn statvfs(&self, path: &Path) -> io::Result<StatVfs> {
        path_statvfs(path)
    }

    fn statfs(&self, path: &Path) -> io::Result<StatFs> {
        path_statfs(path)
    }

    fn user_quota(&self, path: &Path, uid: u32) -> io::Result<DiskQuota> {
        user_quota(path, uid)
    }

    fn create_dir(&self, path: &Path, mode: u32) -> io::Result<()> {
        mkdir(path, permissions(mode)?)
    }

    fn set_permissions(&self, path: &Path, set: unix::Permissions) -> io::Result<()> {
        let mode = permissions(set.mode())?;

        with_path(path, |path| {
            // SAFETY: The path is ended.
            cvt_r(|| unsafe { libc::chmod(path, mode) })?;
            Ok(())
        })
    }

    fn set_times(&self, path: &Path, times: unix::FileTimes) -> io::Result<()> {
        set_times(path, times.try_into()?, true)
    }

    fn set_times_nofollow(&self, path: &Path, times: unix::FileTimes) -> io::Result<()> {
        set_times(path, times.try_into()?, false)
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        let fd = open_path(path, libc::O_RDONLY, 0)?;
        Ok(crate::file::erase(StdFile::from(fd)))
    }

    fn open_with(&self, path: &Path, options: &unix::OpenOptions) -> io::Result<File> {
        options.check()?;

        if !options.writes() {
            return self.open(path);
        }

        let mut flags = if options.reads() {
            libc::O_RDWR
        } else {
            libc::O_WRONLY
        };

        if options.appends() {
            flags |= libc::O_APPEND;
        }

        if options.creates_new() {
            flags |= libc::O_CREAT | libc::O_EXCL;
        } else {
            if options.creates() {
                flags |= libc::O_CREAT;
            }

            if options.truncates() {
                flags |= libc::O_TRUNC;
            }
        }

        let fd = open_path(path, flags, mode(permissions(options.given_mode())?))?;
        Ok(crate::file::erase(StdFile::from(fd)))
    }

    fn create_new(&self, path: &Path) -> io::Result<File> {
        create(path, 0o666)
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        with_paths(target, path, |target, path| {
            // SAFETY: Both paths are ended.
            cvt(unsafe { libc::symlink(target, path) })?;
            Ok(())
        })
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        with_paths(original, path, |original, path| {
            // SAFETY: Both paths are ended.
            cvt(unsafe { libc::linkat(libc::AT_FDCWD, original, libc::AT_FDCWD, path, 0) })?;
            Ok(())
        })
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        match stat_path(to, false) {
            Ok(..) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }

        let source = open_path(from, libc::O_RDONLY, 0)?;
        let stat = stat_fd(&source)?;

        if kind(stat.st_mode) == Kind::Dir {
            return Err(io::ErrorKind::IsADirectory.into());
        }

        let permissions = stat.st_mode & 0o7777;

        // This does not follow a link which is put in its way.
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
        let target = open_path(to, flags, mode(permissions))?;

        if let Err(e) = copy_contents(source, target, permissions) {
            // There is no use for only a part of it.
            _ = self.remove_file(to);
            return Err(e);
        }

        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        with_paths(from, to, |from, to| {
            // SAFETY: Both paths are ended.
            cvt(unsafe { libc::rename(from, to) })?;
            Ok(())
        })
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        exchange(a, b)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        with_path(path, |path| {
            // SAFETY: The path is ended.
            cvt(unsafe { libc::unlink(path) })?;
            Ok(())
        })
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        with_path(path, |path| {
            // SAFETY: The path is ended.
            cvt(unsafe { libc::rmdir(path) })?;
            Ok(())
        })
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        // A link to a directory is removed, not what is in it.
        if kind(stat_path(path, false)?.st_mode) == Kind::Symlink {
            return self.remove_file(path);
        }

        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
        remove_contents(open_path(path, flags, 0)?)?;

        // Like std, which is done if what the path leads to went with what was
        // in it, like `d/e/..` does with `e`.
        match self.remove_dir(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        try_lock(path, libc::O_WRONLY, libc::LOCK_EX)
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        lock(path, libc::O_WRONLY, libc::LOCK_EX)
    }

    // NFS only shares a lock through what is open to read, and a directory is
    // only refused everywhere by what is open to write.
    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        try_lock(path, libc::O_RDWR, libc::LOCK_SH)
    }

    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        lock(path, libc::O_RDWR, libc::LOCK_SH)
    }
}
