//! Options for creating directories in a filesystem that behaves like one on
//! Unix.

use std::io;

/// Options for creating directories through [`Filesystem::create_dir_with`](crate::unix::Filesystem::create_dir_with),
/// like [`std::fs::DirBuilder`]. They can be used on every host
/// platform.
///
/// # Examples
///
/// ```
/// use terrarium::unix;
///
/// let fs = unix::Memory::new();
/// let mut builder = unix::DirBuilder::new();
/// assert!(fs.create_dir_with(b"/a/b", &builder).is_err());
/// fs.create_dir_with(b"/a/b", builder.recursive(true))?;
/// assert_eq!(fs.metadata(b"/a/b")?.kind(), terrarium::Kind::Dir);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirBuilder {
    recursive: bool,
    mode: u32,
}

impl Default for DirBuilder {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl DirBuilder {
    /// Options which create one directory, whose parent has to be
    /// there, see [`std::fs::DirBuilder::new`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let builder = unix::DirBuilder::new();
    /// fs.create_dir_with(b"/dir", &builder)?;
    /// let error = fs.create_dir_with(b"/dir", &builder).unwrap_err();
    /// assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self {
            recursive: false,
            mode: 0o777,
        }
    }

    /// Whether the directories that lead to it are created too if they
    /// are not there, in which case it is no error if it is there
    /// already, like [`std::fs::DirBuilder::recursive`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let mut builder = unix::DirBuilder::new();
    /// builder.recursive(true);
    /// fs.create_dir_with(b"/a/b", &builder)?;
    /// fs.create_dir_with(b"/a/b", &builder)?;
    /// assert_eq!(fs.metadata(b"/a/b")?.kind(), terrarium::Kind::Dir);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn recursive(&mut self, recursive: bool) -> &mut Self {
        self.recursive = recursive;
        self
    }

    /// Whether this asks for nothing but what [`Self::is_recursive`] and
    /// [`Self::given_mode`] give,
    /// which is all that something that only knows of that can do.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::Unsupported`] if it asks for anything else, which
    /// there is nothing of yet.
    #[doc(hidden)]
    #[allow(clippy::unnecessary_wraps, reason = "it can fail once there is more")]
    pub const fn check(&self) -> io::Result<()> {
        Ok(())
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn is_recursive(&self) -> bool {
        self.recursive
    }

    /// The permission bits (`0o7777`) that each directory which is created
    /// gets, less what the umask takes away, like [`DirBuilderExt::mode`].
    /// They are `0o777` unless this is set, and the umask is `0o022` in
    /// memory. A directory that is already there keeps those it has.
    ///
    /// This is how a directory is made that nobody else can put anything in or
    /// go through: setting them after it is created leaves a moment where they
    /// can.
    ///
    /// [`DirBuilderExt::mode`]: https://doc.rust-lang.org/std/os/unix/fs/trait.DirBuilderExt.html#tymethod.mode
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.create_dir_with(b"/private/deeper", unix::DirBuilder::new().recursive(true).mode(0o700))?;
    /// assert_eq!(fs.metadata(b"/private")?.mode(), 0o700);
    /// assert_eq!(fs.metadata(b"/private/deeper")?.mode(), 0o700);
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
