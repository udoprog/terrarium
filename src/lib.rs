//! [<img alt="github" src="https://img.shields.io/badge/github-udoprog/terrarium-8da0cb?style=for-the-badge&logo=github" height="20">](https://github.com/udoprog/terrarium)
//! [<img alt="crates.io" src="https://img.shields.io/crates/v/terrarium.svg?style=for-the-badge&color=fc8d62&logo=rust" height="20">](https://crates.io/crates/terrarium)
//! [<img alt="site" src="https://img.shields.io/badge/site-terrarium-e78ac3?style=for-the-badge" height="20">](https://udoprog.github.io/terrarium/)
//! [<img alt="docs.rs" src="https://img.shields.io/badge/docs.rs-terrarium-66c2a5?style=for-the-badge&logoColor=white&logo=data:image/svg+xml;base64,PHN2ZyByb2xlPSJpbWciIHhtbG5zPSJodHRwOi8vd3d3LnczLm9yZy8yMDAwL3N2ZyIgdmlld0JveD0iMCAwIDUxMiA1MTIiPjxwYXRoIGZpbGw9IiNmNWY1ZjUiIGQ9Ik00ODguNiAyNTAuMkwzOTIgMjE0VjEwNS41YzAtMTUtOS4zLTI4LjQtMjMuNC0zMy43bC0xMDAtMzcuNWMtOC4xLTMuMS0xNy4xLTMuMS0yNS4zIDBsLTEwMCAzNy41Yy0xNC4xIDUuMy0yMy40IDE4LjctMjMuNCAzMy43VjIxNGwtOTYuNiAzNi4yQzkuMyAyNTUuNSAwIDI2OC45IDAgMjgzLjlWMzk0YzAgMTMuNiA3LjcgMjYuMSAxOS45IDMyLjJsMTAwIDUwYzEwLjEgNS4xIDIyLjEgNS4xIDMyLjIgMGwxMDMuOS01MiAxMDMuOSA1MmMxMC4xIDUuMSAyMi4xIDUuMSAzMi4yIDBsMTAwLTUwYzEyLjItNi4xIDE5LjktMTguNiAxOS45LTMyLjJWMjgzLjljMC0xNS05LjMtMjguNC0yMy40LTMzLjd6TTM1OCAyMTQuOGwtODUgMzEuOXYtNjguMmw4NS0zN3Y3My4zek0xNTQgMTA0LjFsMTAyLTM4LjIgMTAyIDM4LjJ2LjZsLTEwMiA0MS40LTEwMi00MS40di0uNnptODQgMjkxLjFsLTg1IDQyLjV2LTc5LjFsODUtMzguOHY3NS40em0wLTExMmwtMTAyIDQxLjQtMTAyLTQxLjR2LS42bDEwMi0zOC4yIDEwMiAzOC4ydi42em0yNDAgMTEybC04NSA0Mi41di03OS4xbDg1LTM4Ljh2NzUuNHptMC0xMTJsLTEwMiA0MS40LTEwMi00MS40di0uNmwxMDItMzguMiAxMDIgMzguMnYuNnoiPjwvcGF0aD48L3N2Zz4K" height="20">](https://docs.rs/terrarium)
//!
//! A filesystem abstraction providing in memory, real, or staged filesystems.
//!
//! Code which works with files is written once, against [`Filesystem`], and is
//! then given whichever filesystem fits:
//!
//! * [`RealFs`] is the filesystem of the operating system.
//! * [`MemoryFs`] only exists in memory, for tests. It behaves like the real
//!   one on the platform that it is built for, which is checked by running the
//!   same tests against both of them. It can also be told to fail, to test
//!   what happens when something does.
//! * [`StagedFs`] goes on top of any other filesystem, and holds on to every
//!   change instead of making it. What would change can be looked at with
//!   [`StagedFs::changes`] and [`StagedFs::operations`], and is only done with
//!   [`StagedFs::apply`]. Nothing is done at all if the filesystem below was
//!   changed by something else in the meantime.
//!
//! The filesystems in memory try to be accurate rather than just convenient,
//! and the one for Windows is there on every platform. [`windows::Memory`]
//! behaves like Windows does:
//!
//! * A path can start from a drive, a share or a device, and each drive has a
//!   current directory of its own, so `C:file` is in that directory and not in
//!   the root of `C:`.
//! * Both `\` and `/` separate names, and `..` takes away the name before it
//!   before anything is looked up, unless the path starts with `\\?\`.
//! * Names that only differ by case are the same name.
//! * A name loses dots and spaces at its end like Win32 takes them away, can
//!   be no longer than 255 units, and can't have a character in it that NTFS
//!   does not allow, like `?` or `|`. Alternate data streams, which a colon
//!   names, are not kept.
//! * A symbolic link is made to be to a file or to a directory, and is removed
//!   like what it is to.
//! * What fails, fails like it does there, such as creating a file where a
//!   directory is being denied rather than told that it already exists.
//! * There are no permission bits.
//!
//! [`unix::Memory`] does the same for Unix, where `..` after a symbolic link
//! goes to the parent of what it leads to, and files have permission bits.
//!
//! This matters because most code is written and tested on one platform, and
//! how the others differ is found by those who use it there. With these, it
//! can be found by an ordinary test, on any machine, in no time, without a
//! Windows machine to run it on. How close they are to the real thing is
//! checked by running the same tests against them and against the real
//! filesystem of each platform.
//!
//! ```
//! use terrarium::windows;
//!
//! let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
//!
//! // This is Windows, wherever it runs.
//! let fs = windows::Memory::new();
//! fs.put(&w(r"C:\Projects\Notes.txt"), b"hello")?;
//! fs.set_current_dir(&w(r"C:\projects"))?;
//!
//! // The current directory of `C:`, by a name of another case.
//! assert_eq!(fs.metadata(&w("C:NOTES.TXT"))?.len(), 5);
//!
//! // `missing` is taken away by `..` before it is looked for.
//! assert_eq!(fs.metadata(&w("C:/missing/../projects/notes.txt"))?.len(), 5);
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! <br>
//!
//! ## Examples
//!
//! Here something is staged on top of a filesystem in memory, and the same
//! `install` would work just as well with `&RealFs`.
//!
//! ```
//! use std::io::{self, Write};
//! use std::path::Path;
//! use std::sync::Arc;
//!
//! use terrarium::{ChangeKind, Filesystem, MemoryFs, StagedFs};
//!
//! /// Write a configuration, unless there already is one.
//! fn install(fs: &dyn Filesystem, dir: &Path) -> io::Result<()> {
//!     fs.create_dir_all(dir)?;
//!
//!     let mut file = match fs.create(&dir.join("config.toml")) {
//!         Ok(file) => file,
//!         Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
//!         Err(e) => return Err(e),
//!     };
//!     file.write_all(b"verbose = true\n")?;
//!     file.flush()
//! }
//!
//! let base = Arc::new(MemoryFs::new());
//! let staged = StagedFs::new(base.clone());
//! install(&staged, Path::new("/app"))?;
//!
//! // Nothing has been done to the filesystem below yet, but what would be done
//! // can be looked at.
//! assert!(base.list("/").is_empty());
//!
//! let changes = staged.changes()?;
//! assert!(changes.iter().any(|c| c.path.ends_with("app/config.toml")));
//! assert!(changes.iter().all(|c| c.change == ChangeKind::Created));
//!
//! staged.apply()?;
//!
//! let fs: &dyn Filesystem = &*base;
//! assert_eq!(fs.read_to_string(Path::new("/app/config.toml"))?, "verbose = true\n");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! <br>
//!
//! ## Paths on each platform
//!
//! A path is bytes on Unix and UTF-16 on Windows, where it does not have to be
//! valid either. [`Path`] is only used by [`RealFs`], [`MemoryFs`] and
//! [`StagedFs`], which turn it into what it is made of on the platform that this
//! is built for, and back, without anything being lost.
//!
//! Below them is everything for one platform, in a module of its own:
//! [`unix`], where paths are `&[u8]`, and [`windows`], where they are
//! `&[u16]`. Each has a `Filesystem` which is what the filesystems for that
//! platform are, along with the `Metadata`, `FileType`, `ReadDir` and
//! `OpenOptions` that go with it:
//!
//! * [`unix::Memory`] and [`windows::Memory`] are in memory, and
//!   [`unix::Staged`] and [`windows::Staged`] stage changes. These are there on
//!   every platform, so how something behaves on Windows can be tested on
//!   Linux, and the other way around.
//! * `unix::Real` and `windows::Real` are the real ones, and are only there on
//!   their own platform. They call the C library and the Windows API directly,
//!   so that a path does not have to be allocated to be used.
//!
//! On a target that is neither Unix nor Windows, such as
//! `wasm32-unknown-unknown`, there is only what is in [`unix`] and
//! [`windows`], without a `Real`, since there is no [`Path`] there that units
//! can be turned into and back. Where there is no clock, as on
//! `wasm32-unknown-unknown`, the times kept in memory start at the Unix epoch.
//!
//! <br>
//!
//! ## Features
//!
//! All of these are enabled by default.
//!
//! * `std` and `alloc`, which are required. [`RealFs`] and the traits are
//!   always there.
//! * `memory`, which enables [`MemoryFs`], [`unix::Memory`] and
//!   [`windows::Memory`].
//! * `staged`, which enables [`StagedFs`], [`unix::Staged`] and
//!   [`windows::Staged`].
//!
//! [`Path`]: std::path::Path

#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(docsrs, doc(auto_cfg))]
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

#[cfg(all(feature = "std", feature = "alloc"))]
mod capabilities;
#[cfg(all(feature = "std", feature = "alloc"))]
mod dir_builder;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
mod file_type;
#[cfg(all(feature = "std", feature = "alloc"))]
#[cfg_attr(
    not(any(unix, windows, feature = "memory", feature = "staged")),
    allow(
        dead_code,
        unused_imports,
        reason = "without a filesystem for this platform nor in memory, nothing makes files"
    )
)]
mod filesystem;
#[cfg(any(feature = "memory", feature = "staged"))]
mod memory;
#[cfg(all(feature = "std", feature = "alloc"))]
mod metadata;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
mod native;
#[cfg(all(feature = "std", feature = "alloc"))]
mod open_options;
#[cfg(all(feature = "std", feature = "alloc"))]
mod read_dir;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
mod real;
#[cfg(any(feature = "memory", feature = "staged"))]
mod shared;
#[cfg(feature = "staged")]
mod staged;
#[cfg(test)]
mod tests;
#[cfg(all(feature = "std", feature = "alloc"))]
pub mod unix;
#[cfg(all(feature = "std", feature = "alloc"))]
pub mod windows;

#[cfg(all(feature = "std", feature = "alloc"))]
#[doc(inline)]
pub use self::capabilities::Capabilities;
#[cfg(all(feature = "memory", any(unix, windows)))]
#[doc(inline)]
pub use self::memory::MemoryFs;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
#[doc(inline)]
pub use self::real::RealFs;
#[cfg(all(feature = "staged", any(unix, windows)))]
#[doc(inline)]
pub use self::staged::StagedFs;
#[cfg(feature = "staged")]
#[doc(inline)]
pub use self::staged::{ApplyError, Change, ChangeKind, Contents, Elsewhere, Operation, Reason};

#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
pub use self::file_type::FileType;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
pub use self::filesystem::{DirBuilder, Filesystem, OpenOptions};
#[cfg(all(feature = "std", feature = "alloc"))]
pub use self::filesystem::{File, FileId, Kind, Lock};
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
pub use self::metadata::Metadata;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
pub use self::read_dir::{DirEntry, ReadDir};
