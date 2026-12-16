//! What behaves like on the other platform, which runs the same tests as the
//! others, with paths written as described in [`crate::units`].

use std::io;
use std::path::PathBuf;

use alloc::vec::Vec;

use crate::path::{unix, windows};
use crate::staged::Units;
use crate::{ApplyError, Change, Operation, UnixStaged, WindowsStaged};

use super::staged::Staging;

/// The filesystem in memory of the other platform.
#[cfg(unix)]
pub(super) type Other = crate::WindowsMemory;

/// The filesystem in memory of the other platform.
#[cfg(windows)]
pub(super) type Other = crate::UnixMemory;

/// What stages changes like on the other platform.
#[cfg(unix)]
pub(super) type OtherStaged = WindowsStaged;

/// What stages changes like on the other platform.
#[cfg(windows)]
pub(super) type OtherStaged = UnixStaged;

macro_rules! staging {
    ($ty:ty, $path:ident, $windows:expr) => {
        impl Staging for $ty {
            const WINDOWS: bool = $windows;

            fn stage(base: alloc::sync::Arc<dyn crate::Filesystem>) -> Self {
                <$ty>::new(base)
            }

            fn changes(&self) -> io::Result<Vec<Change>> {
                let changes = <$ty>::changes(self)?.into_iter();
                let path: fn(Vec<_>) -> PathBuf = |units| $path::to_path(&units);
                Ok(changes
                    .map(|change| change.map(path, Units::PATHS))
                    .collect())
            }

            fn operations(&self) -> Vec<Operation> {
                let operations = <$ty>::operations(self).into_iter();
                let path: fn(Vec<_>) -> PathBuf = |units| $path::to_path(&units);
                operations.map(|operation| operation.map(path)).collect()
            }

            fn apply(&self) -> Result<(), ApplyError> {
                let path: fn(Vec<_>) -> PathBuf = |units| $path::to_path(&units);
                <$ty>::apply(self).map_err(|error| error.map(path))
            }
        }
    };
}

staging!(UnixStaged, unix, false);
staging!(WindowsStaged, windows, true);
