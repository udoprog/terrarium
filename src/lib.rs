//! [<img alt="github" src="https://img.shields.io/badge/github-udoprog/terrarium-8da0cb?style=for-the-badge&logo=github" height="20">](https://github.com/udoprog/terrarium)
//! [<img alt="crates.io" src="https://img.shields.io/crates/v/terrarium.svg?style=for-the-badge&color=fc8d62&logo=rust" height="20">](https://crates.io/crates/terrarium)
//! [<img alt="site" src="https://img.shields.io/badge/site-terrarium-e78ac3?style=for-the-badge" height="20">](https://udoprog.github.io/terrarium/)
//! [<img alt="docs.rs" src="https://img.shields.io/badge/docs.rs-terrarium-66c2a5?style=for-the-badge&logoColor=white&logo=data:image/svg+xml;base64,PHN2ZyByb2xlPSJpbWciIHhtbG5zPSJodHRwOi8vd3d3LnczLm9yZy8yMDAwL3N2ZyIgdmlld0JveD0iMCAwIDUxMiA1MTIiPjxwYXRoIGZpbGw9IiNmNWY1ZjUiIGQ9Ik00ODguNiAyNTAuMkwzOTIgMjE0VjEwNS41YzAtMTUtOS4zLTI4LjQtMjMuNC0zMy43bC0xMDAtMzcuNWMtOC4xLTMuMS0xNy4xLTMuMS0yNS4zIDBsLTEwMCAzNy41Yy0xNC4xIDUuMy0yMy40IDE4LjctMjMuNCAzMy43VjIxNGwtOTYuNiAzNi4yQzkuMyAyNTUuNSAwIDI2OC45IDAgMjgzLjlWMzk0YzAgMTMuNiA3LjcgMjYuMSAxOS45IDMyLjJsMTAwIDUwYzEwLjEgNS4xIDIyLjEgNS4xIDMyLjIgMGwxMDMuOS01MiAxMDMuOSA1MmMxMC4xIDUuMSAyMi4xIDUuMSAzMi4yIDBsMTAwLTUwYzEyLjItNi4xIDE5LjktMTguNiAxOS45LTMyLjJWMjgzLjljMC0xNS05LjMtMjguNC0yMy40LTMzLjd6TTM1OCAyMTQuOGwtODUgMzEuOXYtNjguMmw4NS0zN3Y3My4zek0xNTQgMTA0LjFsMTAyLTM4LjIgMTAyIDM4LjJ2LjZsLTEwMiA0MS40LTEwMi00MS40di0uNnptODQgMjkxLjFsLTg1IDQyLjV2LTc5LjFsODUtMzguOHY3NS40em0wLTExMmwtMTAyIDQxLjQtMTAyLTQxLjR2LS42bDEwMi0zOC4yIDEwMiAzOC4ydi42em0yNDAgMTEybC04NSA0Mi41di03OS4xbDg1LTM4Ljh2NzUuNHptMC0xMTJsLTEwMiA0MS40LTEwMi00MS40di0uNmwxMDItMzguMiAxMDIgMzguMnYuNnoiPjwvcGF0aD48L3N2Zz4K" height="20">](https://docs.rs/terrarium)
//!
//! Write code that works with files once, and test it in memory against how
//! Windows and Unix really behave, on any machine.
//!
//! Code that touches files is hard to test well. Tests against a real directory
//! are slow, can't easily make things fail, and only show how the platform they
//! run on behaves: what Windows does with `C:file`, a name of another case or a
//! trailing dot tends to be found by whoever runs it there first.
//!
//! terrarium puts every filesystem behind one type, [`Filesystem`], which each
//! of them turns into. Code is written once against it and handed the
//! filesystem that fits: [`Real`] in production, [`Memory`] in tests, and
//! [`Staged`] on top of either to collect changes, inspect them, and only then
//! apply them.
//!
//! **[Try it in the browser]**: the site runs a Unix and a Windows shell over
//! staged filesystems in memory, with the changes they would make shown beside
//! them.
//!
//! [Try it in the browser]: https://udoprog.github.io/terrarium/
//!
//! * **Every platform, on any machine.** [`windows::Memory`] behaves like
//!   Windows and [`unix::Memory`] like Linux, or like macOS with
//!   [`unix::Memory::new_apfs`], wherever the tests run: drives with current
//!   directories of their own, names of another case, what NTFS allows in a
//!   name, symbolic links and permission bits.
//! * **Accurate, not just convenient.** The same tests run against the
//!   filesystems in memory and the real one of each platform, down to the
//!   errors they fail with.
//! * **Failures on demand.** A filesystem in memory can be told to fail, with
//!   [`Memory::fail`] and [`Memory::fail_reads`], to refuse a change or do
//!   something right before it with [`Memory::before_change`], and to have a
//!   directory be another filesystem with [`Memory::add_filesystem`].
//! * **`/proc` and `/sys` on any machine.** [`unix::Memory::add_procfs`] and
//!   [`unix::Memory::add_sysfs`] mount processes, memory, sockets and cgroups
//!   that a test describes and changes as it goes.
//! * **Safe changes.** [`Staged`] holds on to every change instead of making
//!   it, shows what it would do with [`Staged::changes`], and does nothing on
//!   [`Staged::apply`] if the filesystem below was changed in the meantime.
//! * **Nothing lost.** Paths are bytes on Unix and UTF-16 on Windows, need not
//!   be valid, and are never converted lossily.
//!
//! <br>
//!
//! ## Examples
//!
//! Here something is staged on top of a filesystem in memory, and the same
//! `install` would work just as well with `Real` turned into a `Filesystem`.
//!
//! ```
//! use std::io::{self, Write};
//! use std::path::Path;
//!
//! use terrarium::{ChangeKind, Filesystem, Memory, Staged};
//!
//! /// Write a configuration, unless there already is one.
//! fn install(fs: &Filesystem, dir: &Path) -> io::Result<()> {
//!     fs.create_dir_all(dir)?;
//!
//!     let mut file = match fs.create_new(&dir.join("config.toml")) {
//!         Ok(file) => file,
//!         Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
//!         Err(e) => return Err(e),
//!     };
//!     file.write_all(b"verbose = true\n")?;
//!     file.flush()
//! }
//!
//! let base = Memory::new();
//! let staged = Staged::new(base.clone());
//! install(&staged.clone().into(), Path::new("/app"))?;
//!
//! // Nothing has been done to the filesystem below yet, but what would be done
//! // can be looked at.
//! assert!(base.read_dir("/")?.next().is_none());
//!
//! let changes = staged.changes()?;
//! assert!(changes.iter().any(|c| c.path.ends_with("app/config.toml")));
//! assert!(changes.iter().all(|c| c.change == ChangeKind::Created));
//!
//! staged.apply()?;
//!
//! assert_eq!(base.read_to_string("/app/config.toml")?, "verbose = true\n");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! <br>
//!
//! ## Paths on each platform
//!
//! A path is bytes on Unix and UTF-16 on Windows, where it does not have to be
//! valid either. [`Path`] is only used by [`Real`], [`Memory`] and
//! [`Staged`], which turn it into what it is made of on the platform that this
//! is built for, and back, without anything being lost.
//!
//! Below them is everything for one platform, in a module of its own:
//! [`unix`], where a [`unix::Path`] is bytes, and [`windows`], where a
//! [`windows::Path`] is 16-bit units. Each has a `Filesystem` which the
//! filesystems for that platform turn into, along with the `Metadata`,
//! `FileType`, `ReadDir` and `OpenOptions` that go with it:
//!
//! * [`unix::Memory`] and [`windows::Memory`] are in memory, and
//!   [`unix::Staged`] and [`windows::Staged`] stage changes. These are there on
//!   every platform, so how something behaves on Windows can be tested on
//!   Linux, and the other way around.
//! * `unix::Real` and `windows::Real` are the real ones, and are only there on
//!   their own platform. They call the C library and the Windows API directly,
//!   so that a path does not have to be allocated to be used.
//!
//! [`Filesystem`] turns into the `Filesystem` of the module for the platform
//! that this is built for, and back, with `From`, as the same filesystem.
//!
//! On a target that is neither Unix nor Windows, such as
//! `wasm32-unknown-unknown`, there is only what is in [`unix`] and
//! [`windows`], without a `Real`, since there is no [`Path`] there that units
//! can be turned into and back.
//!
//! The filesystems in memory get the time from a [`Clock`], which goes by the
//! time of the system unless it is given another one, such as one that only
//! moves when a test moves it. Where there is no clock to read, as on
//! `wasm32-unknown-unknown`, it starts at the Unix epoch.
//!
//! <br>
//!
//! ## Libraries
//!
//! A library that takes a [`Filesystem`] can depend on [`terrarium-core`]
//! instead, which is where it and the types that go with it are from. It has no
//! dependencies and does not have to change when this crate does, and whoever
//! uses the library makes the filesystem with what is here.
//!
//! [`terrarium-core`]: https://docs.rs/terrarium-core
//!
//! <br>
//!
//! ## Features
//!
//! All of these are enabled by default.
//!
//! * `std` and `alloc`, which are required. [`Real`], [`Filesystem`] and
//!   what goes with them are always there.
//! * `memory`, which enables [`Memory`], [`unix::Memory`] and
//!   [`windows::Memory`].
//! * `staged`, which enables [`Staged`], [`unix::Staged`] and
//!   [`windows::Staged`].
//!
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

// What is in these is shown where it is re-exported, along with what it needs.
// The modules that it is in need something else, which would be shown as well.
#[cfg(all(
    feature = "std",
    feature = "alloc",
    any(unix, windows, feature = "memory", feature = "staged")
))]
#[cfg_attr(
    not(any(feature = "memory", feature = "staged")),
    allow(dead_code, reason = "only what is real goes by it")
)]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod clock;
#[cfg(all(
    feature = "std",
    feature = "alloc",
    any(unix, windows, feature = "memory", feature = "staged")
))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod erased;
#[cfg(all(
    feature = "std",
    feature = "alloc",
    any(unix, windows, feature = "memory", feature = "staged")
))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod file;
#[cfg(all(feature = "std", feature = "alloc", target_os = "linux"))]
pub mod linux;
#[cfg(all(
    feature = "std",
    feature = "alloc",
    any(unix, windows, feature = "memory", feature = "staged")
))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod lock;
#[cfg(any(feature = "memory", feature = "staged"))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod memory;
#[cfg(all(
    feature = "std",
    feature = "alloc",
    any(unix, windows, feature = "memory", feature = "staged")
))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod metadata;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod native;
#[cfg(any(feature = "memory", feature = "staged"))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod operation;
#[cfg(all(
    feature = "std",
    feature = "alloc",
    any(unix, windows, feature = "memory", feature = "staged")
))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod platform_path;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod real;
#[cfg(all(
    feature = "std",
    feature = "alloc",
    any(unix, windows, feature = "memory", feature = "staged")
))]
#[cfg_attr(
    not(any(feature = "memory", feature = "staged")),
    allow(dead_code, reason = "only what is real goes by it")
)]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod shared;
#[cfg(feature = "staged")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod staged;
#[cfg(test)]
mod tests;
#[cfg(all(
    feature = "std",
    feature = "alloc",
    any(unix, windows, feature = "memory", feature = "staged")
))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
mod time;
#[cfg(all(feature = "std", feature = "alloc"))]
pub mod unix;
#[cfg(all(feature = "std", feature = "alloc"))]
pub mod windows;

#[cfg(any(feature = "memory", feature = "staged"))]
#[doc(inline)]
pub use self::clock::Clock;
#[cfg(all(feature = "memory", any(unix, windows)))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "memory", any(unix, windows)))))]
#[doc(inline)]
pub use self::memory::Memory;
#[cfg(any(feature = "memory", feature = "staged"))]
#[cfg_attr(docsrs, doc(cfg(any(feature = "memory", feature = "staged"))))]
#[doc(inline)]
pub use self::operation::Operation;
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
#[doc(inline)]
pub use self::real::Real;
#[cfg(all(feature = "staged", any(unix, windows)))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "staged", any(unix, windows)))))]
#[doc(inline)]
pub use self::staged::Staged;
#[cfg(feature = "staged")]
#[cfg_attr(docsrs, doc(cfg(feature = "staged")))]
#[doc(inline)]
pub use self::staged::{ApplyError, Change, ChangeKind, Contents, Elsewhere, Reason};

#[cfg(all(
    feature = "std",
    feature = "alloc",
    any(unix, windows, feature = "memory", feature = "staged")
))]
pub(crate) use terrarium_core::backend::Kind;
#[cfg(all(feature = "std", feature = "alloc"))]
#[doc(inline)]
pub use terrarium_core::{
    Capabilities, File, FileId, Lock, ParseCapabilitiesError, SystemTimeError,
};
#[cfg(all(feature = "std", feature = "alloc", any(unix, windows)))]
#[doc(inline)]
pub use terrarium_core::{
    DirBuilder, DirEntry, FileTimes, FileType, Filesystem, Metadata, OpenOptions, Permissions,
    ReadDir, SystemTime,
};
