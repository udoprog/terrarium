//! The rules that paths follow on each platform, over what paths are made of
//! there: bytes on Unix, and 16-bit units that do not have to be valid UTF-16
//! on Windows. Nothing here uses [`std::path::Path`], so the rules of both are
//! built and tested on every platform.

#![allow(
    dead_code,
    unused_imports,
    reason = "the filesystems are moved onto this one at a time"
)]

use core::fmt::Debug;
use core::hash::Hash;
use std::io;

use alloc::vec::Vec;

pub(crate) mod unix;
pub(crate) mod windows;

pub(crate) use self::unix::Unix;
pub(crate) use self::windows::Windows;

/// What paths are made of on a platform, and how they are read and written.
pub(crate) trait Platform: Debug + Copy + Eq + 'static {
    /// What paths are made of.
    type Unit: Debug + Copy + Eq + Ord + Hash;

    /// Something that a path can start from, like a drive. Two that are
    /// written differently can be the same one.
    type Volume: Debug + Clone + Eq + Ord + Hash;

    /// Read a path.
    ///
    /// # Errors
    ///
    /// If it is not a path at all, like an empty one.
    fn parse(path: &[Self::Unit]) -> io::Result<Parsed<Self>>;

    /// Write a path from the root of a volume.
    fn write(volume: &Self::Volume, names: &[&[Self::Unit]]) -> Vec<Self::Unit>;

    /// The unit that names are compared by, where case does not matter.
    fn fold(unit: Self::Unit) -> Self::Unit;

    /// Whether two names are the same where case does not matter.
    fn same_name(a: &[Self::Unit], b: &[Self::Unit]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(a, b)| Self::fold(*a) == Self::fold(*b))
    }
}

/// A path that has been read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Parsed<P: Platform> {
    pub(crate) anchor: Anchor<P::Volume>,
    pub(crate) steps: Vec<Step<P::Unit>>,
    /// Whether it ends with a separator, which says that it is a directory.
    pub(crate) trailing: bool,
}

/// Where a path starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Anchor<V> {
    /// The current directory.
    Relative,
    /// The root of the volume that the current directory is on.
    Root,
    /// The current directory of a volume, which Windows has one of for each
    /// drive, like `C:a`.
    Current(V),
    /// The root of a volume.
    Absolute(V),
}

/// One part of a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step<U> {
    Name(Vec<U>),
    Parent,
    Current,
}
