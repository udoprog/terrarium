//! The quota of a user.

use core::num::NonZero;

/// The disk quota of a user on a filesystem, which is what
/// [`unix::Filesystem::user_quota`] gives and `struct dqblk` in C.
///
/// [`unix::Filesystem::user_quota`]: crate::unix::Filesystem::user_quota
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskQuota {
    hard_limit: Option<NonZero<u64>>,
    soft_limit: Option<NonZero<u64>>,
    used: u64,
}

impl DiskQuota {
    /// There are no limits until they are set.
    #[doc(hidden)]
    #[must_use]
    pub const fn new(used: u64) -> Self {
        Self {
            hard_limit: None,
            soft_limit: None,
            used,
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn with_hard_limit(mut self, hard_limit: Option<NonZero<u64>>) -> Self {
        self.hard_limit = hard_limit;
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn with_soft_limit(mut self, soft_limit: Option<NonZero<u64>>) -> Self {
        self.soft_limit = soft_limit;
        self
    }

    /// How much can be used at most, in bytes, or [`None`] if there is no limit,
    /// which is `dqb_bhardlimit` in C, where it is in blocks of 1024 bytes and
    /// zero is no limit.
    #[must_use]
    pub const fn hard_limit(&self) -> Option<NonZero<u64>> {
        self.hard_limit
    }

    /// How much can be used before it is only allowed for a while, in bytes, or
    /// [`None`] if there is no limit, which is `dqb_bsoftlimit` in C, where it is
    /// in blocks of 1024 bytes and zero is no limit.
    #[must_use]
    pub const fn soft_limit(&self) -> Option<NonZero<u64>> {
        self.soft_limit
    }

    /// How much is used, in bytes, which is `dqb_curspace` in C.
    #[must_use]
    pub const fn used(&self) -> u64 {
        self.used
    }
}
