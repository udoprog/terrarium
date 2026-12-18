//! [`RealFs`], which is given paths as the bytes that they are on Unix.
//!
//! These are given to the C library as they are: a path is only copied to the
//! stack to put the NUL after it that the C library wants, or to the heap when
//! it is too long for that.

use core::ffi::{CStr, c_char, c_int, c_uint};
use core::mem::MaybeUninit;
use core::ptr::{self, NonNull};

use std::ffi::CString;
use std::fs::File as StdFile;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::Capabilities;
use crate::unix;
use crate::unix::file_type::RawKind;
use crate::{File, FileId, Kind, Lock};

// Where the C library has both, these are the ones which are not limited to
// 32 bits, which is what std uses too.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
use libc::{fstat, fstatat, lstat, open, openat, readdir, stat};
#[cfg(all(target_os = "linux", target_env = "gnu"))]
use libc::{
    fstat64 as fstat, fstatat64 as fstatat, lstat64 as lstat, open64 as open, openat64 as openat,
    readdir64 as readdir, stat64 as stat,
};

/// The filesystem of the operating system on Unix, which is given paths as
/// bytes. [`RealFs`] is this one on Unix, with paths.
///
/// [`RealFs`]: crate::RealFs
///
/// # Examples
///
/// ```
/// use std::os::unix::ffi::OsStrExt;
/// use terrarium::Kind;
/// use terrarium::unix::{self, Filesystem};
///
/// let dir = tempfile::tempdir()?;
/// let mut path = dir.path().as_os_str().as_bytes().to_vec();
/// path.extend_from_slice(b"/dir");
///
/// let fs = unix::RealFs;
/// fs.create_dir_all(&path)?;
/// assert_eq!(fs.metadata(&path)?.kind(), Kind::Dir);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct RealFs;

/// The longest path which is ended on the stack, with what ends it.
const STACK: usize = 512;

/// Call `f` with the path ended by a NUL, which is what the C library wants.
fn with_path<T>(path: &[u8], f: impl FnOnce(*const c_char) -> io::Result<T>) -> io::Result<T> {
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
    a: &[u8],
    b: &[u8],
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
    unix::FileType(match mode & libc::S_IFMT {
        libc::S_IFLNK => RawKind::Symlink,
        libc::S_IFDIR => RawKind::Dir,
        libc::S_IFREG => RawKind::File,
        libc::S_IFBLK => RawKind::BlockDevice,
        libc::S_IFCHR => RawKind::CharDevice,
        libc::S_IFIFO => RawKind::Fifo,
        libc::S_IFSOCK => RawKind::Socket,
        _ => RawKind::Other,
    })
}

/// A time from nanoseconds since the Unix epoch.
#[allow(
    clippy::useless_conversion,
    reason = "what these are differs between platforms"
)]
fn timespec(nanos: i64) -> io::Result<libc::timespec> {
    // SAFETY: It is all integers, for which zero is a value, along with
    // padding on some platforms.
    let mut out = unsafe { core::mem::zeroed::<libc::timespec>() };
    let invalid = |_| io::Error::from(io::ErrorKind::InvalidInput);
    out.tv_sec = nanos
        .div_euclid(1_000_000_000)
        .try_into()
        .map_err(invalid)?;
    out.tv_nsec = nanos
        .rem_euclid(1_000_000_000)
        .try_into()
        .map_err(invalid)?;
    Ok(out)
}

/// Set the times of what is at a path, which is followed if it is a symbolic
/// link and `follow` says so.
fn set_times(path: &[u8], times: crate::time::Times, follow: bool) -> io::Result<()> {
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
fn set_created(path: &[u8], times: crate::time::Times, follow: bool) -> io::Result<()> {
    use std::ffi::OsStr;
    use std::os::darwin::fs::FileTimesExt;
    use std::os::unix::ffi::OsStrExt;

    let mut out = std::fs::FileTimes::new();

    if let Some(modified) = times.modified {
        out = out.set_modified(crate::time::system_time(modified));
    }

    if let Some(created) = times.created {
        out = out.set_created(crate::time::system_time(created));
    }

    let path = std::path::Path::new(OsStr::from_bytes(path));

    if follow {
        std::fs::set_times(path, out)
    } else {
        std::fs::set_times_nofollow(path, out)
    }
}

/// When something was created can't be set elsewhere.
#[cfg(not(target_vendor = "apple"))]
fn set_created(_: &[u8], _: crate::time::Times, _: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// A time that is left as it is.
fn omitted() -> libc::timespec {
    // SAFETY: As in `timespec`.
    let mut out = unsafe { core::mem::zeroed::<libc::timespec>() };
    out.tv_nsec = libc::UTIME_OMIT;
    out
}

/// Nanoseconds since the Unix epoch.
fn nanos(seconds: i64, nanos: i64) -> i64 {
    seconds.saturating_mul(1_000_000_000).saturating_add(nanos)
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
        nanos(stat.st_ctime as i64, stat.st_ctime_nsec as i64),
        nanos(stat.st_mtime as i64, stat.st_mtime_nsec as i64),
    );

    #[cfg(target_os = "netbsd")]
    let (changed, modified) = (
        nanos(stat.st_ctime as i64, stat.st_ctimensec as i64),
        nanos(stat.st_mtime as i64, stat.st_mtimensec as i64),
    );

    #[cfg(any(target_vendor = "apple", target_os = "freebsd", target_os = "openbsd"))]
    let created = Some(nanos(
        stat.st_birthtime as i64,
        stat.st_birthtime_nsec as i64,
    ));

    #[cfg(target_os = "netbsd")]
    let created = Some(nanos(
        stat.st_birthtime as i64,
        stat.st_birthtimensec as i64,
    ));

    // Linux only says when something was created through `statx`.
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    let created = None;

    unix::Metadata {
        kind: kind(stat.st_mode),
        len: stat.st_size as u64,
        mode: (stat.st_mode & 0o7777) as u32,
        changed,
        modified,
        created,
        id: FileId::new(stat.st_dev as u64, stat.st_ino as u64),
    }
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
    use crate::unix;

    use super::{cvt, kind, nanos};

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
        let time = |t: libc::statx_timestamp| nanos(t.tv_sec, i64::from(t.tv_nsec));
        let mode = libc::mode_t::from(out.stx_mode);
        let dev = libc::makedev(out.stx_dev_major, out.stx_dev_minor);

        unix::Metadata {
            kind: kind(mode),
            len: out.stx_size,
            mode: u32::from(out.stx_mode) & 0o7777,
            changed: time(out.stx_ctime),
            modified: time(out.stx_mtime),
            created: (out.stx_mask & libc::STATX_BTIME != 0).then(|| time(out.stx_btime)),
            id: FileId::new(dev as u64, out.stx_ino),
        }
    }
}

/// What a call which fills in a `stat` filled in.
fn stat_with(f: impl FnOnce(*mut stat) -> c_int) -> io::Result<stat> {
    let mut out = MaybeUninit::<stat>::uninit();
    cvt(f(out.as_mut_ptr()))?;
    // SAFETY: It succeeded, so it was written to.
    Ok(unsafe { out.assume_init() })
}

fn stat_path(path: &[u8], follow: bool) -> io::Result<stat> {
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
fn path_metadata(path: &[u8], follow: bool) -> io::Result<unix::Metadata> {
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

/// Open a path with the given flags, and the mode which it is created with if
/// it is.
fn open_path(path: &[u8], flags: c_int, mode: c_uint) -> io::Result<OwnedFd> {
    with_path(path, |path| {
        // SAFETY: The path is ended.
        let fd = cvt_r(|| unsafe { open(path, flags | libc::O_CLOEXEC, mode) })?;
        // SAFETY: It was just opened, and nothing else has it.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    })
}

fn create(path: &[u8], mode: c_uint) -> io::Result<File> {
    let fd = open_path(path, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, mode)?;
    Ok(File::from_std(StdFile::from(fd)))
}

fn lock_file(path: &[u8]) -> io::Result<OwnedFd> {
    open_path(path, libc::O_WRONLY | libc::O_CREAT, 0o666)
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
struct Dir(NonNull<libc::DIR>);

// SAFETY: The directory owns its stream, has no thread affinity, and only
// advances it through an exclusive reference. Shared access only reads its fd.
unsafe impl Send for Dir {}
unsafe impl Sync for Dir {}

/// A directory stream that is read as entries are asked for, which is closed
/// once it has ended or failed to be read.
struct ReadDir(Option<Dir>);

impl Iterator for ReadDir {
    type Item = io::Result<(Box<[u8]>, unix::FileType)>;

    fn next(&mut self) -> Option<Self::Item> {
        let dir = self.0.as_mut()?;
        let fd = dir.fd();

        let entry = match dir.next() {
            Ok(Some(entry)) => entry_type(fd, &entry)
                .map(|file_type| (Box::from(entry.name.to_bytes()), file_type)),
            // Reading on after the stream failed could fail the same way for
            // ever, which is why it ends like std does.
            Ok(None) => {
                self.0 = None;
                return None;
            }
            Err(error) => {
                self.0 = None;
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
    fn open(path: &[u8]) -> io::Result<Self> {
        with_path(path, |path| {
            // SAFETY: The path is ended.
            let dir = unsafe { libc::opendir(path) };
            NonNull::new(dir)
                .map(Self)
                .ok_or_else(io::Error::last_os_error)
        })
    }

    fn from_fd(fd: OwnedFd) -> io::Result<Self> {
        // SAFETY: The descriptor is open, and is only closed by the directory
        // from now on if this succeeds.
        let dir = unsafe { libc::fdopendir(fd.as_raw_fd()) };
        let dir = NonNull::new(dir).ok_or_else(io::Error::last_os_error)?;
        _ = fd.into_raw_fd();
        Ok(Self(dir))
    }

    fn fd(&self) -> RawFd {
        // SAFETY: The directory is open.
        unsafe { libc::dirfd(self.0.as_ptr()) }
    }

    /// What is next in the directory, other than `.` and `..`.
    fn next(&mut self) -> io::Result<Option<Entry<'_>>> {
        loop {
            let cleared = clear_errno();

            // SAFETY: The directory is open, and only this reads from it.
            let entry = unsafe { readdir(self.0.as_ptr()) };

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
        unsafe { libc::closedir(self.0.as_ptr()) };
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
            return Ok(unix::FileType(match ty {
                libc::DT_LNK => RawKind::Symlink,
                libc::DT_DIR => RawKind::Dir,
                libc::DT_REG => RawKind::File,
                libc::DT_BLK => RawKind::BlockDevice,
                libc::DT_CHR => RawKind::CharDevice,
                libc::DT_FIFO => RawKind::Fifo,
                libc::DT_SOCK => RawKind::Socket,
                _ => RawKind::Other,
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

fn mkdir(path: &[u8], mode: libc::mode_t) -> io::Result<()> {
    with_path(path, |path| {
        // SAFETY: The path is ended.
        cvt(unsafe { libc::mkdir(path, mode) })?;
        Ok(())
    })
}

fn is_dir(path: &[u8]) -> bool {
    stat_path(path, true).is_ok_and(|stat| kind(stat.st_mode) == Kind::Dir)
}

/// The directory that a path is in, which is the empty path if it is relative
/// and has one name, and nothing for the root.
fn parent(path: &[u8]) -> Option<&[u8]> {
    let trimmed = trim_slashes(path);
    let at = trimmed.iter().rposition(|&b| b == b'/');

    match at {
        Some(at) => {
            let parent = trim_slashes(trimmed.get(..at)?);

            if parent.is_empty() {
                path.get(..1)
            } else {
                Some(parent)
            }
        }
        None if trimmed.is_empty() => None,
        None => Some(&[]),
    }
}

fn trim_slashes(path: &[u8]) -> &[u8] {
    let len = path.iter().rposition(|&b| b != b'/').map_or(0, |at| at + 1);
    path.get(..len).unwrap_or_default()
}

fn create_dir_all(path: &[u8], mode: libc::mode_t) -> io::Result<()> {
    if path.is_empty() {
        return Ok(());
    }

    match mkdir(path, mode) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) if is_dir(path) => return Ok(()),
        Err(e) => return Err(e),
    }

    match parent(path) {
        Some(parent) => create_dir_all(parent, mode)?,
        None => return Err(io::Error::other("failed to create whole tree")),
    }

    match mkdir(path, mode) {
        Ok(()) => Ok(()),
        Err(_) if is_dir(path) => Ok(()),
        Err(e) => Err(e),
    }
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

#[cfg(any(target_os = "linux", target_os = "android"))]
fn exchange(a: &[u8], b: &[u8]) -> io::Result<()> {
    with_paths(a, b, |a, b| {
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

        cvt(result).map_err(unsupported)?;
        Ok(())
    })
}

#[cfg(target_vendor = "apple")]
fn exchange(a: &[u8], b: &[u8]) -> io::Result<()> {
    with_paths(a, b, |a, b| {
        // SAFETY: Both paths are ended.
        cvt(unsafe { libc::renamex_np(a, b, libc::RENAME_SWAP) }).map_err(unsupported)?;
        Ok(())
    })
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn exchange(_: &[u8], _: &[u8]) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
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
fn capabilities(path: &[u8]) -> io::Result<Capabilities> {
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
fn capabilities(_: &[u8]) -> io::Result<Capabilities> {
    Ok(Capabilities::NONE)
}

/// How macOS treats what platforms differ on, where the filesystem at the
/// root ignores case as APFS and HFS+ do unless they are made not to.
#[cfg(all(target_vendor = "apple", feature = "staged"))]
fn rules() -> crate::unix::memory::Rules {
    // SAFETY: the path is a C string.
    let sensitive = unsafe { libc::pathconf(c"/".as_ptr(), libc::_PC_CASE_SENSITIVE) };

    crate::unix::memory::Rules {
        case_sensitive: sensitive != 0,
        ..crate::unix::memory::Rules::APFS
    }
}

/// Elsewhere it is how Linux does.
#[cfg(all(not(target_vendor = "apple"), feature = "staged"))]
fn rules() -> crate::unix::memory::Rules {
    crate::unix::memory::Rules::default()
}

/// What the last name of a path is called in its directory.
fn file_name(path: &[u8]) -> io::Result<Vec<u8>> {
    let end = path
        .iter()
        .rposition(|byte| *byte != b'/')
        .map_or(0, |at| at.saturating_add(1));
    let path = path.get(..end).unwrap_or_default();
    let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or_default();

    if matches!(name, b"" | b"." | b"..") {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    let name = name.to_vec();
    stat_path(path, false)?;
    stored_name(path, name)
}

/// What a name is stored as, which on macOS can differ by case from how it was
/// looked up.
#[cfg(target_vendor = "apple")]
fn stored_name(path: &[u8], _: Vec<u8>) -> io::Result<Vec<u8>> {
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
fn stored_name(_: &[u8], name: Vec<u8>) -> io::Result<Vec<u8>> {
    Ok(name)
}

impl crate::unix::filesystem::sealed::Sealed for RealFs {
    #[cfg(feature = "staged")]
    fn rules(&self) -> crate::unix::memory::Rules {
        rules()
    }
}

impl crate::unix::filesystem::Dispatch for RealFs {
    fn current_dir(&self) -> io::Result<Vec<u8>> {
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
    }

    fn set_current_dir(&self, path: &[u8]) -> io::Result<()> {
        with_path(path, |path| {
            // SAFETY: The path is ended.
            cvt(unsafe { libc::chdir(path) })?;
            Ok(())
        })
    }

    fn metadata(&self, path: &[u8]) -> io::Result<unix::Metadata> {
        path_metadata(path, true)
    }

    fn symlink_metadata(&self, path: &[u8]) -> io::Result<unix::Metadata> {
        path_metadata(path, false)
    }

    fn file_name(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        file_name(path)
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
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
    }

    fn canonicalize(&self, path: &[u8]) -> io::Result<Vec<u8>> {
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
            Ok(bytes)
        })
    }

    fn read_dir(&self, path: &[u8]) -> io::Result<unix::ReadDir> {
        let entries = ReadDir(Some(Dir::open(path)?));
        Ok(unix::ReadDir::new(
            path,
            entries,
            crate::unix::read_dir::By(Self),
        ))
    }

    fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities> {
        capabilities(path)
    }

    fn create_dir_all(&self, path: &[u8]) -> io::Result<()> {
        create_dir_all(path, 0o777)
    }

    fn create_dir_with(&self, path: &[u8], builder: &unix::DirBuilder) -> io::Result<()> {
        let mode = permissions(builder.mode)?;

        if builder.recursive {
            create_dir_all(path, mode)
        } else {
            mkdir(path, mode)
        }
    }

    fn set_mode(&self, path: &[u8], mode: u32) -> io::Result<()> {
        let mode = permissions(mode)?;

        with_path(path, |path| {
            // SAFETY: The path is ended.
            cvt_r(|| unsafe { libc::chmod(path, mode) })?;
            Ok(())
        })
    }

    fn set_times(&self, path: &[u8], times: unix::FileTimes) -> io::Result<()> {
        set_times(path, times.0, true)
    }

    fn set_times_nofollow(&self, path: &[u8], times: unix::FileTimes) -> io::Result<()> {
        set_times(path, times.0, false)
    }

    fn open(&self, path: &[u8]) -> io::Result<File> {
        let fd = open_path(path, libc::O_RDONLY, 0)?;
        Ok(File::from_std(StdFile::from(fd)))
    }

    fn open_with(&self, path: &[u8], options: &unix::OpenOptions) -> io::Result<File> {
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

        let fd = open_path(path, flags, mode(permissions(options.mode)?))?;
        Ok(File::from_std(StdFile::from(fd)))
    }

    fn create(&self, path: &[u8]) -> io::Result<File> {
        create(path, 0o666)
    }

    fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()> {
        with_paths(target, path, |target, path| {
            // SAFETY: Both paths are ended.
            cvt(unsafe { libc::symlink(target, path) })?;
            Ok(())
        })
    }

    fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()> {
        with_paths(original, path, |original, path| {
            // SAFETY: Both paths are ended.
            cvt(unsafe { libc::linkat(libc::AT_FDCWD, original, libc::AT_FDCWD, path, 0) })?;
            Ok(())
        })
    }

    fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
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

    fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        with_paths(from, to, |from, to| {
            // SAFETY: Both paths are ended.
            cvt(unsafe { libc::rename(from, to) })?;
            Ok(())
        })
    }

    fn exchange(&self, a: &[u8], b: &[u8]) -> io::Result<()> {
        exchange(a, b)
    }

    fn remove_file(&self, path: &[u8]) -> io::Result<()> {
        with_path(path, |path| {
            // SAFETY: The path is ended.
            cvt(unsafe { libc::unlink(path) })?;
            Ok(())
        })
    }

    fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
        with_path(path, |path| {
            // SAFETY: The path is ended.
            cvt(unsafe { libc::rmdir(path) })?;
            Ok(())
        })
    }

    fn remove_dir_all(&self, path: &[u8]) -> io::Result<()> {
        // A link to a directory is removed, not what is in it.
        if kind(stat_path(path, false)?.st_mode) == Kind::Symlink {
            return self.remove_file(path);
        }

        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
        remove_contents(open_path(path, flags, 0)?)?;
        self.remove_dir(path)
    }

    fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>> {
        let fd = lock_file(path)?;

        // SAFETY: The descriptor is open.
        match cvt_r(|| unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }) {
            Ok(..) => Ok(Some(Lock::new(StdFile::from(fd)))),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn lock(&self, path: &[u8]) -> io::Result<Lock> {
        let fd = lock_file(path)?;
        // SAFETY: The descriptor is open.
        cvt_r(|| unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_EX) })?;
        Ok(Lock::new(StdFile::from(fd)))
    }
}
