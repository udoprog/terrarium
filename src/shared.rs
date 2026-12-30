use std::io::{self, ErrorKind};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// How many symbolic links are followed before assuming that they go around in
/// circles, which is the same as on Linux.
pub(super) const MAX_FOLLOW: usize = 40;

/// Which platform a filesystem behaves like, which does not have to be the one
/// that this is built for.
#[derive(Clone, Copy)]
pub(super) enum Platform {
    Unix,
    Windows,
}

pub(super) fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn error<T>(kind: ErrorKind) -> io::Result<T> {
    Err(kind.into())
}

/// That symbolic links go around in circles, which std only says of errors
/// from the operating system, so it is said with what the one that this is
/// built for calls it. It is the same on every platform.
pub(super) fn filesystem_loop() -> io::Error {
    #[cfg(unix)]
    return io::Error::from_raw_os_error(libc::ELOOP);

    #[cfg(windows)]
    return io::Error::from_raw_os_error(
        windows_sys::Win32::Foundation::ERROR_CANT_RESOLVE_FILENAME.cast_signed(),
    );

    #[cfg(not(any(unix, windows)))]
    return io::Error::other("too many levels of symbolic links");
}

/// That a user has no quota, which std has no kind for. It is only what the
/// operating system calls it on Unix, since what Windows has is something else.
#[cfg(feature = "memory")]
pub(super) fn no_quota() -> io::Error {
    #[cfg(unix)]
    return io::Error::from_raw_os_error(libc::ESRCH);

    #[cfg(not(unix))]
    return io::Error::other("the user has no quota");
}

/// That a filesystem can't have quotas, which is
/// [`ErrorKind::Unsupported`] on every platform.
#[cfg(feature = "memory")]
pub(super) fn no_quotas() -> io::Error {
    #[cfg(unix)]
    return io::Error::from_raw_os_error(libc::ENOSYS);

    #[cfg(not(unix))]
    return ErrorKind::Unsupported.into();
}

/// The permission bits that things get in memory, which are those that a
/// process whose umask is `0o022` gets.
pub(super) mod mode {
    /// What can be set.
    pub(crate) const BITS: u32 = 0o7777;
    /// What is taken away from the permission bits that something is made
    /// with.
    pub(crate) const UMASK: u32 = 0o022;
    /// What `0o666` less the umask gives.
    pub(crate) const FILE: u32 = 0o644;

    /// What a directory made with `mode` gets.
    pub(crate) const fn dir(mode: u32) -> u32 {
        mode & 0o1777 & !UMASK
    }
    /// What `0o777` less the umask gives.
    pub(crate) const DIR: u32 = 0o755;
    pub(crate) const LINK: u32 = 0o777;
}
