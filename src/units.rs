//! [`Filesystem`] for the filesystems that take paths made of what they are
//! made of on one of the platforms, [`UnixMemory`], [`WindowsMemory`],
//! [`UnixStaged`] and [`WindowsStaged`].
//!
//! On the platform that they behave like, what a path is made of is given to
//! them as it is. On the other one, where that can only be for testing, a path
//! is taken as text, with what separates names on that platform made into
//! what does on the other one, so that paths can be joined on both. One that
//! is returned is written with `/`, which separates names on both, and paths
//! that are not text are not what they were.
//!
//! [`UnixMemory`]: crate::UnixMemory
//! [`WindowsMemory`]: crate::WindowsMemory
//! [`UnixStaged`]: crate::UnixStaged
//! [`WindowsStaged`]: crate::WindowsStaged

use std::io;
use std::path::{Path, PathBuf};

use alloc::vec::Vec;

#[cfg(unix)]
use crate::Capabilities;
use crate::filesystem::sealed::FilesystemSealed;
use crate::path::{unix, windows};
use crate::{DirEntry, File, Filesystem, Lock, Metadata};

macro_rules! units {
    ($ty:ty, $path:ident, $current:expr) => {
        impl FilesystemSealed for $ty {
            fn is_dir_link(&self, path: &Path) -> io::Result<bool> {
                <$ty>::is_dir_link(self, &$path::from_path(path))
            }

            fn symlink_as(&self, target: &Path, path: &Path, dir: bool) -> io::Result<()> {
                let target = $path::from_path(target);
                <$ty>::symlink_as(self, &target, &$path::from_path(path), dir)
            }
        }

        impl Filesystem for $ty {
            fn current_dir(&self) -> io::Result<PathBuf> {
                let current: fn(&$ty) -> io::Result<Vec<_>> = $current;
                Ok($path::to_path(&current(self)?))
            }

            fn set_current_dir(&self, path: &Path) -> io::Result<()> {
                <$ty>::set_current_dir(self, &$path::from_path(path))
            }

            fn metadata(&self, path: &Path) -> io::Result<Metadata> {
                <$ty>::metadata(self, &$path::from_path(path))
            }

            fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
                <$ty>::symlink_metadata(self, &$path::from_path(path))
            }

            fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
                Ok($path::to_path(&<$ty>::read_link(
                    self,
                    &$path::from_path(path),
                )?))
            }

            fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
                Ok($path::to_path(&<$ty>::canonicalize(
                    self,
                    &$path::from_path(path),
                )?))
            }

            fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
                let entries = <$ty>::read_dir(self, &$path::from_path(path))?;

                let entries = entries.into_iter().map(|(name, kind)| DirEntry {
                    path: path.join($path::to_path(&name)),
                    kind,
                });

                Ok(entries.collect())
            }

            #[cfg(unix)]
            fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
                <$ty>::capabilities(self, &$path::from_path(path))
            }

            fn create_dir_all(&self, path: &Path) -> io::Result<()> {
                <$ty>::create_dir_all(self, &$path::from_path(path))
            }

            fn open(&self, path: &Path) -> io::Result<File> {
                <$ty>::open(self, &$path::from_path(path))
            }

            fn create(&self, path: &Path) -> io::Result<File> {
                <$ty>::create(self, &$path::from_path(path))
            }

            #[cfg(unix)]
            fn create_executable(&self, path: &Path) -> io::Result<File> {
                <$ty>::create_executable(self, &$path::from_path(path))
            }

            fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
                let target = $path::from_path(target);
                <$ty>::symlink(self, &target, &$path::from_path(path))
            }

            fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
                let original = $path::from_path(original);
                <$ty>::hard_link(self, &original, &$path::from_path(path))
            }

            fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
                <$ty>::copy(self, &$path::from_path(from), &$path::from_path(to))
            }

            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                <$ty>::rename(self, &$path::from_path(from), &$path::from_path(to))
            }

            fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
                <$ty>::exchange(self, &$path::from_path(a), &$path::from_path(b))
            }

            fn remove_file(&self, path: &Path) -> io::Result<()> {
                <$ty>::remove_file(self, &$path::from_path(path))
            }

            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                <$ty>::remove_dir(self, &$path::from_path(path))
            }

            fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
                <$ty>::remove_dir_all(self, &$path::from_path(path))
            }

            fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
                <$ty>::try_lock(self, &$path::from_path(path))
            }

            fn lock(&self, path: &Path) -> io::Result<Lock> {
                <$ty>::lock(self, &$path::from_path(path))
            }
        }
    };
}

#[cfg(feature = "memory")]
units!(crate::UnixMemory, unix, |fs| Ok(fs.current_dir()));
#[cfg(feature = "memory")]
units!(crate::WindowsMemory, windows, |fs| Ok(fs.current_dir()));
#[cfg(feature = "staged")]
units!(crate::UnixStaged, unix, crate::UnixStaged::current_dir);
#[cfg(feature = "staged")]
units!(
    crate::WindowsStaged,
    windows,
    crate::WindowsStaged::current_dir
);
