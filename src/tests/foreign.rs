//! The filesystem in memory of the other platform, with paths that are written
//! so that they can be joined on this one, which runs the same tests as the
//! others. A path that is given has its separators made into those of the
//! other platform, and one that is returned has them made into `/`, which
//! separates names on both.

use std::io;
use std::path::{Path, PathBuf};

use alloc::sync::Arc;

use alloc::string::String;
use alloc::vec::Vec;

#[cfg(unix)]
use crate::Capabilities;
use crate::filesystem::sealed::FilesystemSealed;
use crate::memory::unix::UnixMemory;
use crate::memory::windows::WindowsMemory;
use crate::staged;
use crate::staged::unix::UnixStaged;
use crate::staged::windows::WindowsStaged;
use crate::{ApplyError, Change, DirEntry, File, Filesystem, Lock, Metadata, Operation};

use super::staged::Staging;

/// One of the filesystems in memory, or what stages changes like on one of the
/// platforms, with paths of this platform.
#[derive(Default, Clone)]
pub(super) struct Foreign<T>(pub(super) T);

fn text(path: &Path) -> &str {
    path.to_str().expect("paths in tests are text")
}

fn unix_units(path: &Path) -> Vec<u8> {
    text(path).replace('\\', "/").into_bytes()
}

fn unix_path(units: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(units).into_owned())
}

fn windows_units(path: &Path) -> Vec<u16> {
    text(path).replace('/', "\\").encode_utf16().collect()
}

fn windows_path(units: &[u16]) -> PathBuf {
    PathBuf::from(String::from_utf16_lossy(units).replace('\\', "/"))
}

macro_rules! foreign {
    ($ty:ty, $units:ident, $path:ident, $current:expr) => {
        impl FilesystemSealed for Foreign<$ty> {
            fn is_dir_link(&self, path: &Path) -> io::Result<bool> {
                self.0.is_dir_link(&$units(path))
            }

            fn symlink_as(&self, target: &Path, path: &Path, dir: bool) -> io::Result<()> {
                self.0.symlink_as(&$units(target), &$units(path), dir)
            }
        }

        impl Filesystem for Foreign<$ty> {
            fn current_dir(&self) -> io::Result<PathBuf> {
                let current: fn(&$ty) -> io::Result<_> = $current;
                Ok($path(&current(&self.0)?))
            }

            fn set_current_dir(&self, path: &Path) -> io::Result<()> {
                self.0.set_current_dir(&$units(path))
            }

            fn metadata(&self, path: &Path) -> io::Result<Metadata> {
                self.0.metadata(&$units(path))
            }

            fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
                self.0.symlink_metadata(&$units(path))
            }

            fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
                Ok($path(&self.0.read_link(&$units(path))?))
            }

            fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
                Ok($path(&self.0.canonicalize(&$units(path))?))
            }

            fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
                let entries = self.0.read_dir(&$units(path))?;

                let entries = entries.into_iter().map(|(name, kind)| DirEntry {
                    path: path.join($path(&name)),
                    kind,
                });

                Ok(entries.collect())
            }

            #[cfg(unix)]
            fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
                self.0.capabilities(&$units(path))
            }

            fn create_dir_all(&self, path: &Path) -> io::Result<()> {
                self.0.create_dir_all(&$units(path))
            }

            fn open(&self, path: &Path) -> io::Result<File> {
                self.0.open(&$units(path))
            }

            fn create(&self, path: &Path) -> io::Result<File> {
                self.0.create(&$units(path))
            }

            #[cfg(unix)]
            fn create_executable(&self, path: &Path) -> io::Result<File> {
                self.0.create_executable(&$units(path))
            }

            fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
                self.0.symlink(&$units(target), &$units(path))
            }

            fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
                self.0.hard_link(&$units(original), &$units(path))
            }

            fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.0.copy(&$units(from), &$units(to))
            }

            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.0.rename(&$units(from), &$units(to))
            }

            fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
                self.0.exchange(&$units(a), &$units(b))
            }

            fn remove_file(&self, path: &Path) -> io::Result<()> {
                self.0.remove_file(&$units(path))
            }

            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                self.0.remove_dir(&$units(path))
            }

            fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
                self.0.remove_dir_all(&$units(path))
            }

            fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
                self.0.try_lock(&$units(path))
            }

            fn lock(&self, path: &Path) -> io::Result<Lock> {
                self.0.lock(&$units(path))
            }
        }
    };
}

foreign!(UnixMemory, unix_units, unix_path, |fs| Ok(fs.current_dir()));
foreign!(WindowsMemory, windows_units, windows_path, |fs| Ok(
    fs.current_dir()
));
foreign!(UnixStaged, unix_units, unix_path, UnixStaged::current_dir);
foreign!(
    WindowsStaged,
    windows_units,
    windows_path,
    WindowsStaged::current_dir
);

macro_rules! staging {
    ($ty:ty, $path:ident, $windows:expr) => {
        impl Staging for Foreign<$ty> {
            const WINDOWS: bool = $windows;

            fn stage(base: Arc<dyn Filesystem>) -> Self {
                Self(<$ty>::new(base))
            }

            fn changes(&self) -> io::Result<Vec<Change>> {
                let changes = self.0.changes()?;
                Ok(staged::changes(changes, self.0.base(), |units| {
                    $path(&units)
                }))
            }

            fn operations(&self) -> Vec<Operation> {
                let operations = self.0.operations().into_iter();
                let operations =
                    operations.map(|kind| staged::operation(kind, |units| $path(&units)));
                operations.collect()
            }

            fn apply(&self) -> Result<(), ApplyError> {
                let applied = self.0.apply();
                applied.map_err(|failure| staged::apply_error(failure, |units| $path(&units)))
            }
        }
    };
}

staging!(UnixStaged, unix_path, false);
staging!(WindowsStaged, windows_path, true);

/// The one of the other platform.
#[cfg(unix)]
pub(super) type Other = Foreign<WindowsMemory>;

/// What stages changes like on the other platform.
#[cfg(unix)]
pub(super) type OtherStaged = Foreign<WindowsStaged>;

/// What stages changes like on the other platform.
#[cfg(windows)]
pub(super) type OtherStaged = Foreign<UnixStaged>;

/// The one of the other platform.
#[cfg(windows)]
pub(super) type Other = Foreign<UnixMemory>;
