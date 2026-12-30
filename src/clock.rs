//! Where the memory and staged filesystems get the time from: [`Clock`].

use core::fmt;
use std::io::{self, ErrorKind};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use alloc::sync::Arc;

use crate::shared::{error, guard};
use crate::time::Time;
use crate::windows;

/// Where a filesystem in memory gets the time from whenever something in it
/// changes, which is what [`Metadata::modified`], [`Metadata::created`] and
/// `ctime` then give.
///
/// Every change gets a time that is later than the one before it, by a
/// nanosecond if need be or 100 of them on Windows, unless the clock is
/// [frozen](Self::frozen) or [set](Self::set) back. That way a [`Staged`] can
/// tell that something below it has changed.
///
/// Clones are the same clock, so a test can keep one to move the time of a
/// filesystem along, and one clock can be shared by several filesystems. A
/// [`Staged`] goes by the clock of what it is staged over.
///
/// [`Metadata::modified`]: crate::Metadata::modified
/// [`Metadata::created`]: crate::Metadata::created
/// [`Staged`]: crate::Staged
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::time::{Duration, UNIX_EPOCH};
/// use terrarium::{Clock, Filesystem, Memory};
///
/// let clock = Clock::frozen();
/// let fs = Memory::new();
/// fs.set_clock(clock.clone());
///
/// fs.put("/file", b"hello")?;
/// assert_eq!(fs.metadata(Path::new("/file"))?.modified()?, UNIX_EPOCH);
///
/// clock.advance(Duration::from_secs(60))?;
/// fs.put("/file", b"there")?;
/// let later = UNIX_EPOCH + Duration::from_secs(60);
/// assert_eq!(fs.metadata(Path::new("/file"))?.modified()?, later);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone)]
pub struct Clock {
    state: Arc<Mutex<State>>,
}

struct State {
    policy: Policy,
    /// The time that was last given or set, which is always one that std can
    /// keep as well.
    time: Time,
    /// Whether `time` has been given since it was set.
    given: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policy {
    System,
    Manual,
    Frozen,
}

impl Clock {
    /// A clock that goes by the time of the system, which is what a filesystem
    /// in memory has to begin with.
    ///
    /// Where there is no clock to read, as on `wasm32-unknown-unknown`, it
    /// starts at the Unix epoch and only moves when something changes. It
    /// can't be [set](Self::set) or [advanced](Self::advance).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::UNIX_EPOCH;
    /// use terrarium::{Clock, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.set_clock(Clock::system());
    /// fs.put("/file", b"hello")?;
    /// assert!(fs.clock().time() > UNIX_EPOCH);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn system() -> Self {
        Self::with(Policy::System)
    }

    /// A clock that starts at the Unix epoch and only moves when it is
    /// [set](Self::set) or [advanced](Self::advance), or by as little as there
    /// can be for each change after the first one since then, so that no two
    /// changes get the same time.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{Clock, Filesystem, Memory};
    ///
    /// let clock = Clock::manual();
    /// let fs = Memory::new();
    /// fs.set_clock(clock.clone());
    /// clock.set(UNIX_EPOCH + Duration::from_secs(1_000_000_000))?;
    ///
    /// fs.put("/a", b"a")?;
    /// fs.put("/b", b"b")?;
    /// let a = fs.metadata(Path::new("/a"))?.modified()?;
    /// let b = fs.metadata(Path::new("/b"))?.modified()?;
    /// assert_eq!(a, UNIX_EPOCH + Duration::from_secs(1_000_000_000));
    /// assert!(b > a);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn manual() -> Self {
        Self::with(Policy::Manual)
    }

    /// A clock that starts at the Unix epoch and only moves when it is
    /// [set](Self::set) or [advanced](Self::advance), so every change in
    /// between gets the same time.
    ///
    /// Then a [`Staged`] can't tell that something below it was changed
    /// again if its size stays the same, as with a real filesystem whose clock
    /// is too coarse to tell the changes apart.
    ///
    /// The exception is what is in a virtual mount, like that of
    /// `unix::Memory::add_procfs`, which gets a time at least a nanosecond later
    /// whenever it is seen to have changed.
    ///
    /// [`Staged`]: crate::Staged
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::UNIX_EPOCH;
    /// use terrarium::{Clock, Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.set_clock(Clock::frozen());
    /// fs.put("/a", b"a")?;
    /// fs.put("/b", b"b")?;
    /// assert_eq!(fs.metadata(Path::new("/a"))?.modified()?, UNIX_EPOCH);
    /// assert_eq!(fs.metadata(Path::new("/b"))?.modified()?, UNIX_EPOCH);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn frozen() -> Self {
        Self::with(Policy::Frozen)
    }

    fn with(policy: Policy) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                policy,
                time: Time::UNIX_EPOCH,
                given: false,
            })),
        }
    }

    /// The time that it last gave or was set to, which is the Unix epoch if
    /// there is none.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::Clock;
    ///
    /// let clock = Clock::manual();
    /// assert_eq!(clock.time(), UNIX_EPOCH);
    /// clock.advance(Duration::from_secs(1))?;
    /// assert_eq!(clock.time(), UNIX_EPOCH + Duration::from_secs(1));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn time(&self) -> SystemTime {
        to_std(guard(&self.state).time)
    }

    /// Set the time that the next change gets, which can be earlier than the
    /// last one. This takes a `SystemTime` from here as well as one from std.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] for a [system](Self::system)
    /// clock.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::Clock;
    ///
    /// let clock = Clock::manual();
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// clock.set(time)?;
    /// assert_eq!(clock.time(), time);
    /// assert!(Clock::system().set(time).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set(&self, time: impl Into<SystemTime>) -> io::Result<()> {
        let time = Time::from_std(time.into());
        self.update(|_| time)
    }

    /// Move the time that the next change gets along by `by` from the time
    /// that was last given or set, which is [`Self::time`].
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] for a [system](Self::system)
    /// clock, and [`io::ErrorKind::InvalidInput`] if there is no time that is
    /// so late.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::Clock;
    ///
    /// let clock = Clock::frozen();
    /// clock.advance(Duration::from_secs(1))?;
    /// clock.advance(Duration::from_secs(2))?;
    /// assert_eq!(clock.time(), UNIX_EPOCH + Duration::from_secs(3));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn advance(&self, by: Duration) -> io::Result<()> {
        self.update(|time| time.checked_add(by))
    }

    fn update(&self, f: impl FnOnce(Time) -> Option<Time>) -> io::Result<()> {
        let mut state = guard(&self.state);

        if state.policy == Policy::System {
            return error(ErrorKind::Unsupported);
        }

        let Some(time) = f(state.time).filter(|time| time.to_std().is_some()) else {
            return error(ErrorKind::InvalidInput);
        };

        state.time = time;
        state.given = false;
        Ok(())
    }

    /// The time that a change gets on Unix.
    pub(crate) fn now(&self) -> Time {
        self.next(
            |time| time.checked_add(Duration::from_nanos(1)),
            |time| time,
        )
    }

    /// The time that a change gets on Windows, which has fewer of them.
    pub(crate) fn now_on_windows(&self) -> windows::SystemTime {
        let kept = windows::SystemTime::from_unix;

        let time = self.next(
            |time| {
                let next = kept(time).checked_add(Duration::from_nanos(100))?;
                Some(next.to_unix())
            },
            |time| kept(time).to_unix(),
        );

        kept(time)
    }

    /// The time that a change gets, which is as what `kept` makes of it, and
    /// is `after` the last one that was given at the earliest.
    fn next(
        &self,
        after: impl FnOnce(Time) -> Option<Time>,
        kept: impl FnOnce(Time) -> Time,
    ) -> Time {
        let mut state = guard(&self.state);

        let next = if state.given && state.policy != Policy::Frozen {
            after(state.time).unwrap_or(state.time)
        } else {
            state.time
        };

        let time = kept(match state.policy {
            Policy::System => system().max(next),
            Policy::Manual | Policy::Frozen => next,
        });

        // What is frozen stays at what it was set to, whoever asks.
        if state.policy != Policy::Frozen {
            state.time = time;
        }

        state.given = true;
        time
    }
}

impl Default for Clock {
    /// A [system](Self::system) clock.
    fn default() -> Self {
        Self::system()
    }
}

impl fmt::Debug for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = guard(&self.state);

        f.debug_struct("Clock")
            .field("policy", &state.policy)
            .field("time", &to_std(state.time))
            .finish()
    }
}

/// The [system](Clock::system) clock that is shared by everything that is not
/// in memory, so that what is staged on top of any of them never goes back.
fn shared() -> &'static Clock {
    static CLOCK: std::sync::OnceLock<Clock> = std::sync::OnceLock::new();
    CLOCK.get_or_init(Clock::system)
}

/// The time that a change gets from the clock that is [`shared`].
pub(crate) fn now() -> Time {
    shared().now()
}

/// The time that a change gets on Windows from the clock that is [`shared`].
pub(crate) fn now_on_windows() -> windows::SystemTime {
    shared().now_on_windows()
}

/// What a clock says for std, which can keep every time that one has.
fn to_std(time: Time) -> SystemTime {
    time.to_std().unwrap_or(UNIX_EPOCH)
}

/// The time of the system.
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
fn system() -> Time {
    Time::from_std(SystemTime::now()).unwrap_or(Time::UNIX_EPOCH)
}

/// There is no clock to read on `wasm32-unknown-unknown`, where
/// `SystemTime::now` panics, so time there starts at the Unix epoch and only
/// moves forward by as little as there can be with each change.
#[cfg(all(target_family = "wasm", target_os = "unknown"))]
fn system() -> Time {
    Time::UNIX_EPOCH
}
