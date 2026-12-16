//! Filesystems in memory. There is one for each platform, over what paths are
//! made of there, and [`MemoryFs`] is the one for this platform with paths.
//! Both of them are built and tested on every platform.

mod common;
#[cfg_attr(
    not(unix),
    allow(dead_code, reason = "only the one for this platform is used")
)]
pub(crate) mod unix;
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "only the one for this platform is used")
)]
pub(crate) mod windows;

use std::io;
use std::path::{Path, PathBuf};

use alloc::vec::Vec;

#[cfg(unix)]
use crate::Capabilities;
use crate::platform::native::{self, units};
use crate::{DirEntry, File, Filesystem, Lock, Metadata};

#[cfg(unix)]
type Native = self::unix::UnixMemory;

#[cfg(windows)]
type Native = self::windows::WindowsMemory;

/// A filesystem which only exists in memory, for use in tests. It behaves like
/// one on the platform that this is built for: on Windows there are drives,
/// each with a current directory, and paths are made whole before anything
/// looks at them.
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
#[derive(Default, Clone)]
pub struct MemoryFs {
    inner: Native,
}

impl MemoryFs {
    /// Construct a filesystem with nothing in it.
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
        if !drive.is_ascii_alphabetic() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a drive is an ASCII letter",
            ));
        }

        let volume = crate::platform::windows::Volume::Drive(drive.to_ascii_uppercase());
        self.inner.add_volume(volume);
        Ok(())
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
        use crate::platform::windows::{self, Anchor};

        let Anchor::Absolute(volume) = windows::parse(&units(path.as_ref()))?.anchor else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the path does not start from a volume",
            ));
        };

        self.inner.add_volume(volume);
        Ok(())
    }

    /// Configure whether names that differ only by case are different ones.
    ///
    /// To begin with they are like on the filesystems that are usually used on
    /// this platform: different on Unix, and the same on Windows.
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

    /// Change whether a file can be executed.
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
    /// fs.set_executable("/program", true)?;
    /// assert!(fs.metadata(Path::new("/program"))?.executable);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(unix)]
    pub fn set_executable(&self, path: impl AsRef<Path>, executable: bool) -> io::Result<()> {
        self.inner.set_executable(&units(path.as_ref()), executable)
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

impl Filesystem for MemoryFs {
    fn current_dir(&self) -> io::Result<PathBuf> {
        Ok(native::path(self.inner.current_dir()))
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        self.inner.set_current_dir(&units(path))
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.inner.metadata(&units(path))
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.inner.symlink_metadata(&units(path))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(native::path(self.inner.read_link(&units(path))?))
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(native::path(self.inner.canonicalize(&units(path))?))
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let entries = self.inner.read_dir(&units(path))?;

        let entries = entries.into_iter().map(|(name, kind)| DirEntry {
            path: path.join(native::name(name)),
            kind,
        });

        Ok(entries.collect())
    }

    #[cfg(unix)]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        self.inner.capabilities(&units(path))
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.inner.create_dir_all(&units(path))
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        self.inner.open(&units(path))
    }

    fn create(&self, path: &Path) -> io::Result<File> {
        self.inner.create(&units(path))
    }

    #[cfg(unix)]
    fn create_executable(&self, path: &Path) -> io::Result<File> {
        self.inner.create_executable(&units(path))
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        self.inner.symlink(&units(target), &units(path))
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        self.inner.hard_link(&units(original), &units(path))
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.inner.copy(&units(from), &units(to))
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.inner.rename(&units(from), &units(to))
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        self.inner.exchange(&units(a), &units(b))
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.inner.remove_file(&units(path))
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.inner.remove_dir(&units(path))
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        self.inner.remove_dir_all(&units(path))
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        self.inner.try_lock(&units(path))
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        self.inner.lock(&units(path))
    }
}
