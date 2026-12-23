//! [`Memory`], which is the filesystem in memory for this platform with
//! paths.

use std::io;
use std::path::{Path, PathBuf};

use alloc::vec::Vec;

use crate::Clock;
use crate::native::{self, NativeMemory};

/// A filesystem which only exists in memory, for use in tests. It behaves like
/// one on the platform that this is built for: on Windows there are drives,
/// each with a current directory, and paths are made whole before anything
/// looks at them. To begin with it is set up like the filesystem that the
/// platform usually has, see [`Memory::new_platform`].
///
/// Clones refer to the same filesystem. Open files read the current contents
/// of the shared underlying file.
///
/// Times come from its [`Clock`], which to begin with goes by the time of the
/// system. Every change gets a time later than the one before it, by a
/// nanosecond if need be. Writing to a file moves when it was modified, and
/// changing anything about it, such as its permission bits or names, moves
/// when it was changed. A directory's times both move whenever something in it
/// gets or loses a name. Give it a [`Clock::manual`] or a [`Clock::frozen`]
/// with [`Memory::set_clock`] to have time move only when a test moves it.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::Memory;
///
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone)]
pub struct Memory {
    inner: NativeMemory,
}

impl Default for Memory {
    fn default() -> Self {
        Self::new_platform()
    }
}

impl Memory {
    /// Construct a filesystem with nothing in it, which is
    /// [`Memory::new_platform`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// assert!(fs.read_dir("/")?.next().is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::new_platform()
    }

    /// Construct a filesystem with nothing in it, which behaves like the
    /// filesystem that the platform this is built for usually has: on Windows
    /// that is NTFS, see [`windows::Memory::new_ntfs`], and on macOS it is
    /// APFS, see [`unix::Memory::new_apfs`].
    ///
    /// [`windows::Memory::new_ntfs`]: crate::windows::Memory::new_ntfs
    /// [`unix::Memory::new_apfs`]: crate::unix::Memory::new_apfs
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new_platform();
    /// assert!(fs.read_dir("/")?.next().is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn new_platform() -> Self {
        #[cfg(windows)]
        let inner = NativeMemory::new_ntfs();
        #[cfg(target_vendor = "apple")]
        let inner = NativeMemory::new_apfs();
        #[cfg(not(any(windows, target_vendor = "apple")))]
        let inner = NativeMemory::new();

        Self { inner }
    }

    /// Where it gets the time from, which is the same clock that it was given
    /// with [`Self::set_clock`], or a [system](Clock::system) one.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{Clock, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.set_clock(Clock::frozen());
    /// fs.clock().advance(Duration::from_secs(1))?;
    /// fs.put("/file", b"hello")?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1);
    /// assert_eq!(fs.metadata(Path::new("/file"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn clock(&self) -> Clock {
        self.inner.clock()
    }

    /// Get the time from `clock` from now on, which can be shared with other
    /// filesystems and kept to move the time along. What is staged on top of
    /// it gets the time from it as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::Duration;
    /// use terrarium::{Clock, Memory};
    ///
    /// let clock = Clock::manual();
    /// let fs = Memory::new();
    /// fs.set_clock(clock.clone());
    ///
    /// fs.put("/file", b"hello")?;
    /// let before = fs.metadata(Path::new("/file"))?.modified()?;
    /// clock.advance(Duration::from_secs(60))?;
    /// fs.put("/file", b"there")?;
    /// let after = fs.metadata(Path::new("/file"))?.modified()?;
    /// assert!(after >= before + Duration::from_secs(60));
    /// assert_eq!(after, clock.time());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_clock(&self, clock: Clock) {
        self.inner.set_clock(clock);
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// assert!(fs.set_current_dir(Path::new(r"D:\")).is_err());
    /// fs.add_drive(b'd')?;
    /// fs.put(r"D:\file", b"on d")?;
    /// fs.set_current_dir(Path::new(r"D:\"))?;
    /// assert_eq!(fs.read(Path::new("file"))?, b"on d");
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let share = Path::new(r"\\server\share\");
    /// fs.add_root(share)?;
    /// fs.put(share.join("file"), b"shared")?;
    /// let file = Path::new(r"\\?\UNC\SERVER\share\file");
    /// assert_eq!(fs.read(file)?, b"shared");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(windows)]
    pub fn add_root(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.inner.add_root(&*native::path(path.as_ref()))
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.case_sensitive(false);
    /// fs.put("/File", b"hello")?;
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/nested/file", b"hello")?;
    /// assert_eq!(fs.read(Path::new("/nested/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn put(&self, path: impl AsRef<Path>, data: &[u8]) -> io::Result<()> {
        self.inner.put(&*native::path(path.as_ref()), data)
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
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
        self.inner
            .set_capabilities(&*native::path(path.as_ref()), names)
    }

    /// Give something to another user and group, like `chown` does, which a symbolic
    /// link is followed for. Nothing is denied by who something belongs to, so this
    /// is for testing what looks at it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    /// use terrarium::unix::MetadataExt;
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all(Path::new("/dir"))?;
    /// fs.set_owner("/dir", 1000, 100)?;
    /// let metadata = fs.metadata(Path::new("/dir"))?;
    /// assert_eq!((metadata.uid(), metadata.gid()), (1000, 100));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(unix)]
    pub fn set_owner(&self, path: impl AsRef<Path>, uid: u32, gid: u32) -> io::Result<()> {
        self.inner
            .set_owner(&*native::path(path.as_ref()), uid, gid)
    }

    /// Whether making hard links and exchanging things fails, like on a
    /// filesystem that does not know of such things.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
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
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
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
    /// Each time that one is opened is kept until this takes it, which is
    /// something to call now and then where many are.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.read(Path::new("/file"))?;
    /// assert_eq!(fs.opened(), [fs.current_dir()?.join("file")]);
    /// assert!(fs.opened().is_empty());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn opened(&self) -> Vec<PathBuf> {
        let opened = self.inner.opened();
        opened.into_iter().map(PathBuf::from).collect()
    }

    /// How many times the metadata of something has been asked for since the last
    /// time.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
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

crate::native::impl_dispatch!(Memory, |self| &self.inner);
crate::filesystem::impl_dispatch_api! {
    Memory;
    /// See [`Filesystem::current_dir`](crate::Filesystem::current_dir).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// assert!(fs.current_dir()?.is_absolute());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    current_dir;
    /// See [`Filesystem::set_current_dir`](crate::Filesystem::set_current_dir).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// On Unix:
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all(Path::new("/work"))?;
    /// fs.set_current_dir(Path::new("/work"))?;
    /// assert_eq!(fs.current_dir()?, Path::new("/work"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows:
    ///
    /// ```
    /// # #[cfg(windows)] {
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all(Path::new(r"C:\work"))?;
    /// fs.set_current_dir(Path::new(r"C:\work"))?;
    /// assert_eq!(fs.current_dir()?, Path::new(r"C:\work"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    set_current_dir;
    /// See [`Filesystem::metadata`](crate::Filesystem::metadata).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Kind, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.kind(), Kind::File);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    metadata;
    /// See [`Filesystem::symlink_metadata`](crate::Filesystem::symlink_metadata).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Kind, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.symlink(Path::new("/file"), Path::new("/link"))?;
    /// assert_eq!(fs.metadata(Path::new("/link"))?.kind(), Kind::File);
    /// assert_eq!(fs.symlink_metadata(Path::new("/link"))?.kind(), Kind::Symlink);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    symlink_metadata;
    /// See [`Filesystem::is_file`](crate::Filesystem::is_file).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.symlink("file", "/link")?;
    /// assert!(fs.is_file("/link"));
    /// assert!(!fs.is_file("/missing"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    is_file;
    /// See [`Filesystem::is_dir`](crate::Filesystem::is_dir).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.create_dir_all("/dir")?;
    /// assert!(fs.is_dir("/dir"));
    /// assert!(!fs.is_dir("/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    is_dir;
    /// See [`Filesystem::is_symlink`](crate::Filesystem::is_symlink).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.symlink("missing", "/link")?;
    /// assert!(fs.is_symlink("/link"));
    /// assert!(!fs.is_symlink("/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    is_symlink;
    /// See [`Filesystem::exists`](crate::Filesystem::exists).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.symlink("missing", "/link")?;
    /// assert!(fs.exists("/file"));
    /// assert!(!fs.exists("/link"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    exists;
    /// See [`Filesystem::try_exists`](crate::Filesystem::try_exists).
    ///
    /// # Errors
    ///
    /// Returns an error if it can't be found out whether there is anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// assert!(fs.try_exists("/file")?);
    /// assert!(!fs.try_exists("/missing")?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    try_exists;
    /// See [`Filesystem::read_link`](crate::Filesystem::read_link).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.symlink(Path::new("target"), Path::new("/link"))?;
    /// assert_eq!(fs.read_link(Path::new("/link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    read_link;
    /// See [`Filesystem::canonicalize`](crate::Filesystem::canonicalize).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// On Unix:
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all(Path::new("/dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new("/link"))?;
    /// assert_eq!(fs.canonicalize(Path::new("/link"))?, Path::new("/dir"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, where the result is a verbatim path:
    ///
    /// ```
    /// # #[cfg(windows)] {
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all(Path::new(r"C:\dir"))?;
    /// fs.symlink(Path::new("dir"), Path::new(r"C:\link"))?;
    /// assert_eq!(fs.canonicalize(Path::new(r"C:\link"))?, Path::new(r"\\?\C:\dir"));
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    canonicalize;
    /// See [`Filesystem::read_dir`](crate::Filesystem::read_dir).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let mut entries = fs.read_dir(Path::new("/"))?;
    /// assert_eq!(entries.next().unwrap()?.path(), Path::new("/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    read_dir;
    /// See [`Filesystem::capabilities`](crate::Filesystem::capabilities).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Capabilities, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/program", b"binary")?;
    /// assert_eq!(fs.capabilities(Path::new("/program"))?, Capabilities::NONE);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    capabilities;
    /// See [`Filesystem::create_dir_all`](crate::Filesystem::create_dir_all).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all(Path::new("/one/two"))?;
    /// assert!(fs.metadata(Path::new("/one/two")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    create_dir_all;
    /// See [`Filesystem::create_dir_with`](crate::Filesystem::create_dir_with).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{DirBuilder, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_with(Path::new("/one"), &DirBuilder::new())?;
    /// assert!(fs.create_dir_with(Path::new("/one"), &DirBuilder::new()).is_err());
    /// assert!(fs.metadata(Path::new("/one")).is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    create_dir_with;
    /// See [`Filesystem::set_mode`](crate::Filesystem::set_mode).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    /// use terrarium::unix::MetadataExt;
    ///
    /// let fs = Memory::new();
    /// fs.put("/secret", b"hello")?;
    /// fs.set_mode(Path::new("/secret"), 0o600)?;
    /// assert_eq!(fs.metadata(Path::new("/secret"))?.mode(), 0o600);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    set_mode;
    /// See [`Filesystem::set_times`](crate::Filesystem::set_times).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// fs.set_times(Path::new("/file"), FileTimes::new().set_modified(time))?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    set_times;
    /// See [`Filesystem::set_times_nofollow`](crate::Filesystem::set_times_nofollow).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.symlink(Path::new("file"), Path::new("/link"))?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// let times = FileTimes::new().set_modified(time);
    /// fs.set_times_nofollow(Path::new("/link"), times)?;
    /// assert_eq!(fs.symlink_metadata(Path::new("/link"))?.modified()?, time);
    /// assert_ne!(fs.metadata(Path::new("/link"))?.modified()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    set_times_nofollow;
    /// See [`Filesystem::open`](crate::Filesystem::open).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let mut text = String::new();
    /// fs.open(Path::new("/file"))?.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// Making a rename durable on Unix:
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/dir/new", b"hello")?;
    /// fs.rename(Path::new("/dir/new"), Path::new("/dir/file"))?;
    /// fs.open(Path::new("/dir"))?.sync_all()?;
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    open;
    /// See [`Filesystem::open_with`](crate::Filesystem::open_with).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::{Read, Seek, SeekFrom, Write};
    /// use std::path::Path;
    /// use terrarium::{Memory, OpenOptions};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello world")?;
    ///
    /// let mut file = fs.open_with(Path::new("/file"), OpenOptions::new().read(true).write(true))?;
    /// file.seek(SeekFrom::Start(6))?;
    /// file.write_all(b"there")?;
    /// file.rewind()?;
    /// let mut text = String::new();
    /// file.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello there");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    open_with;
    /// See [`Filesystem::create_new`](crate::Filesystem::create_new).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let mut file = fs.create_new(Path::new("/file"))?;
    /// file.write_all(b"hello")?;
    /// drop(file);
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    create_new;
    /// See [`Filesystem::symlink`](crate::Filesystem::symlink).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.symlink(Path::new("target"), Path::new("/link"))?;
    /// assert_eq!(fs.read_link(Path::new("/link"))?, Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    symlink;
    /// See [`Filesystem::hard_link`](crate::Filesystem::hard_link).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/original", b"hello")?;
    /// fs.hard_link(Path::new("/original"), Path::new("/other"))?;
    /// assert_eq!(fs.read(Path::new("/other"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    hard_link;
    /// See [`Filesystem::copy`](crate::Filesystem::copy).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/from", b"hello")?;
    /// fs.copy(Path::new("/from"), Path::new("/to"))?;
    /// assert_eq!(fs.read(Path::new("/to"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    copy;
    /// See [`Filesystem::rename`](crate::Filesystem::rename).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/from", b"hello")?;
    /// fs.rename(Path::new("/from"), Path::new("/to"))?;
    /// assert_eq!(fs.read(Path::new("/to"))?, b"hello");
    /// assert!(fs.metadata(Path::new("/from")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    rename;
    /// See [`Filesystem::exchange`](crate::Filesystem::exchange).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// On Unix:
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/a", b"a")?;
    /// fs.put("/b", b"b")?;
    /// fs.exchange(Path::new("/a"), Path::new("/b"))?;
    /// assert_eq!(fs.read(Path::new("/a"))?, b"b");
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// On Windows, which cannot do this:
    ///
    /// ```
    /// # #[cfg(windows)] {
    /// use std::io::ErrorKind;
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put(r"C:\a", b"a")?;
    /// fs.put(r"C:\b", b"b")?;
    /// let error = fs.exchange(Path::new(r"C:\a"), Path::new(r"C:\b")).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::Unsupported);
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    exchange;
    /// See [`Filesystem::remove_file`](crate::Filesystem::remove_file).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.remove_file(Path::new("/file"))?;
    /// assert!(fs.metadata(Path::new("/file")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    remove_file;
    /// See [`Filesystem::remove_dir`](crate::Filesystem::remove_dir).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_all(Path::new("/empty"))?;
    /// fs.remove_dir(Path::new("/empty"))?;
    /// assert!(fs.metadata(Path::new("/empty")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    remove_dir;
    /// See [`Filesystem::remove_dir_all`](crate::Filesystem::remove_dir_all).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/dir/file", b"hello")?;
    /// fs.remove_dir_all(Path::new("/dir"))?;
    /// assert!(fs.metadata(Path::new("/dir")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    remove_dir_all;
    /// See [`Filesystem::try_lock`](crate::Filesystem::try_lock).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let lock = fs.try_lock(Path::new("/lock"))?.unwrap();
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(lock);
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    try_lock;
    /// See [`Filesystem::lock`](crate::Filesystem::lock).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let lock = fs.lock(Path::new("/lock"))?;
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(lock);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    lock;
    /// See [`Filesystem::try_lock_shared`](crate::Filesystem::try_lock_shared).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let one = fs.try_lock_shared(Path::new("/lock"))?;
    /// let two = fs.try_lock_shared(Path::new("/lock"))?;
    /// assert!(one.is_some() && two.is_some());
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    try_lock_shared;
    /// See [`Filesystem::lock_shared`](crate::Filesystem::lock_shared).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// let one = fs.lock_shared(Path::new("/lock"))?;
    /// let two = fs.lock_shared(Path::new("/lock"))?;
    /// drop(one);
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_none());
    /// drop(two);
    /// assert!(fs.try_lock(Path::new("/lock"))?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    lock_shared;
    /// See [`Filesystem::read`](crate::Filesystem::read).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    read;
    /// See [`Filesystem::read_to_string`](crate::Filesystem::read_to_string).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// assert_eq!(fs.read_to_string(Path::new("/file"))?, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    read_to_string;
    /// See [`Filesystem::write`](crate::Filesystem::write).
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    ///
    /// let fs = Memory::new();
    /// fs.write(Path::new("/file"), b"hello")?;
    /// assert_eq!(fs.read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    write;
}

impl From<Memory> for crate::Filesystem {
    #[inline]
    fn from(value: Memory) -> Self {
        crate::native::NativeFilesystem::from(value.inner).into()
    }
}
