//! The filesystem in memory that behaves like one on Windows, see
//! [`WindowsMemory`].

mod upper;

pub(crate) use self::upper::Upper;
#[cfg(feature = "staged")]
pub(crate) use self::upper::{Dir, Node, Overlay, Slot};

#[cfg(feature = "memory")]
pub use self::public::WindowsMemory;

#[cfg(feature = "memory")]
mod public {
    use std::io;

    use alloc::boxed::Box;
    use alloc::vec::Vec;

    #[cfg(unix)]
    use crate::capabilities::Capabilities;
    use crate::path::windows::{self, Anchor, Volume};
    use crate::{File, Kind, Lock, Metadata, OpenOptions};

    use super::Upper;

    /// A filesystem which only exists in memory, and behaves like one on
    /// Windows on every platform. Paths are 16-bit units which do not have to
    /// be valid UTF-16, there are volumes like drives that each have a root,
    /// each drive has a current directory, and paths are made whole before
    /// anything looks at them. Names that differ by case are the same unless
    /// that is changed with [`WindowsMemory::case_sensitive`].
    ///
    /// Clones refer to the same filesystem. Open files read the current
    /// contents of the shared underlying file. [`MemoryFs`] is this one on
    /// Windows, with paths.
    ///
    /// [`MemoryFs`]: crate::MemoryFs
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::WindowsMemory;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = WindowsMemory::new();
    /// fs.put(&w(r"C:\dir\file"), b"hello")?;
    /// fs.set_current_dir(&w(r"C:\dir"))?;
    ///
    /// let mut data = String::new();
    /// fs.open(&w(r"FILE"))?.read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[derive(Clone, Default)]
    pub struct WindowsMemory {
        inner: Upper,
    }

    impl WindowsMemory {
        /// Construct a filesystem with nothing in it but drive `C`.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// assert!(fs.list(&w(r"C:\")).is_empty());
        /// ```
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// Add a drive, which is empty. Only `C` is there to begin with.
        ///
        /// # Errors
        ///
        /// Returns an error with [`io::ErrorKind::InvalidInput`] if `drive` is not an
        /// ASCII letter.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// assert!(fs.put(&w(r"D:\file"), b"on d").is_err());
        /// fs.add_drive(b'd')?;
        /// fs.put(&w(r"D:\file"), b"on d")?;
        /// assert_eq!(fs.metadata(&w(r"d:\FILE"))?.size, 4);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn add_drive(&self, drive: u8) -> io::Result<()> {
            if !drive.is_ascii_alphabetic() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a drive is an ASCII letter",
                ));
            }

            self.inner
                .add_volume(Volume::Drive(drive.to_ascii_uppercase()));
            Ok(())
        }

        /// Add the volume that a path starts from, which is empty.
        ///
        /// That can be a drive like `D:\`, a share like `\\server\share\`, or something
        /// in the namespace of devices like `\\?\Volume{...}\`. Each of those can be
        /// written in more than one way, like `\\?\D:\` and `D:\`, which all are the
        /// same one.
        ///
        /// # Errors
        ///
        /// Returns an error with [`io::ErrorKind::InvalidInput`] if the path does not
        /// start from a volume.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.add_root(&w(r"\\server\share\"))?;
        /// fs.put(&w(r"\\server\share\file"), b"shared")?;
        /// assert_eq!(fs.metadata(&w(r"\\?\UNC\SERVER\share\file"))?.size, 6);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn add_root(&self, path: &[u16]) -> io::Result<()> {
            let (Anchor::Absolute(volume), _) = windows::read(path)? else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the path does not start from a volume",
                ));
            };

            self.inner.add_volume(volume.owned());
            Ok(())
        }

        /// Configure whether names that differ only by case are different ones.
        ///
        /// To begin with they are the same, like on the filesystems that are usually
        /// used on Windows.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.case_sensitive(false);
        /// fs.put(&w(r"C:\File"), b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.size, 5);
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
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\nested\file"), b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\nested\file"))?.size, 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn put(&self, path: &[u16], data: &[u8]) -> io::Result<()> {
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
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\program"), b"binary")?;
        /// fs.set_executable(&w(r"C:\program"), true)?;
        /// assert!(fs.metadata(&w(r"C:\program"))?.executable);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[cfg(unix)]
        pub fn set_executable(&self, path: &[u16], executable: bool) -> io::Result<()> {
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
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\program"), b"binary")?;
        /// fs.set_capabilities(&w(r"C:\program"), &["net_raw"])?;
        /// assert_eq!(fs.capabilities(&w(r"C:\program"))?.argument(), "cap_net_raw");
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[cfg(unix)]
        pub fn set_capabilities(&self, path: &[u16], names: &[&str]) -> io::Result<()> {
            self.inner.set_capabilities(path, names)
        }

        /// The paths of everything other than directories inside of `dir`, in order.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\a"), b"one")?;
        /// fs.put(&w(r"C:\b\c"), b"two")?;
        /// assert_eq!(fs.list(&w(r"C:\")), [w(r"C:\a"), w(r"C:\b\c")]);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn list(&self, dir: &[u16]) -> Vec<Vec<u16>> {
            self.inner.list(dir)
        }

        /// Whether making hard links fails, like on a filesystem that does not know of
        /// such things.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.basic(true);
        /// assert!(fs.hard_link(&w(r"C:\file"), &w(r"C:\link")).is_err());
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
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// let _ = fs.fail(0, 1);
        /// assert!(fs.create_dir_all(&w(r"C:\dir")).is_err());
        /// fs.create_dir_all(&w(r"C:\dir"))?;
        /// assert!(fs.fail(0, 0));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn fail(&self, after: usize, times: usize) -> bool {
            self.inner.fail(after, times)
        }

        /// Do something once `after` more changes have been made, like a program that
        /// is running at the same time.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.later(0, |fs| fs.put(&w(r"C:\meanwhile"), b"hello").unwrap());
        /// fs.create_dir_all(&w(r"C:\dir"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\meanwhile"))?.size, 5);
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
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.open(&w(r"C:\file"))?;
        /// assert_eq!(fs.opened(), [w(r"C:\file")]);
        /// assert!(fs.opened().is_empty());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn opened(&self) -> Vec<Vec<u16>> {
            self.inner.opened()
        }

        /// How many times the metadata of something has been asked for since the last
        /// time.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.metadata(&w(r"C:\file"))?;
        /// assert_eq!(fs.looked(), 1);
        /// assert_eq!(fs.looked(), 0);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn looked(&self) -> usize {
            self.inner.looked()
        }

        /// The current directory, which is the root of drive `C` to begin with. Paths
        /// that start from a root are on its drive.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// assert_eq!(fs.current_dir(), w(r"C:\"));
        /// ```
        #[must_use]
        pub fn current_dir(&self) -> Vec<u16> {
            self.inner.current_dir()
        }

        /// Change the current directory, which relative paths start from. It becomes
        /// the current directory of its drive too, which paths like `D:file` start
        /// from.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if
        /// `path` is not a directory.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\dir\file"), b"hello")?;
        /// fs.set_current_dir(&w(r"C:\dir"))?;
        /// assert_eq!(fs.metadata(&w(r"file"))?.size, 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_current_dir(&self, path: &[u16]) -> io::Result<()> {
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
        /// use terrarium::WindowsMemory;
        /// use terrarium::Kind;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\link"))?.kind, Kind::File);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn metadata(&self, path: &[u16]) -> io::Result<Metadata> {
            self.inner.metadata(path)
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
        /// use terrarium::WindowsMemory;
        /// use terrarium::Kind;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
        /// assert_eq!(fs.symlink_metadata(&w(r"C:\link"))?.kind, Kind::Symlink);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn symlink_metadata(&self, path: &[u16]) -> io::Result<Metadata> {
            self.inner.symlink_metadata(path)
        }

        /// Where a symbolic link leads, as it was made, other than that what does not
        /// start from where the link is was made whole then.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::InvalidInput`] if it is not a symbolic link.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.symlink(&w(r"target"), &w(r"C:\link"))?;
        /// assert_eq!(fs.read_link(&w(r"C:\link"))?, w(r"target"));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn read_link(&self, path: &[u16]) -> io::Result<Vec<u16>> {
            self.inner.read_link(path)
        }

        /// Where a path leads, from the root and without symbolic links, which starts
        /// with `\\?\` like it does on Windows.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if
        /// nothing is there.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\dir\file"), b"hello")?;
        /// fs.symlink(&w(r"dir"), &w(r"C:\link"))?;
        /// assert_eq!(fs.canonicalize(&w(r"C:\link\file"))?, w(r"\\?\C:\dir\file"));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn canonicalize(&self, path: &[u16]) -> io::Result<Vec<u16>> {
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
        /// use terrarium::WindowsMemory;
        /// use terrarium::Kind;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\dir\file"), b"hello")?;
        /// fs.create_dir_all(&w(r"C:\dir\sub"))?;
        /// let entries = fs.read_dir(&w(r"C:\dir"))?;
        /// let entries: Vec<_> = entries.iter().map(|(name, kind)| (name.to_vec(), *kind)).collect();
        /// assert_eq!(entries, [(w(r"file"), Kind::File), (w(r"sub"), Kind::Dir)]);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn read_dir(&self, path: &[u16]) -> io::Result<Vec<(Box<[u16]>, Kind)>> {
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
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\program"), b"binary")?;
        /// assert!(fs.capabilities(&w(r"C:\program"))?.is_empty());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[cfg(unix)]
        pub fn capabilities(&self, path: &[u16]) -> io::Result<Capabilities> {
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
        /// use terrarium::WindowsMemory;
        /// use terrarium::Kind;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.create_dir_all(&w(r"C:\a\b"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\a\b"))?.kind, Kind::Dir);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_dir_all(&self, path: &[u16]) -> io::Result<()> {
            self.inner.create_dir_all(path)
        }

        /// Open a file to read it, which reads what is in it at the time.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if it
        /// is not a file.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        /// use std::io::Read;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// let mut data = String::new();
        /// fs.open(&w(r"C:\file"))?.read_to_string(&mut data)?;
        /// assert_eq!(data, "hello");
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn open(&self, path: &[u16]) -> io::Result<File> {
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
        /// use terrarium::{OpenOptions, WindowsMemory};
        /// use std::io::Write;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\log"), b"one\n")?;
        /// fs.open_with(&w(r"C:\log"), OpenOptions::new().append(true))?.write_all(b"two\n")?;
        /// assert_eq!(fs.metadata(&w(r"C:\log"))?.size, 8);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn open_with(&self, path: &[u16], options: &OpenOptions) -> io::Result<File> {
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
        /// use terrarium::WindowsMemory;
        /// use std::io::Write;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.create(&w(r"C:\file"))?.write_all(b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.size, 5);
        /// assert!(fs.create(&w(r"C:\file")).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create(&self, path: &[u16]) -> io::Result<File> {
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
        /// use terrarium::WindowsMemory;
        /// use std::io::Write;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.create_executable(&w(r"C:\program"))?.write_all(b"binary")?;
        /// assert!(fs.metadata(&w(r"C:\program"))?.executable);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[cfg(unix)]
        pub fn create_executable(&self, path: &[u16]) -> io::Result<File> {
            self.inner.create_executable(path)
        }

        /// Make a symbolic link at `path` that leads to `target`. Whether it is a link
        /// to a directory is decided now, by what it leads to, and is what it is
        /// removed like.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::AlreadyExists`] if something is there.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\link"))?.size, 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn symlink(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
            self.inner.symlink(target, path)
        }

        /// Give what is at `original` another name, which is `path`, which can't be
        /// done to a directory or a link to one.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::Unsupported`] if it is [`Self::basic`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.hard_link(&w(r"C:\file"), &w(r"C:\other"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.id, fs.metadata(&w(r"C:\other"))?.id);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn hard_link(&self, original: &[u16], path: &[u16]) -> io::Result<()> {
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
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.copy(&w(r"C:\file"), &w(r"C:\copy"))?;
        /// assert_ne!(fs.metadata(&w(r"C:\file"))?.id, fs.metadata(&w(r"C:\copy"))?.id);
        /// assert_eq!(fs.metadata(&w(r"C:\copy"))?.size, 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn copy(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
            self.inner.copy(from, to)
        }

        /// Move what is at `from` to `to`, replacing what is there unless that is a
        /// directory or a link to one. A directory can't be moved into itself.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\a"), b"one")?;
        /// fs.put(&w(r"C:\b"), b"two")?;
        /// fs.rename(&w(r"C:\a"), &w(r"C:\b"))?;
        /// assert_eq!(fs.list(&w(r"C:\")), [w(r"C:\b")]);
        /// assert_eq!(fs.metadata(&w(r"C:\b"))?.size, 3);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn rename(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
            self.inner.rename(from, to)
        }

        /// Which Windows can't do.
        ///
        /// # Errors
        ///
        /// Always returns an error with [`io::ErrorKind::Unsupported`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\a"), b"a")?;
        /// fs.put(&w(r"C:\b"), b"bb")?;
        /// let error = fs.exchange(&w(r"C:\a"), &w(r"C:\b")).unwrap_err();
        /// assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn exchange(&self, a: &[u16], b: &[u16]) -> io::Result<()> {
            self.inner.exchange(a, b)
        }

        /// Remove something that is not a directory, or a link to one.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.remove_file(&w(r"C:\file"))?;
        /// assert!(fs.metadata(&w(r"C:\file")).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_file(&self, path: &[u16]) -> io::Result<()> {
            self.inner.remove_file(path)
        }

        /// Remove a directory that is empty, or a link to a directory.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::DirectoryNotEmpty`] if something is in it.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.create_dir_all(&w(r"C:\dir"))?;
        /// fs.remove_dir(&w(r"C:\dir"))?;
        /// assert!(fs.metadata(&w(r"C:\dir")).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_dir(&self, path: &[u16]) -> io::Result<()> {
            self.inner.remove_dir(path)
        }

        /// Remove a directory along with everything in it, or a link to a directory
        /// rather than what is in what it leads to.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::NotADirectory`] if it is not a directory.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// fs.put(&w(r"C:\dir\sub\file"), b"hello")?;
        /// fs.remove_dir_all(&w(r"C:\dir"))?;
        /// assert!(fs.list(&w(r"C:\")).is_empty());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_dir_all(&self, path: &[u16]) -> io::Result<()> {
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
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// let lock = fs.try_lock(&w(r"C:\lock"))?;
        /// assert!(lock.is_some());
        /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_none());
        /// drop(lock);
        /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_some());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn try_lock(&self, path: &[u16]) -> io::Result<Option<Lock>> {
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
        /// use terrarium::WindowsMemory;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = WindowsMemory::new();
        /// let lock = fs.lock(&w(r"C:\lock"))?;
        /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_none());
        /// drop(lock);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn lock(&self, path: &[u16]) -> io::Result<Lock> {
            self.inner.lock(path)
        }
    }

    impl WindowsMemory {
        /// Whether something is a symbolic link to a directory, see
        /// [`WindowsFilesystem::is_symlink_dir`].
        ///
        /// [`WindowsFilesystem::is_symlink_dir`]: crate::WindowsFilesystem::is_symlink_dir
        pub(crate) fn is_dir_link(&self, path: &[u16]) -> io::Result<bool> {
            self.inner.is_dir_link(path)
        }

        /// Make a link that is to a directory or not, see
        /// [`WindowsFilesystem::symlink_dir`].
        ///
        /// [`WindowsFilesystem::symlink_dir`]: crate::WindowsFilesystem::symlink_dir
        pub(crate) fn symlink_as(&self, target: &[u16], path: &[u16], dir: bool) -> io::Result<()> {
            self.inner.symlink_as(target, path, dir)
        }
    }
}
