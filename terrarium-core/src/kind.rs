//! [`Kind`], which is what the `FileType` of either platform is made from.

/// What something in a filesystem is, with everything that only Unix has.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    File,
    Dir,
    Symlink,
    BlockDevice,
    CharDevice,
    Fifo,
    Socket,
    /// What none of the others are.
    Other,
}
