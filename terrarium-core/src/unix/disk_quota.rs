//! The quota of a user.

/// The disk quota of a user on a filesystem, which is what
/// [`unix::Filesystem::user_quota`] gives and `struct dqblk` in C.
///
/// [`unix::Filesystem::user_quota`]: crate::unix::Filesystem::user_quota
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_field_names, reason = "they are called this in C")]
pub struct DiskQuota {
    dqb_bhardlimit: u64,
    dqb_bsoftlimit: u64,
    dqb_curspace: u64,
}

impl DiskQuota {
    /// There are no limits until they are set.
    #[doc(hidden)]
    #[must_use]
    pub const fn new(dqb_curspace: u64) -> Self {
        Self {
            dqb_bhardlimit: 0,
            dqb_bsoftlimit: 0,
            dqb_curspace,
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn with_dqb_bhardlimit(mut self, dqb_bhardlimit: u64) -> Self {
        self.dqb_bhardlimit = dqb_bhardlimit;
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn with_dqb_bsoftlimit(mut self, dqb_bsoftlimit: u64) -> Self {
        self.dqb_bsoftlimit = dqb_bsoftlimit;
        self
    }

    /// How much can be used at most, in blocks of 1024 bytes, or zero if there
    /// is no limit, which is `dqb_bhardlimit` in C.
    #[must_use]
    pub const fn dqb_bhardlimit(&self) -> u64 {
        self.dqb_bhardlimit
    }

    /// How much can be used before it is only allowed for a while, in blocks of
    /// 1024 bytes, or zero if there is no limit, which is `dqb_bsoftlimit` in C.
    #[must_use]
    pub const fn dqb_bsoftlimit(&self) -> u64 {
        self.dqb_bsoftlimit
    }

    /// How much is used, in bytes, which is `dqb_curspace` in C.
    #[must_use]
    pub const fn dqb_curspace(&self) -> u64 {
        self.dqb_curspace
    }
}
