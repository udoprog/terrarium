//! Changes to a filesystem which are held in memory until they are applied.
//!
//! How that is done depends on the platform as much as the filesystem does, so
//! there is one for each: [`unix::Staged`] over bytes, and [`windows::Staged`]
//! over 16-bit units. Both are built and tested everywhere. [`StagedFs`] is
//! the one for this platform, with paths.
//!
//! [`unix::Staged`]: crate::unix::Staged
//! [`windows::Staged`]: crate::windows::Staged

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
