//! What may be done with something on the platform that this is built for, like
//! [`std::fs::Permissions`]. Each platform has its own in its module,
//! [`unix::Permissions`] and [`windows::Permissions`].
//!
//! [`unix::Permissions`]: crate::unix::Permissions
//! [`windows::Permissions`]: crate::windows::Permissions

use core::fmt;

use crate::native::NativePermissions;

/// What may be done with something, like [`std::fs::Permissions`]. It is what a
/// [`unix::Permissions`] or a [`windows::Permissions`] is, whichever this is
/// built for. The permission bits that only Unix has are there through
/// `unix::PermissionsExt`, like they are with std.
///
/// [`unix::Permissions`]: crate::unix::Permissions
/// [`windows::Permissions`]: crate::windows::Permissions
///
/// # Examples
///
/// ```
/// use terrarium::Memory;
///
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// let mut permissions = fs.metadata("/file")?.permissions();
/// permissions.set_readonly(true);
/// fs.set_permissions("/file", permissions)?;
/// assert!(fs.metadata("/file")?.permissions().readonly());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Permissions {
    pub(crate) inner: NativePermissions,
}

impl Permissions {
    #[doc(hidden)]
    #[must_use]
    pub const fn from_native(inner: NativePermissions) -> Self {
        Self { inner }
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn into_native(self) -> NativePermissions {
        self.inner
    }

    /// Whether it can only be read, like [`std::fs::Permissions::readonly`].
    /// On Unix that is that no bit for writing is set, which does not stop the
    /// superuser. On Windows it is the attribute for that.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// assert!(!fs.metadata("/file")?.permissions().readonly());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn readonly(&self) -> bool {
        self.inner.readonly()
    }

    /// Set whether it can only be read, like
    /// [`std::fs::Permissions::set_readonly`]. With `false` that lets
    /// *everyone* write on Unix, where `unix::PermissionsExt::set_mode` can
    /// let only some. This changes nothing in a filesystem, which
    /// [`Filesystem::set_permissions`] does.
    ///
    /// [`Filesystem::set_permissions`]: crate::Filesystem::set_permissions
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let mut permissions = fs.metadata("/file")?.permissions();
    /// permissions.set_readonly(true);
    /// assert!(permissions.readonly());
    /// assert!(!fs.metadata("/file")?.permissions().readonly());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn set_readonly(&mut self, readonly: bool) {
        self.inner.set_readonly(readonly);
    }
}

impl fmt::Debug for Permissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}
