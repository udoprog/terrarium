//! What the filesystems that are given paths do, and the methods that they
//! have for it.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::string::String;

use alloc::vec::Vec;

#[cfg(unix)]
use crate::Capabilities;
use crate::{DirBuilder, File, FileTimes, Lock, Metadata, OpenOptions, ReadDir};

/// What every filesystem that is given paths does, through a shared reference.
pub(crate) trait Dispatch: Send + Sync + 'static {
    fn current_dir(&self) -> io::Result<PathBuf>;

    fn set_current_dir(&self, path: &Path) -> io::Result<()>;

    fn metadata(&self, path: &Path) -> io::Result<Metadata>;

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata>;

    fn read_link(&self, path: &Path) -> io::Result<PathBuf>;

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;

    fn read_dir(&self, path: &Path) -> io::Result<ReadDir>;

    #[cfg(unix)]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities>;

    fn create_dir_all(&self, path: &Path) -> io::Result<()>;

    fn create_dir_with(&self, path: &Path, builder: &DirBuilder) -> io::Result<()>;

    #[cfg(unix)]
    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()>;

    fn set_times(&self, path: &Path, times: FileTimes) -> io::Result<()>;

    fn set_times_nofollow(&self, path: &Path, times: FileTimes) -> io::Result<()>;

    fn open(&self, path: &Path) -> io::Result<File>;

    fn open_with(&self, path: &Path, options: &OpenOptions) -> io::Result<File>;

    fn create_new(&self, path: &Path) -> io::Result<File>;

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()>;

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()>;

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()>;

    fn remove_file(&self, path: &Path) -> io::Result<()>;

    fn remove_dir(&self, path: &Path) -> io::Result<()>;

    fn remove_dir_all(&self, path: &Path) -> io::Result<()>;

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>>;

    fn lock(&self, path: &Path) -> io::Result<Lock>;

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>>;

    fn lock_shared(&self, path: &Path) -> io::Result<Lock>;
}

/// Read an entire file of whichever [`Dispatch`] says.
pub(crate) fn read(fs: &impl Dispatch, path: &Path) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    fs.open(path)?.read_to_end(&mut out)?;
    Ok(out)
}

/// Read an entire file of whichever [`Dispatch`] says, as text.
pub(crate) fn read_to_string(fs: &impl Dispatch, path: &Path) -> io::Result<String> {
    let mut out = String::new();
    fs.open(path)?.read_to_string(&mut out)?;
    Ok(out)
}

/// Write an entire file of whichever [`Dispatch`] says, replacing what is in
/// it.
pub(crate) fn write(fs: &impl Dispatch, path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    fs.open_with(path, &options)?.write_all(contents)
}

/// Give `$ty`, which [`Dispatch`] is implemented for, the same ergonomic API
/// that [`Filesystem`] has, so that it can be used directly, without erasing
/// it first.
macro_rules! impl_dispatch_api {
    (
        $ty:ty;
        $(#[$current_dir:meta])* current_dir;
        $(#[$set_current_dir:meta])* set_current_dir;
        $(#[$metadata:meta])* metadata;
        $(#[$symlink_metadata:meta])* symlink_metadata;
        $(#[$is_file:meta])* is_file;
        $(#[$is_dir:meta])* is_dir;
        $(#[$is_symlink:meta])* is_symlink;
        $(#[$exists:meta])* exists;
        $(#[$try_exists:meta])* try_exists;
        $(#[$read_link:meta])* read_link;
        $(#[$canonicalize:meta])* canonicalize;
        $(#[$read_dir:meta])* read_dir;
        $(#[$capabilities:meta])* capabilities;
        $(#[$create_dir_all:meta])* create_dir_all;
        $(#[$create_dir_with:meta])* create_dir_with;
        $(#[$set_mode:meta])* set_mode;
        $(#[$set_times:meta])* set_times;
        $(#[$set_times_nofollow:meta])* set_times_nofollow;
        $(#[$open:meta])* open;
        $(#[$open_with:meta])* open_with;
        $(#[$create_new:meta])* create_new;
        $(#[$symlink:meta])* symlink;
        $(#[$hard_link:meta])* hard_link;
        $(#[$copy:meta])* copy;
        $(#[$rename:meta])* rename;
        $(#[$exchange:meta])* exchange;
        $(#[$remove_file:meta])* remove_file;
        $(#[$remove_dir:meta])* remove_dir;
        $(#[$remove_dir_all:meta])* remove_dir_all;
        $(#[$try_lock:meta])* try_lock;
        $(#[$lock:meta])* lock;
        $(#[$try_lock_shared:meta])* try_lock_shared;
        $(#[$lock_shared:meta])* lock_shared;
        $(#[$read:meta])* read;
        $(#[$read_to_string:meta])* read_to_string;
        $(#[$write:meta])* write;
    ) => {
        impl $ty {
            $(#[$current_dir])*
            pub fn current_dir(&self) -> std::io::Result<std::path::PathBuf> {
                $crate::filesystem::Dispatch::current_dir(self)
            }

            $(#[$set_current_dir])*
            pub fn set_current_dir(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::set_current_dir(self, path.as_ref())
            }

            $(#[$metadata])*
            pub fn metadata(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::Metadata> {
                $crate::filesystem::Dispatch::metadata(self, path.as_ref())
            }

            $(#[$symlink_metadata])*
            pub fn symlink_metadata(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::Metadata> {
                $crate::filesystem::Dispatch::symlink_metadata(self, path.as_ref())
            }

            $(#[$is_file])*
            #[must_use]
            pub fn is_file(&self, path: impl AsRef<std::path::Path>) -> bool {
                self.metadata(path)
                    .is_ok_and(|metadata| metadata.kind() == $crate::Kind::File)
            }

            $(#[$is_dir])*
            #[must_use]
            pub fn is_dir(&self, path: impl AsRef<std::path::Path>) -> bool {
                self.metadata(path)
                    .is_ok_and(|metadata| metadata.kind() == $crate::Kind::Dir)
            }

            $(#[$is_symlink])*
            #[must_use]
            pub fn is_symlink(&self, path: impl AsRef<std::path::Path>) -> bool {
                self.symlink_metadata(path)
                    .is_ok_and(|metadata| metadata.kind() == $crate::Kind::Symlink)
            }

            $(#[$exists])*
            #[must_use]
            pub fn exists(&self, path: impl AsRef<std::path::Path>) -> bool {
                self.metadata(path).is_ok()
            }

            $(#[$try_exists])*
            pub fn try_exists(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<bool> {
                $crate::metadata::found(self.metadata(path))
            }

            $(#[$read_link])*
            pub fn read_link(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<std::path::PathBuf> {
                $crate::filesystem::Dispatch::read_link(self, path.as_ref())
            }

            $(#[$canonicalize])*
            pub fn canonicalize(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<std::path::PathBuf> {
                $crate::filesystem::Dispatch::canonicalize(self, path.as_ref())
            }

            $(#[$read_dir])*
            pub fn read_dir(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::ReadDir> {
                $crate::filesystem::Dispatch::read_dir(self, path.as_ref())
            }

            $(#[$capabilities])*
            #[cfg(unix)]
            pub fn capabilities(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::Capabilities> {
                $crate::filesystem::Dispatch::capabilities(self, path.as_ref())
            }

            $(#[$create_dir_all])*
            pub fn create_dir_all(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::create_dir_all(self, path.as_ref())
            }

            $(#[$create_dir_with])*
            pub fn create_dir_with(
                &self,
                path: impl AsRef<std::path::Path>,
                builder: &$crate::DirBuilder,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::create_dir_with(self, path.as_ref(), builder)
            }

            $(#[$set_mode])*
            #[cfg(unix)]
            pub fn set_mode(
                &self,
                path: impl AsRef<std::path::Path>,
                mode: u32,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::set_mode(self, path.as_ref(), mode)
            }

            $(#[$set_times])*
            pub fn set_times(
                &self,
                path: impl AsRef<std::path::Path>,
                times: $crate::FileTimes,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::set_times(self, path.as_ref(), times)
            }

            $(#[$set_times_nofollow])*
            pub fn set_times_nofollow(
                &self,
                path: impl AsRef<std::path::Path>,
                times: $crate::FileTimes,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::set_times_nofollow(self, path.as_ref(), times)
            }

            $(#[$open])*
            pub fn open(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<$crate::File> {
                $crate::filesystem::Dispatch::open(self, path.as_ref())
            }

            $(#[$open_with])*
            pub fn open_with(
                &self,
                path: impl AsRef<std::path::Path>,
                options: &$crate::OpenOptions,
            ) -> std::io::Result<$crate::File> {
                $crate::filesystem::Dispatch::open_with(self, path.as_ref(), options)
            }

            $(#[$create_new])*
            pub fn create_new(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::File> {
                $crate::filesystem::Dispatch::create_new(self, path.as_ref())
            }

            $(#[$symlink])*
            pub fn symlink(
                &self,
                target: impl AsRef<std::path::Path>,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::symlink(self, target.as_ref(), path.as_ref())
            }

            $(#[$hard_link])*
            pub fn hard_link(
                &self,
                original: impl AsRef<std::path::Path>,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::hard_link(self, original.as_ref(), path.as_ref())
            }

            $(#[$copy])*
            pub fn copy(
                &self,
                from: impl AsRef<std::path::Path>,
                to: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::copy(self, from.as_ref(), to.as_ref())
            }

            $(#[$rename])*
            pub fn rename(
                &self,
                from: impl AsRef<std::path::Path>,
                to: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::rename(self, from.as_ref(), to.as_ref())
            }

            $(#[$exchange])*
            pub fn exchange(
                &self,
                a: impl AsRef<std::path::Path>,
                b: impl AsRef<std::path::Path>,
            ) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::exchange(self, a.as_ref(), b.as_ref())
            }

            $(#[$remove_file])*
            pub fn remove_file(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::remove_file(self, path.as_ref())
            }

            $(#[$remove_dir])*
            pub fn remove_dir(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::remove_dir(self, path.as_ref())
            }

            $(#[$remove_dir_all])*
            pub fn remove_dir_all(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
                $crate::filesystem::Dispatch::remove_dir_all(self, path.as_ref())
            }

            $(#[$try_lock])*
            pub fn try_lock(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<Option<$crate::Lock>> {
                $crate::filesystem::Dispatch::try_lock(self, path.as_ref())
            }

            $(#[$lock])*
            pub fn lock(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<$crate::Lock> {
                $crate::filesystem::Dispatch::lock(self, path.as_ref())
            }

            $(#[$try_lock_shared])*
            pub fn try_lock_shared(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<Option<$crate::Lock>> {
                $crate::filesystem::Dispatch::try_lock_shared(self, path.as_ref())
            }

            $(#[$lock_shared])*
            pub fn lock_shared(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<$crate::Lock> {
                $crate::filesystem::Dispatch::lock_shared(self, path.as_ref())
            }

            $(#[$read])*
            pub fn read(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<alloc::vec::Vec<u8>> {
                $crate::filesystem::read(self, path.as_ref())
            }

            $(#[$read_to_string])*
            pub fn read_to_string(
                &self,
                path: impl AsRef<std::path::Path>,
            ) -> std::io::Result<std::string::String> {
                $crate::filesystem::read_to_string(self, path.as_ref())
            }

            $(#[$write])*
            pub fn write(
                &self,
                path: impl AsRef<std::path::Path>,
                contents: impl AsRef<[u8]>,
            ) -> std::io::Result<()> {
                $crate::filesystem::write(self, path.as_ref(), contents.as_ref())
            }
        }
    };
}

pub(crate) use impl_dispatch_api;
