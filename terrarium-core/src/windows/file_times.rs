//! [`FileTimes`], which times to set on something in a filesystem that
//! behaves like one on Windows.

use std::io;

use crate::time::Times;

/// Which times to set on something in a filesystem that behaves like one on
/// Windows, in nanoseconds since the Unix epoch, like
/// [`std::fs::FileTimes`]. Those that are not set are left as they are, and
/// when it was last accessed always is.
///
/// [`FileTimes`](crate::FileTimes) is the one for paths, with
/// [`SystemTime`](std::time::SystemTime).
///
/// # Examples
///
/// ```
/// use terrarium::windows;
///
/// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// let fs = windows::Memory::new();
/// fs.put(&w(r"C:\file"), b"hello")?;
/// let times = windows::FileTimes::new().set_modified(1_000_000_000);
/// fs.set_times(&w(r"C:\file"), times)?;
/// assert_eq!(fs.metadata(&w(r"C:\file"))?.modified(), 1_000_000_000);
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
    /// use terrarium_core::windows;
    ///
    /// let times = windows::FileTimes::new();
    /// assert_eq!(times, windows::FileTimes::default());
    /// ```
    pub const fn new() -> Self {
        Self {
            times: Times::new(),
        }
    }

    /// Set when the contents were last modified, which is what
    /// [`Metadata::modified`] gives.
    ///
    /// [`Metadata::modified`]: crate::windows::Metadata::modified
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::windows;
    ///
    /// let times = windows::FileTimes::new().set_modified(1_000_000_000);
    /// assert_ne!(times, windows::FileTimes::new());
    /// ```
    pub const fn set_modified(mut self, modified: i64) -> Self {
        self.times = self.times.with_modified(Some(modified));
        self
    }

    /// Set when it was created, which is what [`Metadata::created`] gives.
    ///
    /// [`Metadata::created`]: crate::windows::Metadata::created
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// fs.set_times(&w(r"C:\file"), windows::FileTimes::new().set_created(0))?;
    /// assert_eq!(fs.metadata(&w(r"C:\file"))?.created(), Some(0));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn set_created(mut self, created: i64) -> Self {
        self.times = self.times.with_created(Some(created));
        self
    }
}
