//! Options for creating directories in a filesystem that behaves like one on
//! Windows.

use std::io;

/// Options for creating directories through [`Filesystem::create_dir_with`](crate::windows::Filesystem::create_dir_with),
/// like [`std::fs::DirBuilder`]. They can be used on every host
/// platform.
///
/// # Examples
///
/// ```
/// use terrarium::windows;
///
/// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// let fs = windows::Memory::new();
/// let mut builder = windows::DirBuilder::new();
/// assert!(fs.create_dir_with(&w(r"C:\a\b"), &builder).is_err());
/// fs.create_dir_with(&w(r"C:\a\b"), builder.recursive(true))?;
/// assert_eq!(fs.metadata(&w(r"C:\a\b"))?.kind(), terrarium::Kind::Dir);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirBuilder {
    recursive: bool,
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// let builder = windows::DirBuilder::new();
    /// fs.create_dir_with(&w(r"C:\dir"), &builder)?;
    /// let error = fs.create_dir_with(&w(r"C:\dir"), &builder).unwrap_err();
    /// assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self { recursive: false }
    }

    /// Whether the directories that lead to it are created too if they
    /// are not there, in which case it is no error if it is there
    /// already, like [`std::fs::DirBuilder::recursive`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// let mut builder = windows::DirBuilder::new();
    /// builder.recursive(true);
    /// fs.create_dir_with(&w(r"C:\a\b"), &builder)?;
    /// fs.create_dir_with(&w(r"C:\a\b"), &builder)?;
    /// assert_eq!(fs.metadata(&w(r"C:\a\b"))?.kind(), terrarium::Kind::Dir);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn recursive(&mut self, recursive: bool) -> &mut Self {
        self.recursive = recursive;
        self
    }

    /// Whether this asks for nothing but what [`Self::is_recursive`] gives,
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
}
