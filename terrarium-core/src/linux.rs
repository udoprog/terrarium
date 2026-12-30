//! What only Linux has, like [`std::os::linux`]. What it has in common with the
//! rest of Unix is in [`unix`](crate::unix).

use std::io;
use std::path::Path;

use crate::backend::unix::Sealed;
use crate::native;
use crate::unix::{DiskQuota, StatFs};

/// What only Linux has of what a [`Filesystem`](crate::Filesystem) does. Those
/// in [terrarium](https://docs.rs/terrarium) have it as well. It can't be
/// implemented outside of these crates.
///
/// # Examples
///
/// ```
/// use terrarium::linux::FilesystemExt;
/// use terrarium::{Filesystem, Real};
///
/// const PROC_SUPER_MAGIC: u64 = 0x9fa0;
///
/// let fs = Filesystem::from(Real::new());
/// assert_eq!(fs.statfs("/proc")?.f_type(), PROC_SUPER_MAGIC);
/// # Ok::<(), std::io::Error>(())
/// ```
pub trait FilesystemExt: Sealed {
    /// What is known about the filesystem that a path is on, following symbolic
    /// links, which is `statfs` in C.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::Unsupported`] if the filesystem can't do this. It can
    /// fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Real;
    /// use terrarium::linux::FilesystemExt;
    ///
    /// const PROC_SUPER_MAGIC: u64 = 0x9fa0;
    ///
    /// assert_eq!(Real::new().statfs("/proc")?.f_type(), PROC_SUPER_MAGIC);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn statfs(&self, path: impl AsRef<Path>) -> io::Result<StatFs> {
        _ = path;
        Err(io::ErrorKind::Unsupported.into())
    }

    /// The quota that a user has on the filesystem that a path is on, following
    /// symbolic links, which is `quotactl_fd` in C with `Q_GETQUOTA` and
    /// `USRQUOTA`.
    ///
    /// # Errors
    ///
    /// Having no quota is an error, which is the one of the operating system:
    /// `ESRCH` if the filesystem has none for users, and `ENOSYS` if it can't
    /// have any or the kernel is older than 5.14.
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::Unsupported`] if the filesystem can't do this. It can
    /// fail for other reasons as well, such as when asking for the quota of
    /// another user.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use terrarium::Real;
    /// use terrarium::linux::FilesystemExt;
    ///
    /// let quota = Real::new().user_quota("/home", 1000)?;
    /// println!("{} bytes used", quota.dqb_curspace());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn user_quota(&self, path: impl AsRef<Path>, uid: u32) -> io::Result<DiskQuota> {
        _ = (path, uid);
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl FilesystemExt for crate::Filesystem {
    #[inline]
    fn statfs(&self, path: impl AsRef<Path>) -> io::Result<StatFs> {
        self.inner.statfs(&*native::path(path.as_ref()))
    }

    #[inline]
    fn user_quota(&self, path: impl AsRef<Path>, uid: u32) -> io::Result<DiskQuota> {
        self.inner.user_quota(&*native::path(path.as_ref()), uid)
    }
}
