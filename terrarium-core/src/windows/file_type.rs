//! What type something is in a filesystem that behaves like
//! one on Windows.

use core::fmt;

use crate::kind::Kind;

/// What type something is in a filesystem that behaves like
/// one on Windows, like [`std::fs::FileType`] with what
/// `std::os::windows::fs::FileTypeExt` adds. It can be used on every host
/// platform.
///
/// A symbolic link on Windows is made to be to a directory or to a file, and
/// is either way not a directory or a file itself.
///
/// # Examples
///
/// ```
/// use terrarium::windows;
///
/// let units = |path: &str| path.encode_utf16().collect::<Vec<_>>();
/// let fs = windows::Memory::new();
/// fs.create_dir_all(&units(r"C:\dir"))?;
/// fs.symlink(&units(r"C:\dir"), &units(r"C:\link"))?;
/// let link = fs
///     .read_dir(&units(r"C:\"))?
///     .find(|entry| entry.as_ref().is_ok_and(|entry| entry.file_name() == units("link")))
///     .unwrap()?;
/// let file_type = link.file_type()?;
/// assert!(file_type.is_symlink());
/// assert!(file_type.is_symlink_dir());
/// assert!(!file_type.is_symlink_file());
/// assert!(!file_type.is_dir());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileType {
    kind: Kind,
    /// Whether it is a directory, or a symbolic link made to be to one.
    directory: bool,
}

impl FileType {
    /// The type of something of `kind`, which is to a file if it is a link.
    #[doc(hidden)]
    #[must_use]
    pub const fn from_kind(kind: Kind) -> Self {
        Self {
            kind,
            directory: matches!(kind, Kind::Dir),
        }
    }

    /// Set whether it is to a directory if it is a link. A directory is always
    /// one.
    #[doc(hidden)]
    #[must_use]
    pub const fn with_directory(mut self, directory: bool) -> Self {
        self.directory = directory || matches!(self.kind, Kind::Dir);
        self
    }

    /// Whether it is a directory, or a link that is to one.
    #[doc(hidden)]
    #[must_use]
    pub const fn directory(self) -> bool {
        self.directory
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// fs.symlink(&w("dir"), &w(r"C:\to-dir"))?;
    /// fs.symlink(&w("file"), &w(r"C:\to-file"))?;
    /// let mut types = Vec::new();
    /// for entry in fs.read_dir(&w(r"C:\"))? {
    ///     let entry = entry?;
    ///     types.push((entry.file_name().to_vec(), entry.file_type()?.is_dir()));
    /// }
    /// types.sort();
    /// assert_eq!(types, [
    ///     (w("dir"), true),
    ///     (w("file"), false),
    ///     (w("to-dir"), false),
    ///     (w("to-file"), false),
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
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// fs.symlink(&w("dir"), &w(r"C:\to-dir"))?;
    /// fs.symlink(&w("file"), &w(r"C:\to-file"))?;
    /// let mut types = Vec::new();
    /// for entry in fs.read_dir(&w(r"C:\"))? {
    ///     let entry = entry?;
    ///     types.push((entry.file_name().to_vec(), entry.file_type()?.is_file()));
    /// }
    /// types.sort();
    /// assert_eq!(types, [
    ///     (w("dir"), false),
    ///     (w("file"), true),
    ///     (w("to-dir"), false),
    ///     (w("to-file"), false),
    /// ]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_file(&self) -> bool {
        matches!(self.kind, Kind::File)
    }

    /// Whether it is a symbolic link, which is not followed, whether it is
    /// to a directory or to a file.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// fs.symlink(&w("dir"), &w(r"C:\to-dir"))?;
    /// fs.symlink(&w("file"), &w(r"C:\to-file"))?;
    /// let mut types = Vec::new();
    /// for entry in fs.read_dir(&w(r"C:\"))? {
    ///     let entry = entry?;
    ///     types.push((entry.file_name().to_vec(), entry.file_type()?.is_symlink()));
    /// }
    /// types.sort();
    /// assert_eq!(types, [
    ///     (w("dir"), false),
    ///     (w("file"), false),
    ///     (w("to-dir"), true),
    ///     (w("to-file"), true),
    /// ]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_symlink(&self) -> bool {
        matches!(self.kind, Kind::Symlink)
    }

    /// Whether it is a symbolic link that is made to be to a directory.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// fs.symlink(&w("dir"), &w(r"C:\to-dir"))?;
    /// fs.symlink(&w("file"), &w(r"C:\to-file"))?;
    /// let mut types = Vec::new();
    /// for entry in fs.read_dir(&w(r"C:\"))? {
    ///     let entry = entry?;
    ///     types.push((entry.file_name().to_vec(), entry.file_type()?.is_symlink_dir()));
    /// }
    /// types.sort();
    /// assert_eq!(types, [
    ///     (w("dir"), false),
    ///     (w("file"), false),
    ///     (w("to-dir"), true),
    ///     (w("to-file"), false),
    /// ]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_symlink_dir(&self) -> bool {
        self.is_symlink() && self.directory
    }

    /// Whether it is a symbolic link that is made to be to a file.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// fs.symlink(&w("dir"), &w(r"C:\to-dir"))?;
    /// fs.symlink(&w("file"), &w(r"C:\to-file"))?;
    /// let mut types = Vec::new();
    /// for entry in fs.read_dir(&w(r"C:\"))? {
    ///     let entry = entry?;
    ///     types.push((entry.file_name().to_vec(), entry.file_type()?.is_symlink_file()));
    /// }
    /// types.sort();
    /// assert_eq!(types, [
    ///     (w("dir"), false),
    ///     (w("file"), false),
    ///     (w("to-dir"), false),
    ///     (w("to-file"), true),
    /// ]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn is_symlink_file(&self) -> bool {
        self.is_symlink() && !self.directory
    }
}

impl fmt::Debug for FileType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileType")
            .field("kind", &self.kind)
            .field("directory", &self.directory)
            .finish()
    }
}
