//! [`SystemTime`], which is a time the way that Unix keeps it.

use core::ops::{Add, AddAssign, Sub, SubAssign};
use core::time::Duration;
use std::time::{SystemTime as StdSystemTime, UNIX_EPOCH};

use crate::SystemTimeError;

const NANOS: u32 = 1_000_000_000;

/// A time in a filesystem that behaves like one on Unix, which is seconds and
/// nanoseconds since the Unix epoch like a `timespec`. It is the same on every
/// platform, unlike [`std::time::SystemTime`] which keeps less on some.
///
/// [`SystemTime`](crate::SystemTime) is the one for paths.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use terrarium_core::unix::SystemTime;
///
/// let time = SystemTime::from_secs(1_000_000_000) + Duration::from_nanos(5);
/// assert_eq!(time.secs(), 1_000_000_000);
/// assert_eq!(time.subsec_nanos(), 5);
/// assert!(time > SystemTime::UNIX_EPOCH);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SystemTime {
    seconds: i64,
    /// Always less than a second, and forward from `seconds` even if that is
    /// before the epoch.
    nanos: u32,
}

impl SystemTime {
    /// The start of 1970, which is what the others are counted from.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::unix::SystemTime;
    ///
    /// assert_eq!(SystemTime::UNIX_EPOCH, SystemTime::from_secs(0));
    /// ```
    pub const UNIX_EPOCH: Self = Self::from_secs(0);

    const MIN: Self = Self::from_secs(i64::MIN);
    const MAX: Self = Self {
        seconds: i64::MAX,
        nanos: NANOS - 1,
    };

    /// The time that is this many seconds after the Unix epoch, or before it if
    /// it is negative. Add a [`Duration`] for one between two seconds.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::unix::SystemTime;
    ///
    /// assert!(SystemTime::from_secs(-1) < SystemTime::UNIX_EPOCH);
    /// ```
    #[must_use]
    pub const fn from_secs(seconds: i64) -> Self {
        Self { seconds, nanos: 0 }
    }

    /// From one with nanoseconds that go on from the seconds, which are taken
    /// for as many as there can be if there are more.
    #[doc(hidden)]
    #[must_use]
    pub const fn from_timespec(seconds: i64, nanos: u32) -> Self {
        let nanos = if nanos < NANOS { nanos } else { NANOS - 1 };
        Self { seconds, nanos }
    }

    /// The whole seconds since the Unix epoch, which is negative before it.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use terrarium_core::unix::SystemTime;
    ///
    /// let time = SystemTime::UNIX_EPOCH - Duration::from_millis(500);
    /// assert_eq!(time.secs(), -1);
    /// ```
    #[must_use]
    pub const fn secs(&self) -> i64 {
        self.seconds
    }

    /// The nanoseconds after [`Self::secs`], from 0 to 999 999 999.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use terrarium_core::unix::SystemTime;
    ///
    /// let time = SystemTime::UNIX_EPOCH - Duration::from_millis(500);
    /// assert_eq!(time.subsec_nanos(), 500_000_000);
    /// ```
    #[must_use]
    pub const fn subsec_nanos(&self) -> u32 {
        self.nanos
    }

    /// The same time, unless it is further from the Unix epoch than can be
    /// kept, which none on Unix or Windows is.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::UNIX_EPOCH;
    /// use terrarium_core::unix::SystemTime;
    ///
    /// assert_eq!(SystemTime::from_std(UNIX_EPOCH), Some(SystemTime::UNIX_EPOCH));
    /// ```
    #[must_use]
    pub fn from_std(time: StdSystemTime) -> Option<Self> {
        match time.duration_since(UNIX_EPOCH) {
            Ok(after) => Self::UNIX_EPOCH.checked_add(after),
            Err(before) => Self::UNIX_EPOCH.checked_sub(before.duration()),
        }
    }

    /// The same time, unless std can't keep it on the platform that this is
    /// built for. On Windows that is one before 1601, and what is less than
    /// 100 nanoseconds is left out.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium_core::unix::SystemTime;
    ///
    /// let time = SystemTime::from_secs(60).to_std();
    /// assert_eq!(time, Some(UNIX_EPOCH + Duration::from_secs(60)));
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
    /// use terrarium_core::unix::SystemTime;
    ///
    /// let (a, b) = (SystemTime::from_secs(1), SystemTime::from_secs(3));
    /// assert_eq!(b.duration_since(a), Ok(Duration::from_secs(2)));
    /// assert_eq!(a.duration_since(b).unwrap_err().duration(), Duration::from_secs(2));
    /// ```
    pub fn duration_since(&self, earlier: Self) -> Result<Duration, SystemTimeError> {
        /// How long is between two times that are in order.
        fn between(from: SystemTime, to: SystemTime) -> Duration {
            let seconds = Duration::from_secs(to.seconds.abs_diff(from.seconds));
            let to = seconds.saturating_add(Duration::from_nanos(to.nanos.into()));
            to.saturating_sub(Duration::from_nanos(from.nanos.into()))
        }

        if *self >= earlier {
            Ok(between(earlier, *self))
        } else {
            Err(SystemTimeError::new(between(*self, earlier)))
        }
    }

    /// The time that is `duration` after this, if it can be kept.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use terrarium_core::unix::SystemTime;
    ///
    /// let time = SystemTime::from_secs(i64::MAX);
    /// assert!(time.checked_add(Duration::from_nanos(1)).is_some());
    /// assert_eq!(time.checked_add(Duration::from_secs(1)), None);
    /// ```
    #[must_use]
    pub fn checked_add(&self, duration: Duration) -> Option<Self> {
        let seconds = self.seconds.checked_add_unsigned(duration.as_secs())?;
        let nanos = self.nanos.checked_add(duration.subsec_nanos())?;

        Some(match nanos.checked_sub(NANOS) {
            Some(nanos) => Self {
                seconds: seconds.checked_add(1)?,
                nanos,
            },
            None => Self { seconds, nanos },
        })
    }

    /// The time that is `duration` before this, if it can be kept.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use terrarium_core::unix::SystemTime;
    ///
    /// let time = SystemTime::from_secs(i64::MIN);
    /// assert_eq!(time.checked_sub(Duration::from_nanos(1)), None);
    /// ```
    #[must_use]
    pub fn checked_sub(&self, duration: Duration) -> Option<Self> {
        let seconds = self.seconds.checked_sub_unsigned(duration.as_secs())?;

        Some(match self.nanos.checked_sub(duration.subsec_nanos()) {
            Some(nanos) => Self { seconds, nanos },
            None => Self {
                seconds: seconds.checked_sub(1)?,
                nanos: self
                    .nanos
                    .checked_add(NANOS)?
                    .checked_sub(duration.subsec_nanos())?,
            },
        })
    }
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
