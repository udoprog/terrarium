//! Changes to a filesystem which are held in memory until they are applied.
//!
//! How that is done depends on the platform as much as the filesystem does, so
//! there is one for each: [`unix::StagedFs`] over bytes, and [`windows::StagedFs`]
//! over 16-bit units. Both are built and tested everywhere. [`StagedFs`] is
//! the one for this platform, with paths.
//!
//! [`unix::StagedFs`]: crate::unix::StagedFs
//! [`windows::StagedFs`]: crate::windows::StagedFs

pub(crate) mod common;
#[cfg(any(unix, windows))]
mod fs;
pub(crate) mod types;

pub use self::common::Elsewhere;
#[cfg(any(unix, windows))]
pub use self::fs::StagedFs;
pub use self::types::{ApplyError, Change, ChangeKind, Contents, Operation, Reason};

#[cfg(test)]
pub(crate) use self::types::map_changes;
