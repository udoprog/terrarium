//! The filesystem in memory that behaves like one on Unix, see
//! [`UnixMemory`].

mod upper;

pub(crate) use self::upper::Upper;
#[cfg(feature = "staged")]
pub(crate) use self::upper::{Dir, Node, Overlay, Slot};

#[cfg(feature = "memory")]
pub use self::public::UnixMemory;

#[cfg(feature = "memory")]
mod public {
    use std::io;

    use alloc::boxed::Box;
    use alloc::vec::Vec;

    use crate::capabilities::Capabilities;
    use crate::{File, Kind, Lock, OpenOptions, UnixMetadata};

    use super::Upper;

    /// A filesystem which only exists in memory, and behaves like one on Unix
    /// on every platform. Paths are bytes, there is one root, symbolic links
    /// are followed when going up through them, and names that differ by case
    /// are different ones unless that is changed with
    /// [`UnixMemory::case_sensitive`].
    ///
    /// Clones refer to the same filesystem. Open files read the current
    /// contents of the shared underlying file. [`MemoryFs`] is this one on
    /// Unix, with paths.
    ///
    /// [`MemoryFs`]: crate::MemoryFs
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::UnixMemory;
    ///
    /// let fs = UnixMemory::new();
    /// fs.put(b"/dir/file", b"hello")?;
    /// fs.symlink(b"dir", b"/link")?;
    ///
    /// let mut data = String::new();
    /// fs.open(b"/link/file")?.read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[derive(Clone, Default)]
    pub struct UnixMemory {
        inner: Upper,
    }

    impl UnixMemory {
        /// Construct a filesystem with nothing in it but its root.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// assert!(fs.list(b"/").is_empty());
        /// ```
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// Configure whether names that differ only by case are different ones.
        ///
        /// To begin with they are different, like on the filesystems that are usually
        /// used on Unix.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.case_sensitive(false);
        /// fs.put(b"/File", b"hello")?;
        /// assert_eq!(fs.metadata(b"/file")?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn case_sensitive(&self, yes: bool) {
            self.inner.case_sensitive(yes);
        }

        /// Create a file or replace its contents, along with the directories that lead
        /// to it. For setting up and interfering with things in tests.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/nested/file", b"hello")?;
        /// assert_eq!(fs.metadata(b"/nested/file")?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn put(&self, path: &[u8], data: &[u8]) -> io::Result<()> {
            self.inner.put(path, data)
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
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/program", b"binary")?;
        /// fs.set_executable(b"/program", true)?;
        /// assert!(fs.metadata(b"/program")?.executable());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_executable(&self, path: &[u8], executable: bool) -> io::Result<()> {
            self.inner.set_executable(path, executable)
        }

        /// Give capabilities to a file by their names, like `setcap` does. There can be
        /// none of them.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if a
        /// name is not one of a capability.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/program", b"binary")?;
        /// fs.set_capabilities(b"/program", &["net_raw"])?;
        /// assert_eq!(fs.capabilities(b"/program")?.argument(), "cap_net_raw");
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_capabilities(&self, path: &[u8], names: &[&str]) -> io::Result<()> {
            self.inner.set_capabilities(path, names)
        }

        /// The paths of everything other than directories inside of `dir`, in order.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/a", b"one")?;
        /// fs.put(b"/b/c", b"two")?;
        /// assert_eq!(fs.list(b"/"), [b"/a".to_vec(), b"/b/c".to_vec()]);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn list(&self, dir: &[u8]) -> Vec<Vec<u8>> {
            self.inner.list(dir)
        }

        /// Whether making hard links and exchanging things fails, like on a filesystem
        /// that does not know of such things.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.basic(true);
        /// assert!(fs.hard_link(b"/file", b"/link").is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn basic(&self, yes: bool) {
            self.inner.basic(yes);
        }

        /// Make `times` changes to the filesystem fail as if it was full, once `after`
        /// more of them have been made. This replaces what was previously set, so zero
        /// `times` makes everything work again. Returns whether any have failed since
        /// then.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// let _ = fs.fail(0, 1);
        /// assert!(fs.create_dir_all(b"/dir").is_err());
        /// fs.create_dir_all(b"/dir")?;
        /// assert!(fs.fail(0, 0));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn fail(&self, after: usize, times: usize) -> bool {
            self.inner.fail(after, times)
        }

        /// Make `times` reads from the filesystem fail with an error of `kind`, once
        /// `after` more of them have been made. Opening a file with [`UnixMemory::open`] or
        /// [`UnixMemory::open_with`] is a read, also when it is opened to write to it, and so is each
        /// call to [`Read::read`] on a file opened that way, [`UnixMemory::read_dir`] and
        /// [`UnixMemory::read_link`]. Looking at metadata is not, so something that can't be read can
        /// still be seen to be there. This replaces what was previously set, so zero
        /// `times` makes everything work again. Returns whether any have failed since
        /// then.
        ///
        /// [`Read::read`]: std::io::Read::read
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::{ErrorKind, Read};
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/file", b"hello")?;
        /// let _ = fs.fail_reads(1, 1, ErrorKind::InvalidData);
        /// let mut file = fs.open(b"/file")?;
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

        /// Do something once `after` more changes have been made, like a program that
        /// is running at the same time.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.later(0, |fs| fs.put(b"/meanwhile", b"hello").unwrap());
        /// fs.create_dir_all(b"/dir")?;
        /// assert_eq!(fs.metadata(b"/meanwhile")?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn later(&self, after: usize, f: impl FnOnce(&Self) + Send + 'static) {
            self.inner.later(after, move |inner| {
                f(&Self {
                    inner: inner.clone(),
                });
            });
        }

        /// Every file that has been opened to be read since the last time.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.open(b"/file")?;
        /// assert_eq!(fs.opened(), [b"/file".to_vec()]);
        /// assert!(fs.opened().is_empty());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn opened(&self) -> Vec<Vec<u8>> {
            self.inner.opened()
        }

        /// How many times the metadata of something has been asked for since the last
        /// time.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.metadata(b"/file")?;
        /// assert_eq!(fs.looked(), 1);
        /// assert_eq!(fs.looked(), 0);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn looked(&self) -> usize {
            self.inner.looked()
        }

        /// The current directory, which is the root to begin with.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// assert_eq!(fs.current_dir(), b"/".to_vec());
        /// ```
        #[must_use]
        pub fn current_dir(&self) -> Vec<u8> {
            self.inner.current_dir()
        }

        /// Change the current directory, which relative paths start from.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if
        /// `path` is not a directory.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/dir/file", b"hello")?;
        /// fs.set_current_dir(b"/dir")?;
        /// assert_eq!(fs.metadata(b"file")?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_current_dir(&self, path: &[u8]) -> io::Result<()> {
            self.inner.set_current_dir(path)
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
        /// use terrarium::UnixMemory;
        /// use terrarium::Kind;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.symlink(b"file", b"/link")?;
        /// assert_eq!(fs.metadata(b"/link")?.kind(), Kind::File);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn metadata(&self, path: &[u8]) -> io::Result<UnixMetadata> {
            self.inner.metadata(path).map(UnixMetadata::from)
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
        /// use terrarium::UnixMemory;
        /// use terrarium::Kind;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.symlink(b"file", b"/link")?;
        /// assert_eq!(fs.symlink_metadata(b"/link")?.kind(), Kind::Symlink);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn symlink_metadata(&self, path: &[u8]) -> io::Result<UnixMetadata> {
            self.inner.symlink_metadata(path).map(UnixMetadata::from)
        }

        /// Where a symbolic link leads, as it was made.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::InvalidInput`] if it is not a symbolic link.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.symlink(b"target", b"/link")?;
        /// assert_eq!(fs.read_link(b"/link")?, b"target".to_vec());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
            self.inner.read_link(path)
        }

        /// Where a path leads, from the root and without symbolic links.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if
        /// nothing is there.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/dir/file", b"hello")?;
        /// fs.symlink(b"dir", b"/link")?;
        /// assert_eq!(fs.canonicalize(b"/link/file")?, b"/dir/file".to_vec());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn canonicalize(&self, path: &[u8]) -> io::Result<Vec<u8>> {
            self.inner.canonicalize(path)
        }

        /// The name and kind of everything in a directory, in order.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if
        /// `path` is not a directory.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        /// use terrarium::Kind;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/dir/file", b"hello")?;
        /// fs.create_dir_all(b"/dir/sub")?;
        /// let entries = fs.read_dir(b"/dir")?;
        /// let entries: Vec<_> = entries.iter().map(|(name, kind)| (name.to_vec(), *kind)).collect();
        /// assert_eq!(entries, [(b"file".to_vec(), Kind::File), (b"sub".to_vec(), Kind::Dir)]);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn read_dir(&self, path: &[u8]) -> io::Result<Vec<(Box<[u8]>, Kind)>> {
            self.inner.read_dir(path)
        }

        /// The capabilities that a file gives what runs it.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/program", b"binary")?;
        /// assert!(fs.capabilities(b"/program")?.is_empty());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities> {
            self.inner.capabilities(path)
        }

        /// Create a directory along with those that lead to it, unless it is already
        /// there.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if
        /// something other than a directory is in the way.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        /// use terrarium::Kind;
        ///
        /// let fs = UnixMemory::new();
        /// fs.create_dir_all(b"/a/b")?;
        /// assert_eq!(fs.metadata(b"/a/b")?.kind(), Kind::Dir);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_dir_all(&self, path: &[u8]) -> io::Result<()> {
            self.inner.create_dir_all(path)
        }

        /// Create a directory like [`Self::create_dir_all`], where those that are
        /// made get `mode` less `0o022`, which is the umask in memory.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if
        /// something other than a directory is in the way.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.create_dir_all_with_mode(b"/a/b", 0o700)?;
        /// assert_eq!(fs.metadata(b"/a/b")?.mode(), 0o700);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_dir_all_with_mode(&self, path: &[u8], mode: u32) -> io::Result<()> {
            self.inner.create_dir_all_with_mode(path, mode)
        }

        /// Set the permission bits (`0o7777`) of what a path leads to, following
        /// symbolic links. Nothing is denied by them.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.create_dir_all(b"/dir")?;
        /// fs.set_mode(b"/dir", 0o700)?;
        /// assert_eq!(fs.metadata(b"/dir")?.mode(), 0o700);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_mode(&self, path: &[u8], mode: u32) -> io::Result<()> {
            self.inner.set_mode(path, mode)
        }

        /// Open a file to read it, which reads what is in it at the time. A
        /// directory can be opened to sync it, though not read, as on Unix.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        /// use std::io::Read;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/file", b"hello")?;
        /// let mut data = String::new();
        /// fs.open(b"/file")?.read_to_string(&mut data)?;
        /// assert_eq!(data, "hello");
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn open(&self, path: &[u8]) -> io::Result<File> {
            self.inner.open(path)
        }

        /// Open a file as `options` say, see [`OpenOptions`].
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::InvalidInput`] if the options make no sense.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::{OpenOptions, UnixMemory};
        /// use std::io::Write;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/log", b"one\n")?;
        /// fs.open_with(b"/log", OpenOptions::new().append(true))?.write_all(b"two\n")?;
        /// assert_eq!(fs.metadata(b"/log")?.len(), 8);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn open_with(&self, path: &[u8], options: &OpenOptions) -> io::Result<File> {
            self.inner.open_with(path, options)
        }

        /// Create a file that is empty, to write to it. Nothing can be there already.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::AlreadyExists`] if something is there.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        /// use std::io::Write;
        ///
        /// let fs = UnixMemory::new();
        /// fs.create(b"/file")?.write_all(b"hello")?;
        /// assert_eq!(fs.metadata(b"/file")?.len(), 5);
        /// assert!(fs.create(b"/file").is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create(&self, path: &[u8]) -> io::Result<File> {
            self.inner.create(path)
        }

        /// Create a file that can be executed, like [`Self::create`].
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::AlreadyExists`] if something is there.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        /// use std::io::Write;
        ///
        /// let fs = UnixMemory::new();
        /// fs.create_executable(b"/program")?.write_all(b"binary")?;
        /// assert!(fs.metadata(b"/program")?.executable());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_executable(&self, path: &[u8]) -> io::Result<File> {
            self.inner.create_executable(path)
        }

        /// Create a file that only its owner can read or write (`0o600`), like
        /// [`Self::create`].
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::AlreadyExists`] if something is there.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        /// use std::io::Write;
        ///
        /// let fs = UnixMemory::new();
        /// fs.create_private(b"/secret")?.write_all(b"hello")?;
        /// assert_eq!(fs.metadata(b"/secret")?.mode(), 0o600);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_private(&self, path: &[u8]) -> io::Result<File> {
            self.inner.create_private(path)
        }

        /// Make a symbolic link at `path` that leads to `target`, which does not have
        /// to be there.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::AlreadyExists`] if something is there.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.symlink(b"file", b"/link")?;
        /// assert_eq!(fs.metadata(b"/link")?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()> {
            self.inner.symlink(target, path)
        }

        /// Give what is at `original` another name, which is `path`, which can't be
        /// done to a directory.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::Unsupported`] if it is [`Self::basic`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.hard_link(b"/file", b"/other")?;
        /// assert_eq!(fs.metadata(b"/file")?.id(), fs.metadata(b"/other")?.id());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()> {
            self.inner.hard_link(original, path)
        }

        /// Make a new file at `to` with what is in the file at `from`.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::AlreadyExists`] if something is at `to`.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.copy(b"/file", b"/copy")?;
        /// assert_ne!(fs.metadata(b"/file")?.id(), fs.metadata(b"/copy")?.id());
        /// assert_eq!(fs.metadata(b"/copy")?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
            self.inner.copy(from, to)
        }

        /// Move what is at `from` to `to`, replacing what is there unless that is a
        /// directory which is not empty. A directory can't replace something that is
        /// not one, or be moved into itself.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/a", b"one")?;
        /// fs.put(b"/b", b"two")?;
        /// fs.rename(b"/a", b"/b")?;
        /// assert_eq!(fs.list(b"/"), [b"/b".to_vec()]);
        /// assert_eq!(fs.metadata(b"/b")?.len(), 3);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
            self.inner.rename(from, to)
        }

        /// Exchange what is at two paths, at once.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if
        /// either is not there.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/a", b"a")?;
        /// fs.put(b"/b", b"bb")?;
        /// fs.exchange(b"/a", b"/b")?;
        /// assert_eq!(fs.metadata(b"/a")?.len(), 2);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn exchange(&self, a: &[u8], b: &[u8]) -> io::Result<()> {
            self.inner.exchange(a, b)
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
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.remove_file(b"/file")?;
        /// assert!(fs.metadata(b"/file").is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_file(&self, path: &[u8]) -> io::Result<()> {
            self.inner.remove_file(path)
        }

        /// Remove a directory that is empty.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::DirectoryNotEmpty`] if something is in it.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.create_dir_all(b"/dir")?;
        /// fs.remove_dir(b"/dir")?;
        /// assert!(fs.metadata(b"/dir").is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
            self.inner.remove_dir(path)
        }

        /// Remove a directory along with everything in it, which does not follow
        /// symbolic links in it.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::NotADirectory`] if it is not a directory.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// fs.put(b"/dir/sub/file", b"hello")?;
        /// fs.remove_dir_all(b"/dir")?;
        /// assert!(fs.list(b"/").is_empty());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_dir_all(&self, path: &[u8]) -> io::Result<()> {
            self.inner.remove_dir_all(path)
        }

        /// Lock a file, which is made if it is not there, unless it is locked already.
        /// The lock is held until what is returned is dropped.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// let lock = fs.try_lock(b"/lock")?;
        /// assert!(lock.is_some());
        /// assert!(fs.try_lock(b"/lock")?.is_none());
        /// drop(lock);
        /// assert!(fs.try_lock(b"/lock")?.is_some());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>> {
            self.inner.try_lock(path)
        }

        /// Lock a file, which is made if it is not there, waiting until nothing else
        /// holds it. The lock is held until what is returned is dropped.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::UnixMemory;
        ///
        /// let fs = UnixMemory::new();
        /// let lock = fs.lock(b"/lock")?;
        /// assert!(fs.try_lock(b"/lock")?.is_none());
        /// drop(lock);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn lock(&self, path: &[u8]) -> io::Result<Lock> {
            self.inner.lock(path)
        }
    }
}
