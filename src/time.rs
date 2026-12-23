//! Times as [`SystemTime`] and as what the filesystems of either platform
//! keep, which is nanoseconds since the Unix epoch.

use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use terrarium_core::backend;

use crate::{unix, windows};

/// When something was, from nanoseconds since the Unix epoch, which every one
/// of them can be.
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
#[cfg(any(feature = "memory", feature = "staged"))]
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
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Times {
    pub(crate) modified: Option<i64>,
    pub(crate) created: Option<i64>,
}

impl Times {
    /// Whether there is nothing to set.
    #[cfg(any(feature = "memory", feature = "staged"))]
    pub(crate) const fn is_empty(&self) -> bool {
        self.modified.is_none() && self.created.is_none()
    }

    /// These, with those of `other` where it has them.
    #[cfg(any(feature = "memory", feature = "staged"))]
    pub(crate) fn and(self, other: Self) -> Self {
        Self {
            modified: other.modified.or(self.modified),
            created: other.created.or(self.created),
        }
    }

    /// Only those that are not already what `modified` and `created` are.
    #[cfg(feature = "staged")]
    pub(crate) fn other_than(self, modified: i64, created: Option<i64>) -> Self {
        Self {
            modified: self.modified.filter(|time| *time != modified),
            created: self.created.filter(|time| Some(*time) != created),
        }
    }

    /// The same, in steps of 100 nanoseconds, which is what Windows keeps.
    #[cfg(any(feature = "memory", feature = "staged"))]
    pub(crate) fn rounded(self) -> Self {
        let round = |time: i64| time.div_euclid(100).saturating_mul(100);

        Self {
            modified: self.modified.map(round),
            created: self.created.map(round),
        }
    }
}

impl From<backend::Times> for Times {
    fn from(times: backend::Times) -> Self {
        Self {
            modified: times.modified(),
            created: times.created(),
        }
    }
}

impl From<Times> for backend::Times {
    fn from(times: Times) -> Self {
        Self::new()
            .with_modified(times.modified)
            .with_created(times.created)
    }
}

impl TryFrom<unix::FileTimes> for Times {
    type Error = io::Error;

    /// Fails if it asks for more than there is in this.
    fn try_from(times: unix::FileTimes) -> io::Result<Self> {
        times.check()?;
        Ok(Self::from(times.times()))
    }
}

impl From<Times> for unix::FileTimes {
    fn from(times: Times) -> Self {
        Self::from_times(times.into())
    }
}

impl TryFrom<windows::FileTimes> for Times {
    type Error = io::Error;

    /// Fails if it asks for more than there is in this.
    fn try_from(times: windows::FileTimes) -> io::Result<Self> {
        times.check()?;
        Ok(Self::from(times.times()))
    }
}

impl From<Times> for windows::FileTimes {
    fn from(times: Times) -> Self {
        Self::from_times(times.into())
    }
}
