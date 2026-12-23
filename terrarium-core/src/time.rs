//! [`SystemTime`], which is a time on the platform that this is built for,
//! and which times to set on something. Each platform has its own in its
//! module, [`unix::SystemTime`] and [`windows::SystemTime`].
//!
//! [`windows::SystemTime`]: crate::windows::SystemTime

use core::error::Error;
use core::fmt;
#[cfg(any(unix, windows))]
use core::ops::{Add, AddAssign, Sub, SubAssign};
use core::time::Duration;
#[cfg(any(unix, windows))]
use std::time::SystemTime as StdSystemTime;

#[cfg(any(unix, windows))]
use crate::native::NativeSystemTime;
use crate::unix;

/// A time in a filesystem, like [`std::time::SystemTime`], which it turns into
/// and is made from with `From`, and can be compared with. It is what a
/// [`unix::SystemTime`] or a [`windows::SystemTime`] is, whichever this is
/// built for.
///
/// What takes one takes one from std as well.
///
/// [`unix::SystemTime`]: crate::unix::SystemTime
/// [`windows::SystemTime`]: crate::windows::SystemTime
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use terrarium::{FileTimes, Memory, SystemTime};
///
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
/// fs.set_times("/file", FileTimes::new().set_modified(time))?;
/// assert_eq!(fs.metadata("/file")?.modified()?, time);
/// assert!(time < std::time::SystemTime::now());
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(unix, windows))]
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SystemTime {
    pub(crate) inner: NativeSystemTime,
}

#[cfg(any(unix, windows))]
impl SystemTime {
    /// The start of 1970, like [`std::time::SystemTime::UNIX_EPOCH`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::SystemTime;
    ///
    /// assert_eq!(SystemTime::UNIX_EPOCH, std::time::UNIX_EPOCH);
    /// ```
    pub const UNIX_EPOCH: Self = Self::from_native(NativeSystemTime::UNIX_EPOCH);

    pub(crate) const fn from_native(inner: NativeSystemTime) -> Self {
        Self { inner }
    }

    /// The time that it is now, like [`std::time::SystemTime::now`]. What is
    /// in memory can go by another, which is what its clock says.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::SystemTime;
    ///
    /// assert!(SystemTime::now() > SystemTime::UNIX_EPOCH);
    /// ```
    #[must_use]
    pub fn now() -> Self {
        StdSystemTime::now().into()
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
    /// use terrarium_core::SystemTime;
    ///
    /// let a = SystemTime::UNIX_EPOCH;
    /// let b = a + Duration::from_secs(2);
    /// assert_eq!(b.duration_since(a), Ok(Duration::from_secs(2)));
    /// assert_eq!(a.duration_since(b).unwrap_err().duration(), Duration::from_secs(2));
    /// ```
    pub fn duration_since(&self, earlier: impl Into<Self>) -> Result<Duration, SystemTimeError> {
        self.inner.duration_since(earlier.into().inner)
    }

    /// How long ago this was, like [`std::time::SystemTime::elapsed`].
    ///
    /// # Errors
    ///
    /// If it has not been yet, with how long it is until then.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use terrarium_core::SystemTime;
    ///
    /// assert!(SystemTime::UNIX_EPOCH.elapsed()? > Duration::from_secs(1_000_000_000));
    /// # Ok::<(), terrarium_core::SystemTimeError>(())
    /// ```
    pub fn elapsed(&self) -> Result<Duration, SystemTimeError> {
        Self::now().duration_since(*self)
    }

    /// The time that is `duration` after this, if it can be kept, like
    /// [`std::time::SystemTime::checked_add`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use terrarium_core::SystemTime;
    ///
    /// assert_eq!(SystemTime::UNIX_EPOCH.checked_add(Duration::MAX), None);
    /// ```
    #[must_use]
    pub fn checked_add(&self, duration: Duration) -> Option<Self> {
        self.inner.checked_add(duration).map(Self::from_native)
    }

    /// The time that is `duration` before this, if it can be kept, like
    /// [`std::time::SystemTime::checked_sub`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use terrarium_core::SystemTime;
    ///
    /// assert_eq!(SystemTime::UNIX_EPOCH.checked_sub(Duration::MAX), None);
    /// ```
    #[must_use]
    pub fn checked_sub(&self, duration: Duration) -> Option<Self> {
        self.inner.checked_sub(duration).map(Self::from_native)
    }
}

#[cfg(any(unix, windows))]
impl fmt::Debug for SystemTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.inner, f)
    }
}

/// The last time that can be kept if it would be later than that.
#[cfg(any(unix, windows))]
impl Add<Duration> for SystemTime {
    type Output = Self;

    #[inline]
    fn add(self, duration: Duration) -> Self {
        Self::from_native(Add::add(self.inner, duration))
    }
}

#[cfg(any(unix, windows))]
impl AddAssign<Duration> for SystemTime {
    #[inline]
    fn add_assign(&mut self, duration: Duration) {
        AddAssign::add_assign(&mut self.inner, duration);
    }
}

/// The first time that can be kept if it would be earlier than that.
#[cfg(any(unix, windows))]
impl Sub<Duration> for SystemTime {
    type Output = Self;

    #[inline]
    fn sub(self, duration: Duration) -> Self {
        Self::from_native(Sub::sub(self.inner, duration))
    }
}

#[cfg(any(unix, windows))]
impl SubAssign<Duration> for SystemTime {
    #[inline]
    fn sub_assign(&mut self, duration: Duration) {
        SubAssign::sub_assign(&mut self.inner, duration);
    }
}

/// Nothing is lost, since both keep the time like the platform does.
#[cfg(any(unix, windows))]
impl From<StdSystemTime> for SystemTime {
    fn from(time: StdSystemTime) -> Self {
        let time = NativeSystemTime::from_std(time);
        Self::from_native(time.unwrap_or(NativeSystemTime::UNIX_EPOCH))
    }
}

/// Nothing is lost, since both keep the time like the platform does.
#[cfg(any(unix, windows))]
impl From<SystemTime> for StdSystemTime {
    fn from(time: SystemTime) -> Self {
        time.inner.to_std().unwrap_or(Self::UNIX_EPOCH)
    }
}

#[cfg(any(unix, windows))]
impl PartialEq<StdSystemTime> for SystemTime {
    #[inline]
    fn eq(&self, other: &StdSystemTime) -> bool {
        *self == Self::from(*other)
    }
}

#[cfg(any(unix, windows))]
impl PartialEq<SystemTime> for StdSystemTime {
    #[inline]
    fn eq(&self, other: &SystemTime) -> bool {
        SystemTime::from(*self) == *other
    }
}

#[cfg(any(unix, windows))]
impl PartialOrd<StdSystemTime> for SystemTime {
    #[inline]
    fn partial_cmp(&self, other: &StdSystemTime) -> Option<core::cmp::Ordering> {
        self.partial_cmp(&Self::from(*other))
    }
}

#[cfg(any(unix, windows))]
impl PartialOrd<SystemTime> for StdSystemTime {
    #[inline]
    fn partial_cmp(&self, other: &SystemTime) -> Option<core::cmp::Ordering> {
        SystemTime::from(*self).partial_cmp(other)
    }
}

/// What it is when a time is before one that it was meant to be after, like
/// [`std::time::SystemTimeError`].
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use terrarium_core::unix::SystemTime;
///
/// let (a, b) = (SystemTime::from_secs(1), SystemTime::from_secs(3));
/// let error = a.duration_since(b).unwrap_err();
/// assert_eq!(error.duration(), Duration::from_secs(2));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemTimeError {
    duration: Duration,
}

impl SystemTimeError {
    pub(crate) const fn new(duration: Duration) -> Self {
        Self { duration }
    }

    /// How long before the other time it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use terrarium_core::unix::SystemTime;
    ///
    /// let later = SystemTime::from_secs(1);
    /// let error = SystemTime::UNIX_EPOCH.duration_since(later).unwrap_err();
    /// assert_eq!(error.duration(), Duration::from_secs(1));
    /// ```
    #[must_use]
    pub const fn duration(&self) -> Duration {
        self.duration
    }
}

impl fmt::Display for SystemTimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("second time provided was later than self")
    }
}

impl Error for SystemTimeError {}

/// Which times to set on something, where those that are not there are left as
/// they are. They are what they are on Unix, which can keep every time that
/// there is on Windows.
#[doc(hidden)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    modified: Option<unix::SystemTime>,
    created: Option<unix::SystemTime>,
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
    pub const fn with_modified(mut self, modified: Option<unix::SystemTime>) -> Self {
        self.modified = modified;
        self
    }

    #[must_use]
    pub const fn with_created(mut self, created: Option<unix::SystemTime>) -> Self {
        self.created = created;
        self
    }

    #[must_use]
    pub const fn modified(&self) -> Option<unix::SystemTime> {
        self.modified
    }

    #[must_use]
    pub const fn created(&self) -> Option<unix::SystemTime> {
        self.created
    }
}
