use std::io::{self, ErrorKind};
use std::sync::{Mutex, MutexGuard, PoisonError};
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
use std::time::{SystemTime, UNIX_EPOCH};

use core::sync::atomic::{AtomicI64, Ordering};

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

/// The time in nanoseconds since the Unix epoch.
///
/// Always moves forward, since `SystemTime::now` only has microsecond
/// resolution on macOS and consecutive in-memory operations can otherwise share
/// a timestamp.
pub(super) fn now() -> i64 {
    static LAST: AtomicI64 = AtomicI64::new(0);

    let time = clock();
    let mut last = LAST.load(Ordering::Relaxed);

    loop {
        let next = time.max(last.saturating_add(1));

        match LAST.compare_exchange_weak(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(current) => last = current,
        }
    }
}

#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
fn clock() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| i64::try_from(time.as_nanos()).ok())
        .unwrap_or_default()
}

/// There is no clock to read on `wasm32-unknown-unknown`, where
/// `SystemTime::now` panics, so time there starts at the Unix epoch and only
/// moves forward by a nanosecond with each change.
#[cfg(all(target_family = "wasm", target_os = "unknown"))]
fn clock() -> i64 {
    0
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
