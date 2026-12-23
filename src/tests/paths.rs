//! Filesystems whose paths are made of units, given paths, which is how the
//! tests use every filesystem.
//!
//! Where paths are made of those units, nothing changes. Elsewhere a path has
//! to be text, and what separates names is the one of the platform that this
//! is built for, so that paths can still be joined. Anything else fails rather
//! than being changed.

use std::io;
use std::path::{Path, PathBuf};

use alloc::borrow::Cow;
use alloc::vec::Vec;

use crate::filesystem::Dispatch;
use crate::metadata::Stat;
use crate::time::Times;
use crate::{File, Filesystem, Lock, Metadata, OpenOptions, ReadDir, unix, windows};

/// A [`unix::Filesystem`] given paths.
pub(super) struct Unix {
    pub(super) inner: unix::Filesystem,
}

/// A [`windows::Filesystem`] given paths.
pub(super) struct Windows {
    pub(super) inner: windows::Filesystem,
}

impl From<Unix> for Filesystem {
    fn from(value: Unix) -> Self {
        super::erased::erase(value)
    }
}

impl From<Windows> for Filesystem {
    fn from(value: Windows) -> Self {
        super::erased::erase(value)
    }
}

fn not_text<T>() -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, "not text"))
}

#[cfg(unix)]
fn unix_units(path: &Path) -> io::Result<Cow<'_, unix::Path>> {
    use std::os::unix::ffi::OsStrExt;
    Ok(Cow::Borrowed(unix::Path::new(path.as_os_str().as_bytes())))
}

#[cfg(not(unix))]
fn unix_units(path: &Path) -> io::Result<Cow<'_, unix::Path>> {
    let Some(path) = path.to_str() else {
        return not_text();
    };

    Ok(Cow::Owned(path.replace('\\', "/").into_bytes().into()))
}

#[cfg(unix)]
#[allow(clippy::unnecessary_wraps, reason = "it can fail elsewhere")]
fn unix_path(units: Vec<u8>) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Ok(std::ffi::OsString::from_vec(units).into())
}

#[cfg(not(unix))]
fn unix_path(units: Vec<u8>) -> io::Result<PathBuf> {
    let Ok(path) = alloc::string::String::from_utf8(units) else {
        return not_text();
    };

    Ok(path.replace('/', "\\").into())
}

#[cfg(windows)]
fn windows_units(path: &Path) -> io::Result<Cow<'_, windows::Path>> {
    use std::os::windows::ffi::OsStrExt;
    let units = path.as_os_str().encode_wide().collect::<Vec<_>>();
    Ok(Cow::Owned(units.into()))
}

#[cfg(not(windows))]
fn windows_units(path: &Path) -> io::Result<Cow<'_, windows::Path>> {
    let Some(path) = path.to_str() else {
        return not_text();
    };

    let units = path.replace('/', "\\").encode_utf16().collect::<Vec<_>>();
    Ok(Cow::Owned(units.into()))
}

#[cfg(windows)]
#[allow(clippy::unnecessary_wraps, reason = "it can fail elsewhere")]
fn windows_path(units: Vec<u16>) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    Ok(std::ffi::OsString::from_wide(&units).into())
}

#[cfg(not(windows))]
fn windows_path(units: Vec<u16>) -> io::Result<PathBuf> {
    let Ok(path) = alloc::string::String::from_utf16(&units) else {
        return not_text();
    };

    Ok(path.replace('\\', "/").into())
}

/// What a path is made of, for a filesystem that behaves like on Unix.
pub(super) fn unix(path: &Path) -> io::Result<Vec<u8>> {
    Ok(unix_units(path)?.into_owned().into_vec())
}

/// What a path is made of, for a filesystem that behaves like on Windows.
pub(super) fn windows(path: &Path) -> io::Result<Vec<u16>> {
    Ok(windows_units(path)?.into_owned().into_vec())
}

/// A path that behaves like on Unix, written as it is here.
pub(super) fn from_unix(path: unix::PathBuf) -> PathBuf {
    unix_path(path.into_vec()).unwrap()
}

/// A path that behaves like on Windows, written as it is here.
pub(super) fn from_windows(path: windows::PathBuf) -> PathBuf {
    windows_path(path.into_vec()).unwrap()
}

/// What is known about something, as this platform says it. A filesystem
/// that behaves like on Windows has no permission bits to give one on Unix,
/// so it has none set there, which only these tests ever see.
fn native<T>(metadata: io::Result<T>) -> io::Result<Metadata>
where
    Stat: From<T>,
{
    metadata.map(|metadata| Metadata::from(Stat::from(metadata)))
}

/// The options for this platform as they are on Unix, exactly so if this is
/// Unix.
fn unix_options(options: &OpenOptions) -> crate::unix::OpenOptions {
    #[cfg(unix)]
    return options.native().clone();
    #[cfg(not(unix))]
    {
        let from = options.native();

        crate::unix::OpenOptions::new()
            .read(from.reads())
            .write(from.writes())
            .append(from.appends())
            .truncate(from.truncates())
            .create(from.creates())
            .create_new(from.creates_new())
            .clone()
    }
}

/// The options for this platform as they are on Windows, exactly so if this
/// is Windows.
fn windows_options(options: &OpenOptions) -> crate::windows::OpenOptions {
    #[cfg(windows)]
    return options.native().clone();
    #[cfg(not(windows))]
    {
        let from = options.native();

        crate::windows::OpenOptions::new()
            .read(from.reads())
            .write(from.writes())
            .append(from.appends())
            .truncate(from.truncates())
            .create(from.creates())
            .create_new(from.creates_new())
            .clone()
    }
}

/// The builder for this platform as it is on Unix, exactly so if this is
/// Unix.
fn unix_builder(builder: &crate::DirBuilder) -> crate::unix::DirBuilder {
    #[cfg(unix)]
    return builder.native().clone();
    #[cfg(not(unix))]
    return crate::unix::DirBuilder::new()
        .recursive(builder.native().is_recursive())
        .clone();
}

/// The builder for this platform as it is on Windows, exactly so if this is
/// Windows.
fn windows_builder(builder: &crate::DirBuilder) -> crate::windows::DirBuilder {
    #[cfg(windows)]
    return builder.native().clone();
    #[cfg(not(windows))]
    return crate::windows::DirBuilder::new()
        .recursive(builder.native().is_recursive())
        .clone();
}

macro_rules! paths {
    ($ty:ty, $units:ident, $path:ident, $options:ident, $builder:ident, {$($extra:tt)*}) => {
        impl Dispatch for $ty {
            $($extra)*

            fn current_dir(&self) -> io::Result<PathBuf> {
                $path(self.inner.current_dir()?.into_vec())
            }

            fn set_current_dir(&self, path: &Path) -> io::Result<()> {
                self.inner.set_current_dir(&$units(path)?)
            }

            fn metadata(&self, path: &Path) -> io::Result<Metadata> {
                native(self.inner.metadata(&$units(path)?))
            }

            fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
                native(self.inner.symlink_metadata(&$units(path)?))
            }

            fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
                $path(self.inner.read_link(&$units(path)?)?.into_vec())
            }

            fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
                $path(self.inner.canonicalize(&$units(path)?)?.into_vec())
            }

            fn create_dir_all(&self, path: &Path) -> io::Result<()> {
                self.inner.create_dir_all(&$units(path)?)
            }

            fn create_dir_with(&self, path: &Path, builder: &crate::DirBuilder) -> io::Result<()> {
                self.inner.create_dir_with(&$units(path)?, &$builder(builder))
            }

            fn set_times(&self, path: &Path, times: crate::FileTimes) -> io::Result<()> {
                self.inner.set_times(&$units(path)?, Times::try_from(times.native()?)?.into())
            }

            fn set_times_nofollow(&self, path: &Path, times: crate::FileTimes) -> io::Result<()> {
                self.inner.set_times_nofollow(&$units(path)?, Times::try_from(times.native()?)?.into())
            }

            fn open(&self, path: &Path) -> io::Result<File> {
                self.inner.open(&$units(path)?)
            }

            fn open_with(&self, path: &Path, options: &OpenOptions) -> io::Result<File> {
                self.inner.open_with(&$units(path)?, &$options(options))
            }

            fn create_new(&self, path: &Path) -> io::Result<File> {
                self.inner.create_new(&$units(path)?)
            }

            fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
                self.inner.symlink(&$units(target)?, &$units(path)?)
            }

            fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
                self.inner.hard_link(&$units(original)?, &$units(path)?)
            }

            fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.inner.copy(&$units(from)?, &$units(to)?)
            }

            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.inner.rename(&$units(from)?, &$units(to)?)
            }

            fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
                self.inner.exchange(&$units(a)?, &$units(b)?)
            }

            fn remove_file(&self, path: &Path) -> io::Result<()> {
                self.inner.remove_file(&$units(path)?)
            }

            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                self.inner.remove_dir(&$units(path)?)
            }

            fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
                self.inner.remove_dir_all(&$units(path)?)
            }

            fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
                self.inner.try_lock(&$units(path)?)
            }

            fn lock(&self, path: &Path) -> io::Result<Lock> {
                self.inner.lock(&$units(path)?)
            }

            fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
                self.inner.try_lock_shared(&$units(path)?)
            }

            fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
                self.inner.lock_shared(&$units(path)?)
            }
        }
    };
}

paths!(Unix, unix_units, unix_path, unix_options, unix_builder, {
    #[cfg(unix)]
    fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
        Ok(ReadDir::from_native(
            self.inner.read_dir(&unix_units(path)?)?,
        ))
    }

    /// Names are turned into those of this platform as they are read, which
    /// fails for those that are not text.
    #[cfg(not(unix))]
    fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
        let entries = self.inner.read_dir(&unix_units(path)?)?.map(|entry| {
            let entry = entry?;
            let kind = entry.file_type()?.kind();
            let name = unix_path(entry.into_file_name().into_vec())?;
            let file_type = crate::windows::FileType::from_kind(kind);
            let name = crate::native::path(&name);
            Ok((name.to_path_buf().into_vec().into_boxed_slice(), file_type))
        });

        let fs = Filesystem::from(Unix {
            inner: self.inner.clone(),
        })
        .into();
        let entries = crate::windows::read_dir::erase(&crate::native::path(path), entries, fs);
        Ok(ReadDir::from_native(entries))
    }

    #[cfg(unix)]
    fn capabilities(&self, path: &Path) -> io::Result<crate::Capabilities> {
        self.inner.capabilities(&unix_units(path)?)
    }

    #[cfg(unix)]
    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.inner.set_mode(&unix_units(path)?, mode)
    }
});
paths!(
    Windows,
    windows_units,
    windows_path,
    windows_options,
    windows_builder,
    {
        #[cfg(windows)]
        fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
            Ok(ReadDir::from_native(
                self.inner.read_dir(&windows_units(path)?)?,
            ))
        }

        /// Names are turned into those of this platform as they are read, which
        /// fails for those that are not text.
        #[cfg(not(windows))]
        fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
            let entries = self.inner.read_dir(&windows_units(path)?)?.map(|entry| {
                let entry = entry?;
                let kind = entry.file_type()?.kind();
                let name = windows_path(entry.into_file_name().into_vec())?;
                let file_type = crate::unix::FileType::from_kind(kind);
                let name = crate::native::path(&name);
                Ok((name.to_path_buf().into_vec().into_boxed_slice(), file_type))
            });

            let fs = Filesystem::from(Windows {
                inner: self.inner.clone(),
            })
            .into();
            let entries = crate::unix::read_dir::erase(&crate::native::path(path), entries, fs);
            Ok(ReadDir::from_native(entries))
        }

        #[cfg(unix)]
        fn capabilities(&self, _: &Path) -> io::Result<crate::Capabilities> {
            Ok(crate::Capabilities::NONE)
        }

        #[cfg(unix)]
        fn set_mode(&self, _: &Path, _: u32) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
);
