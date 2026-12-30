//! What a filesystem is made with, which is for `terrarium` and not for
//! anything else to use.
//!
//! Any version of `terrarium` that depends on this one works with every later
//! `1.x`, and more than one of them can be used at once. So this only ever
//! grows, even if it is hidden:
//!
//! * A vtable has private fields and is built with a `const` builder, which
//!   does not compile unless every operation that was there in 1.0 is set. A
//!   new operation is an `Option`, along with what sets it, and calling it
//!   where it is not there falls back on something else or fails with
//!   [`Unsupported`].
//! * What is known about something, like a [`Stat`], [`Times`] or an entry in
//!   a directory, is made from only what it can't be without. Everything else
//!   is set by a method of its own, and does without it where it is not set.
//! * What is asked for with an [`OpenOptions`], a [`DirBuilder`] or
//!   [`FileTimes`] is only seen by what knows to look for it. So one that is
//!   added later has an entry of its own in the vtable, which is what is
//!   called when it is set, and that fails with [`Unsupported`] where the
//!   entry is not there rather than leave out what was asked for.
//! * What takes one of them without going through a vtable, which is what is
//!   called on a filesystem itself, asks its `check` first. That fails once it
//!   asks for something that was not there when `check` was added.
//! * A type here can get any method later, which is then what is called rather
//!   than one of the same name in an extension trait. So nothing calls a
//!   method on one of them that is not from here.
//! * A method that is added to the `FilesystemExt` of [`unix`] or [`linux`] has
//!   a body, which fails with [`Unsupported`], since `terrarium` implements
//!   them as well. That is also why [`Sealed`] can be named from outside.
//!
//! The signature of an entry never changes. One that needs another is a new
//! entry, which the old one is used in place of where it is not there.
//!
//! [`DirBuilder`]: crate::unix::DirBuilder
//! [`linux`]: https://docs.rs/terrarium-core/latest/terrarium_core/linux/trait.FilesystemExt.html
//! [`unix`]: https://docs.rs/terrarium-core/latest/terrarium_core/unix/trait.FilesystemExt.html
//! [`Sealed`]: https://docs.rs/terrarium-core/latest/terrarium_core/backend/unix/trait.Sealed.html
//! [`FileTimes`]: crate::unix::FileTimes
//! [`OpenOptions`]: crate::unix::OpenOptions
//! [`Unsupported`]: std::io::ErrorKind::Unsupported

pub use crate::kind::Kind;
pub use crate::metadata::Stat;
#[cfg(any(unix, windows))]
pub use crate::native::path;
pub use crate::permissions::AnyPermissions;
pub use crate::time::Times;
pub use crate::vtable::{FileVTable, FileVTableBuilder, LockVTable};

/// What a filesystem that behaves like on Unix is made with.
pub mod unix {
    pub use crate::unix::path::absolute;
    pub use crate::unix::rules::Rules;
    pub use crate::unix::vtable::{Entry, ReadDirVTable, VTable, VTableBuilder};

    /// What only the filesystems here and in `terrarium` implement, which is
    /// what [`FilesystemExt`](crate::unix::FilesystemExt) needs.
    #[cfg(unix)]
    pub trait Sealed {}
}

/// What a filesystem that behaves like on Windows is made with.
pub mod windows {
    pub use crate::windows::rules::Rules;
    pub use crate::windows::vtable::{Entry, ReadDirVTable, VTable, VTableBuilder};
}
