//! What may be done with something in a filesystem that behaves like one on
//! Windows.

/// What may be done with something in a filesystem that behaves like one on
/// Windows, which is whether it can only be read, like
/// [`std::fs::Permissions`]. It can be used on every host platform.
///
/// It is made from what something has, by [`Metadata::permissions`], like with
/// std.
///
/// [`Metadata::permissions`]: crate::windows::Metadata::permissions
///
/// # Examples
///
/// ```
/// use std::io::ErrorKind;
/// use terrarium::windows;
///
/// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// let fs = windows::Memory::new();
/// fs.put(&w(r"C:\file"), b"hello")?;
/// let mut permissions = fs.metadata(&w(r"C:\file"))?.permissions();
/// permissions.set_readonly(true);
/// fs.set_permissions(&w(r"C:\file"), permissions)?;
///
/// let options = windows::OpenOptions::new().write(true).clone();
/// let error = fs.open_with(&w(r"C:\file"), &options).unwrap_err();
/// assert_eq!(error.kind(), ErrorKind::PermissionDenied);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Permissions {
    readonly: bool,
}

impl Permissions {
    #[doc(hidden)]
    #[must_use]
    pub const fn from_readonly(readonly: bool) -> Self {
        Self { readonly }
    }

    /// Whether it can only be read, like [`std::fs::Permissions::readonly`],
    /// which is the attribute that Windows has for that. A file that has it
    /// can't be opened to write to it or be replaced, but it can be removed.
    /// It stops nothing from being done in a directory.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// assert!(!fs.metadata(&w(r"C:\file"))?.permissions().readonly());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn readonly(&self) -> bool {
        self.readonly
    }

    /// Set whether it can only be read, like
    /// [`std::fs::Permissions::set_readonly`]. This changes nothing in a
    /// filesystem, which [`Filesystem::set_permissions`] does.
    ///
    /// [`Filesystem::set_permissions`]: crate::windows::Filesystem::set_permissions
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\file"), b"hello")?;
    /// let mut permissions = fs.metadata(&w(r"C:\file"))?.permissions();
    /// permissions.set_readonly(true);
    /// assert!(permissions.readonly());
    /// assert!(!fs.metadata(&w(r"C:\file"))?.permissions().readonly());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn set_readonly(&mut self, readonly: bool) {
        self.readonly = readonly;
    }
}
