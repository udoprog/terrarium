//! Changes to a filesystem which are held in memory until they are applied.
//!
//! How that is done depends on the platform as much as the filesystem does, so
//! there is one for each: [`UnixStaged`] over bytes, and [`WindowsStaged`]
//! over 16-bit units. Both are built and tested everywhere. [`StagedFs`] is
//! the one for this platform, with paths.

mod common;
mod fs;
mod types;
#[cfg_attr(
    not(unix),
    allow(dead_code, reason = "only StagedFs on Unix uses some of it, and tests")
)]
pub(crate) mod unix;
#[cfg_attr(
    not(windows),
    allow(
        dead_code,
        reason = "only StagedFs on Windows uses some of it, and tests"
    )
)]
pub(crate) mod windows;

pub use self::common::Elsewhere;
pub use self::fs::StagedFs;
pub use self::types::{ApplyError, Change, ChangeKind, Contents, Operation, Reason};
pub use self::unix::UnixStaged;
pub use self::windows::WindowsStaged;

#[cfg(test)]
pub(crate) use self::types::Units;
