//! Times as [`SystemTime`] and as what the filesystems of either platform
//! keep, which is nanoseconds since the Unix epoch.

use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// When something was, from nanoseconds since the Unix epoch, which every one
/// of them can be.
pub(crate) fn system_time(nanos: i64) -> SystemTime {
    let duration = Duration::from_nanos(nanos.unsigned_abs());

    if nanos < 0 {
        UNIX_EPOCH - duration
    } else {
        UNIX_EPOCH + duration
    }
}

/// How many nanoseconds since the Unix epoch something was, which is
/// [`system_time`] the other way.
///
/// # Errors
///
/// With [`io::ErrorKind::InvalidInput`] if it is too far from the epoch to
/// be counted that way, which is more than about 292 years.
pub(crate) fn nanos(time: SystemTime) -> io::Result<i64> {
    let nanos = match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i128::try_from(after.as_nanos()).ok(),
        Err(before) => i128::try_from(before.duration().as_nanos())
            .ok()
            .map(|nanos| -nanos),
    };

    nanos
        .and_then(|nanos| i64::try_from(nanos).ok())
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}
