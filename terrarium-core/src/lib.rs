//! [<img alt="github" src="https://img.shields.io/badge/github-udoprog/terrarium-8da0cb?style=for-the-badge&logo=github" height="20">](https://github.com/udoprog/terrarium)
//! [<img alt="crates.io" src="https://img.shields.io/crates/v/terrarium-core.svg?style=for-the-badge&color=fc8d62&logo=rust" height="20">](https://crates.io/crates/terrarium-core)
//! [<img alt="site" src="https://img.shields.io/badge/site-terrarium--core-e78ac3?style=for-the-badge" height="20">](https://udoprog.github.io/terrarium/)
//! [<img alt="docs.rs" src="https://img.shields.io/badge/docs.rs-terrarium--core-66c2a5?style=for-the-badge&logoColor=white&logo=data:image/svg+xml;base64,PHN2ZyByb2xlPSJpbWciIHhtbG5zPSJodHRwOi8vd3d3LnczLm9yZy8yMDAwL3N2ZyIgdmlld0JveD0iMCAwIDUxMiA1MTIiPjxwYXRoIGZpbGw9IiNmNWY1ZjUiIGQ9Ik00ODguNiAyNTAuMkwzOTIgMjE0VjEwNS41YzAtMTUtOS4zLTI4LjQtMjMuNC0zMy43bC0xMDAtMzcuNWMtOC4xLTMuMS0xNy4xLTMuMS0yNS4zIDBsLTEwMCAzNy41Yy0xNC4xIDUuMy0yMy40IDE4LjctMjMuNCAzMy43VjIxNGwtOTYuNiAzNi4yQzkuMyAyNTUuNSAwIDI2OC45IDAgMjgzLjlWMzk0YzAgMTMuNiA3LjcgMjYuMSAxOS45IDMyLjJsMTAwIDUwYzEwLjEgNS4xIDIyLjEgNS4xIDMyLjIgMGwxMDMuOS01MiAxMDMuOSA1MmMxMC4xIDUuMSAyMi4xIDUuMSAzMi4yIDBsMTAwLTUwYzEyLjItNi4xIDE5LjktMTguNiAxOS45LTMyLjJWMjgzLjljMC0xNS05LjMtMjguNC0yMy40LTMzLjd6TTM1OCAyMTQuOGwtODUgMzEuOXYtNjguMmw4NS0zN3Y3My4zek0xNTQgMTA0LjFsMTAyLTM4LjIgMTAyIDM4LjJ2LjZsLTEwMiA0MS40LTEwMi00MS40di0uNnptODQgMjkxLjFsLTg1IDQyLjV2LTc5LjFsODUtMzguOHY3NS40em0wLTExMmwtMTAyIDQxLjQtMTAyLTQxLjR2LS42bDEwMi0zOC4yIDEwMiAzOC4ydi42em0yNDAgMTEybC04NSA0Mi41di03OS4xbDg1LTM4Ljh2NzUuNHptMC0xMTJsLTEwMiA0MS40LTEwMi00MS40di0uNmwxMDItMzguMiAxMDIgMzguMnYuNnoiPjwvcGF0aD48L3N2Zz4K" height="20">](https://docs.rs/terrarium-core)
//!
//! The filesystem handle of [terrarium], for libraries that work with any
//! filesystem.
//!
//! This has [`Filesystem`] and the types that go with it, and nothing that
//! makes one. A library that takes a [`Filesystem`] depends on this, and
//! whoever uses it makes one with [terrarium], which has the filesystem of the
//! operating system, ones in memory, and ones that stage changes. All of them
//! turn into the [`Filesystem`] that is here.
//!
//! This has no dependencies, and is meant to change as little as possible, so
//! that what a library exposes stays the same type when `terrarium` gets a new
//! version that is not compatible with the last.
//!
//! <br>
//!
//! ## Usage
//!
//! A library depends on this, and on [terrarium] only to be tested:
//!
//! ```toml
//! [dependencies]
//! terrarium-core = "1.2.0"
//!
//! [dev-dependencies]
//! terrarium = "0.10.0"
//! ```
//!
//! This works with Rust 1.88 and later.
//!
//! <br>
//!
//! ## Examples
//!
//! A library only needs what is here:
//!
//! ```
//! use std::io;
//! use std::path::Path;
//!
//! use terrarium_core::Filesystem;
//!
//! /// Write a configuration, unless there already is one.
//! pub fn install(fs: &Filesystem, dir: &Path) -> io::Result<()> {
//!     let path = dir.join("config.toml");
//!
//!     if fs.try_exists(&path)? {
//!         return Ok(());
//!     }
//!
//!     fs.create_dir_all(dir)?;
//!     fs.write(&path, "verbose = true\n")
//! }
//!
//! // What uses it decides what it works with, such as in a test.
//! let fs = Filesystem::from(terrarium::Memory::new());
//! install(&fs, Path::new("/app"))?;
//! assert_eq!(fs.read_to_string("/app/config.toml")?, "verbose = true\n");
//! # Ok::<(), io::Error>(())
//! ```
//!
//! <br>
//!
//! ## Paths on each platform
//!
//! [`Filesystem`] takes a [`Path`], and behaves like the platform that this is
//! built for. [`unix`] and [`windows`] each have everything for one platform,
//! which is there on every other platform too, and whose paths are what they
//! are made of there: bytes on Unix and 16-bit units on Windows. The
//! [`Filesystem`] here turns into the one in the module for the platform that
//! this is built for, and back, with `From`.
//!
//! Where it is built for neither of them, such as for WebAssembly, there is no
//! [`Filesystem`] here, and only the ones in [`unix`] and [`windows`].
//!
//! <br>
//!
//! ## Features
//!
//! * `std` and `alloc`, which are enabled by default and required.
//!
//! [terrarium]: https://docs.rs/terrarium
//! [`Path`]: std::path::Path

#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(docsrs, doc(auto_cfg(hide(feature, values("std", "alloc")))))]
#![deny(missing_docs)]
#![cfg_attr(
    not(test),
    deny(
        clippy::pedantic,
        clippy::panic,
        clippy::expect_used,
        clippy::unwrap_used,
        clippy::unreachable,
        clippy::indexing_slicing,
        clippy::string_slice,
        clippy::arithmetic_side_effects,
        clippy::todo,
        clippy::unimplemented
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

#[cfg(all(feature = "std", feature = "alloc"))]
#[doc(hidden)]
pub mod backend;
#[cfg(all(feature = "std", feature = "alloc"))]
mod capabilities;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
mod file_type;
#[cfg(all(feature = "std", feature = "alloc"))]
mod filesystem;
#[cfg(all(feature = "std", feature = "alloc"))]
mod kind;
#[cfg(all(feature = "std", feature = "alloc", target_os = "linux"))]
pub mod linux;
#[cfg(all(feature = "std", feature = "alloc"))]
mod metadata;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
mod native;
#[cfg(all(feature = "std", feature = "alloc"))]
mod permissions;
#[cfg(all(feature = "std", feature = "alloc"))]
mod read_dir;
#[cfg(test)]
mod tests;
#[cfg(all(feature = "std", feature = "alloc"))]
mod time;
#[cfg(all(feature = "std", feature = "alloc"))]
pub mod unix;
#[cfg(all(feature = "std", feature = "alloc"))]
mod vtable;
#[cfg(all(feature = "std", feature = "alloc"))]
pub mod windows;

#[cfg(all(feature = "std", feature = "alloc"))]
pub use self::capabilities::{Capabilities, ParseCapabilitiesError};
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
pub use self::file_type::FileType;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
pub use self::filesystem::{DirBuilder, FileTimes, Filesystem, OpenOptions};
#[cfg(all(feature = "std", feature = "alloc"))]
pub use self::filesystem::{File, FileId, Lock};
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
pub use self::metadata::Metadata;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
pub use self::permissions::Permissions;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
pub use self::read_dir::{DirEntry, ReadDir};
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
pub use self::time::SystemTime;
#[cfg(all(feature = "std", feature = "alloc"))]
pub use self::time::SystemTimeError;
