//! Everything that goes with filesystems that behave like they do on Unix,
//! whose paths are bytes. All of it is there on every platform, but for what
//! gives more to the types for the platform that this is built for.

mod dir_builder;
mod disk_quota;
mod file_times;
pub(crate) mod file_type;
mod filesystem;
mod metadata;
mod open_options;
pub(crate) mod path;
mod permissions;
mod read_dir;
pub(crate) mod rules;
mod statvfs;
mod time;
pub(crate) mod vtable;

pub use self::dir_builder::DirBuilder;
pub use self::disk_quota::DiskQuota;
pub use self::file_times::FileTimes;
pub use self::file_type::FileType;
pub use self::filesystem::Filesystem;
pub use self::metadata::Metadata;
pub use self::open_options::OpenOptions;
pub use self::path::{Path, PathBuf};
pub use self::permissions::Permissions;
pub use self::read_dir::{DirEntry, ReadDir};
pub use self::statvfs::{StatFs, StatVfs};
pub use self::time::SystemTime;

#[cfg(unix)]
use std::io;

#[cfg(unix)]
use crate::backend::unix::Sealed;
#[cfg(unix)]
use crate::{Capabilities, native};

/// What only Unix has of what a [`Filesystem`](crate::Filesystem) does, which
/// is the capabilities of a file and how much room there is. Those in
/// [terrarium](https://docs.rs/terrarium) have it as well. It can't be
/// implemented outside of these crates.
///
/// # Examples
///
/// ```
/// use terrarium::unix::FilesystemExt;
/// use terrarium::{Capabilities, Filesystem, Memory};
///
/// let fs = Filesystem::from(Memory::new());
/// fs.write("/program", "binary")?;
/// assert_eq!(fs.capabilities("/program")?, Capabilities::NONE);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(unix)]
pub trait FilesystemExt: Sealed {
    /// The capabilities that a file gives what runs it, following symbolic
    /// links. A filesystem that has no such thing gives
    /// [`Capabilities::NONE`], and so does any platform but Linux.
    ///
    /// # Errors
    ///
    /// Returns an error if they can't be looked up.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::FilesystemExt;
    /// use terrarium::{Capabilities, Filesystem, unix};
    ///
    /// let memory = unix::Memory::new();
    /// let raw = Capabilities::parse(["net_raw"]).unwrap();
    /// memory.put("/program", b"binary")?;
    /// memory.set_capabilities("/program", raw)?;
    /// let fs = Filesystem::from(unix::Filesystem::from(memory));
    /// assert_eq!(fs.capabilities("/program")?, raw);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn capabilities(&self, path: impl AsRef<std::path::Path>) -> io::Result<Capabilities>;

    /// How much room there is on the filesystem that a path is on, following
    /// symbolic links, which is `statvfs` in C.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::NotFound`] if nothing is there, and
    /// [`io::ErrorKind::Unsupported`] if the filesystem can't do this. It can
    /// fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::FilesystemExt;
    /// use terrarium::{Filesystem, Real};
    ///
    /// let fs = Filesystem::from(Real::new());
    /// let stat = fs.statvfs("/")?;
    /// assert!(stat.fragment_size() > 0);
    /// assert!(stat.blocks_free() <= stat.blocks());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn statvfs(&self, path: impl AsRef<std::path::Path>) -> io::Result<StatVfs> {
        _ = path;
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(unix)]
impl FilesystemExt for crate::Filesystem {
    #[inline]
    fn capabilities(&self, path: impl AsRef<std::path::Path>) -> io::Result<Capabilities> {
        self.inner.capabilities(&*native::path(path.as_ref()))
    }

    #[inline]
    fn statvfs(&self, path: impl AsRef<std::path::Path>) -> io::Result<StatVfs> {
        self.inner.statvfs(&*native::path(path.as_ref()))
    }
}

#[cfg(unix)]
impl Sealed for crate::Filesystem {}

/// What only Unix has about [`Metadata`](crate::Metadata), such as its
/// mode, its device and inode number, and how many names it has, like
/// [`std::os::unix::fs::MetadataExt`]. It can't be implemented outside of
/// this crate.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, Memory};
/// use terrarium::unix::MetadataExt;
///
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// assert_eq!(fs.metadata(Path::new("/file"))?.mode(), 0o100644);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(unix)]
pub trait MetadataExt: sealed::Sealed {
    /// What type it is along with its permission bits, as `st_mode` has them,
    /// like [`std::os::unix::fs::MetadataExt::mode`]. The permission bits alone
    /// are those of [`Metadata::permissions`](crate::Metadata::permissions).
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    /// use terrarium::unix::MetadataExt;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.create_dir_all("/dir")?;
    /// assert_eq!(fs.metadata("/file")?.mode(), 0o100644);
    /// assert_eq!(fs.metadata("/dir")?.mode(), 0o040755);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn mode(&self) -> u32;

    /// Whether the owner of a file is allowed to execute it, which is the
    /// owner's execute bit of [`Self::mode`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory, Permissions};
    /// use terrarium::unix::{MetadataExt, PermissionsExt};
    ///
    /// let fs = Memory::new();
    /// drop(fs.create_new(Path::new("/program"))?);
    /// fs.set_permissions("/program", Permissions::from_mode(0o755))?;
    /// assert!(fs.metadata(Path::new("/program"))?.executable());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn executable(&self) -> bool;

    /// The user that it belongs to, like
    /// [`std::os::unix::fs::MetadataExt::uid`], see [`Metadata::uid`].
    ///
    /// [`std::os::unix::fs::MetadataExt::uid`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.uid
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, unix};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put("/file", b"hello")?;
    /// memory.set_owner("/file", 1000, 100)?;
    /// let fs = Filesystem::from(unix::Filesystem::from(memory));
    /// assert_eq!(fs.metadata(Path::new("/file"))?.uid(), 1000);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn uid(&self) -> u32;

    /// The group that it belongs to, like
    /// [`std::os::unix::fs::MetadataExt::gid`], see [`Metadata::gid`].
    ///
    /// [`std::os::unix::fs::MetadataExt::gid`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.gid
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, unix};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put("/file", b"hello")?;
    /// memory.set_owner("/file", 1000, 100)?;
    /// let fs = Filesystem::from(unix::Filesystem::from(memory));
    /// assert_eq!(fs.metadata(Path::new("/file"))?.gid(), 100);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn gid(&self) -> u32;

    /// The device it is on, like [`std::os::unix::fs::MetadataExt::dev`],
    /// see [`Metadata::dev`]. Unlike [`Metadata::id`](crate::Metadata::id),
    /// it says the same from one build to the next, so it can be saved.
    ///
    /// [`std::os::unix::fs::MetadataExt::dev`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.dev
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.put("/other", b"hello")?;
    /// let dev = fs.metadata(Path::new("/file"))?.dev();
    /// assert_eq!(fs.metadata(Path::new("/other"))?.dev(), dev);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn dev(&self) -> u64;

    /// The inode number, like [`std::os::unix::fs::MetadataExt::ino`], see
    /// [`Metadata::ino`]. It is the same for every hard link to a file and
    /// different for every other file on the same [`Self::dev`].
    ///
    /// [`std::os::unix::fs::MetadataExt::ino`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.ino
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.put("/other", b"hello")?;
    /// fs.hard_link(Path::new("/file"), Path::new("/link"))?;
    /// let ino = fs.metadata(Path::new("/file"))?.ino();
    /// assert_eq!(fs.metadata(Path::new("/link"))?.ino(), ino);
    /// assert_ne!(fs.metadata(Path::new("/other"))?.ino(), ino);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn ino(&self) -> u64;

    /// How many names it has, like [`std::os::unix::fs::MetadataExt::nlink`], see
    /// [`Metadata::nlink`].
    ///
    /// [`std::os::unix::fs::MetadataExt::nlink`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.nlink
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// fs.hard_link(Path::new("/file"), Path::new("/link"))?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.nlink(), 2);
    /// fs.remove_file(Path::new("/file"))?;
    /// assert_eq!(fs.metadata(Path::new("/link"))?.nlink(), 1);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn nlink(&self) -> u64;

    /// How many blocks of 512 bytes it takes, like
    /// [`std::os::unix::fs::MetadataExt::blocks`], see [`Metadata::blocks`].
    ///
    /// [`std::os::unix::fs::MetadataExt::blocks`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.blocks
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, Memory};
    /// use terrarium::unix::MetadataExt;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", &[0; 513])?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.blocks(), 2);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn blocks(&self) -> u64;

    /// When anything about it was last changed, in whole seconds since the
    /// Unix epoch, like [`std::os::unix::fs::MetadataExt::ctime`]. This goes
    /// by the clock and not by what programs claim, so it can't be set to
    /// something else. A directory's moves forward whenever something in it
    /// gets or loses a name. The rest of it is [`Self::ctime_nsec`].
    ///
    /// [`std::os::unix::fs::MetadataExt::ctime`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.ctime
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::unix::{MetadataExt, PermissionsExt};
    /// use terrarium::{Filesystem, Memory, Permissions};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let ctime = |fs: &Memory| -> std::io::Result<_> {
    ///     let metadata = fs.metadata(Path::new("/file"))?;
    ///     Ok((metadata.ctime(), metadata.ctime_nsec()))
    /// };
    /// let before = ctime(&fs)?;
    /// fs.set_permissions("/file", Permissions::from_mode(0o600))?;
    /// assert!(ctime(&fs)? > before);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn ctime(&self) -> i64;

    /// The nanoseconds after [`Self::ctime`], like
    /// [`std::os::unix::fs::MetadataExt::ctime_nsec`], from 0 to 999 999 999.
    ///
    /// [`std::os::unix::fs::MetadataExt::ctime_nsec`]: https://doc.rust-lang.org/std/os/unix/fs/trait.MetadataExt.html#tymethod.ctime_nsec
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::unix::MetadataExt;
    /// use terrarium::{Filesystem, Memory};
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// assert!((0..1_000_000_000).contains(&fs.metadata(Path::new("/file"))?.ctime_nsec()));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn ctime_nsec(&self) -> i64;
}

#[cfg(unix)]
impl MetadataExt for crate::Metadata {
    #[inline]
    fn mode(&self) -> u32 {
        self.inner.mode()
    }

    #[inline]
    fn executable(&self) -> bool {
        self.inner.executable()
    }

    #[inline]
    fn uid(&self) -> u32 {
        self.inner.uid()
    }

    #[inline]
    fn gid(&self) -> u32 {
        self.inner.gid()
    }

    #[inline]
    fn dev(&self) -> u64 {
        self.inner.dev()
    }

    #[inline]
    fn ino(&self) -> u64 {
        self.inner.ino()
    }

    #[inline]
    fn nlink(&self) -> u64 {
        self.inner.nlink()
    }

    #[inline]
    fn blocks(&self) -> u64 {
        self.inner.blocks()
    }

    #[inline]
    fn ctime(&self) -> i64 {
        self.inner.changed().secs()
    }

    #[inline]
    fn ctime_nsec(&self) -> i64 {
        self.inner.changed().subsec_nanos().into()
    }
}

/// What only Unix can say about the type of something in a directory, for
/// [`FileType`](crate::FileType), like [`std::os::unix::fs::FileTypeExt`].
/// It can't be implemented outside of this crate.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, Memory};
/// use terrarium::unix::FileTypeExt;
///
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// let file_type = fs.read_dir(Path::new("/"))?.next().unwrap()?.file_type()?;
/// assert!(!file_type.is_block_device());
/// assert!(!file_type.is_char_device());
/// assert!(!file_type.is_fifo());
/// assert!(!file_type.is_socket());
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(unix)]
pub trait FileTypeExt: sealed::Sealed {
    /// Whether it is a block device.
    ///
    /// # Examples
    ///
    /// Nothing in memory is one, only what is real can be.
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    /// use terrarium::unix::FileTypeExt;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let file_type = fs.read_dir(Path::new("/"))?.next().unwrap()?.file_type()?;
    /// assert!(!file_type.is_block_device());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn is_block_device(&self) -> bool;

    /// Whether it is a character device.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Real;
    /// use terrarium::unix::FileTypeExt;
    ///
    /// let null = Real::new()
    ///     .read_dir(Path::new("/dev"))?
    ///     .find(|entry| entry.as_ref().is_ok_and(|entry| entry.file_name() == "null"))
    ///     .unwrap()?;
    /// assert!(null.file_type()?.is_char_device());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn is_char_device(&self) -> bool;

    /// Whether it is a named pipe.
    ///
    /// # Examples
    ///
    /// Nothing in memory is one, only what is real can be.
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::Memory;
    /// use terrarium::unix::FileTypeExt;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let file_type = fs.read_dir(Path::new("/"))?.next().unwrap()?.file_type()?;
    /// assert!(!file_type.is_fifo());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn is_fifo(&self) -> bool;

    /// Whether it is a socket.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::os::unix::net::UnixListener;
    /// use terrarium::Real;
    /// use terrarium::unix::FileTypeExt;
    ///
    /// let dir = tempfile::tempdir()?;
    /// let _listener = UnixListener::bind(dir.path().join("socket"))?;
    /// let entry = Real::new().read_dir(dir.path())?.next().unwrap()?;
    /// assert!(entry.file_type()?.is_socket());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn is_socket(&self) -> bool;
}

/// What only Unix has about [`Permissions`](crate::Permissions), which is the
/// permission bits, like [`std::os::unix::fs::PermissionsExt`]. It can't be
/// implemented outside of this crate.
///
/// # Examples
///
/// ```
/// use terrarium::unix::PermissionsExt;
/// use terrarium::{Memory, Permissions};
///
/// let fs = Memory::new();
/// fs.put("/program", b"binary")?;
/// fs.set_permissions("/program", Permissions::from_mode(0o755))?;
/// assert_eq!(fs.metadata("/program")?.permissions().mode(), 0o755);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(unix)]
pub trait PermissionsExt: sealed::Sealed {
    /// Those with the permission bits of `mode` (`0o7777`), like
    /// [`std::os::unix::fs::PermissionsExt::from_mode`]. Anything else in it,
    /// such as what type something is, is left out.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Permissions;
    /// use terrarium::unix::PermissionsExt;
    ///
    /// assert_eq!(Permissions::from_mode(0o640).mode(), 0o640);
    /// assert_eq!(Permissions::from_mode(0o100640).mode(), 0o640);
    /// ```
    #[must_use]
    fn from_mode(mode: u32) -> Self;

    /// The permission bits (`0o7777`), like
    /// [`std::os::unix::fs::PermissionsExt::mode`] without what type it is,
    /// which [`MetadataExt::mode`] has.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Memory;
    /// use terrarium::unix::PermissionsExt;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// assert_eq!(fs.metadata("/file")?.permissions().mode(), 0o644);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    fn mode(&self) -> u32;

    /// Set the permission bits to those of `mode`, like
    /// [`std::os::unix::fs::PermissionsExt::set_mode`]. This changes nothing
    /// in a filesystem, which
    /// [`Filesystem::set_permissions`](crate::Filesystem::set_permissions)
    /// does.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::Permissions;
    /// use terrarium::unix::PermissionsExt;
    ///
    /// let mut permissions = Permissions::from_mode(0o644);
    /// permissions.set_mode(0o600);
    /// assert_eq!(permissions.mode(), 0o600);
    /// ```
    fn set_mode(&mut self, mode: u32);
}

#[cfg(unix)]
impl PermissionsExt for crate::Permissions {
    #[inline]
    fn from_mode(mode: u32) -> Self {
        Self::from_native(Permissions::from_mode(mode))
    }

    #[inline]
    fn mode(&self) -> u32 {
        self.inner.mode()
    }

    #[inline]
    fn set_mode(&mut self, mode: u32) {
        self.inner.set_mode(mode);
    }
}

#[cfg(unix)]
impl FileTypeExt for crate::FileType {
    #[inline]
    fn is_block_device(&self) -> bool {
        self.inner.is_block_device()
    }

    #[inline]
    fn is_char_device(&self) -> bool {
        self.inner.is_char_device()
    }

    #[inline]
    fn is_fifo(&self) -> bool {
        self.inner.is_fifo()
    }

    #[inline]
    fn is_socket(&self) -> bool {
        self.inner.is_socket()
    }
}

/// What only Unix has for opening files, for
/// [`OpenOptions`](crate::OpenOptions), like
/// [`std::os::unix::fs::OpenOptionsExt`]. It can't be implemented outside of
/// this crate.
///
/// [`std::os::unix::fs::OpenOptionsExt`]: https://doc.rust-lang.org/std/os/unix/fs/trait.OpenOptionsExt.html
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use std::path::Path;
/// use terrarium::{Filesystem, Memory, OpenOptions};
/// use terrarium::unix::{OpenOptionsExt, PermissionsExt};
///
/// let fs = Memory::new();
/// let mut options = OpenOptions::new();
/// options.write(true).create_new(true).mode(0o600);
/// fs.open_with(Path::new("/secret"), &options)?.write_all(b"hidden")?;
/// assert_eq!(fs.metadata(Path::new("/secret"))?.permissions().mode(), 0o600);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(unix)]
pub trait OpenOptionsExt: sealed::Sealed {
    /// The permission bits (`0o7777`) that a file which is created gets, less
    /// what the umask takes away, see [`OpenOptions::mode`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use std::path::Path;
    /// use terrarium::{Memory, OpenOptions};
    /// use terrarium::unix::{OpenOptionsExt, PermissionsExt};
    ///
    /// let fs = Memory::new();
    /// let mut options = OpenOptions::new();
    /// options.write(true).create_new(true).mode(0o600);
    /// fs.open_with(Path::new("/secret"), &options)?.write_all(b"hidden")?;
    /// assert_eq!(fs.metadata(Path::new("/secret"))?.permissions().mode(), 0o600);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn mode(&mut self, mode: u32) -> &mut Self;
}

#[cfg(unix)]
impl OpenOptionsExt for crate::OpenOptions {
    #[inline]
    fn mode(&mut self, mode: u32) -> &mut Self {
        self.inner.mode(mode);
        self
    }
}

/// What only Unix has for creating directories, for
/// [`DirBuilder`](crate::DirBuilder), like
/// [`std::os::unix::fs::DirBuilderExt`]. It can't be implemented outside of
/// this crate.
///
/// [`std::os::unix::fs::DirBuilderExt`]: https://doc.rust-lang.org/std/os/unix/fs/trait.DirBuilderExt.html
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{DirBuilder, Filesystem, Memory};
/// use terrarium::unix::{DirBuilderExt, PermissionsExt};
///
/// let fs = Memory::new();
/// fs.create_dir_with(Path::new("/private"), DirBuilder::new().mode(0o700))?;
/// assert_eq!(fs.metadata(Path::new("/private"))?.permissions().mode(), 0o700);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(unix)]
pub trait DirBuilderExt: sealed::Sealed {
    /// The permission bits (`0o7777`) that each directory which is created
    /// gets, less what the umask takes away, see [`DirBuilder::mode`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{DirBuilder, Memory};
    /// use terrarium::unix::{DirBuilderExt, PermissionsExt};
    ///
    /// let fs = Memory::new();
    /// fs.create_dir_with(Path::new("/private"), DirBuilder::new().mode(0o700))?;
    /// assert_eq!(fs.metadata(Path::new("/private"))?.permissions().mode(), 0o700);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    fn mode(&mut self, mode: u32) -> &mut Self;
}

#[cfg(unix)]
impl DirBuilderExt for crate::DirBuilder {
    #[inline]
    fn mode(&mut self, mode: u32) -> &mut Self {
        self.inner.mode(mode);
        self
    }
}

/// What only macOS and its kin have for setting times, for
/// [`FileTimes`](crate::FileTimes), like [`std::os::darwin::fs::FileTimesExt`].
/// It can't be implemented outside of this crate.
///
/// [`std::os::darwin::fs::FileTimesExt`]: https://doc.rust-lang.org/std/os/darwin/fs/trait.FileTimesExt.html
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::time::{Duration, UNIX_EPOCH};
/// use terrarium::{FileTimes, Filesystem, Memory};
/// use terrarium::unix::FileTimesExt;
///
/// // Which is like APFS on macOS.
/// let fs = Memory::new();
/// fs.put("/file", b"hello")?;
/// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
/// fs.set_times(Path::new("/file"), FileTimes::new().set_created(time))?;
/// assert_eq!(fs.metadata(Path::new("/file"))?.created()?, time);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(target_vendor = "apple")]
pub trait FileTimesExt: sealed::Sealed {
    /// Set when it was created, like
    /// [`std::os::darwin::fs::FileTimesExt::set_created`]. Only APFS-like
    /// filesystems can, see [`unix::Memory::new_apfs`].
    ///
    /// [`unix::Memory::new_apfs`]: https://docs.rs/terrarium/latest/terrarium/unix/struct.Memory.html#method.new_apfs
    /// [`std::os::darwin::fs::FileTimesExt::set_created`]: https://doc.rust-lang.org/std/os/darwin/fs/trait.FileTimesExt.html#tymethod.set_created
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::time::{Duration, UNIX_EPOCH};
    /// use terrarium::{FileTimes, Memory};
    /// use terrarium::unix::FileTimesExt;
    ///
    /// let fs = Memory::new();
    /// fs.put("/file", b"hello")?;
    /// let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    /// fs.set_times(Path::new("/file"), FileTimes::new().set_created(time))?;
    /// assert_eq!(fs.metadata(Path::new("/file"))?.created()?, time);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use = "it has to be given to `set_times` to do anything"]
    fn set_created(self, time: impl Into<crate::SystemTime>) -> Self;
}

#[cfg(target_vendor = "apple")]
impl FileTimesExt for crate::FileTimes {
    #[inline]
    fn set_created(self, time: impl Into<crate::SystemTime>) -> Self {
        self.created(time.into())
    }
}

#[cfg(unix)]
mod sealed {
    /// What only this crate can implement.
    pub trait Sealed {}
    impl Sealed for crate::Metadata {}
    impl Sealed for crate::FileType {}
    impl Sealed for crate::Permissions {}
    impl Sealed for crate::OpenOptions {}
    impl Sealed for crate::DirBuilder {}
    #[cfg(target_vendor = "apple")]
    impl Sealed for crate::FileTimes {}
}
