//! [<img alt="github" src="https://img.shields.io/badge/github-udoprog/terrarium-8da0cb?style=for-the-badge&logo=github" height="20">](https://github.com/udoprog/terrarium)
//! [<img alt="crates.io" src="https://img.shields.io/crates/v/terrarium.svg?style=for-the-badge&color=fc8d62&logo=rust" height="20">](https://crates.io/crates/terrarium)
//! [<img alt="docs.rs" src="https://img.shields.io/badge/docs.rs-terrarium-66c2a5?style=for-the-badge&logoColor=white&logo=data:image/svg+xml;base64,PHN2ZyByb2xlPSJpbWciIHhtbG5zPSJodHRwOi8vd3d3LnczLm9yZy8yMDAwL3N2ZyIgdmlld0JveD0iMCAwIDUxMiA1MTIiPjxwYXRoIGZpbGw9IiNmNWY1ZjUiIGQ9Ik00ODguNiAyNTAuMkwzOTIgMjE0VjEwNS41YzAtMTUtOS4zLTI4LjQtMjMuNC0zMy43bC0xMDAtMzcuNWMtOC4xLTMuMS0xNy4xLTMuMS0yNS4zIDBsLTEwMCAzNy41Yy0xNC4xIDUuMy0yMy40IDE4LjctMjMuNCAzMy43VjIxNGwtOTYuNiAzNi4yQzkuMyAyNTUuNSAwIDI2OC45IDAgMjgzLjlWMzk0YzAgMTMuNiA3LjcgMjYuMSAxOS45IDMyLjJsMTAwIDUwYzEwLjEgNS4xIDIyLjEgNS4xIDMyLjIgMGwxMDMuOS01MiAxMDMuOSA1MmMxMC4xIDUuMSAyMi4xIDUuMSAzMi4yIDBsMTAwLTUwYzEyLjItNi4xIDE5LjktMTguNiAxOS45LTMyLjJWMjgzLjljMC0xNS05LjMtMjguNC0yMy40LTMzLjd6TTM1OCAyMTQuOGwtODUgMzEuOXYtNjguMmw4NS0zN3Y3My4zek0xNTQgMTA0LjFsMTAyLTM4LjIgMTAyIDM4LjJ2LjZsLTEwMiA0MS40LTEwMi00MS40di0uNnptODQgMjkxLjFsLTg1IDQyLjV2LTc5LjFsODUtMzguOHY3NS40em0wLTExMmwtMTAyIDQxLjQtMTAyLTQxLjR2LS42bDEwMi0zOC4yIDEwMiAzOC4ydi42em0yNDAgMTEybC04NSA0Mi41di03OS4xbDg1LTM4Ljh2NzUuNHptMC0xMTJsLTEwMiA0MS40LTEwMi00MS40di0uNmwxMDItMzguMiAxMDIgMzguMnYuNnoiPjwvcGF0aD48L3N2Zz4K" height="20">](https://docs.rs/terrarium)
//!
//! A filesystem abstraction providing in memory, real, or staged filesystems.
//!
//! What is used outside of tests is [`RealFs`]. [`MemoryFs`] behaves the same
//! without touching anything, which is verified by running the same tests
//! against both of them. [`StagedFs`] goes on top of either, and holds on to
//! changes until they are applied.

#![no_std]
#![deny(missing_docs)]
#![cfg_attr(
    not(test),
    deny(
        clippy::pedantic,
        clippy::panic,
        clippy::expect_used,
        clippy::unwrap_used,
        clippy::unreachable
    )
)]

#[cfg(feature = "std")]
extern crate std;

#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(not(feature = "std"))]
compile_error!("The std crate is required.");

#[cfg(not(feature = "alloc"))]
compile_error!("The alloc crate is required.");

#[cfg(not(any(unix, windows)))]
compile_error!("Only Unix and Windows are supported.");

#[cfg(all(feature = "std", feature = "alloc", unix))]
mod capabilities;
#[cfg(all(feature = "std", feature = "alloc"))]
mod filesystem;
#[cfg(any(feature = "memory", feature = "staged"))]
mod memory;
#[cfg(all(feature = "std", feature = "alloc"))]
mod native;
#[cfg(any(feature = "memory", feature = "staged"))]
mod path;
#[cfg(all(feature = "std", feature = "alloc"))]
mod real;
#[cfg(any(feature = "memory", feature = "staged"))]
mod shared;
#[cfg(feature = "staged")]
mod staged;
#[cfg(test)]
mod tests;
#[cfg(all(feature = "std", feature = "alloc"))]
mod unix;
#[cfg(all(feature = "std", feature = "alloc"))]
mod windows;

#[cfg(all(feature = "std", feature = "alloc", unix))]
#[doc(inline)]
pub use self::capabilities::Capabilities;
#[cfg(feature = "memory")]
#[doc(inline)]
pub use self::memory::{MemoryFs, UnixMemory, WindowsMemory};
#[cfg(all(feature = "std", feature = "alloc"))]
#[doc(inline)]
pub use self::real::RealFs;
#[cfg(all(feature = "std", feature = "alloc", unix))]
#[doc(inline)]
pub use self::real::UnixReal;
#[cfg(all(feature = "std", feature = "alloc", windows))]
#[doc(inline)]
pub use self::real::WindowsReal;
#[cfg(feature = "staged")]
#[doc(inline)]
pub use self::staged::{
    ApplyError, Change, ChangeKind, Contents, Elsewhere, Operation, Reason, StagedFs, UnixStaged,
    WindowsStaged,
};
#[cfg(all(feature = "std", feature = "alloc"))]
#[doc(inline)]
pub use self::unix::UnixFilesystem;
#[cfg(all(feature = "std", feature = "alloc"))]
#[doc(inline)]
pub use self::windows::WindowsFilesystem;

#[cfg(all(feature = "std", feature = "alloc"))]
pub use self::filesystem::{DirEntry, File, FileId, Filesystem, Kind, Lock, Metadata};
