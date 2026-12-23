//! Times as [`SystemTime`] and as what filesystems say, which is nanoseconds
//! since the Unix epoch.

#[cfg(any(unix, windows))]
use std::io;
#[cfg(any(unix, windows))]
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// When something was, from nanoseconds since the Unix epoch, which every one
/// of them can be.
#[cfg(any(unix, windows))]
pub(crate) fn system_time(nanos: i64) -> SystemTime {
    let duration = Duration::from_nanos(nanos.unsigned_abs());

    let time = if nanos < 0 {
        UNIX_EPOCH.checked_sub(duration)
    } else {
        UNIX_EPOCH.checked_add(duration)
    };

    time.unwrap_or(UNIX_EPOCH)
}

/// How many nanoseconds since the Unix epoch something was, which is
/// [`system_time`] the other way.
///
/// # Errors
///
/// With [`io::ErrorKind::InvalidInput`] if it is too far from the epoch to
/// be counted that way, which is more than about 292 years.
#[cfg(any(unix, windows))]
pub(crate) fn nanos(time: SystemTime) -> io::Result<i64> {
    let nanos = match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i128::try_from(after.as_nanos()).ok(),
        Err(before) => i128::try_from(before.duration().as_nanos())
            .ok()
            .and_then(i128::checked_neg),
    };

    nanos
        .and_then(|nanos| i64::try_from(nanos).ok())
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// Which times to set on something, in nanoseconds since the Unix epoch,
/// where those that are not there are left as they are.
#[doc(hidden)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    modified: Option<i64>,
    created: Option<i64>,
}

impl Times {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            modified: None,
            created: None,
        }
    }

    #[must_use]
    pub const fn with_modified(mut self, modified: Option<i64>) -> Self {
        self.modified = modified;
        self
    }

    #[must_use]
    pub const fn with_created(mut self, created: Option<i64>) -> Self {
        self.created = created;
        self
    }

    #[must_use]
    pub const fn modified(&self) -> Option<i64> {
        self.modified
    }

    #[must_use]
    pub const fn created(&self) -> Option<i64> {
        self.created
    }
}
