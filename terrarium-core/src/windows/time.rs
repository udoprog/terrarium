//! [`SystemTime`], which is a time the way that Windows keeps it.

use core::ops::{Add, AddAssign, Sub, SubAssign};
use core::time::Duration;
use std::time::{SystemTime as StdSystemTime, UNIX_EPOCH};

use crate::{SystemTimeError, unix};

/// How many of what it is counted in there are in a second.
const SECOND: u64 = 10_000_000;

/// How many seconds there are from when Windows counts to the Unix epoch.
const EPOCH: u64 = 11_644_473_600;

/// A time in a filesystem that behaves like one on Windows, which is how many
/// times 100 nanoseconds it is since the start of 1601, like a `FILETIME`. It
/// is the same on every platform.
///
/// [`SystemTime`](crate::SystemTime) is the one for paths.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use terrarium_core::windows::SystemTime;
///
/// let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
/// assert_eq!(time.filetime(), 116_444_736_010_000_000);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SystemTime {
    /// Never more than an [`i64`] can be, which is all that Windows takes.
    filetime: u64,
}

impl SystemTime {
    /// The start of 1970.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::UNIX_EPOCH;
    /// use terrarium_core::windows::SystemTime;
    ///
    /// assert_eq!(SystemTime::from_std(UNIX_EPOCH), Some(SystemTime::UNIX_EPOCH));
    /// ```
    pub const UNIX_EPOCH: Self = Self {
        filetime: EPOCH * SECOND,
    };

    const MIN: Self = Self { filetime: 0 };
    const MAX: Self = Self {
        filetime: i64::MAX.unsigned_abs(),
    };

    /// The time that is this many times 100 nanoseconds after the start of
    /// 1601, which is what is in a `FILETIME`. Windows takes no more than an
    /// [`i64`] can be, and more than that is the last time that there is.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::windows::SystemTime;
    ///
    /// let time = SystemTime::from_filetime(116_444_736_000_000_000);
    /// assert_eq!(time, SystemTime::UNIX_EPOCH);
    /// ```
    #[must_use]
    pub const fn from_filetime(filetime: u64) -> Self {
        if filetime > Self::MAX.filetime {
            return Self::MAX;
        }

        Self { filetime }
    }

    /// How many times 100 nanoseconds it is after the start of 1601, which is
    /// what is in a `FILETIME`.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::windows::SystemTime;
    ///
    /// assert_eq!(SystemTime::from_filetime(5).filetime(), 5);
    /// ```
    #[must_use]
    pub const fn filetime(&self) -> u64 {
        self.filetime
    }

    /// The last time that is not after `time`, or the first that there is.
    #[doc(hidden)]
    #[must_use]
    pub fn from_unix(time: unix::SystemTime) -> Self {
        match time.duration_since(unix::SystemTime::UNIX_EPOCH) {
            Ok(after) => Add::add(Self::UNIX_EPOCH, after),
            Err(before) => {
                let before = before.duration();
                let part = Duration::from_nanos(99);
                Sub::sub(Self::UNIX_EPOCH, before.saturating_add(part))
            }
        }
    }

    /// The same time the way that Unix keeps it, which every one can be.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::{unix, windows};
    ///
    /// let time = windows::SystemTime::from_filetime(0).to_unix();
    /// assert_eq!(time, unix::SystemTime::from_secs(-11_644_473_600));
    /// ```
    #[must_use]
    pub fn to_unix(self) -> unix::SystemTime {
        match self.duration_since(Self::UNIX_EPOCH) {
            Ok(after) => Add::add(unix::SystemTime::UNIX_EPOCH, after),
            Err(before) => Sub::sub(unix::SystemTime::UNIX_EPOCH, before.duration()),
        }
    }

    /// The same time without what is less than 100 nanoseconds, unless it is
    /// before 1601 or too late to be kept, which none on Windows is.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium_core::windows::SystemTime;
    ///
    /// let time = SystemTime::from_std(UNIX_EPOCH + Duration::from_secs(1));
    /// assert_eq!(time, Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1)));
    /// ```
    #[must_use]
    pub fn from_std(time: StdSystemTime) -> Option<Self> {
        match time.duration_since(UNIX_EPOCH) {
            Ok(after) => Self::UNIX_EPOCH.checked_add(after),
            Err(before) => {
                let part = Duration::from_nanos(99);
                Self::UNIX_EPOCH.checked_sub(before.duration().checked_add(part)?)
            }
        }
    }

    /// The same time, unless std can't keep it on the platform that this is
    /// built for, which it can on Unix and Windows.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::UNIX_EPOCH;
    /// use terrarium_core::windows::SystemTime;
    ///
    /// assert_eq!(SystemTime::UNIX_EPOCH.to_std(), Some(UNIX_EPOCH));
    /// ```
    #[must_use]
    pub fn to_std(self) -> Option<StdSystemTime> {
        match self.duration_since(Self::UNIX_EPOCH) {
            Ok(after) => UNIX_EPOCH.checked_add(after),
            Err(before) => UNIX_EPOCH.checked_sub(before.duration()),
        }
    }

    /// How long after `earlier` this is, like
    /// [`std::time::SystemTime::duration_since`].
    ///
    /// # Errors
    ///
    /// If it is before `earlier`, with how long before it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use terrarium_core::windows::SystemTime;
    ///
    /// let (a, b) = (SystemTime::from_filetime(1), SystemTime::from_filetime(3));
    /// assert_eq!(b.duration_since(a), Ok(Duration::from_nanos(200)));
    /// assert_eq!(a.duration_since(b).unwrap_err().duration(), Duration::from_nanos(200));
    /// ```
    pub fn duration_since(&self, earlier: Self) -> Result<Duration, SystemTimeError> {
        let between = self.filetime.abs_diff(earlier.filetime);
        let seconds = Duration::from_secs(between.div_euclid(SECOND));
        let nanos = between.rem_euclid(SECOND).saturating_mul(100);
        let between = seconds.saturating_add(Duration::from_nanos(nanos));

        if *self >= earlier {
            Ok(between)
        } else {
            Err(SystemTimeError::new(between))
        }
    }

    /// The time that is `duration` after this without what is less than 100
    /// nanoseconds of it, if it can be kept.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use terrarium_core::windows::SystemTime;
    ///
    /// let time = SystemTime::UNIX_EPOCH;
    /// assert_eq!(time.checked_add(Duration::from_nanos(99)), Some(time));
    /// assert_eq!(time.checked_add(Duration::MAX), None);
    /// ```
    #[must_use]
    pub fn checked_add(&self, duration: Duration) -> Option<Self> {
        let filetime = self.filetime.checked_add(count(duration)?)?;
        (filetime <= Self::MAX.filetime).then_some(Self { filetime })
    }

    /// The time that is `duration` before this without what is less than 100
    /// nanoseconds of it, if it can be kept.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use terrarium_core::windows::SystemTime;
    ///
    /// let time = SystemTime::from_filetime(0);
    /// assert_eq!(time.checked_sub(Duration::from_nanos(100)), None);
    /// ```
    #[must_use]
    pub fn checked_sub(&self, duration: Duration) -> Option<Self> {
        let filetime = self.filetime.checked_sub(count(duration)?)?;
        Some(Self { filetime })
    }
}

/// How many whole times 100 nanoseconds something takes.
fn count(duration: Duration) -> Option<u64> {
    u64::try_from(duration.as_nanos().div_euclid(100)).ok()
}

/// The last time that can be kept if it would be later than that.
impl Add<Duration> for SystemTime {
    type Output = Self;

    #[inline]
    fn add(self, duration: Duration) -> Self {
        self.checked_add(duration).unwrap_or(Self::MAX)
    }
}

impl AddAssign<Duration> for SystemTime {
    #[inline]
    fn add_assign(&mut self, duration: Duration) {
        *self = Add::add(*self, duration);
    }
}

/// The first time that can be kept if it would be earlier than that.
impl Sub<Duration> for SystemTime {
    type Output = Self;

    #[inline]
    fn sub(self, duration: Duration) -> Self {
        self.checked_sub(duration).unwrap_or(Self::MIN)
    }
}

impl SubAssign<Duration> for SystemTime {
    #[inline]
    fn sub_assign(&mut self, duration: Duration) {
        *self = Sub::sub(*self, duration);
    }
}
