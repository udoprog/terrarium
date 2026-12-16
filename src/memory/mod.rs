//! Filesystems in memory. There is one for each platform, over what paths are
//! made of there, [`UnixMemory`] and [`WindowsMemory`], and [`MemoryFs`] is
//! the one for this platform with paths.
//! Both of them are built and tested on every platform.
//!
//! Each of them can also be the upper layer of an overlay, on top of another
//! filesystem, which is how changes are staged, see [`lower`].

mod common;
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
#[cfg_attr(
    not(all(feature = "staged", feature = "memory")),
    allow(
        dead_code,
        reason = "only staging is on top of something, and only plain memory is on top of nothing"
    )
)]
pub(crate) mod unix;
#[cfg_attr(
    not(all(feature = "staged", feature = "memory")),
    allow(
        dead_code,
        reason = "only staging is on top of something, and only plain memory is on top of nothing"
    )
)]
pub(crate) mod windows;

#[cfg(feature = "memory")]
mod fs;

#[cfg(feature = "memory")]
pub use self::fs::MemoryFs;
#[cfg(feature = "memory")]
pub use self::unix::UnixMemory;
#[cfg(feature = "memory")]
pub use self::windows::WindowsMemory;

#[cfg(feature = "staged")]
pub(crate) use self::common::NodeId;
