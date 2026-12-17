//! [`MemoryFs`], which is the filesystem in memory for this platform with
//! paths.

use std::io;
use std::path::{Path, PathBuf};

#[cfg(feature = "staged")]
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::native::{self, NativeMemory, units};

/// A filesystem which only exists in memory, for use in tests. It behaves like
/// one on the platform that this is built for: on Windows there are drives,
/// each with a current directory, and paths are made whole before anything
/// looks at them. To begin with it is set up like the filesystem that the
/// platform usually has, so on macOS names that only differ by case are the
/// same name, like they are on APFS.
///
/// Clones refer to the same filesystem. Open files read the current contents
/// of the shared underlying file.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, MemoryFs};
///
/// let fs = MemoryFs::new();
/// fs.put("/file", b"hello")?;
/// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone)]
pub struct MemoryFs {
    inner: NativeMemory,
}

impl Default for MemoryFs {
    fn default() -> Self {
        Self::new_platform()
    }
}

impl MemoryFs {
    /// Construct a filesystem with nothing in it, which is
    /// [`MemoryFs::new_platform`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::MemoryFs;
    ///
    /// let fs = MemoryFs::new();
    /// assert!(fs.list("/").is_empty());
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a filesystem with nothing in it, which behaves like the
    /// filesystem that the platform this is built for usually has: on Windows
    /// that is NTFS, see [`windows::Memory::new_ntfs`], and on macOS names
    /// that only differ by case are the same name, like they are on APFS.
    ///
    /// [`windows::Memory::new_ntfs`]: crate::windows::Memory::new_ntfs
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::MemoryFs;
    ///
    /// let fs = MemoryFs::new_platform();
    /// assert!(fs.list("/").is_empty());
    /// ```
    #[must_use]
    pub fn new_platform() -> Self {
        #[cfg(windows)]
        let inner = NativeMemory::new_ntfs();
        #[cfg(not(windows))]
        let inner = NativeMemory::new();

        // What macOS usually has does not tell names apart by case.
        if cfg!(target_vendor = "apple") {
            inner.case_sensitive(false);
        }

        Self { inner }
    }

    /// Add a drive, which is empty. Only `C` is there to begin with.
    ///
    /// # Errors
    ///
    /// Returns an error if `drive` is not an ASCII letter.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// assert!(fs.set_current_dir(Path::new(r"D:\")).is_err());
    /// fs.add_drive(b'd')?;
    /// fs.put(r"D:\file", b"on d")?;
    /// fs.set_current_dir(Path::new(r"D:\"))?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("file"))?, b"on d");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(windows)]
    pub fn add_drive(&self, drive: u8) -> io::Result<()> {
        self.inner.add_drive(drive)
    }

    /// Add the volume that a path starts from, which is empty.
    ///
    /// That can be a drive like `D:\`, a share like `\\server\share\`, or
    /// something in the namespace of devices like `\\?\Volume{...}\`. Each of
    /// those can be written in more than one way, like `\\?\D:\` and `D:\`,
    /// which all are the same one.
    ///
    /// # Errors
    ///
    /// Returns an error with [`io::ErrorKind::InvalidInput`] if the path does
    /// not start from a volume.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let share = Path::new(r"\\server\share\");
    /// fs.add_root(share)?;
    /// fs.put(share.join("file"), b"shared")?;
    /// let file = Path::new(r"\\?\UNC\SERVER\share\file");
    /// assert_eq!((&fs as &dyn Filesystem).read(file)?, b"shared");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(windows)]
    pub fn add_root(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.add_root(&units(path.as_ref()))
    }

    /// Configure whether names that differ only by case are different ones.
    ///
    /// To begin with they are like on the filesystems that are usually used on
    /// this platform: different on Linux and other Unix, and the same on macOS
    /// and Windows.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.case_sensitive(false);
    /// fs.put("/File", b"hello")?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn case_sensitive(&self, yes: bool) {
        self.inner.case_sensitive(yes);
    }

    /// Create a file or replace its contents, along with the directories that
    /// lead to it. For setting up and interfering with things in tests.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/nested/file", b"hello")?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/nested/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn put(&self, path: impl AsRef<Path>, data: &[u8]) -> io::Result<()> {
        self.inner.put(&units(path.as_ref()), data)
    }

    /// Give capabilities to a file by their names, like `setcap` does. There can
    /// be none of them.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/program", b"binary")?;
    /// fs.set_capabilities("/program", &["net_raw"])?;
    /// assert_eq!(
    ///     fs.capabilities(Path::new("/program"))?.argument(),
    ///     "cap_net_raw",
    /// );
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(unix)]
    pub fn set_capabilities(&self, path: impl AsRef<Path>, names: &[&str]) -> io::Result<()> {
        self.inner.set_capabilities(&units(path.as_ref()), names)
    }

    /// The paths of everything other than directories inside of `dir`, in
    /// order.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/a", b"one")?;
    /// fs.put("/b", b"two")?;
    /// let root = fs.current_dir()?;
    /// assert_eq!(fs.list("/"), [root.join("a"), root.join("b")]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn list(&self, dir: impl AsRef<Path>) -> Vec<PathBuf> {
        let paths = self.inner.list(&units(dir.as_ref()));
        paths.into_iter().map(native::path).collect()
    }

    /// Whether making hard links and exchanging things fails, like on a
    /// filesystem that does not know of such things.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// fs.basic(true);
    /// assert!(fs.hard_link(Path::new("/file"), Path::new("/link")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn basic(&self, yes: bool) {
        self.inner.basic(yes);
    }

    /// Make `times` changes to the filesystem fail as if it was full, once
    /// `after` more of them have been made. This replaces what was previously
    /// set, so zero `times` makes everything work again. Returns whether any
    /// have failed since then.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.fail(0, 1);
    /// assert!(fs.create_dir_all(Path::new("/dir")).is_err());
    /// fs.create_dir_all(Path::new("/dir"))?;
    /// assert!(fs.fail(0, 0));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn fail(&self, after: usize, times: usize) -> bool {
        self.inner.fail(after, times)
    }

    /// Make `times` reads from the filesystem fail with an error of `kind`, once
    /// `after` more of them have been made. Opening a file with [`Filesystem::open`] or
    /// [`Filesystem::open_with`] is a read, also when it is opened to write to it, and so is each
    /// call to [`Read::read`] on a file opened that way, [`Filesystem::read_dir`] and
    /// [`Filesystem::read_link`]. Looking at metadata is not, so something that can't be read can
    /// still be seen to be there. This replaces what was previously set, so zero
    /// `times` makes everything work again. Returns whether any have failed since
    /// then.
    ///
    /// [`Read::read`]: std::io::Read::read
    /// [`Filesystem::open`]: crate::Filesystem::open
    /// [`Filesystem::open_with`]: crate::Filesystem::open_with
    /// [`Filesystem::read_dir`]: crate::Filesystem::read_dir
    /// [`Filesystem::read_link`]: crate::Filesystem::read_link
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::{ErrorKind, Read};
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/save", b"hello")?;
    ///
    /// // Opening fails, but the file can still be seen to be there.
    /// let _ = fs.fail_reads(0, 1, ErrorKind::PermissionDenied);
    /// let error = fs.open(Path::new("/save")).err().unwrap();
    /// assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    /// assert!(fs.metadata(Path::new("/save")).is_ok());
    ///
    /// // The second read fails, which can be from a file that is already open.
    /// let _ = fs.fail_reads(1, 1, ErrorKind::InvalidData);
    /// let mut file = fs.open(Path::new("/save"))?;
    /// let error = file.read(&mut [0; 5]).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::InvalidData);
    /// assert_eq!(file.read(&mut [0; 5])?, 5);
    /// assert!(fs.fail_reads(0, 0, ErrorKind::InvalidData));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn fail_reads(&self, after: usize, times: usize, kind: io::ErrorKind) -> bool {
        self.inner.fail_reads(after, times, kind)
    }

    /// Do something once `after` more changes have been made, like a program
    /// that is running at the same time.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use std::sync::atomic::{AtomicBool, Ordering};
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let called = Arc::new(AtomicBool::new(false));
    /// let observed = called.clone();
    /// fs.later(0, move |_| {
    ///     observed.store(true, Ordering::Relaxed);
    /// });
    /// fs.create_dir_all(std::path::Path::new("/dir"))?;
    /// assert!(called.load(Ordering::Relaxed));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn later(&self, after: usize, f: impl FnOnce(&Self) + Send + 'static) {
        self.inner.later(after, move |inner| {
            f(&Self {
                inner: inner.clone(),
            });
        });
    }

    /// Every file that has been read since the last time.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// (&fs as &dyn Filesystem).read(Path::new("/file"))?;
    /// assert_eq!(fs.opened(), [fs.current_dir()?.join("file")]);
    /// assert!(fs.opened().is_empty());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn opened(&self) -> Vec<PathBuf> {
        let opened = self.inner.opened();
        opened.into_iter().map(native::path).collect()
    }

    /// How many times the metadata of something has been asked for since the last
    /// time.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// let _ = fs.metadata(Path::new("/file"))?;
    /// assert!(fs.looked() >= 1);
    /// assert_eq!(fs.looked(), 0);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn looked(&self) -> usize {
        self.inner.looked()
    }
}

impl crate::filesystem::sealed::FilesystemSealed for MemoryFs {
    #[cfg(feature = "staged")]
    fn to_native(&self) -> Arc<dyn crate::native::NativeFilesystem> {
        Arc::new(self.inner.clone())
    }
}

crate::native::impl_filesystem!(MemoryFs, |self| &self.inner);
