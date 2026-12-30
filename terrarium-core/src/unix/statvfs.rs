//! What is known about the filesystem that something is on.

/// How much room there is on the filesystem that something is on, which is what
/// [`unix::Filesystem::statvfs`] gives and `struct statvfs` in C.
///
/// Room is counted in blocks of [`Self::frsize`] bytes.
///
/// [`unix::Filesystem::statvfs`]: crate::unix::Filesystem::statvfs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatVfs {
    frsize: u64,
    blocks: u64,
    bfree: u64,
    bavail: u64,
}

impl StatVfs {
    /// There are no blocks until they are set.
    #[doc(hidden)]
    #[must_use]
    pub const fn new(frsize: u64) -> Self {
        Self {
            frsize,
            blocks: 0,
            bfree: 0,
            bavail: 0,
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
    pub const fn with_bfree(mut self, bfree: u64) -> Self {
        self.bfree = bfree;
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn with_bavail(mut self, bavail: u64) -> Self {
        self.bavail = bavail;
        self
    }

    /// How large a block is in bytes, which is `f_frsize` in C, or `f_bsize`
    /// where that is zero.
    #[must_use]
    pub const fn frsize(&self) -> u64 {
        self.frsize
    }

    /// How many blocks there are, in units of [`Self::frsize`], which is
    /// `f_blocks` in C.
    #[must_use]
    pub const fn blocks(&self) -> u64 {
        self.blocks
    }

    /// How many blocks are free, in units of [`Self::frsize`], which is
    /// `f_bfree` in C.
    #[must_use]
    pub const fn bfree(&self) -> u64 {
        self.bfree
    }

    /// How many blocks are free to users without privileges, in units of
    /// [`Self::frsize`], which is `f_bavail` in C.
    #[must_use]
    pub const fn bavail(&self) -> u64 {
        self.bavail
    }
}

/// What Linux knows about the filesystem that something is on, which is what
/// [`unix::Filesystem::statfs`] gives and `struct statfs` in C.
///
/// [`unix::Filesystem::statfs`]: crate::unix::Filesystem::statfs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatFs {
    f_type: u64,
}

impl StatFs {
    #[doc(hidden)]
    #[must_use]
    pub const fn new(f_type: u64) -> Self {
        Self { f_type }
    }

    /// What type of filesystem it is, which is `f_type` in C, such as
    /// `BTRFS_SUPER_MAGIC`.
    #[must_use]
    pub const fn f_type(&self) -> u64 {
        self.f_type
    }
}
