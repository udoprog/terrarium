//! The filesystem that behaves like one on Windows, and what implements it.

use std::io;

use core::marker::PhantomData;
#[cfg(windows)]
use core::mem::ManuallyDrop;
use core::ptr::NonNull;

use alloc::vec::Vec;

use crate::erased;
use crate::windows;
use crate::windows::{Path, PathBuf};
use crate::{File, Kind, Lock};

/// A filesystem that behaves like one on Windows, whose paths are 16-bit units,
/// which do not have to be valid UTF-16.
///
/// Everything here blocks, so it is to be used from a thread where that is
/// fine. Unless mentioned, symbolic links are followed everywhere except for
/// in the last name of a path.
///
/// It owns whichever of `windows::Memory`, `windows::Staged` or
/// `windows::Real` it was made from, which each turn into one with `From`, and
/// clones of it are the same filesystem. `windows::Real` is only there on
/// Windows.
///
/// # Examples
///
/// ```
/// use terrarium::{Kind, windows};
///
/// # fn units(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// fn make(fs: &windows::Filesystem) -> std::io::Result<Kind> {
///     fs.create_dir_all(units(r"C:\dir"))?;
///     Ok(fs.metadata(units(r"C:\dir"))?.kind())
/// }
///
/// let base = windows::Memory::new();
/// assert_eq!(make(&windows::Staged::new(base.clone()).into())?, Kind::Dir);
/// assert!(base.metadata(units(r"C:\dir")).is_err());
/// assert_eq!(make(&base.into())?, Kind::Dir);
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct Filesystem {
    pointer: NonNull<()>,
    vtable: &'static VTable,
}

impl Filesystem {
    /// The current directory, which relative paths are from.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// assert_eq!(fs.current_dir()?, windows::Path::new(&w(r"C:\")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn current_dir(&self) -> io::Result<PathBuf> {
        Dispatch::current_dir(self)
    }

    /// Change the current directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\dir\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.set_current_dir(&w(r"C:\dir"))?;
    /// assert_eq!(fs.metadata(&w(r"file"))?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_current_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::set_current_dir(self, path.as_ref())
    }

    /// What is known about what a path leads to, following symbolic links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    /// use terrarium::Kind;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
    /// assert_eq!(fs.metadata(&w(r"C:\link"))?.kind(), Kind::File);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<windows::Metadata> {
        Dispatch::metadata(self, path.as_ref())
    }

    /// What is known about what is at a path, which is not followed if it is a
    /// symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    /// use terrarium::Kind;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
    /// assert_eq!(fs.symlink_metadata(&w(r"C:\link"))?.kind(), Kind::Symlink);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<windows::Metadata> {
        Dispatch::symlink_metadata(self, path.as_ref())
    }

    /// Whether a path leads to a regular file, following symbolic links, like
    /// [`std::path::Path::is_file`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::metadata`] to find out
    /// why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.symlink(&w("file"), &w(r"C:\link"))?;
    /// assert!(fs.is_file(&w(r"C:\link")));
    /// assert!(!fs.is_file(&w(r"C:\missing")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_file(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::File)
    }

    /// Whether a path leads to a directory, following symbolic links, like
    /// [`std::path::Path::is_dir`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::metadata`] to find out
    /// why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// assert!(fs.is_dir(&w(r"C:\dir")));
    /// assert!(!fs.is_dir(&w(r"C:\file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_dir(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Dir)
    }

    /// Whether what is at a path is a symbolic link, wherever it leads, like
    /// [`std::path::Path::is_symlink`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::symlink_metadata`] to
    /// find out why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.symlink(&w("missing"), &w(r"C:\link"))?;
    /// assert!(fs.is_symlink(&w(r"C:\link")));
    /// assert!(!fs.is_symlink(&w(r"C:\file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_symlink(&self, path: impl AsRef<Path>) -> bool {
        self.symlink_metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Symlink)
    }

    /// Whether a path leads to anything, following symbolic links, like
    /// [`std::path::Path::exists`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::try_exists`] to tell
    /// that apart from there being nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.symlink(&w("missing"), &w(r"C:\link"))?;
    /// assert!(fs.exists(&w(r"C:\file")));
    /// assert!(!fs.exists(&w(r"C:\link")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn exists(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok()
    }

    /// Whether a path leads to anything, following symbolic links, like
    /// [`std::path::Path::try_exists`]. It is `false` for a link that leads to
    /// nothing.
    ///
    /// # Errors
    ///
    /// Returns an error if it can't be found out whether there is anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// assert!(fs.try_exists(&w(r"C:\file"))?);
    /// assert!(!fs.try_exists(&w(r"C:\missing"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_exists(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        crate::metadata::found(self.metadata(path))
    }

    /// What the last name of a path is called in the directory that it is
    /// in, which can differ by case from how `path` writes it. It is not
    /// followed if it is a symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// `path` is the root of a volume.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\Dir\README.txt"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// assert_eq!(fs.file_name(&w(r"C:\dir\readme.TXT"))?, w("README.txt"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn file_name(&self, path: impl AsRef<Path>) -> io::Result<Vec<u16>> {
        Dispatch::file_name(self, path.as_ref())
    }

    /// Where a symbolic link leads.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// fs.symlink(&w(r"target"), &w(r"C:\link"))?;
    /// assert_eq!(fs.read_link(&w(r"C:\link"))?, windows::Path::new(&w(r"target")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_link(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        Dispatch::read_link(self, path.as_ref())
    }

    /// Where a path leads, from the root and without symbolic links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\dir\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.symlink(&w(r"dir"), &w(r"C:\link"))?;
    /// assert_eq!(fs.canonicalize(&w(r"C:\link\file"))?, windows::Path::new(&w(r"\\?\C:\dir\file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        Dispatch::canonicalize(self, path.as_ref())
    }

    /// Iterate over the name and kind of everything in a directory.
    ///
    /// Reading individual entries can fail after the directory is opened.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\dir\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.create_dir_all(&w(r"C:\dir\sub"))?;
    /// let entries = fs.read_dir(&w(r"C:\dir"))?;
    /// let entries: Vec<_> = entries.map(|entry| entry.map(|entry| (entry.file_name().to_vec(), entry.file_type().unwrap().is_dir()))).collect::<std::io::Result<_>>()?;
    /// assert_eq!(entries, [(w(r"file"), false), (w(r"sub"), true)]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<windows::ReadDir> {
        Dispatch::read_dir(self, path.as_ref())
    }

    /// Create a directory along with those that lead to it, unless it is there
    /// already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    /// use terrarium::Kind;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// fs.create_dir_all(&w(r"C:\a\b"))?;
    /// assert_eq!(fs.metadata(&w(r"C:\a\b"))?.kind(), Kind::Dir);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::create_dir_all(self, path.as_ref())
    }

    /// Create a directory as `builder` says, like
    /// [`std::fs::DirBuilder::create`]. Only the directory is created unless
    /// the builder is recursive, and it is an error if it is there already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// let mut builder = windows::DirBuilder::new();
    /// assert!(fs.create_dir_with(&w(r"C:\a\b"), &builder).is_err());
    /// fs.create_dir_with(&w(r"C:\a\b"), builder.recursive(true))?;
    /// assert!(fs.metadata(&w(r"C:\a\b")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_with(
        &self,
        path: impl AsRef<Path>,
        builder: &windows::DirBuilder,
    ) -> io::Result<()> {
        Dispatch::create_dir_with(self, path.as_ref(), builder)
    }

    /// Set the times of what a path leads to, following symbolic links,
    /// like [`std::fs::set_times`]. Those that `times` does not have are
    /// left as they are, and when it was last accessed always is.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, and
    /// [`io::ErrorKind::Unsupported`] if one of the times can't be set there.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// let times = windows::FileTimes::new()
    ///     .set_modified(1_000_000_000)
    ///     .set_created(1_000_000_099);
    /// fs.set_times(&w(r"C:\file"), times)?;
    /// let metadata = fs.metadata(&w(r"C:\file"))?;
    /// assert_eq!(metadata.modified(), 1_000_000_000);
    /// assert_eq!(metadata.created(), Some(1_000_000_000));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times(&self, path: impl AsRef<Path>, times: windows::FileTimes) -> io::Result<()> {
        Dispatch::set_times(self, path.as_ref(), times)
    }

    /// Set the times of what is at a path, which is not followed if it is a
    /// symbolic link, like [`std::fs::set_times_nofollow`].
    ///
    /// # Errors
    ///
    /// Like [`Self::set_times`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.symlink(&w("file"), &w(r"C:\link"))?;
    /// let times = windows::FileTimes::new().set_modified(1_000_000_000);
    /// fs.set_times_nofollow(&w(r"C:\link"), times)?;
    /// assert_eq!(fs.symlink_metadata(&w(r"C:\link"))?.modified(), 1_000_000_000);
    /// assert_ne!(fs.metadata(&w(r"C:\link"))?.modified(), 1_000_000_000);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times_nofollow(
        &self,
        path: impl AsRef<Path>,
        times: windows::FileTimes,
    ) -> io::Result<()> {
        Dispatch::set_times_nofollow(self, path.as_ref(), times)
    }

    /// Open a file to read it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or
    /// with [`io::ErrorKind::PermissionDenied`] if it is a directory.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    /// use std::io::Read;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// let mut data = String::new();
    /// fs.open(&w(r"C:\file"))?.read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        Dispatch::open(self, path.as_ref())
    }

    /// Open a file as `options` say, see [`windows::OpenOptions`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    /// use std::io::Write;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\log"), b"one\n")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.open_with(&w(r"C:\log"), windows::OpenOptions::new().append(true))?.write_all(b"two\n")?;
    /// assert_eq!(fs.metadata(&w(r"C:\log"))?.len(), 8);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open_with(
        &self,
        path: impl AsRef<Path>,
        options: &windows::OpenOptions,
    ) -> io::Result<File> {
        Dispatch::open_with(self, path.as_ref(), options)
    }

    /// Create a file to write to, which nothing can be at already.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    /// use std::io::Write;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// fs.create(&w(r"C:\file"))?.write_all(b"hello")?;
    /// assert_eq!(fs.metadata(&w(r"C:\file"))?.len(), 5);
    /// assert!(fs.create(&w(r"C:\file")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create(&self, path: impl AsRef<Path>) -> io::Result<File> {
        Dispatch::create(self, path.as_ref())
    }

    /// Make a symbolic link at `path` that leads to `target`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
    /// assert_eq!(fs.metadata(&w(r"C:\link"))?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink(self, target.as_ref(), path.as_ref())
    }

    /// Give what is at `original` another name, which is `path`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.hard_link(&w(r"C:\file"), &w(r"C:\other"))?;
    /// assert_eq!(fs.metadata(&w(r"C:\file"))?.id(), fs.metadata(&w(r"C:\other"))?.id());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn hard_link(&self, original: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::hard_link(self, original.as_ref(), path.as_ref())
    }

    /// Copy a file to where nothing is.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.copy(&w(r"C:\file"), &w(r"C:\copy"))?;
    /// assert_ne!(fs.metadata(&w(r"C:\file"))?.id(), fs.metadata(&w(r"C:\copy"))?.id());
    /// assert_eq!(fs.metadata(&w(r"C:\copy"))?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn copy(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::copy(self, from.as_ref(), to.as_ref())
    }

    /// Move what is at `from` to `to`.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\a"), b"one")?;
    /// memory.put(&w(r"C:\b"), b"two")?;
    /// let fs = windows::Filesystem::from(memory.clone());
    /// fs.rename(&w(r"C:\a"), &w(r"C:\b"))?;
    /// let mut entries = memory.read_dir(&w(r"C:\"))?;
    /// assert_eq!(entries.next().unwrap()?.file_name(), w("b"));
    /// assert!(entries.next().is_none());
    /// assert_eq!(fs.metadata(&w(r"C:\b"))?.len(), 3);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::rename(self, from.as_ref(), to.as_ref())
    }

    /// Exchange what is at two paths at once, which only some filesystems can
    /// do.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\a"), b"a")?;
    /// memory.put(&w(r"C:\b"), b"bb")?;
    /// let fs = windows::Filesystem::from(memory);
    /// let error = fs.exchange(&w(r"C:\a"), &w(r"C:\b")).unwrap_err();
    /// assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn exchange(&self, a: impl AsRef<Path>, b: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::exchange(self, a.as_ref(), b.as_ref())
    }

    /// Remove something that is not a directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.remove_file(&w(r"C:\file"))?;
    /// assert!(fs.metadata(&w(r"C:\file")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_file(self, path.as_ref())
    }

    /// Remove a directory that is empty.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.remove_dir(&w(r"C:\dir"))?;
    /// assert!(fs.metadata(&w(r"C:\dir")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_dir(self, path.as_ref())
    }

    /// Remove a directory along with everything in it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\dir\sub\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory.clone());
    /// fs.remove_dir_all(&w(r"C:\dir"))?;
    /// assert!(memory.read_dir(&w(r"C:\"))?.next().is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_dir_all(self, path.as_ref())
    }

    /// Lock a file, which is made if it is not there, unless something else
    /// holds it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// let lock = fs.try_lock(&w(r"C:\lock"))?;
    /// assert!(lock.is_some());
    /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        Dispatch::try_lock(self, path.as_ref())
    }

    /// Lock a file, which is made if it is not there, waiting until nothing
    /// else holds it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// let lock = fs.lock(&w(r"C:\lock"))?;
    /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_none());
    /// drop(lock);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        Dispatch::lock(self, path.as_ref())
    }

    /// Share a lock on a file, which is made if it is not there, unless something
    /// holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// let one = fs.try_lock_shared(&w(r"C:\lock"))?;
    /// let two = fs.try_lock_shared(&w(r"C:\lock"))?;
    /// assert!(one.is_some() && two.is_some());
    /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        Dispatch::try_lock_shared(self, path.as_ref())
    }

    /// Share a lock on a file, which is made if it is not there, waiting until
    /// nothing holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// let one = fs.lock_shared(&w(r"C:\lock"))?;
    /// let two = fs.lock_shared(&w(r"C:\lock"))?;
    /// drop(one);
    /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_none());
    /// drop(two);
    /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        Dispatch::lock_shared(self, path.as_ref())
    }

    /// Whether something is a symbolic link to a directory, which is decided
    /// when it is made, and which is removed like a directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.symlink(&w("dir"), &w(r"C:\link"))?;
    /// assert!(fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn is_symlink_dir(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        Dispatch::is_symlink_dir(self, path.as_ref())
    }

    /// Make a symbolic link to a directory, whatever `target` is now.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// fs.symlink_dir(&w("missing"), &w(r"C:\link"))?;
    /// assert!(fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_dir(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_dir(self, target.as_ref(), path.as_ref())
    }

    /// Make a symbolic link to a file, whatever `target` is now.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.symlink_file(&w("dir"), &w(r"C:\link"))?;
    /// assert!(!fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_file(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_file(self, target.as_ref(), path.as_ref())
    }

    /// Whether `this` and `other` are the same filesystem, like
    /// [`Arc::ptr_eq`](alloc::sync::Arc::ptr_eq). This is only `true` for
    /// clones of one, not for ones that are merely alike.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// assert!(windows::Filesystem::ptr_eq(&fs, &fs.clone()));
    /// assert!(!windows::Filesystem::ptr_eq(&fs, &windows::Memory::new().into()));
    /// ```
    #[must_use]
    pub fn ptr_eq(this: &Self, other: &Self) -> bool {
        this.pointer == other.pointer
    }
}

/// What every filesystem that behaves like on Windows does, which
/// [`Filesystem`] erases behind a pointer and a vtable.
pub(crate) trait Dispatch: sealed::Sealed + Send + Sync + 'static {
    fn current_dir(&self) -> io::Result<PathBuf>;

    /// The current directory of a drive, by its letter in upper case, which is
    /// where a path like `C:file` starts from. That is the root of the drive
    /// if it has had no other, whether or not the drive is there.
    fn current_dir_of(&self, drive: u8) -> io::Result<PathBuf>;

    fn set_current_dir(&self, path: &Path) -> io::Result<()>;

    fn metadata(&self, path: &Path) -> io::Result<windows::Metadata>;

    fn symlink_metadata(&self, path: &Path) -> io::Result<windows::Metadata>;

    fn file_name(&self, path: &Path) -> io::Result<Vec<u16>>;

    fn read_link(&self, path: &Path) -> io::Result<PathBuf>;

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;

    fn read_dir(&self, path: &Path) -> io::Result<windows::ReadDir>;

    /// Create a directory by itself.
    fn create_dir(&self, path: &Path) -> io::Result<()>;

    /// Create a directory along with those that lead to it, like
    /// [`std::fs::create_dir_all`], which every filesystem does the same way
    /// with [`Self::create_dir`].
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        create_dirs(self, path)
    }

    /// Create a directory as `builder` says, which is along with those that
    /// lead to it if it is recursive.
    fn create_dir_with(&self, path: &Path, builder: &windows::DirBuilder) -> io::Result<()> {
        if builder.recursive {
            create_dirs(self, path)
        } else {
            self.create_dir(path)
        }
    }

    fn set_times(&self, path: &Path, times: windows::FileTimes) -> io::Result<()>;

    fn set_times_nofollow(&self, path: &Path, times: windows::FileTimes) -> io::Result<()>;

    fn open(&self, path: &Path) -> io::Result<File>;

    fn open_with(&self, path: &Path, options: &windows::OpenOptions) -> io::Result<File>;

    /// Open a file that is there to replace what is in it, which has to work for
    /// one that can only be read as well.
    #[cfg(feature = "staged")]
    fn overwrite(&self, path: &Path) -> io::Result<File> {
        self.open_with(path, windows::OpenOptions::new().write(true))
    }

    /// Have a file be one that can only be read, where there are such.
    #[cfg(feature = "staged")]
    fn set_only_read(&self, path: &Path) -> io::Result<()>;

    /// Rename something over a file, which has to work for one that can only be
    /// read as well.
    #[cfg(feature = "staged")]
    fn replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.rename(from, to)
    }

    fn create(&self, path: &Path) -> io::Result<File>;

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()>;

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()>;

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()>;

    fn remove_file(&self, path: &Path) -> io::Result<()>;

    fn remove_dir(&self, path: &Path) -> io::Result<()>;

    /// Remove a directory along with everything in it, like
    /// [`std::fs::remove_dir_all`], with what removes one thing at a time.
    /// What is real does it on its own instead.
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        remove_all(self, path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>>;

    fn lock(&self, path: &Path) -> io::Result<Lock>;

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>>;

    fn lock_shared(&self, path: &Path) -> io::Result<Lock>;

    fn is_symlink_dir(&self, path: &Path) -> io::Result<bool>;

    fn symlink_dir(&self, target: &Path, path: &Path) -> io::Result<()>;

    fn symlink_file(&self, target: &Path, path: &Path) -> io::Result<()>;
}

/// Create a directory along with those that lead to it, the way
/// [`std::fs::create_dir_all`] does: it is created if what it is in is there,
/// and otherwise what it is in is created first, with what leads to it found
/// like [`std::path::Path::parent`] finds it on Windows. Something that is
/// there already is fine if it is a directory.
fn create_dirs<F>(fs: &F, path: &Path) -> io::Result<()>
where
    F: ?Sized + Dispatch,
{
    if path.as_wide().is_empty() {
        return Ok(());
    }

    let is_dir = || {
        fs.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Dir)
    };

    match fs.create_dir(path) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) if is_dir() => return Ok(()),
        Err(e) => return Err(e),
    }

    match path.parent() {
        Some(parent) => create_dirs(fs, parent)?,
        None => return Err(io::Error::other("failed to create whole tree")),
    }

    match fs.create_dir(path) {
        Ok(()) => Ok(()),
        Err(_) if is_dir() => Ok(()),
        Err(e) => Err(e),
    }
}

/// Remove a directory along with everything in it, the way
/// [`std::fs::remove_dir_all`] does on Windows: a symbolic link to a directory
/// is removed rather than what it leads to, anything else that is not a
/// directory is not removed, and what is in a directory is removed before it
/// is. What is gone already by the time it is removed is fine, below the path
/// that is given.
fn remove_all<F>(fs: &F, path: &Path) -> io::Result<()>
where
    F: ?Sized + Dispatch,
{
    match fs.symlink_metadata(path)?.kind() {
        Kind::Dir => remove_contents(fs, path),
        Kind::Symlink if fs.is_symlink_dir(path)? => fs.remove_dir(path),
        _ => Err(io::ErrorKind::NotADirectory.into()),
    }
}

/// Remove what is in a directory, and then the directory.
fn remove_contents<F>(fs: &F, path: &Path) -> io::Result<()>
where
    F: ?Sized + Dispatch,
{
    for entry in fs.read_dir(path)? {
        let entry = entry?;
        let child = entry.path();

        let result = match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => remove_contents(fs, &child),
            Ok(file_type) if file_type.is_symlink_dir() => fs.remove_dir(&child),
            Ok(..) => fs.remove_file(&child),
            Err(e) => Err(e),
        };

        match result {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }

    match fs.remove_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// What a [`Filesystem`] does with what it has erased.
#[allow(
    clippy::type_complexity,
    reason = "each entry is the method it stands for"
)]
struct VTable {
    drop: unsafe fn(NonNull<()>),
    clone: unsafe fn(NonNull<()>) -> NonNull<()>,
    #[cfg(feature = "staged")]
    rules: fn(NonNull<()>) -> crate::windows::memory::Rules,
    #[cfg(feature = "staged")]
    clock: fn(NonNull<()>) -> crate::Clock,
    /// The vtable of the crate-level filesystem that this is, which turns
    /// paths into what they are made of here and calls this one.
    #[cfg(windows)]
    paths: &'static crate::filesystem::FilesystemVTable,
    current_dir: fn(NonNull<()>) -> io::Result<PathBuf>,
    current_dir_of: fn(NonNull<()>, u8) -> io::Result<PathBuf>,
    set_current_dir: fn(NonNull<()>, &Path) -> io::Result<()>,
    metadata: fn(NonNull<()>, &Path) -> io::Result<windows::Metadata>,
    symlink_metadata: fn(NonNull<()>, &Path) -> io::Result<windows::Metadata>,
    file_name: fn(NonNull<()>, &Path) -> io::Result<Vec<u16>>,
    read_link: fn(NonNull<()>, &Path) -> io::Result<PathBuf>,
    canonicalize: fn(NonNull<()>, &Path) -> io::Result<PathBuf>,
    read_dir: fn(NonNull<()>, &Path) -> io::Result<windows::ReadDir>,
    create_dir: fn(NonNull<()>, &Path) -> io::Result<()>,
    set_times: fn(NonNull<()>, &Path, windows::FileTimes) -> io::Result<()>,
    set_times_nofollow: fn(NonNull<()>, &Path, windows::FileTimes) -> io::Result<()>,
    open: fn(NonNull<()>, &Path) -> io::Result<File>,
    open_with: fn(NonNull<()>, &Path, &windows::OpenOptions) -> io::Result<File>,
    #[cfg(feature = "staged")]
    overwrite: fn(NonNull<()>, &Path) -> io::Result<File>,
    #[cfg(feature = "staged")]
    set_only_read: fn(NonNull<()>, &Path) -> io::Result<()>,
    #[cfg(feature = "staged")]
    replace: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    create: fn(NonNull<()>, &Path) -> io::Result<File>,
    symlink: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    hard_link: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    copy: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    rename: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    exchange: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    remove_file: fn(NonNull<()>, &Path) -> io::Result<()>,
    remove_dir: fn(NonNull<()>, &Path) -> io::Result<()>,
    remove_dir_all: fn(NonNull<()>, &Path) -> io::Result<()>,
    try_lock: fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>,
    lock: fn(NonNull<()>, &Path) -> io::Result<Lock>,
    try_lock_shared: fn(NonNull<()>, &Path) -> io::Result<Option<Lock>>,
    lock_shared: fn(NonNull<()>, &Path) -> io::Result<Lock>,
    is_symlink_dir: fn(NonNull<()>, &Path) -> io::Result<bool>,
    symlink_dir: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
    symlink_file: fn(NonNull<()>, &Path, &Path) -> io::Result<()>,
}

/// The vtable of a `T`, of which there is only the one.
#[cfg_attr(
    not(any(windows, feature = "memory", feature = "staged")),
    allow(
        dead_code,
        reason = "nothing here behaves like on Windows without being in memory"
    )
)]
struct VTableOf<T>(PhantomData<T>);

impl<T> VTableOf<T>
where
    T: Dispatch,
{
    // SAFETY: Each entry is only called by a `Filesystem` with a pointer that
    // came from erasing a `T`, which it keeps alive.
    const VTABLE: &'static VTable = &VTable {
        drop: erased::drop::<T>,
        clone: erased::clone::<T>,
        #[cfg(feature = "staged")]
        rules: |pointer| sealed::Sealed::rules(unsafe { erased::get::<T>(pointer) }),
        #[cfg(windows)]
        paths: crate::filesystem::VTable::<crate::native::Bridge<T>>::VTABLE,
        #[cfg(feature = "staged")]
        clock: |pointer| sealed::Sealed::clock(unsafe { erased::get::<T>(pointer) }),
        current_dir: |pointer| T::current_dir(unsafe { erased::get::<T>(pointer) }),
        current_dir_of: |pointer, drive| {
            T::current_dir_of(unsafe { erased::get::<T>(pointer) }, drive)
        },
        set_current_dir: |pointer, path| {
            T::set_current_dir(unsafe { erased::get::<T>(pointer) }, path)
        },
        metadata: |pointer, path| T::metadata(unsafe { erased::get::<T>(pointer) }, path),
        symlink_metadata: |pointer, path| {
            T::symlink_metadata(unsafe { erased::get::<T>(pointer) }, path)
        },
        file_name: |pointer, path| T::file_name(unsafe { erased::get::<T>(pointer) }, path),
        read_link: |pointer, path| T::read_link(unsafe { erased::get::<T>(pointer) }, path),
        canonicalize: |pointer, path| T::canonicalize(unsafe { erased::get::<T>(pointer) }, path),
        read_dir: |pointer, path| T::read_dir(unsafe { erased::get::<T>(pointer) }, path),
        create_dir: |pointer, path| T::create_dir(unsafe { erased::get::<T>(pointer) }, path),
        set_times: |pointer, path, times| {
            T::set_times(unsafe { erased::get::<T>(pointer) }, path, times)
        },
        set_times_nofollow: |pointer, path, times| {
            T::set_times_nofollow(unsafe { erased::get::<T>(pointer) }, path, times)
        },
        open: |pointer, path| T::open(unsafe { erased::get::<T>(pointer) }, path),
        open_with: |pointer, path, options| {
            T::open_with(unsafe { erased::get::<T>(pointer) }, path, options)
        },
        #[cfg(feature = "staged")]
        overwrite: |pointer, path| T::overwrite(unsafe { erased::get::<T>(pointer) }, path),
        #[cfg(feature = "staged")]
        set_only_read: |pointer, path| T::set_only_read(unsafe { erased::get::<T>(pointer) }, path),
        #[cfg(feature = "staged")]
        replace: |pointer, from, to| T::replace(unsafe { erased::get::<T>(pointer) }, from, to),
        create: |pointer, path| T::create(unsafe { erased::get::<T>(pointer) }, path),
        symlink: |pointer, target, path| {
            T::symlink(unsafe { erased::get::<T>(pointer) }, target, path)
        },
        hard_link: |pointer, original, path| {
            T::hard_link(unsafe { erased::get::<T>(pointer) }, original, path)
        },
        copy: |pointer, from, to| T::copy(unsafe { erased::get::<T>(pointer) }, from, to),
        rename: |pointer, from, to| T::rename(unsafe { erased::get::<T>(pointer) }, from, to),
        exchange: |pointer, a, b| T::exchange(unsafe { erased::get::<T>(pointer) }, a, b),
        remove_file: |pointer, path| T::remove_file(unsafe { erased::get::<T>(pointer) }, path),
        remove_dir: |pointer, path| T::remove_dir(unsafe { erased::get::<T>(pointer) }, path),
        remove_dir_all: |pointer, path| {
            T::remove_dir_all(unsafe { erased::get::<T>(pointer) }, path)
        },
        try_lock: |pointer, path| T::try_lock(unsafe { erased::get::<T>(pointer) }, path),
        lock: |pointer, path| T::lock(unsafe { erased::get::<T>(pointer) }, path),
        try_lock_shared: |pointer, path| {
            T::try_lock_shared(unsafe { erased::get::<T>(pointer) }, path)
        },
        lock_shared: |pointer, path| T::lock_shared(unsafe { erased::get::<T>(pointer) }, path),
        is_symlink_dir: |pointer, path| {
            T::is_symlink_dir(unsafe { erased::get::<T>(pointer) }, path)
        },
        symlink_dir: |pointer, target, path| {
            T::symlink_dir(unsafe { erased::get::<T>(pointer) }, target, path)
        },
        symlink_file: |pointer, target, path| {
            T::symlink_file(unsafe { erased::get::<T>(pointer) }, target, path)
        },
    };
}

impl Filesystem {
    /// Erase `value` behind a pointer and the vtable for `T`.
    #[cfg_attr(
        not(any(windows, feature = "memory", feature = "staged")),
        allow(
            dead_code,
            reason = "nothing here behaves like on Windows without being in memory"
        )
    )]
    pub(crate) fn erase<T>(value: T) -> Self
    where
        T: Dispatch,
    {
        Self {
            pointer: erased::into_raw(value),
            vtable: VTableOf::<T>::VTABLE,
        }
    }
}

impl Clone for Filesystem {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            // SAFETY: This holds a strong reference to what it erased.
            pointer: unsafe { (self.vtable.clone)(self.pointer) },
            vtable: self.vtable,
        }
    }
}

impl Drop for Filesystem {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: This gives back the strong reference that it holds.
        unsafe { (self.vtable.drop)(self.pointer) };
    }
}

// SAFETY: What is erased is `Send` and `Sync`, as `Dispatch` says, and it is
// only ever reached through a shared reference.
unsafe impl Send for Filesystem {}
// SAFETY: See above.
unsafe impl Sync for Filesystem {}

impl sealed::Sealed for Filesystem {
    #[cfg(feature = "staged")]
    #[inline]
    fn rules(&self) -> crate::windows::memory::Rules {
        (self.vtable.rules)(self.pointer)
    }

    #[cfg(feature = "staged")]
    #[inline]
    fn clock(&self) -> crate::Clock {
        (self.vtable.clock)(self.pointer)
    }
}

impl Dispatch for Filesystem {
    #[inline]
    fn current_dir(&self) -> io::Result<PathBuf> {
        (self.vtable.current_dir)(self.pointer)
    }

    #[inline]
    fn current_dir_of(&self, drive: u8) -> io::Result<PathBuf> {
        (self.vtable.current_dir_of)(self.pointer, drive)
    }

    #[inline]
    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        (self.vtable.set_current_dir)(self.pointer, path)
    }

    #[inline]
    fn metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        (self.vtable.metadata)(self.pointer, path)
    }

    #[inline]
    fn symlink_metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        (self.vtable.symlink_metadata)(self.pointer, path)
    }

    #[inline]
    fn file_name(&self, path: &Path) -> io::Result<Vec<u16>> {
        (self.vtable.file_name)(self.pointer, path)
    }

    #[inline]
    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        (self.vtable.read_link)(self.pointer, path)
    }

    #[inline]
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        (self.vtable.canonicalize)(self.pointer, path)
    }

    #[inline]
    fn read_dir(&self, path: &Path) -> io::Result<windows::ReadDir> {
        (self.vtable.read_dir)(self.pointer, path)
    }

    #[inline]
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        (self.vtable.create_dir)(self.pointer, path)
    }

    #[inline]
    fn set_times(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        (self.vtable.set_times)(self.pointer, path, times)
    }

    #[inline]
    fn set_times_nofollow(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        (self.vtable.set_times_nofollow)(self.pointer, path, times)
    }

    #[inline]
    fn open(&self, path: &Path) -> io::Result<File> {
        (self.vtable.open)(self.pointer, path)
    }

    #[inline]
    fn open_with(&self, path: &Path, options: &windows::OpenOptions) -> io::Result<File> {
        (self.vtable.open_with)(self.pointer, path, options)
    }

    #[cfg(feature = "staged")]
    #[inline]
    fn overwrite(&self, path: &Path) -> io::Result<File> {
        (self.vtable.overwrite)(self.pointer, path)
    }

    #[cfg(feature = "staged")]
    #[inline]
    fn set_only_read(&self, path: &Path) -> io::Result<()> {
        (self.vtable.set_only_read)(self.pointer, path)
    }

    #[cfg(feature = "staged")]
    #[inline]
    fn replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        (self.vtable.replace)(self.pointer, from, to)
    }

    #[inline]
    fn create(&self, path: &Path) -> io::Result<File> {
        (self.vtable.create)(self.pointer, path)
    }

    #[inline]
    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        (self.vtable.symlink)(self.pointer, target, path)
    }

    #[inline]
    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        (self.vtable.hard_link)(self.pointer, original, path)
    }

    #[inline]
    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        (self.vtable.copy)(self.pointer, from, to)
    }

    #[inline]
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        (self.vtable.rename)(self.pointer, from, to)
    }

    #[inline]
    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        (self.vtable.exchange)(self.pointer, a, b)
    }

    #[inline]
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        (self.vtable.remove_file)(self.pointer, path)
    }

    #[inline]
    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        (self.vtable.remove_dir)(self.pointer, path)
    }

    #[inline]
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        (self.vtable.remove_dir_all)(self.pointer, path)
    }

    #[inline]
    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        (self.vtable.try_lock)(self.pointer, path)
    }

    #[inline]
    fn lock(&self, path: &Path) -> io::Result<Lock> {
        (self.vtable.lock)(self.pointer, path)
    }

    #[inline]
    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        (self.vtable.try_lock_shared)(self.pointer, path)
    }

    #[inline]
    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        (self.vtable.lock_shared)(self.pointer, path)
    }

    #[inline]
    fn is_symlink_dir(&self, path: &Path) -> io::Result<bool> {
        (self.vtable.is_symlink_dir)(self.pointer, path)
    }

    #[inline]
    fn symlink_dir(&self, target: &Path, path: &Path) -> io::Result<()> {
        (self.vtable.symlink_dir)(self.pointer, target, path)
    }

    #[inline]
    fn symlink_file(&self, target: &Path, path: &Path) -> io::Result<()> {
        (self.vtable.symlink_file)(self.pointer, target, path)
    }
}

#[cfg(windows)]
impl windows::Real {
    /// See [`Filesystem::current_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let fs = windows::Real;
    /// let current = std::path::PathBuf::from(fs.current_dir()?);
    /// assert_eq!(current, std::env::current_dir()?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn current_dir(&self) -> io::Result<PathBuf> {
        Dispatch::current_dir(self)
    }

    /// See [`Filesystem::set_current_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// This changes the current directory of the process.
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// # let previous = fs.current_dir()?;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.set_current_dir(path("."))?;
    /// assert_eq!(fs.metadata(w("file"))?.len(), 5);
    /// # fs.set_current_dir(previous)?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_current_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::set_current_dir(self, path.as_ref())
    }

    /// See [`Filesystem::metadata`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Kind;
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert_eq!(fs.metadata(path("link"))?.kind(), Kind::File);
    /// assert_eq!(fs.metadata(path("link"))?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<windows::Metadata> {
        Dispatch::metadata(self, path.as_ref())
    }

    /// See [`Filesystem::symlink_metadata`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Kind;
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert_eq!(fs.symlink_metadata(path("link"))?.kind(), Kind::Symlink);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<windows::Metadata> {
        Dispatch::symlink_metadata(self, path.as_ref())
    }

    /// See [`Filesystem::is_file`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert!(fs.is_file(path("link")));
    /// assert!(!fs.is_file(path("missing")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_file(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::File)
    }

    /// See [`Filesystem::is_dir`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.create_dir_all(path("dir"))?;
    /// assert!(fs.is_dir(path("dir")));
    /// assert!(!fs.is_dir(path("file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_dir(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Dir)
    }

    /// See [`Filesystem::is_symlink`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("missing"), path("link"))?;
    /// assert!(fs.is_symlink(path("link")));
    /// assert!(!fs.is_symlink(path("file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_symlink(&self, path: impl AsRef<Path>) -> bool {
        self.symlink_metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Symlink)
    }

    /// See [`Filesystem::exists`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("missing"), path("link"))?;
    /// assert!(fs.exists(path("file")));
    /// assert!(!fs.exists(path("link")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn exists(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok()
    }

    /// See [`Filesystem::try_exists`].
    ///
    /// # Errors
    ///
    /// Returns an error if it can't be found out whether there is anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert!(fs.try_exists(path("file"))?);
    /// assert!(!fs.try_exists(path("missing"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_exists(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        crate::metadata::found(self.metadata(path))
    }

    /// See [`Filesystem::file_name`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// assert_eq!(fs.file_name(path("file"))?, w("file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn file_name(&self, path: impl AsRef<Path>) -> io::Result<Vec<u16>> {
        Dispatch::file_name(self, path.as_ref())
    }

    /// See [`Filesystem::read_link`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// fs.symlink(w("target"), path("link"))?;
    /// assert_eq!(fs.read_link(path("link"))?, windows::Path::new(&w("target")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_link(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        Dispatch::read_link(self, path.as_ref())
    }

    /// See [`Filesystem::canonicalize`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// fs.create_dir_all(path("dir"))?;
    /// fs.symlink(path("dir"), path("link"))?;
    /// assert_eq!(fs.canonicalize(path("link"))?, fs.canonicalize(path("dir"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        Dispatch::canonicalize(self, path.as_ref())
    }

    /// See [`Filesystem::read_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let entry = fs.read_dir(path("."))?.next().unwrap()?;
    /// assert_eq!(entry.file_name(), w("file"));
    /// assert!(entry.file_type()?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<windows::ReadDir> {
        Dispatch::read_dir(self, path.as_ref())
    }

    /// See [`Filesystem::create_dir_all`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Kind;
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// let nested = windows::PathBuf::from(dir.path().join("one").join("two"));
    /// fs.create_dir_all(&nested)?;
    /// assert_eq!(fs.metadata(&nested)?.kind(), Kind::Dir);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::create_dir_all(self, path.as_ref())
    }

    /// See [`Filesystem::create_dir_with`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// let builder = windows::DirBuilder::new();
    /// fs.create_dir_with(path("dir"), &builder)?;
    /// assert!(fs.create_dir_with(path("dir"), &builder).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_with(
        &self,
        path: impl AsRef<Path>,
        builder: &windows::DirBuilder,
    ) -> io::Result<()> {
        Dispatch::create_dir_with(self, path.as_ref(), builder)
    }

    /// See [`Filesystem::set_times`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let times = windows::FileTimes::new().set_modified(1_000_000_000);
    /// fs.set_times(path("file"), times)?;
    /// assert_eq!(fs.metadata(path("file"))?.modified(), 1_000_000_000);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times(&self, path: impl AsRef<Path>, times: windows::FileTimes) -> io::Result<()> {
        Dispatch::set_times(self, path.as_ref(), times)
    }

    /// See [`Filesystem::set_times_nofollow`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// let times = windows::FileTimes::new().set_modified(1_000_000_000);
    /// fs.set_times_nofollow(path("link"), times)?;
    /// assert_eq!(fs.symlink_metadata(path("link"))?.modified(), 1_000_000_000);
    /// assert_ne!(fs.metadata(path("link"))?.modified(), 1_000_000_000);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times_nofollow(
        &self,
        path: impl AsRef<Path>,
        times: windows::FileTimes,
    ) -> io::Result<()> {
        Dispatch::set_times_nofollow(self, path.as_ref(), times)
    }

    /// See [`Filesystem::open`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// let mut data = String::new();
    /// fs.open(path("file"))?.read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        Dispatch::open(self, path.as_ref())
    }

    /// See [`Filesystem::open_with`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("log"), b"one\n")?;
    /// fs.open_with(path("log"), windows::OpenOptions::new().append(true))?
    ///     .write_all(b"two\n")?;
    /// assert_eq!(std::fs::read(dir.path().join("log"))?, b"one\ntwo\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open_with(
        &self,
        path: impl AsRef<Path>,
        options: &windows::OpenOptions,
    ) -> io::Result<File> {
        Dispatch::open_with(self, path.as_ref(), options)
    }

    /// See [`Filesystem::create`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// fs.create(path("file"))?.write_all(b"hello")?;
    /// assert_eq!(std::fs::read(dir.path().join("file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create(&self, path: impl AsRef<Path>) -> io::Result<File> {
        Dispatch::create(self, path.as_ref())
    }

    /// See [`Filesystem::symlink`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.symlink(path("file"), path("link"))?;
    /// assert_eq!(std::fs::read(dir.path().join("link"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink(self, target.as_ref(), path.as_ref())
    }

    /// See [`Filesystem::hard_link`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.hard_link(path("file"), path("other"))?;
    /// assert_eq!(fs.metadata(path("file"))?.id(), fs.metadata(path("other"))?.id());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn hard_link(&self, original: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::hard_link(self, original.as_ref(), path.as_ref())
    }

    /// See [`Filesystem::copy`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.copy(path("file"), path("copy"))?;
    /// assert_eq!(std::fs::read(dir.path().join("copy"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn copy(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::copy(self, from.as_ref(), to.as_ref())
    }

    /// See [`Filesystem::rename`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("a"), b"one")?;
    /// std::fs::write(dir.path().join("b"), b"two")?;
    /// fs.rename(path("a"), path("b"))?;
    /// assert!(fs.metadata(path("a")).is_err());
    /// assert_eq!(std::fs::read(dir.path().join("b"))?, b"one");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::rename(self, from.as_ref(), to.as_ref())
    }

    /// See [`Filesystem::exchange`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// Windows cannot do this.
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("a"), b"a")?;
    /// std::fs::write(dir.path().join("b"), b"bb")?;
    /// let error = fs.exchange(path("a"), path("b")).unwrap_err();
    /// assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn exchange(&self, a: impl AsRef<Path>, b: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::exchange(self, a.as_ref(), b.as_ref())
    }

    /// See [`Filesystem::remove_file`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::write(dir.path().join("file"), b"hello")?;
    /// fs.remove_file(path("file"))?;
    /// assert!(fs.metadata(path("file")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_file(self, path.as_ref())
    }

    /// See [`Filesystem::remove_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// fs.create_dir_all(path("dir"))?;
    /// fs.remove_dir(path("dir"))?;
    /// assert!(fs.metadata(path("dir")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_dir(self, path.as_ref())
    }

    /// See [`Filesystem::remove_dir_all`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// std::fs::create_dir_all(dir.path().join("dir").join("sub"))?;
    /// std::fs::write(dir.path().join("dir").join("sub").join("file"), b"hello")?;
    /// fs.remove_dir_all(path("dir"))?;
    /// assert!(fs.metadata(path("dir")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_dir_all(self, path.as_ref())
    }

    /// See [`Filesystem::try_lock`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// let lock = fs.try_lock(path("lock"))?;
    /// assert!(lock.is_some());
    /// assert!(fs.try_lock(path("lock"))?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(path("lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        Dispatch::try_lock(self, path.as_ref())
    }

    /// See [`Filesystem::lock`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// let lock = fs.lock(path("lock"))?;
    /// assert!(fs.try_lock(path("lock"))?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(path("lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        Dispatch::lock(self, path.as_ref())
    }

    /// See [`Filesystem::try_lock_shared`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// let one = fs.try_lock_shared(path("lock"))?;
    /// let two = fs.try_lock_shared(path("lock"))?;
    /// assert!(one.is_some() && two.is_some());
    /// assert!(fs.try_lock(path("lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        Dispatch::try_lock_shared(self, path.as_ref())
    }

    /// See [`Filesystem::lock_shared`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// let one = fs.lock_shared(path("lock"))?;
    /// let two = fs.lock_shared(path("lock"))?;
    /// drop(one);
    /// assert!(fs.try_lock(path("lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        Dispatch::lock_shared(self, path.as_ref())
    }

    /// See [`Filesystem::is_symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// fs.create_dir_all(path("dir"))?;
    /// fs.symlink(path("dir"), path("link"))?;
    /// assert!(fs.is_symlink_dir(path("link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn is_symlink_dir(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        Dispatch::is_symlink_dir(self, path.as_ref())
    }

    /// See [`Filesystem::symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// fs.symlink_dir(path("missing"), path("link"))?;
    /// assert!(fs.is_symlink_dir(path("link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_dir(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_dir(self, target.as_ref(), path.as_ref())
    }

    /// See [`Filesystem::symlink_file`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let path = |name: &str| windows::PathBuf::from(dir.path().join(name));
    /// let fs = windows::Real;
    /// fs.symlink_file(path("missing"), path("link"))?;
    /// assert!(!fs.is_symlink_dir(path("link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_file(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_file(self, target.as_ref(), path.as_ref())
    }
}

#[cfg(feature = "memory")]
impl windows::Memory {
    /// See [`Filesystem::is_symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.symlink(&w("dir"), &w(r"C:\link"))?;
    /// assert!(fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn is_symlink_dir(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        Dispatch::is_symlink_dir(self, path.as_ref())
    }

    /// See [`Filesystem::symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.symlink_dir(&w("missing"), &w(r"C:\link"))?;
    /// assert!(fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_dir(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_dir(self, target.as_ref(), path.as_ref())
    }

    /// See [`Filesystem::symlink_file`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.symlink_file(&w("dir"), &w(r"C:\link"))?;
    /// assert!(!fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_file(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_file(self, target.as_ref(), path.as_ref())
    }
}

#[cfg(feature = "staged")]
impl windows::Staged {
    /// See [`Filesystem::is_symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Staged::new(windows::Memory::new());
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.symlink(&w("dir"), &w(r"C:\link"))?;
    /// assert!(fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn is_symlink_dir(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        Dispatch::is_symlink_dir(self, path.as_ref())
    }

    /// See [`Filesystem::symlink_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Staged::new(windows::Memory::new());
    /// fs.symlink_dir(&w("missing"), &w(r"C:\link"))?;
    /// assert!(fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_dir(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_dir(self, target.as_ref(), path.as_ref())
    }

    /// See [`Filesystem::symlink_file`].
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Staged::new(windows::Memory::new());
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.symlink_file(&w("dir"), &w(r"C:\link"))?;
    /// assert!(!fs.is_symlink_dir(&w(r"C:\link"))?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_file(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::symlink_file(self, target.as_ref(), path.as_ref())
    }
}

#[cfg(feature = "memory")]
impl From<windows::Memory> for Filesystem {
    #[inline]
    fn from(value: windows::Memory) -> Self {
        Self::erase(value)
    }
}

#[cfg(feature = "staged")]
impl From<windows::Staged> for Filesystem {
    #[inline]
    fn from(value: windows::Staged) -> Self {
        Self::erase(value)
    }
}

#[cfg(windows)]
impl From<windows::Real> for Filesystem {
    #[inline]
    fn from(value: windows::Real) -> Self {
        Self::erase(value)
    }
}

pub(crate) mod sealed {
    /// What only this crate can implement.
    pub trait Sealed {
        /// What it does the way Windows does it, which what is staged on top
        /// of it does as well. What is real does all of it.
        #[cfg(feature = "staged")]
        fn rules(&self) -> crate::windows::memory::Rules {
            crate::windows::memory::Rules::ntfs()
        }

        /// Where what is staged on top of it gets the time from, which is the
        /// time of the system unless it is in memory.
        #[cfg(feature = "staged")]
        fn clock(&self) -> crate::Clock {
            crate::clock::process()
        }
    }
}

#[cfg(feature = "memory")]
impl sealed::Sealed for windows::Memory {
    #[cfg(feature = "staged")]
    fn rules(&self) -> crate::windows::memory::Rules {
        self.current_rules()
    }

    #[cfg(feature = "staged")]
    fn clock(&self) -> crate::Clock {
        windows::Memory::clock(self)
    }
}

#[cfg(feature = "memory")]
impl Dispatch for windows::Memory {
    #[cfg(feature = "staged")]
    fn set_only_read(&self, path: &Path) -> io::Result<()> {
        self.set_only_read(path)
    }

    fn current_dir(&self) -> io::Result<PathBuf> {
        Ok(windows::Memory::current_dir(self))
    }

    fn current_dir_of(&self, drive: u8) -> io::Result<PathBuf> {
        windows::Memory::current_dir_of(self, drive)
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        windows::Memory::set_current_dir(self, path)
    }

    fn metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        windows::Memory::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        windows::Memory::symlink_metadata(self, path)
    }

    fn file_name(&self, path: &Path) -> io::Result<Vec<u16>> {
        windows::Memory::file_name(self, path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        windows::Memory::read_link(self, path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        windows::Memory::canonicalize(self, path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<windows::ReadDir> {
        windows::Memory::read_dir(self, path)
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        windows::Memory::create_dir(self, path)
    }

    fn set_times(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        windows::Memory::set_times(self, path, times)
    }

    fn set_times_nofollow(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        windows::Memory::set_times_nofollow(self, path, times)
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        windows::Memory::open(self, path)
    }

    fn open_with(&self, path: &Path, options: &windows::OpenOptions) -> io::Result<File> {
        windows::Memory::open_with(self, path, options)
    }

    fn create(&self, path: &Path) -> io::Result<File> {
        windows::Memory::create(self, path)
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Memory::symlink(self, target, path)
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        windows::Memory::hard_link(self, original, path)
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        windows::Memory::copy(self, from, to)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        windows::Memory::rename(self, from, to)
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        windows::Memory::exchange(self, a, b)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        windows::Memory::remove_file(self, path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        windows::Memory::remove_dir(self, path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        windows::Memory::try_lock(self, path)
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        windows::Memory::lock(self, path)
    }

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        windows::Memory::try_lock_shared(self, path)
    }

    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        windows::Memory::lock_shared(self, path)
    }

    fn is_symlink_dir(&self, path: &Path) -> io::Result<bool> {
        windows::Memory::is_dir_link(self, path)
    }

    fn symlink_dir(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Memory::symlink_as(self, target, path, true)
    }

    fn symlink_file(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Memory::symlink_as(self, target, path, false)
    }
}

#[cfg(feature = "staged")]
impl sealed::Sealed for windows::Staged {
    fn rules(&self) -> crate::windows::memory::Rules {
        self.current_rules()
    }

    fn clock(&self) -> crate::Clock {
        self.base_clock()
    }
}

#[cfg(feature = "staged")]
impl Dispatch for windows::Staged {
    #[cfg(feature = "staged")]
    fn set_only_read(&self, path: &Path) -> io::Result<()> {
        self.set_only_read(path)
    }

    fn current_dir(&self) -> io::Result<PathBuf> {
        windows::Staged::current_dir(self)
    }

    fn current_dir_of(&self, drive: u8) -> io::Result<PathBuf> {
        Dispatch::current_dir_of(self.base(), drive)
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        windows::Staged::set_current_dir(self, path)
    }

    fn metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        windows::Staged::metadata(self, path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        windows::Staged::symlink_metadata(self, path)
    }

    fn file_name(&self, path: &Path) -> io::Result<Vec<u16>> {
        windows::Staged::file_name(self, path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        windows::Staged::read_link(self, path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        windows::Staged::canonicalize(self, path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<windows::ReadDir> {
        windows::Staged::read_dir(self, path)
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        windows::Staged::create_dir(self, path)
    }

    fn set_times(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        windows::Staged::set_times(self, path, times)
    }

    fn set_times_nofollow(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        windows::Staged::set_times_nofollow(self, path, times)
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        windows::Staged::open(self, path)
    }

    fn open_with(&self, path: &Path, options: &windows::OpenOptions) -> io::Result<File> {
        windows::Staged::open_with(self, path, options)
    }

    fn create(&self, path: &Path) -> io::Result<File> {
        windows::Staged::create(self, path)
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Staged::symlink(self, target, path)
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        windows::Staged::hard_link(self, original, path)
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        windows::Staged::copy(self, from, to)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        windows::Staged::rename(self, from, to)
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        windows::Staged::exchange(self, a, b)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        windows::Staged::remove_file(self, path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        windows::Staged::remove_dir(self, path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        windows::Staged::try_lock(self, path)
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        windows::Staged::lock(self, path)
    }

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        windows::Staged::try_lock_shared(self, path)
    }

    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        windows::Staged::lock_shared(self, path)
    }

    fn is_symlink_dir(&self, path: &Path) -> io::Result<bool> {
        windows::Staged::is_dir_link(self, path)
    }

    fn symlink_dir(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Staged::symlink_as(self, target, path, true)
    }

    fn symlink_file(&self, target: &Path, path: &Path) -> io::Result<()> {
        windows::Staged::symlink_as(self, target, path, false)
    }
}

#[cfg(windows)]
impl Filesystem {
    /// The filesystem that `pointer` is, without a strong reference of its
    /// own, so it is not to be dropped.
    ///
    /// # Safety
    ///
    /// `pointer` must have come from erasing a `T`, and be alive for as long
    /// as what this gives is.
    #[inline]
    pub(crate) unsafe fn view<T>(pointer: NonNull<()>) -> ManuallyDrop<Self>
    where
        T: Dispatch,
    {
        ManuallyDrop::new(Self {
            pointer,
            vtable: VTableOf::<T>::VTABLE,
        })
    }

    /// The filesystem that `pointer` is, which takes over the strong reference
    /// that it is.
    ///
    /// # Safety
    ///
    /// `pointer` must have come from erasing a `T`, and its strong reference
    /// must not be given back by anything else.
    #[inline]
    pub(crate) unsafe fn from_raw<T>(pointer: NonNull<()>) -> Self
    where
        T: Dispatch,
    {
        Self {
            pointer,
            vtable: VTableOf::<T>::VTABLE,
        }
    }
}

/// The same filesystem, given paths, which keeps what this has and calls it
/// through a vtable that turns paths into what they are made of here.
#[cfg(windows)]
impl From<Filesystem> for crate::Filesystem {
    #[inline]
    fn from(value: Filesystem) -> Self {
        let value = ManuallyDrop::new(value);
        // SAFETY: The vtable is the bridge for what the pointer is, and the
        // strong reference of `value`, which is not dropped, is taken over.
        unsafe { crate::Filesystem::from_raw(value.pointer, value.vtable.paths) }
    }
}

/// The filesystem that one given paths is.
#[cfg(windows)]
impl From<crate::Filesystem> for Filesystem {
    #[inline]
    fn from(value: crate::Filesystem) -> Self {
        value.into_native()
    }
}
