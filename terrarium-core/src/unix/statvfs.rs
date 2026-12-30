//! What is known about the filesystem that something is on.

/// How much room there is on the filesystem that something is on, which is what
/// [`unix::Filesystem::statvfs`] gives and `struct statvfs` in C.
///
/// Room is counted in blocks of [`Self::fragment_size`] bytes.
///
/// [`unix::Filesystem::statvfs`]: crate::unix::Filesystem::statvfs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatVfs {
    fragment_size: u64,
    blocks: u64,
    blocks_free: u64,
    blocks_available: u64,
}

impl StatVfs {
    /// There are no blocks until they are set.
    #[doc(hidden)]
    #[must_use]
    pub const fn new(fragment_size: u64) -> Self {
        Self {
            fragment_size,
            blocks: 0,
            blocks_free: 0,
            blocks_available: 0,
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn with_blocks(mut self, blocks: u64) -> Self {
        self.blocks = blocks;
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn with_blocks_free(mut self, blocks_free: u64) -> Self {
        self.blocks_free = blocks_free;
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn with_blocks_available(mut self, blocks_available: u64) -> Self {
        self.blocks_available = blocks_available;
        self
    }

    /// How large a block is in bytes, which is `f_frsize` in C, or `f_bsize`
    /// where that is zero.
    #[must_use]
    pub const fn fragment_size(&self) -> u64 {
        self.fragment_size
    }

    /// How many blocks there are, in units of [`Self::fragment_size`], which is
    /// `f_blocks` in C.
    #[must_use]
    pub const fn blocks(&self) -> u64 {
        self.blocks
    }

    /// How many blocks are free, in units of [`Self::fragment_size`], which is
    /// `f_bfree` in C.
    #[must_use]
    pub const fn blocks_free(&self) -> u64 {
        self.blocks_free
    }

    /// How many blocks are free to users without privileges, in units of
    /// [`Self::fragment_size`], which is `f_bavail` in C.
    #[must_use]
    pub const fn blocks_available(&self) -> u64 {
        self.blocks_available
    }
}

/// What Linux knows about the filesystem that something is on, which is what
/// [`unix::Filesystem::statfs`] gives and `struct statfs` in C.
///
/// [`unix::Filesystem::statfs`]: crate::unix::Filesystem::statfs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatFs {
    fs_type: u64,
}

impl StatFs {
    #[doc(hidden)]
    #[must_use]
    pub const fn new(fs_type: u64) -> Self {
        Self { fs_type }
    }

    /// What type of filesystem it is, which is `f_type` in C, such as
    /// `BTRFS_SUPER_MAGIC`.
    #[must_use]
    pub const fn fs_type(&self) -> u64 {
        self.fs_type
    }
}
