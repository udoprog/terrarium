//! What type something is in a filesystem that behaves like one on Unix.

use core::fmt;

use crate::kind::Kind;

/// What type something is in a filesystem that behaves like one on Unix,
/// like [`std::fs::FileType`] with what [`std::os::unix::fs::FileTypeExt`]
/// adds. It can be used on every host platform.
///
/// [`std::os::unix::fs::FileTypeExt`]: https://doc.rust-lang.org/std/os/unix/fs/trait.FileTypeExt.html
///
/// # Examples
///
/// ```
/// use terrarium::unix;
///
/// let fs = unix::Memory::new();
/// fs.put(b"/file", b"hello")?;
/// let file_type = fs.read_dir(b"/")?.next().unwrap()?.file_type()?;
/// assert!(file_type.is_file());
/// assert!(!file_type.is_dir());
/// assert!(!file_type.is_symlink());
/// assert!(!file_type.is_fifo());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileType {
    kind: Kind,
}

impl FileType {
    #[doc(hidden)]
    #[must_use]
    pub const fn from_kind(kind: Kind) -> Self {
        Self { kind }
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn kind(self) -> Kind {
        self.kind
    }

    /// Whether it is a directory, which a symbolic link is not.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.create_dir_all(b"/dir")?;
    /// fs.put(b"/file", b"hello")?;
    /// fs.symlink(b"file", b"/link")?;
    /// let mut types = Vec::new();
    /// for entry in fs.read_dir(b"/")? {
    ///     let entry = entry?;
    ///     types.push((entry.file_name().to_vec(), entry.file_type()?.is_dir()));
    /// }
    /// types.sort();
    /// assert_eq!(types, [
    ///     (b"dir".to_vec(), true),
    ///     (b"file".to_vec(), false),
    ///     (b"link".to_vec(), false),
    /// ]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_dir(&self) -> bool {
        matches!(self.kind, Kind::Dir)
    }

    /// Whether it is a regular file, which a symbolic link is not.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.create_dir_all(b"/dir")?;
    /// fs.put(b"/file", b"hello")?;
    /// fs.symlink(b"file", b"/link")?;
    /// let mut types = Vec::new();
    /// for entry in fs.read_dir(b"/")? {
    ///     let entry = entry?;
    ///     types.push((entry.file_name().to_vec(), entry.file_type()?.is_file()));
    /// }
    /// types.sort();
    /// assert_eq!(types, [
    ///     (b"dir".to_vec(), false),
    ///     (b"file".to_vec(), true),
    ///     (b"link".to_vec(), false),
    /// ]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_file(&self) -> bool {
        matches!(self.kind, Kind::File)
    }

    /// Whether it is a symbolic link, which is not followed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.create_dir_all(b"/dir")?;
    /// fs.put(b"/file", b"hello")?;
    /// fs.symlink(b"file", b"/link")?;
    /// let mut types = Vec::new();
    /// for entry in fs.read_dir(b"/")? {
    ///     let entry = entry?;
    ///     types.push((entry.file_name().to_vec(), entry.file_type()?.is_symlink()));
    /// }
    /// types.sort();
    /// assert_eq!(types, [
    ///     (b"dir".to_vec(), false),
    ///     (b"file".to_vec(), false),
    ///     (b"link".to_vec(), true),
    /// ]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_symlink(&self) -> bool {
        matches!(self.kind, Kind::Symlink)
    }

    /// Whether it is a block device.
    ///
    /// # Examples
    ///
    /// Nothing in memory is one, only what is real can be.
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// let file_type = fs.read_dir(b"/")?.next().unwrap()?.file_type()?;
    /// assert!(!file_type.is_block_device());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_block_device(&self) -> bool {
        matches!(self.kind, Kind::BlockDevice)
    }

    /// Whether it is a character device.
    ///
    /// # Examples
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use terrarium::unix;
    ///
    /// let null = unix::Real::new()
    ///     .read_dir(b"/dev")?
    ///     .find(|entry| entry.as_ref().is_ok_and(|entry| entry.file_name() == b"null"))
    ///     .unwrap()?;
    /// assert!(null.file_type()?.is_char_device());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_char_device(&self) -> bool {
        matches!(self.kind, Kind::CharDevice)
    }

    /// Whether it is a named pipe.
    ///
    /// # Examples
    ///
    /// Nothing in memory is one, only what is real can be.
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// let file_type = fs.read_dir(b"/")?.next().unwrap()?.file_type()?;
    /// assert!(!file_type.is_fifo());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_fifo(&self) -> bool {
        matches!(self.kind, Kind::Fifo)
    }

    /// Whether it is a socket.
    ///
    /// # Examples
    ///
    #[cfg_attr(unix, doc = "```")]
    #[cfg_attr(not(unix), doc = "```ignore (needs unix)")]
    /// use std::os::unix::net::UnixListener;
    /// use terrarium::unix;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let _listener = UnixListener::bind(dir.path().join("socket"))?;
    /// let entry = unix::Real::new()
    ///     .read_dir(unix::PathBuf::from(dir.path().to_owned()))?
    ///     .next()
    ///     .unwrap()?;
    /// assert!(entry.file_type()?.is_socket());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_socket(&self) -> bool {
        matches!(self.kind, Kind::Socket)
    }
}

impl fmt::Debug for FileType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FileType").field(&self.kind).finish()
    }
}
