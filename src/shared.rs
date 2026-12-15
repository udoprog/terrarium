use std::ffi::OsString;

use std::io::{self, ErrorKind};
use std::path::{Component, Path};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use alloc::borrow::ToOwned;

use core::sync::atomic::{AtomicI64, Ordering};

/// How many symbolic links are followed before assuming that they go around in
/// circles, which is the same as on Linux.
pub(super) const MAX_FOLLOW: usize = 40;

/// The components of a path in reverse.
pub(super) fn parts(path: &Path) -> impl Iterator<Item = OsString> {
    path.components().rev().filter_map(|part| match part {
        Component::Normal(part) => Some(part.to_owned()),
        Component::ParentDir => Some(OsString::from("..")),
        _ => None,
    })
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
