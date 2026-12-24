//! What may be done with something on the platform that this is built for, like
//! [`std::fs::Permissions`], and [`AnyPermissions`], which are those of either
//! platform. Each platform has its own in its module, [`unix::Permissions`] and
//! [`windows::Permissions`].
//!
//! [`unix::Permissions`]: crate::unix::Permissions
//! [`windows::Permissions`]: crate::windows::Permissions

#[cfg(any(unix, windows))]
use core::fmt;

#[cfg(any(unix, windows))]
use crate::native::NativePermissions;
use crate::{unix, windows};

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
#[cfg(any(unix, windows))]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Permissions {
    pub(crate) inner: NativePermissions,
}

#[cfg(any(unix, windows))]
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

#[cfg(any(unix, windows))]
impl fmt::Debug for Permissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

/// What an open file is given, which are the permissions of the platform that
/// what sets them is built for. The file can behave like one on the other, so
/// it asks for those of its own.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnyPermissions {
    Unix(unix::Permissions),
    Windows(windows::Permissions),
}

impl AnyPermissions {
    /// As on Unix, for a file that has those that are `current`. These are kept
    /// if all that is asked for is whether it can only be read, and that is what
    /// they already say.
    #[must_use]
    pub const fn on_unix(self, current: unix::Permissions) -> unix::Permissions {
        match self {
            Self::Unix(permissions) => permissions,
            Self::Windows(permissions) => {
                let mut out = current;

                if current.readonly() != permissions.readonly() {
                    out.set_readonly(permissions.readonly());
                }

                out
            }
        }
    }

    /// As on Windows, which only has whether it can only be read.
    #[must_use]
    pub const fn on_windows(self) -> windows::Permissions {
        match self {
            Self::Unix(permissions) => windows::Permissions::from_readonly(permissions.readonly()),
            Self::Windows(permissions) => permissions,
        }
    }
}

impl From<unix::Permissions> for AnyPermissions {
    fn from(permissions: unix::Permissions) -> Self {
        Self::Unix(permissions)
    }
}

impl From<windows::Permissions> for AnyPermissions {
    fn from(permissions: windows::Permissions) -> Self {
        Self::Windows(permissions)
    }
}
