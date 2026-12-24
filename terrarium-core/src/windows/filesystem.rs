//! The filesystem that behaves like one on Windows.

use std::io;

use core::fmt;
use core::ptr::NonNull;

use alloc::vec::Vec;

use crate::vtable::call;
use crate::windows;
use crate::windows::SystemTime;
use crate::windows::rules::Rules;
use crate::windows::vtable::VTable;
use crate::windows::{Path, PathBuf};
use crate::{File, Lock};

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
/// use terrarium::windows;
///
/// # fn units(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
/// fn make(fs: &windows::Filesystem) -> std::io::Result<bool> {
///     fs.create_dir_all(units(r"C:\dir"))?;
///     Ok(fs.metadata(units(r"C:\dir"))?.is_dir())
/// }
///
/// let base = windows::Memory::new();
/// assert!(make(&windows::Staged::new(base.clone()).into())?);
/// assert!(base.metadata(units(r"C:\dir")).is_err());
/// assert!(make(&base.into())?);
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct Filesystem {
    pointer: NonNull<()>,
    vtable: &'static VTable,
}

impl Filesystem {
    /// The filesystem that `pointer` and `vtable` are, which takes over the
    /// reference that `pointer` is.
    ///
    /// # Safety
    ///
    /// `vtable` must be for what `pointer` is to, see [`VTable::builder`], and
    /// its reference must not be given back by anything else.
    #[doc(hidden)]
    #[must_use]
    pub const unsafe fn from_raw(pointer: NonNull<()>, vtable: &'static VTable) -> Self {
        Self { pointer, vtable }
    }

    /// What it does the way Windows does it.
    #[doc(hidden)]
    #[must_use]
    pub fn rules(&self) -> Rules {
        call!(self.rules())
    }

    /// The time that a change gets.
    #[doc(hidden)]
    #[must_use]
    pub fn now(&self) -> SystemTime {
        call!(self.now())
    }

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
        call!(self.current_dir())
    }

    /// Change the current directory.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::NotADirectory`] if it is not a directory. It can fail
    /// for other reasons as well.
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
        let path = path.as_ref();
        call!(self.set_current_dir(path))
    }

    /// What is known about what a path leads to, following symbolic links.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, or if it is a
    /// symbolic link that leads to nothing. It can fail for other reasons as
    /// well.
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
    /// assert!(fs.metadata(&w(r"C:\link"))?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<windows::Metadata> {
        let path = path.as_ref();
        call!(self.metadata(path))
    }

    /// What is known about what is at a path, which is not followed if it is a
    /// symbolic link.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
    /// other reasons as well.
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
    /// assert!(fs.symlink_metadata(&w(r"C:\link"))?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<windows::Metadata> {
        let path = path.as_ref();
        call!(self.symlink_metadata(path))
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
        self.metadata(path).is_ok_and(|metadata| metadata.is_file())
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
        self.metadata(path).is_ok_and(|metadata| metadata.is_dir())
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
            .is_ok_and(|metadata| metadata.is_symlink())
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
        let path = path.as_ref();
        call!(self.file_name(path))
    }

    /// Where a symbolic link leads.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
    /// other reasons as well.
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
        let path = path.as_ref();
        call!(self.read_link(path))
    }

    /// Where a path leads, from the root and without symbolic links.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
    /// other reasons as well.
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
        let path = path.as_ref();
        call!(self.canonicalize(path))
    }

    /// A path from the root of what it is on, like [`std::path::absolute`] on
    /// Windows, which goes by what the path says and the current directory rather
    /// than by what is there. So symbolic links stay in it, while `..` takes away
    /// the name before it. A path that starts with `\\?\` is given as it is.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::InvalidInput`] if it is not a path at all, like an
    /// empty one, and [`io::ErrorKind::Unsupported`] if the filesystem can't do
    /// this. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// fs.create_dir_all(&w(r"C:\dir"))?;
    /// fs.set_current_dir(&w(r"C:\dir"))?;
    /// assert_eq!(fs.absolute(&w(r"C:link\..\file"))?, windows::Path::new(&w(r"C:\dir\file")));
    /// assert_eq!(fs.absolute(&w(r"\file"))?, windows::Path::new(&w(r"C:\file")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn absolute(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        let Some(absolute) = self.vtable.absolute else {
            return Err(io::ErrorKind::Unsupported.into());
        };

        // SAFETY: The vtable is for what the pointer is to, which is kept alive
        // for as long as this is.
        unsafe { absolute(self.pointer, path.as_ref()) }
    }

    /// Iterate over the name and kind of everything in a directory.
    ///
    /// Reading individual entries can fail after the directory is opened.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::NotADirectory`] if it is not a directory. It can fail
    /// for other reasons as well.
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
        let path = path.as_ref();
        call!(self.read_dir(path))
    }

    /// Create a directory along with those that lead to it, unless it is there
    /// already.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if something is there that is not
    /// a directory. Those that were made before something went wrong are left.
    /// It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// fs.create_dir_all(&w(r"C:\a\b"))?;
    /// assert!(fs.metadata(&w(r"C:\a\b"))?.is_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.create_dir_with(path, windows::DirBuilder::new().recursive(true))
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
        let path = path.as_ref();
        call!(self.create_dir_with(path, builder))
    }

    /// Set what may be done with what is at a path, like
    /// [`std::fs::set_permissions`]. As with std, a symbolic link is not
    /// followed on Windows, so this is about the link itself.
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
    /// let mut permissions = fs.metadata(&w(r"C:\file"))?.permissions();
    /// permissions.set_readonly(true);
    /// fs.set_permissions(&w(r"C:\file"), permissions)?;
    /// assert!(fs.metadata(&w(r"C:\file"))?.permissions().readonly());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_permissions(
        &self,
        path: impl AsRef<Path>,
        permissions: windows::Permissions,
    ) -> io::Result<()> {
        let path = path.as_ref();
        call!(self.set_permissions(path, permissions))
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
    /// use std::time::Duration;
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// let time = windows::SystemTime::UNIX_EPOCH + Duration::from_secs(1);
    /// let times = windows::FileTimes::new()
    ///     .set_modified(time)
    ///     .set_created(time + Duration::from_nanos(99));
    /// fs.set_times(&w(r"C:\file"), times)?;
    /// let metadata = fs.metadata(&w(r"C:\file"))?;
    /// assert_eq!(metadata.modified(), time);
    /// assert_eq!(metadata.created(), time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times(&self, path: impl AsRef<Path>, times: windows::FileTimes) -> io::Result<()> {
        let path = path.as_ref();
        call!(self.set_times(path, times))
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
    /// use std::time::Duration;
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\file"), b"hello")?;
    /// let fs = windows::Filesystem::from(memory);
    /// fs.symlink(&w("file"), &w(r"C:\link"))?;
    /// let time = windows::SystemTime::UNIX_EPOCH + Duration::from_secs(1);
    /// let times = windows::FileTimes::new().set_modified(time);
    /// fs.set_times_nofollow(&w(r"C:\link"), times)?;
    /// assert_eq!(fs.symlink_metadata(&w(r"C:\link"))?.modified(), time);
    /// assert_ne!(fs.metadata(&w(r"C:\link"))?.modified(), time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_times_nofollow(
        &self,
        path: impl AsRef<Path>,
        times: windows::FileTimes,
    ) -> io::Result<()> {
        let path = path.as_ref();
        call!(self.set_times_nofollow(path, times))
    }

    /// Open a file to read it.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::PermissionDenied`] if it is a directory. It can fail
    /// for other reasons as well.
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
        let path = path.as_ref();
        call!(self.open(path))
    }

    /// Open a file as `options` say, see [`windows::OpenOptions`].
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there and the options do
    /// not make it, [`io::ErrorKind::AlreadyExists`] if something is there and
    /// they only make a new one, and [`io::ErrorKind::InvalidInput`] if they
    /// make no sense, see [`OpenOptions`]. It can fail for other reasons as
    /// well.
    ///
    /// [`OpenOptions`]: crate::windows::OpenOptions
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
        let path = path.as_ref();
        call!(self.open_with(path, options))
    }

    /// Create a file to write to, which nothing can be at already.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if something is there, which is
    /// [`io::ErrorKind::PermissionDenied`] if it is a directory, and
    /// [`io::ErrorKind::NotFound`] if the directory that it is to be in is
    /// not. It can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    /// use std::io::Write;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Filesystem::from(windows::Memory::new());
    /// fs.create_new(&w(r"C:\file"))?.write_all(b"hello")?;
    /// assert_eq!(fs.metadata(&w(r"C:\file"))?.len(), 5);
    /// assert!(fs.create_new(&w(r"C:\file")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_new(&self, path: impl AsRef<Path>) -> io::Result<File> {
        let path = path.as_ref();
        call!(self.create_new(path))
    }

    /// Make a symbolic link at `path` that leads to `target`.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if something is at `path`, and
    /// [`io::ErrorKind::NotFound`] if the directory that it is to be in is not
    /// there. It can fail for other reasons as well.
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
        let target = target.as_ref();
        let path = path.as_ref();
        call!(self.symlink(target, path))
    }

    /// Give what is at `original` another name, which is `path`.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is at `original`, and
    /// [`io::ErrorKind::AlreadyExists`] if something is at `path`. It can fail
    /// for other reasons as well.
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
        let original = original.as_ref();
        let path = path.as_ref();
        call!(self.hard_link(original, path))
    }

    /// Copy a file to where nothing is.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is at `from`, and
    /// [`io::ErrorKind::AlreadyExists`] if something is at `to`, which is
    /// never replaced. It can fail for other reasons as well.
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
        let from = from.as_ref();
        let to = to.as_ref();
        call!(self.copy(from, to))
    }

    /// Move what is at `from` to `to`, replacing what is there, which
    /// [`Self::rename_new`] does not.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is at `from`. It can fail
    /// for other reasons as well.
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
        let from = from.as_ref();
        let to = to.as_ref();
        call!(self.rename(from, to))
    }

    /// Move what is at `from` to `to` in one step, if nothing is there.
    ///
    /// Something is not in its own way, so how its name is written can be changed.
    /// If `to` is another hard link to the same file, only the name `from` is
    /// removed.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if anything else is at `to`, also if
    /// it is an empty directory or a symbolic link that leads nowhere,
    /// [`io::ErrorKind::NotFound`] if nothing is at `from`, and
    /// [`io::ErrorKind::Unsupported`] where this can't be done in one step. It
    /// can fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::ErrorKind;
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let memory = windows::Memory::new();
    /// memory.put(&w(r"C:\a"), b"one")?;
    /// memory.put(&w(r"C:\b"), b"longer")?;
    /// let fs = windows::Filesystem::from(memory);
    /// let error = fs.rename_new(&w(r"C:\a"), &w(r"C:\b")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    /// fs.rename_new(&w(r"C:\a"), &w(r"C:\c"))?;
    /// assert_eq!(fs.metadata(&w(r"C:\c"))?.len(), 3);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename_new(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        let Some(rename_new) = self.vtable.rename_new else {
            return Err(io::ErrorKind::Unsupported.into());
        };

        // SAFETY: The vtable is for what the pointer is to, which is kept alive
        // for as long as this is.
        unsafe { rename_new(self.pointer, from.as_ref(), to.as_ref()) }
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
        let a = a.as_ref();
        let b = b.as_ref();
        call!(self.exchange(a, b))
    }

    /// Remove something that is not a directory.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
    /// other reasons as well.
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
        let path = path.as_ref();
        call!(self.remove_file(path))
    }

    /// Remove a directory that is empty.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there,
    /// [`io::ErrorKind::NotADirectory`] if it is not a directory, and
    /// [`io::ErrorKind::DirectoryNotEmpty`] if there is something in it. It
    /// can fail for other reasons as well.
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
        let path = path.as_ref();
        call!(self.remove_dir(path))
    }

    /// Remove a directory along with everything in it.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there. What was removed
    /// before something went wrong stays removed. It can fail for other
    /// reasons as well.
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
        let path = path.as_ref();
        call!(self.remove_dir_all(path))
    }

    /// Lock a file, which is made if it is not there, unless something else
    /// holds it.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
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
        let path = path.as_ref();
        call!(self.try_lock(path))
    }

    /// Lock a file, which is made if it is not there, waiting until nothing
    /// else holds it.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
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
        let path = path.as_ref();
        call!(self.lock(path))
    }

    /// Share a lock on a file, which is made if it is not there, unless something
    /// holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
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
        let path = path.as_ref();
        call!(self.try_lock_shared(path))
    }

    /// Share a lock on a file, which is made if it is not there, waiting until
    /// nothing holds it with [`Self::lock`]. Any number can share it at once, and
    /// [`Self::lock`] waits for all of them.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if the directory that it is in is not
    /// there. It can fail for other reasons as well.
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
        let path = path.as_ref();
        call!(self.lock_shared(path))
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
        let path = path.as_ref();
        call!(self.is_symlink_dir(path))
    }

    /// Make a symbolic link to a directory, whatever `target` is now.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if something is at `path`, and
    /// [`io::ErrorKind::NotFound`] if the directory that it is to be in is not
    /// there. It can fail for other reasons as well.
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
        let target = target.as_ref();
        let path = path.as_ref();
        call!(self.symlink_dir(target, path))
    }

    /// Make a symbolic link to a file, whatever `target` is now.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::AlreadyExists`] if something is at `path`, and
    /// [`io::ErrorKind::NotFound`] if the directory that it is to be in is not
    /// there. It can fail for other reasons as well.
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
        let target = target.as_ref();
        let path = path.as_ref();
        call!(self.symlink_file(target, path))
    }

    /// What the current directory of a drive is, given as a letter in upper
    /// case, which is what a path like `C:file` is from.
    #[doc(hidden)]
    pub fn current_dir_of(&self, drive: u8) -> io::Result<PathBuf> {
        call!(self.current_dir_of(drive))
    }

    /// Like [`Self::rename`], but what is replaced can be a file that can
    /// only be read.
    #[doc(hidden)]
    pub fn replace(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        let (from, to) = (from.as_ref(), to.as_ref());
        call!(self.replace(from, to))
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

impl fmt::Debug for Filesystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Filesystem").finish_non_exhaustive()
    }
}

// SAFETY: What makes a vtable promises that it works from any thread, and from
// several at once.
unsafe impl Send for Filesystem {}
// SAFETY: See above.
unsafe impl Sync for Filesystem {}
