use std::io::{self, ErrorKind};
use std::sync::{Mutex, MutexGuard, PoisonError};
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

/// The time in nanoseconds since the Unix epoch.
///
/// Always moves forward, since `SystemTime::now` only has microsecond
/// resolution on macOS and consecutive in-memory operations can otherwise share
/// a timestamp.
pub(super) fn now() -> i64 {
    static LAST: AtomicI64 = AtomicI64::new(0);

    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| i64::try_from(time.as_nanos()).ok())
        .unwrap_or_default();

    let mut last = LAST.load(Ordering::Relaxed);

    loop {
        let next = time.max(last.saturating_add(1));

        match LAST.compare_exchange_weak(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(current) => last = current,
        }
    }
}

/// The permission bits that things get in memory, which are those that a
/// process whose umask is `0o022` gets.
#[cfg(unix)]
pub(super) mod mode {
    /// What can be set.
    pub(crate) const BITS: u32 = 0o7777;
    /// What is taken away from what a directory is made with.
    pub(crate) const UMASK: u32 = 0o022;
    pub(crate) const FILE: u32 = 0o644;
    pub(crate) const EXECUTABLE: u32 = 0o755;
    pub(crate) const PRIVATE: u32 = 0o600;
    pub(crate) const DIR: u32 = 0o755;
    pub(crate) const LINK: u32 = 0o777;

    /// Whether its owner is allowed to execute it.
    pub(crate) const fn executable(mode: u32) -> bool {
        mode & 0o100 != 0
    }

    /// What a directory made with `mode` gets.
    pub(crate) const fn dir(mode: u32) -> u32 {
        mode & 0o1777 & !UMASK
    }

    /// The same, which its owner, and those who can read it, are allowed to
    /// execute or not.
    pub(crate) const fn set_executable(mode: u32, executable: bool) -> u32 {
        if executable {
            mode | 0o100 | ((mode & 0o044) >> 2)
        } else {
            mode & !0o111
        }
    }
}
