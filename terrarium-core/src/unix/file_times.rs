//! [`FileTimes`], which times to set on something in a filesystem that
//! behaves like one on Unix.

use std::io;

use crate::time::Times;

/// Which times to set on something in a filesystem that behaves like one on
/// Unix, in nanoseconds since the Unix epoch, like
/// [`std::fs::FileTimes`]. Those that are not set are left as they are, and
/// when it was last accessed always is.
///
/// [`FileTimes`](crate::FileTimes) is the one for paths, with
/// [`SystemTime`](std::time::SystemTime).
///
/// # Examples
///
/// ```
/// use terrarium::unix;
///
/// let fs = unix::Memory::new();
/// fs.put(b"/file", b"hello")?;
/// let times = unix::FileTimes::new().set_modified(1_000_000_000);
/// fs.set_times(b"/file", times)?;
/// assert_eq!(fs.metadata(b"/file")?.modified(), 1_000_000_000);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[must_use = "it has to be given to `set_times` to do anything"]
pub struct FileTimes {
    times: Times,
}

impl FileTimes {
    #[doc(hidden)]
    pub const fn from_times(times: Times) -> Self {
        Self { times }
    }

    /// Whether this asks for nothing but what [`Self::times`] gives, which is
    /// all that something that only knows of that can do.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::Unsupported`] if it asks for anything else, which
    /// there is nothing of yet.
    ///
    /// [`io::ErrorKind::Unsupported`]: std::io::ErrorKind::Unsupported
    #[doc(hidden)]
    #[allow(clippy::unnecessary_wraps, reason = "it can fail once there is more")]
    pub const fn check(&self) -> io::Result<()> {
        Ok(())
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn times(&self) -> Times {
        self.times
    }

    /// Set none of the times, so that nothing is changed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::unix;
    ///
    /// let times = unix::FileTimes::new();
    /// assert_eq!(times, unix::FileTimes::default());
    /// ```
    pub const fn new() -> Self {
        Self {
            times: Times::new(),
        }
    }

    /// Set when the contents were last modified, which is what
    /// [`Metadata::modified`] gives.
    ///
    /// [`Metadata::modified`]: crate::unix::Metadata::modified
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::unix;
    ///
    /// let times = unix::FileTimes::new().set_modified(1_000_000_000);
    /// assert_ne!(times, unix::FileTimes::new());
    /// ```
    pub const fn set_modified(mut self, modified: i64) -> Self {
        self.times = self.times.with_modified(Some(modified));
        self
    }

    /// Set when it was created, which is what [`Metadata::created`] gives.
    /// That can only be done on macOS, and by [`Memory::new_apfs`] which
    /// behaves like it. Elsewhere it is [`io::ErrorKind::Unsupported`].
    ///
    /// [`Metadata::created`]: crate::unix::Metadata::created
    /// [`Memory::new_apfs`]: https://docs.rs/terrarium/latest/terrarium/unix/struct.Memory.html#method.new_apfs
    /// [`io::ErrorKind::Unsupported`]: std::io::ErrorKind::Unsupported
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new_apfs();
    /// fs.put(b"/file", b"hello")?;
    /// fs.set_times(b"/file", unix::FileTimes::new().set_created(0))?;
    /// assert_eq!(fs.metadata(b"/file")?.created(), Some(0));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn set_created(mut self, created: i64) -> Self {
        self.times = self.times.with_created(Some(created));
        self
    }
}
