//! [`FileTimes`], which times to set on something in a filesystem that
//! behaves like one on Unix.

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
/// let fs = unix::MemoryFs::new();
/// fs.put(b"/file", b"hello")?;
/// let times = unix::FileTimes::new().set_modified(1_000_000_000);
/// fs.set_times(b"/file", times)?;
/// assert_eq!(fs.metadata(b"/file")?.modified(), 1_000_000_000);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[must_use = "it has to be given to `set_times` to do anything"]
pub struct FileTimes(pub(crate) Times);

impl FileTimes {
    /// Set none of the times, so that nothing is changed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let times = unix::FileTimes::new();
    /// assert_eq!(times, unix::FileTimes::default());
    /// ```
    pub const fn new() -> Self {
        Self(Times {
            modified: None,
            created: None,
        })
    }

    /// Set when the contents were last modified, which is what
    /// [`Metadata::modified`] gives.
    ///
    /// [`Metadata::modified`]: crate::unix::Metadata::modified
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let times = unix::FileTimes::new().set_modified(1_000_000_000);
    /// assert_ne!(times, unix::FileTimes::new());
    /// ```
    pub const fn set_modified(mut self, modified: i64) -> Self {
        self.0.modified = Some(modified);
        self
    }

    /// Set when it was created, which is what [`Metadata::created`] gives.
    /// That can only be done on macOS, and by [`MemoryFs::new_apfs`] which
    /// behaves like it. Elsewhere it is [`io::ErrorKind::Unsupported`].
    ///
    /// [`Metadata::created`]: crate::unix::Metadata::created
    /// [`MemoryFs::new_apfs`]: crate::unix::MemoryFs::new_apfs
    /// [`io::ErrorKind::Unsupported`]: std::io::ErrorKind::Unsupported
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::MemoryFs::new_apfs();
    /// fs.put(b"/file", b"hello")?;
    /// fs.set_times(b"/file", unix::FileTimes::new().set_created(0))?;
    /// assert_eq!(fs.metadata(b"/file")?.created(), Some(0));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn set_created(mut self, created: i64) -> Self {
        self.0.created = Some(created);
        self
    }
}
