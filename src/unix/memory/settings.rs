//! How large the filesystems in [`Memory`] say that they are, and what else is
//! known about them that is not worked out from what is in them.
//!
//! [`Memory`]: crate::unix::Memory

use core::num::NonZero;
use std::collections::HashMap;

use crate::unix::{DiskQuota, StatVfs};

/// How large a block is, which is what every file takes a whole number of.
const BLOCK: u64 = 4096;

/// How large the blocks are that the limits of a quota are counted in.
const QUOTA_BLOCK: u64 = 1024;

const TMPFS_MAGIC: u64 = 0x0102_1994;

/// How many bytes the blocks that a file takes are.
pub(super) const fn allocated(len: u64) -> u64 {
    len.div_ceil(BLOCK).saturating_mul(BLOCK)
}

/// What one of the filesystems has been set up to be.
pub(super) struct Settings {
    pub(super) capacity: u64,
    pub(super) reserved: u64,
    pub(super) fs_type: u64,
    /// By the user that has it.
    pub(super) quotas: HashMap<u32, QuotaConfig>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            capacity: 1 << 40,
            reserved: 0,
            fs_type: TMPFS_MAGIC,
            quotas: HashMap::new(),
        }
    }
}

impl Settings {
    /// How much room there is with this many bytes of blocks in use.
    pub(super) const fn statvfs(&self, used: u64) -> StatVfs {
        let blocks = self.capacity / BLOCK;
        let blocks_free = blocks.saturating_sub(used.div_ceil(BLOCK));
        let blocks_available = blocks_free.saturating_sub(self.reserved.div_ceil(BLOCK));

        StatVfs::new(BLOCK)
            .with_blocks(blocks)
            .with_blocks_free(blocks_free)
            .with_blocks_available(blocks_available)
    }
}

/// How much room there is on a filesystem that has none, such as procfs.
pub(super) const NO_ROOM: StatVfs = StatVfs::new(BLOCK);

/// The disk quota that a user is given with [`Memory::set_user_quota`].
///
/// There are no limits until they are set. They are only what
/// [`Memory::user_quota`] says, and writing more than them does not fail.
///
/// [`Memory::set_user_quota`]: crate::unix::Memory::set_user_quota
/// [`Memory::user_quota`]: crate::unix::Memory::user_quota
///
/// # Examples
///
/// ```
/// use std::num::NonZero;
///
/// use terrarium::unix::{self, QuotaConfig};
///
/// let fs = unix::Memory::new();
/// fs.put(b"/file", b"hello")?;
/// fs.set_owner(b"/file", 1000, 1000)?;
///
/// let quota = QuotaConfig::new()
///     .with_hard_limit(NonZero::new(24 << 30))
///     .with_used_elsewhere(20 << 30);
/// fs.set_user_quota(b"/", 1000, quota)?;
///
/// let quota = fs.user_quota(b"/", 1000)?;
/// assert_eq!(quota.hard_limit(), NonZero::new(24 << 30));
/// assert_eq!(quota.used(), (20 << 30) + 4096);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct QuotaConfig {
    hard_limit: Option<NonZero<u64>>,
    soft_limit: Option<NonZero<u64>>,
    used_elsewhere: u64,
}

impl QuotaConfig {
    /// Construct a quota without limits.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, QuotaConfig};
    ///
    /// let fs = unix::Memory::new();
    /// fs.set_user_quota(b"/", 1000, QuotaConfig::new())?;
    /// assert_eq!(fs.user_quota(b"/", 1000)?.hard_limit(), None);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self {
            hard_limit: None,
            soft_limit: None,
            used_elsewhere: 0,
        }
    }

    /// Set how much can be used at most, in bytes, or [`None`] for no limit. It
    /// is rounded up to whole blocks of 1024 bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::num::NonZero;
    ///
    /// use terrarium::unix::{self, QuotaConfig};
    ///
    /// let fs = unix::Memory::new();
    /// fs.set_user_quota(b"/", 1000, QuotaConfig::new().with_hard_limit(NonZero::new(1 << 20)))?;
    /// assert_eq!(fs.user_quota(b"/", 1000)?.hard_limit(), NonZero::new(1 << 20));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_hard_limit(mut self, bytes: Option<NonZero<u64>>) -> Self {
        self.hard_limit = bytes;
        self
    }

    /// Set how much can be used before it is only allowed for a while, in
    /// bytes, or [`None`] for no limit. It is rounded up to whole blocks of 1024
    /// bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::num::NonZero;
    ///
    /// use terrarium::unix::{self, QuotaConfig};
    ///
    /// let fs = unix::Memory::new();
    /// fs.set_user_quota(b"/", 1000, QuotaConfig::new().with_soft_limit(NonZero::new(1 << 20)))?;
    /// assert_eq!(fs.user_quota(b"/", 1000)?.soft_limit(), NonZero::new(1 << 20));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_soft_limit(mut self, bytes: Option<NonZero<u64>>) -> Self {
        self.soft_limit = bytes;
        self
    }

    /// Set how many bytes the user has in use besides the files that are there,
    /// so that much can be in use without being in memory.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, QuotaConfig};
    ///
    /// let fs = unix::Memory::new();
    /// fs.set_user_quota(b"/", 1000, QuotaConfig::new().with_used_elsewhere(20 << 30))?;
    /// assert_eq!(fs.user_quota(b"/", 1000)?.used(), 20 << 30);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_used_elsewhere(mut self, bytes: u64) -> Self {
        self.used_elsewhere = bytes;
        self
    }

    /// What it is with this many bytes of blocks in use by files.
    pub(super) const fn disk_quota(&self, used: u64) -> DiskQuota {
        DiskQuota::new(self.used_elsewhere.saturating_add(used))
            .with_hard_limit(limit(self.hard_limit))
            .with_soft_limit(limit(self.soft_limit))
    }
}

/// A limit in bytes, rounded up to the blocks it is counted in.
const fn whole_blocks(bytes: u64) -> u64 {
    bytes.div_ceil(QUOTA_BLOCK).saturating_mul(QUOTA_BLOCK)
}

/// The limit that a quota has, which is in whole blocks.
const fn limit(bytes: Option<NonZero<u64>>) -> Option<NonZero<u64>> {
    match bytes {
        Some(bytes) => NonZero::new(whole_blocks(bytes.get())),
        None => None,
    }
}
