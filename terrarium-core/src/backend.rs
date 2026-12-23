//! What a filesystem is made with, which is for `terrarium` and not for
//! anything else to use.
//!
//! Any version of `terrarium` that depends on this one works with every later
//! `1.x`, and more than one of them can be used at once. So this only ever
//! grows, even if it is hidden:
//!
//! * A vtable has private fields and is built with a `const` builder. A new
//!   operation is one more `Option`, along with what sets it, and calling it
//!   where it is not there falls back on something else or fails with
//!   [`Unsupported`].
//! * What is known about something, like a [`Stat`], [`Times`] or an entry in
//!   a directory, is made from only what it can't be without. Everything else
//!   is set by a method of its own, and does without it where it is not set.
//! * What only `terrarium` knows about is asked for with `provide`, by its
//!   type, which nothing here has to name.
//!
//! The signature of an entry never changes. One that needs another is a new
//! entry, which the old one is used in place of where it is not there.
//!
//! [`Unsupported`]: std::io::ErrorKind::Unsupported

pub use crate::metadata::Stat;
#[cfg(any(unix, windows))]
pub use crate::native::path;
pub use crate::time::Times;
pub use crate::vtable::FileVTable;

/// What a filesystem that behaves like on Unix is made with.
pub mod unix {
    pub use crate::unix::file_type::RawKind;
    pub use crate::unix::vtable::{Entry, ReadDirVTable, VTable};
}

/// What a filesystem that behaves like on Windows is made with.
pub mod windows {
    pub use crate::windows::vtable::{Entry, ReadDirVTable, VTable};
}
