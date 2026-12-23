//! What may be done with something in a filesystem that behaves like one on
//! Unix.

use core::fmt;

/// What can be set, which leaves out what type something is.
const BITS: u32 = 0o7777;

/// The bits that let anyone at all write.
const WRITE: u32 = 0o222;

/// What may be done with something in a filesystem that behaves like one on
/// Unix, which is its permission bits, like [`std::fs::Permissions`] with what
/// [`std::os::unix::fs::PermissionsExt`] adds. It can be used on every host
/// platform.
///
/// What type something is is not a part of this, so two are the same if they
/// let the same be done.
///
/// [`std::os::unix::fs::PermissionsExt`]: https://doc.rust-lang.org/std/os/unix/fs/trait.PermissionsExt.html
///
/// # Examples
///
/// ```
/// use terrarium::unix;
///
/// let fs = unix::Memory::new();
/// fs.put(b"/secret", b"hello")?;
/// let private = unix::Permissions::from_mode(0o600);
/// assert_ne!(fs.metadata(b"/secret")?.permissions(), private);
/// fs.set_permissions(b"/secret", private)?;
/// assert_eq!(fs.metadata(b"/secret")?.permissions(), private);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Permissions {
    mode: u32,
}

impl Permissions {
    /// Those with the permission bits of `mode` (`0o7777`), like
    /// [`PermissionsExt::from_mode`]. Anything else in it, such as what type
    /// something is, is left out.
    ///
    /// [`PermissionsExt::from_mode`]: https://doc.rust-lang.org/std/os/unix/fs/trait.PermissionsExt.html#tymethod.from_mode
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::Permissions;
    ///
    /// assert_eq!(Permissions::from_mode(0o640).mode(), 0o640);
    /// assert_eq!(Permissions::from_mode(0o100640).mode(), 0o640);
    /// ```
    #[must_use]
    pub const fn from_mode(mode: u32) -> Self {
        Self { mode: mode & BITS }
    }

    /// The permission bits (`0o7777`), like [`PermissionsExt::mode`] without
    /// what type it is, which [`Metadata::mode`] has.
    ///
    /// [`Metadata::mode`]: crate::unix::Metadata::mode
    /// [`PermissionsExt::mode`]: https://doc.rust-lang.org/std/os/unix/fs/trait.PermissionsExt.html#tymethod.mode
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/file", b"hello")?;
    /// assert_eq!(fs.metadata(b"/file")?.permissions().mode(), 0o644);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn mode(&self) -> u32 {
        self.mode
    }

    /// Set the permission bits to those of `mode`, like
    /// [`PermissionsExt::set_mode`]. This changes nothing in a filesystem,
    /// which [`Filesystem::set_permissions`] does.
    ///
    /// [`Filesystem::set_permissions`]: crate::unix::Filesystem::set_permissions
    /// [`PermissionsExt::set_mode`]: https://doc.rust-lang.org/std/os/unix/fs/trait.PermissionsExt.html#tymethod.set_mode
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::Permissions;
    ///
    /// let mut permissions = Permissions::from_mode(0o644);
    /// permissions.set_mode(0o600);
    /// assert_eq!(permissions.mode(), 0o600);
    /// ```
    pub const fn set_mode(&mut self, mode: u32) {
        *self = Self::from_mode(mode);
    }

    /// Whether nobody may write, like [`std::fs::Permissions::readonly`],
    /// which is that no bit for writing is set. The superuser still can.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::Permissions;
    ///
    /// assert!(Permissions::from_mode(0o444).readonly());
    /// assert!(!Permissions::from_mode(0o644).readonly());
    /// ```
    #[must_use]
    pub const fn readonly(&self) -> bool {
        self.mode & WRITE == 0
    }

    /// Set whether nobody may write, like
    /// [`std::fs::Permissions::set_readonly`]. With `false` that lets
    /// *everyone* write, so use [`Self::set_mode`] to let only some.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::Permissions;
    ///
    /// let mut permissions = Permissions::from_mode(0o644);
    /// permissions.set_readonly(true);
    /// assert_eq!(permissions.mode(), 0o444);
    /// permissions.set_readonly(false);
    /// assert_eq!(permissions.mode(), 0o666);
    /// ```
    pub const fn set_readonly(&mut self, readonly: bool) {
        if readonly {
            self.mode &= !WRITE;
        } else {
            self.mode |= WRITE;
        }
    }
}

impl fmt::Debug for Permissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Permissions")
            .field("mode", &format_args!("{:#o}", self.mode))
            .finish()
    }
}
