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
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::filesystem::Dispatch;
use crate::metadata::Stat;
use crate::native::{NativeFilesystem, NativeReadDir};
use crate::{File, Filesystem, Lock, Metadata, OpenOptions, ReadDir, unix, windows};

/// A [`unix::Filesystem`] given paths.
pub(super) struct Unix(pub(super) Arc<dyn unix::Filesystem>);

/// A [`windows::Filesystem`] given paths.
pub(super) struct Windows(pub(super) Arc<dyn windows::Filesystem>);

impl From<Unix> for Filesystem {
    fn from(value: Unix) -> Self {
        Self::erase(value)
    }
}

impl From<Windows> for Filesystem {
    fn from(value: Windows) -> Self {
        Self::erase(value)
    }
}

/// Looks up what is in a directory of a filesystem of the other platform, by
/// how it is given paths here.
#[cfg_attr(
    unix,
    allow(dead_code, reason = "only Windows-shaped ones are elsewhere")
)]
struct Across<F>(F);

impl<F> crate::read_dir::Lookup<crate::native::Unit, crate::native::NativeMetadata> for Across<F>
where
    F: Dispatch,
{
    fn symlink_metadata(
        &self,
        path: &[crate::native::Unit],
    ) -> io::Result<crate::native::NativeMetadata> {
        let path = crate::native::path(path.to_vec());
        Ok(self.0.symlink_metadata(&path)?.0)
    }
}

fn not_text<T>() -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, "not text"))
}

#[cfg(unix)]
fn unix_units(path: &Path) -> io::Result<Cow<'_, [u8]>> {
    use std::os::unix::ffi::OsStrExt;
    Ok(Cow::Borrowed(path.as_os_str().as_bytes()))
}

#[cfg(not(unix))]
fn unix_units(path: &Path) -> io::Result<Cow<'_, [u8]>> {
    let Some(path) = path.to_str() else {
        return not_text();
    };

    Ok(Cow::Owned(path.replace('\\', "/").into_bytes()))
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
fn windows_units(path: &Path) -> io::Result<Cow<'_, [u16]>> {
    use std::os::windows::ffi::OsStrExt;
    Ok(Cow::Owned(path.as_os_str().encode_wide().collect()))
}

#[cfg(not(windows))]
fn windows_units(path: &Path) -> io::Result<Cow<'_, [u16]>> {
    let Some(path) = path.to_str() else {
        return not_text();
    };

    Ok(Cow::Owned(path.replace('/', "\\").encode_utf16().collect()))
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
    Ok(unix_units(path)?.into_owned())
}

/// What a path is made of, for a filesystem that behaves like on Windows.
pub(super) fn windows(path: &Path) -> io::Result<Vec<u16>> {
    Ok(windows_units(path)?.into_owned())
}

/// A path made of what it is made of on Unix.
pub(super) fn from_unix(units: Vec<u8>) -> PathBuf {
    unix_path(units).unwrap()
}

/// A path made of what it is made of on Windows.
pub(super) fn from_windows(units: Vec<u16>) -> PathBuf {
    windows_path(units).unwrap()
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
    return options.0.clone();
    #[cfg(not(unix))]
    return crate::unix::OpenOptions {
        flags: options.0.flags,
        ..crate::unix::OpenOptions::new()
    };
}

/// The options for this platform as they are on Windows, exactly so if this
/// is Windows.
fn windows_options(options: &OpenOptions) -> crate::windows::OpenOptions {
    #[cfg(windows)]
    return options.0.clone();
    #[cfg(not(windows))]
    return crate::windows::OpenOptions {
        flags: options.0.flags,
    };
}

/// The builder for this platform as it is on Unix, exactly so if this is
/// Unix.
fn unix_builder(builder: &crate::DirBuilder) -> crate::unix::DirBuilder {
    #[cfg(unix)]
    return builder.0.clone();
    #[cfg(not(unix))]
    return crate::unix::DirBuilder::new()
        .recursive(builder.0.recursive)
        .clone();
}

/// The builder for this platform as it is on Windows, exactly so if this is
/// Windows.
fn windows_builder(builder: &crate::DirBuilder) -> crate::windows::DirBuilder {
    #[cfg(windows)]
    return builder.0.clone();
    #[cfg(not(windows))]
    return crate::windows::DirBuilder::new()
        .recursive(builder.0.recursive)
        .clone();
}

macro_rules! paths {
    ($ty:ty, $units:ident, $path:ident, $options:ident, $builder:ident, $times:path, {$($extra:tt)*}) => {
        impl Dispatch for $ty {
            $($extra)*

            fn current_dir(&self) -> io::Result<PathBuf> {
                $path(self.0.current_dir()?)
            }

            fn set_current_dir(&self, path: &Path) -> io::Result<()> {
                self.0.set_current_dir(&$units(path)?)
            }

            fn metadata(&self, path: &Path) -> io::Result<Metadata> {
                native(self.0.metadata(&$units(path)?))
            }

            fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
                native(self.0.symlink_metadata(&$units(path)?))
            }

            fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
                $path(self.0.read_link(&$units(path)?)?)
            }

            fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
                $path(self.0.canonicalize(&$units(path)?)?)
            }

            fn create_dir_all(&self, path: &Path) -> io::Result<()> {
                self.0.create_dir_all(&$units(path)?)
            }

            fn create_dir_with(&self, path: &Path, builder: &crate::DirBuilder) -> io::Result<()> {
                self.0.create_dir_with(&$units(path)?, &$builder(builder))
            }

            fn set_times(&self, path: &Path, times: crate::FileTimes) -> io::Result<()> {
                self.0.set_times(&$units(path)?, $times(times.times()?))
            }

            fn set_times_nofollow(&self, path: &Path, times: crate::FileTimes) -> io::Result<()> {
                self.0.set_times_nofollow(&$units(path)?, $times(times.times()?))
            }

            fn open(&self, path: &Path) -> io::Result<File> {
                self.0.open(&$units(path)?)
            }

            fn open_with(&self, path: &Path, options: &OpenOptions) -> io::Result<File> {
                self.0.open_with(&$units(path)?, &$options(options))
            }

            fn create(&self, path: &Path) -> io::Result<File> {
                self.0.create(&$units(path)?)
            }

            fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
                self.0.symlink(&$units(target)?, &$units(path)?)
            }

            fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
                self.0.hard_link(&$units(original)?, &$units(path)?)
            }

            fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.0.copy(&$units(from)?, &$units(to)?)
            }

            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.0.rename(&$units(from)?, &$units(to)?)
            }

            fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
                self.0.exchange(&$units(a)?, &$units(b)?)
            }

            fn remove_file(&self, path: &Path) -> io::Result<()> {
                self.0.remove_file(&$units(path)?)
            }

            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                self.0.remove_dir(&$units(path)?)
            }

            fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
                self.0.remove_dir_all(&$units(path)?)
            }

            fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
                self.0.try_lock(&$units(path)?)
            }

            fn lock(&self, path: &Path) -> io::Result<Lock> {
                self.0.lock(&$units(path)?)
            }
        }
    };
}

paths!(
    Unix,
    unix_units,
    unix_path,
    unix_options,
    unix_builder,
    crate::unix::FileTimes,
    {
        #[cfg(unix)]
        fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
            Ok(ReadDir::new(self.0.read_dir(&unix_units(path)?)?))
        }

        /// Names are turned into those of this platform as they are read, which
        /// fails for those that are not text.
        #[cfg(not(unix))]
        fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
            let entries = self.0.read_dir(&unix_units(path)?)?.map(|entry| {
                let (name, kind) = entry?.into_parts();
                let name = unix_path(name.into_vec())?;
                let file_type = crate::native::NativeFileType::new(kind, false);
                Ok((Box::from(&*crate::native::units(&name)), file_type))
            });

            let lookup = Across(Unix(self.0.clone()));
            let entries = NativeReadDir::new(&crate::native::units(path), entries, lookup);
            Ok(ReadDir::new(entries))
        }

        #[cfg(unix)]
        fn capabilities(&self, path: &Path) -> io::Result<crate::Capabilities> {
            self.0.capabilities(&unix_units(path)?)
        }

        #[cfg(unix)]
        fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
            self.0.set_mode(&unix_units(path)?, mode)
        }

        #[cfg(unix)]
        fn to_native(&self) -> Arc<dyn NativeFilesystem> {
            self.0.clone()
        }

        #[cfg(not(unix))]
        fn to_native(&self) -> Arc<dyn NativeFilesystem> {
            unreachable!("this is only staged by what behaves like on Unix")
        }

        fn unix(&self) -> Option<Arc<dyn unix::Filesystem>> {
            Some(self.0.clone())
        }
    }
);
paths!(
    Windows,
    windows_units,
    windows_path,
    windows_options,
    windows_builder,
    crate::windows::FileTimes,
    {
        #[cfg(windows)]
        fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
            Ok(ReadDir::new(self.0.read_dir(&windows_units(path)?)?))
        }

        /// Names are turned into those of this platform as they are read, which
        /// fails for those that are not text.
        #[cfg(not(windows))]
        fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
            let entries = self.0.read_dir(&windows_units(path)?)?.map(|entry| {
                let (name, kind) = entry?.into_parts();
                let name = windows_path(name.into_vec())?;
                let file_type = crate::native::NativeFileType::from_kind(kind);
                Ok((Box::from(&*crate::native::units(&name)), file_type))
            });

            let lookup = Across(Windows(self.0.clone()));
            let entries = NativeReadDir::new(&crate::native::units(path), entries, lookup);
            Ok(ReadDir::new(entries))
        }

        #[cfg(unix)]
        fn capabilities(&self, _: &Path) -> io::Result<crate::Capabilities> {
            Ok(crate::Capabilities::NONE)
        }

        #[cfg(unix)]
        fn set_mode(&self, _: &Path, _: u32) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }

        #[cfg(windows)]
        fn to_native(&self) -> Arc<dyn NativeFilesystem> {
            self.0.clone()
        }

        #[cfg(not(windows))]
        fn to_native(&self) -> Arc<dyn NativeFilesystem> {
            unreachable!("this is only staged by what behaves like on Windows")
        }

        fn windows(&self) -> Option<Arc<dyn windows::Filesystem>> {
            Some(self.0.clone())
        }
    }
);
