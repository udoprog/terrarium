//! What the filesystems in memory share, [`unix::MemoryFs`] and
//! [`windows::MemoryFs`], and [`MemoryFs`], which is the one for this platform
//! with paths. Both of them are built and tested on every platform.
//!
//! Each of them can also be the upper layer of an overlay, on top of another
//! filesystem, which is how changes are staged, see [`lower`].
//!
//! [`unix::MemoryFs`]: crate::unix::MemoryFs
//! [`windows::MemoryFs`]: crate::windows::MemoryFs

pub(crate) mod common;
#[cfg_attr(
    not(feature = "staged"),
    allow(dead_code, reason = "only what is staged is on top of something")
)]
pub(crate) mod file;
#[cfg_attr(
    not(feature = "staged"),
    allow(dead_code, reason = "only what is staged is on top of something")
)]
pub(crate) mod lower;

#[cfg(all(feature = "memory", any(unix, windows)))]
mod fs;

#[cfg(all(feature = "memory", any(unix, windows)))]
pub use self::fs::MemoryFs;

#[cfg(feature = "staged")]
pub(crate) use self::common::NodeId;
