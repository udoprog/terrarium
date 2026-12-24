//! Times, which are kept as what they are on Unix by the filesystems of either
//! platform, and which of them to set.

use std::io;
#[cfg(any(unix, windows))]
use std::time::SystemTime as StdSystemTime;

use terrarium_core::backend;

use crate::{unix, windows};

/// A time the way that the filesystems of either platform keep it, which can
/// be every one that there is on Windows as well.
pub(crate) use crate::unix::SystemTime as Time;

/// The same time for std, which fails with [`io::ErrorKind::InvalidInput`] if
/// it can't keep it on the platform that this is built for.
#[cfg(any(unix, windows))]
pub(crate) fn to_std(time: Time) -> io::Result<StdSystemTime> {
    time.to_std()
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// A time in seconds since the Unix epoch, to be shown.
#[cfg(any(feature = "memory", feature = "staged"))]
pub(crate) fn seconds(time: Time) -> impl core::fmt::Display {
    let (sign, since) = match time.duration_since(Time::UNIX_EPOCH) {
        Ok(after) => ("", after),
        Err(before) => ("-", before.duration()),
    };

    core::fmt::from_fn(move |f| {
        write!(f, "{sign}{}", since.as_secs())?;

        match since.subsec_nanos() {
            0 => Ok(()),
            nanos => write!(f, ".{nanos:09}"),
        }
    })
}

/// Which times to set on something, where those that are not there are left as
/// they are.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Times {
    pub(crate) modified: Option<Time>,
    pub(crate) created: Option<Time>,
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
    pub(crate) fn other_than(self, modified: Time, created: Option<Time>) -> Self {
        Self {
            modified: self.modified.filter(|time| *time != modified),
            created: self.created.filter(|time| Some(*time) != created),
        }
    }

    /// The same, as what Windows keeps, which fails for what it can't. The
    /// first time that it has is taken to mean that a time is not to be
    /// changed, so that can't be set either.
    #[cfg(any(feature = "memory", feature = "staged"))]
    pub(crate) fn for_windows(self) -> io::Result<Self> {
        let round = |time: Time| {
            let kept = windows::SystemTime::from_unix(time);

            // Less is left out than what it can't tell apart.
            let near = time
                .duration_since(kept.to_unix())
                .is_ok_and(|rest| rest.as_nanos() < 100);

            if near && kept.filetime() > 0 {
                Ok(kept.to_unix())
            } else {
                Err(io::Error::from(io::ErrorKind::InvalidInput))
            }
        };

        Ok(Self {
            modified: self.modified.map(round).transpose()?,
            created: self.created.map(round).transpose()?,
        })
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
