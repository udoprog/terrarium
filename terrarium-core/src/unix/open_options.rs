//! Options for opening files in a filesystem that behaves like one on Unix.

use std::io;

/// Options for opening files through [`Filesystem`](crate::unix::Filesystem).
///
/// These options work on every host platform. They follow the access,
/// creation, append, and truncation rules of [`std::fs::OpenOptions`].
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use terrarium::unix;
///
/// let fs = unix::Memory::new();
/// let mut options = unix::OpenOptions::new();
/// options.append(true).create(true);
/// for line in ["one\n", "two\n"] {
///     fs.open_with(b"/file", &options)?.write_all(line.as_bytes())?;
/// }
/// assert_eq!(fs.metadata(b"/file")?.len(), 8);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenOptions {
    flags: u8,
    mode: u32,
}

impl Default for OpenOptions {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl OpenOptions {
    /// Options which ask for nothing, see [`std::fs::OpenOptions::new`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// let options = unix::OpenOptions::new();
    /// let error = fs.open_with(b"/file", &options).map(drop).unwrap_err();
    /// assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self {
            flags: 0,
            mode: 0o666,
        }
    }

    /// Whether the file can be read from.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// let mut data = String::new();
    /// fs.open_with(b"/file", unix::OpenOptions::new().read(true))?
    ///     .read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn read(&mut self, read: bool) -> &mut Self {
        self.flags = (self.flags & !1) | (read as u8);
        self
    }

    /// Whether the file can be written to.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::{Read, Write};
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// fs.open_with(b"/file", unix::OpenOptions::new().write(true))?
    ///     .write_all(b"j")?;
    /// let mut data = String::new();
    /// fs.open(b"/file")?.read_to_string(&mut data)?;
    /// assert_eq!(data, "jello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn write(&mut self, write: bool) -> &mut Self {
        self.flags = (self.flags & !(1 << 1)) | ((write as u8) << 1);
        self
    }

    /// Whether everything that is written goes at the end of the file, wherever
    /// it is read from. This implies writing.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"one\n")?;
    /// fs.open_with(b"/file", unix::OpenOptions::new().append(true))?
    ///     .write_all(b"two\n")?;
    /// assert_eq!(fs.metadata(b"/file")?.len(), 8);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn append(&mut self, append: bool) -> &mut Self {
        self.flags = (self.flags & !(1 << 2)) | ((append as u8) << 2);
        self
    }

    /// Whether the file is emptied if it is there.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// fs.open_with(b"/file", unix::OpenOptions::new().write(true).truncate(true))?;
    /// assert_eq!(fs.metadata(b"/file")?.len(), 0);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn truncate(&mut self, truncate: bool) -> &mut Self {
        self.flags = (self.flags & !(1 << 3)) | ((truncate as u8) << 3);
        self
    }

    /// Whether the file is created if it is not there.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.open_with(b"/file", unix::OpenOptions::new().write(true).create(true))?;
    /// assert_eq!(fs.metadata(b"/file")?.len(), 0);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn create(&mut self, create: bool) -> &mut Self {
        self.flags = (self.flags & !(1 << 4)) | ((create as u8) << 4);
        self
    }

    /// Whether the file is created, failing if something is there. This
    /// overrides `create` and `truncate`.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let mut options = unix::OpenOptions::new();
    /// options.write(true).create_new(true);
    /// fs.open_with(b"/file", &options)?;
    /// let error = fs.open_with(b"/file", &options).map(drop).unwrap_err();
    /// assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn create_new(&mut self, create_new: bool) -> &mut Self {
        self.flags = (self.flags & !(1 << 5)) | ((create_new as u8) << 5);
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn reads(&self) -> bool {
        self.flags & 1 != 0
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn appends(&self) -> bool {
        self.flags & (1 << 2) != 0
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn truncates(&self) -> bool {
        self.flags & (1 << 3) != 0
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn creates(&self) -> bool {
        self.flags & (1 << 4) != 0
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn creates_new(&self) -> bool {
        self.flags & (1 << 5) != 0
    }

    /// Whether the file is opened to be written to, in any way.
    #[doc(hidden)]
    #[must_use]
    pub const fn writes(&self) -> bool {
        (self.flags & ((1 << 1) | (1 << 2))) != 0
    }

    /// Whether this asks for something that can be done, like std does.
    #[doc(hidden)]
    pub fn check(&self) -> io::Result<()> {
        let valid = if self.writes() {
            !self.appends() || !self.truncates() || self.creates_new()
        } else {
            self.reads() && !self.truncates() && !self.creates() && !self.creates_new()
        };

        if valid {
            Ok(())
        } else {
            Err(io::ErrorKind::InvalidInput.into())
        }
    }

    /// The permission bits (`0o7777`) that a file which is created gets, less
    /// what the umask takes away, like [`OpenOptionsExt::mode`]. They are
    /// `0o666` unless this is set, and the umask is `0o022` in memory. A file
    /// that is already there keeps those it has.
    ///
    /// This is how a file is made that nobody else can open: setting them
    /// after it is created leaves a moment where it can be opened, and what is
    /// opened stays open.
    ///
    /// [`OpenOptionsExt::mode`]: https://doc.rust-lang.org/std/os/unix/fs/trait.OpenOptionsExt.html#tymethod.mode
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let mut options = unix::OpenOptions::new();
    /// options.write(true).create_new(true).mode(0o600);
    /// fs.open_with(b"/secret", &options)?.write_all(b"hidden")?;
    /// assert_eq!(fs.metadata(b"/secret")?.permissions().mode(), 0o600);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn mode(&mut self, mode: u32) -> &mut Self {
        self.mode = mode;
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn given_mode(&self) -> u32 {
        self.mode
    }
}
