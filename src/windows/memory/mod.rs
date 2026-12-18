//! The filesystem in memory that behaves like one on Windows, see
//! [`MemoryFs`].

mod upper;

#[cfg(feature = "staged")]
pub(crate) use self::upper::{Dir, Node, Overlay, Slot};
pub(crate) use self::upper::{Rules, Upper};

#[cfg(feature = "memory")]
pub use self::public::MemoryFs;

#[cfg(feature = "memory")]
mod public {
    use std::io;

    use alloc::vec::Vec;

    use crate::windows;
    use crate::windows::path::{self, Anchor, Volume};
    use crate::windows::{WindowsPath, WindowsPathBuf};
    use crate::{Clock, File, Lock};

    use super::Upper;

    /// A filesystem which only exists in memory, and behaves like one on
    /// Windows on every platform. Paths are 16-bit units which do not have to
    /// be valid UTF-16, there are volumes like drives that each have a root,
    /// each drive has a current directory, and paths are made whole before
    /// anything looks at them. Names that differ by case are the same unless
    /// that is changed with [`MemoryFs::case_sensitive`].
    ///
    /// A path can start from a drive, a share or a device, so `C:file` is in
    /// the current directory of `C:` and not in its root. Both `\` and `/`
    /// separate names, and `..` takes away the name before it before anything
    /// is looked up, unless the path starts with `\\?\`. A symbolic link is
    /// made to a file or to a directory, and is removed like what it is to.
    /// Creating a file where a directory is fails as denied rather than as
    /// already existing, and there are no permission bits.
    ///
    /// Names are what NTFS allows: no longer than 255 units, without `<`, `>`,
    /// `"`, `|`, `?`, `*` or control characters, which fail with
    /// [`InvalidFilename`]. One dot at the end of a name on the way is taken
    /// away, and all dots and spaces at the end of the last name, unless the
    /// path starts with `\\?\`. A colon names an alternate data stream,
    /// which is not kept, so it fails with [`Unsupported`].
    ///
    /// [`InvalidFilename`]: std::io::ErrorKind::InvalidFilename
    /// [`Unsupported`]: std::io::ErrorKind::Unsupported
    ///
    /// What else Windows does differently is done the same on every platform to
    /// begin with, and can each be done like Windows does it, which
    /// [`MemoryFs::new_ntfs`] does all of: what [`strict_trailing_separators`],
    /// [`native_errors`], [`trimmed_parents`] and [`nul_device`] say.
    ///
    /// [`strict_trailing_separators`]: MemoryFs::strict_trailing_separators
    /// [`native_errors`]: MemoryFs::native_errors
    /// [`trimmed_parents`]: MemoryFs::trimmed_parents
    /// [`nul_device`]: MemoryFs::nul_device
    ///
    /// Clones refer to the same filesystem. Open files read the current
    /// contents of the shared underlying file. [`MemoryFs`] is this one on
    /// Windows, with paths.
    ///
    /// Times come from its [`Clock`], which to begin with goes by the time of
    /// the system. Every change gets a time later than the one before it, by a
    /// nanosecond if need be. Writing to a file moves when it was modified, and
    /// changing anything about it, such as its permission bits or names, moves
    /// when it was changed. A directory's times both move whenever something in it
    /// gets or loses a name. Give it a [`Clock::manual`] or a [`Clock::frozen`]
    /// with [`MemoryFs::set_clock`] to have time move only when a test moves it.
    ///
    /// [`MemoryFs`]: crate::MemoryFs
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::MemoryFs::new();
    /// fs.put(&w(r"C:\dir\file"), b"hello")?;
    /// fs.set_current_dir(&w(r"C:\dir"))?;
    ///
    /// let mut data = String::new();
    /// fs.open(&w(r"FILE"))?.read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[derive(Clone, Default)]
    pub struct MemoryFs {
        inner: Upper,
    }

    impl MemoryFs {
        /// Construct a filesystem with nothing in it but drive `C`.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// assert!(fs.list(&w(r"C:\")).is_empty());
        /// ```
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// Construct a filesystem with nothing in it but drive `C`, which behaves
        /// like NTFS does as Win32 sees it, with everything that can be done like
        /// Windows does it turned on. This is what [`MemoryFs`] is on Windows.
        ///
        /// [`MemoryFs`]: crate::MemoryFs
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new_ntfs();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// assert!(fs.metadata(&w(r"C:\file\")).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn new_ntfs() -> Self {
            let fs = Self::new();
            fs.inner.rules(|rules| *rules = super::Rules::ntfs());
            fs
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// assert!(fs.put(&w(r"D:\file"), b"on d").is_err());
        /// fs.add_drive(b'd')?;
        /// fs.put(&w(r"D:\file"), b"on d")?;
        /// assert_eq!(fs.metadata(&w(r"d:\FILE"))?.len(), 4);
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.add_root(&w(r"\\server\share\"))?;
        /// fs.put(&w(r"\\server\share\file"), b"shared")?;
        /// assert_eq!(fs.metadata(&w(r"\\?\UNC\SERVER\share\file"))?.len(), 6);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn add_root(&self, path: impl AsRef<WindowsPath>) -> io::Result<()> {
            let path = path.as_ref().as_wide();
            let (Anchor::Absolute(volume), _) = path::read(path)? else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the path does not start from a volume",
                ));
            };

            self.inner.add_volume(volume.owned());
            Ok(())
        }

        /// Where it gets the time from, which is the same clock that it was given
        /// with [`Self::set_clock`], or a [system](Clock::system) one.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// use std::time::Duration;
        /// use terrarium::Clock;
        ///
        /// let fs = windows::MemoryFs::new();
        /// fs.set_clock(Clock::frozen());
        /// fs.clock().advance(Duration::from_secs(1))?;
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.modified(), 1_000_000_000);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn clock(&self) -> Clock {
            self.inner.clock()
        }

        /// Get the time from `clock` from now on, which can be shared with other
        /// filesystems and kept to move the time along. What is staged on top of it
        /// gets the time from it as well.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// use terrarium::Clock;
        ///
        /// let clock = Clock::frozen();
        /// let fs = windows::MemoryFs::new();
        /// fs.set_clock(clock.clone());
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.modified(), 0);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_clock(&self, clock: Clock) {
            self.inner.set_clock(clock);
        }

        /// Configure whether names that differ only by case are different ones.
        ///
        /// To begin with they are the same, like on the filesystems that are usually
        /// used on Windows.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.case_sensitive(false);
        /// fs.put(&w(r"C:\File"), b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn case_sensitive(&self, yes: bool) {
            self.inner.case_sensitive(yes);
        }

        /// Configure whether a path that ends with a separator has to lead to a
        /// directory, or a link to one. Where it does not, or where a file or a
        /// link is made at such a path, that fails with
        /// [`io::ErrorKind::NotADirectory`]. Otherwise the separator is ignored.
        ///
        /// Not to begin with, but like on Windows with [`MemoryFs::new_ntfs`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new_ntfs();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// let error = fs.metadata(&w(r"C:\file\")).unwrap_err();
        /// assert_eq!(error.kind(), std::io::ErrorKind::NotADirectory);
        ///
        /// fs.strict_trailing_separators(false);
        /// assert_eq!(fs.metadata(&w(r"C:\file\"))?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn strict_trailing_separators(&self, yes: bool) {
            self.inner.rules(|rules| rules.trailing = yes);
        }

        /// Configure whether errors are the ones that Windows gives, where it
        /// gives another than the one that says most about what is wrong:
        ///
        /// * A name that is too long, on the way to something else, is not found
        ///   rather than [`io::ErrorKind::InvalidFilename`].
        /// * Moving something into what is not a directory fails with
        ///   [`io::ErrorKind::InvalidInput`] rather than
        ///   [`io::ErrorKind::NotFound`].
        /// * Reading a link where there is none fails with the error that Windows
        ///   has for that, `ERROR_NOT_A_REPARSE_POINT`, as a
        ///   [raw OS error][io::Error::raw_os_error], rather than with
        ///   [`io::ErrorKind::InvalidInput`]. That is the case on every platform.
        /// * Making a link at a path that ends with a separator, where there is a
        ///   directory or a link to one, fails with
        ///   [`io::ErrorKind::PermissionDenied`] rather than
        ///   [`io::ErrorKind::AlreadyExists`].
        ///
        /// Not to begin with, but like on Windows with [`MemoryFs::new_ntfs`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new_ntfs();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// let error = fs.read_link(&w(r"C:\file")).unwrap_err();
        /// assert_eq!(error.raw_os_error(), Some(4390));
        ///
        /// fs.native_errors(false);
        /// let error = fs.read_link(&w(r"C:\file")).unwrap_err();
        /// assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn native_errors(&self, yes: bool) {
            self.inner.rules(|rules| rules.errors = yes);
        }

        /// Configure whether [`create_dir_all`] makes each directory on the way as
        /// the last name of a path of its own, like [`std::fs::create_dir_all`]
        /// does on Windows. One whose name ends with dots or spaces is then made
        /// without them, since the last name of a path loses them, and what is in
        /// it is not found on the way, where it keeps them. Otherwise each is made
        /// as it is on the way.
        ///
        /// Not to begin with, but like on Windows with [`MemoryFs::new_ntfs`].
        ///
        /// [`create_dir_all`]: Self::create_dir_all
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new_ntfs();
        /// assert!(fs.create_dir_all(&w(r"C:\dir..\sub")).is_err());
        /// assert_eq!(fs.metadata(&w(r"C:\dir"))?.kind(), terrarium::Kind::Dir);
        ///
        /// fs.trimmed_parents(false);
        /// fs.create_dir_all(&w(r"C:\dir..\sub"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\dir..\sub"))?.kind(), terrarium::Kind::Dir);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn trimmed_parents(&self, yes: bool) {
            self.inner.rules(|rules| rules.trimmed = yes);
        }

        /// Configure whether `NUL`, in any directory and in any case, is the null
        /// device, which throws away what is written to it and has nothing in it
        /// to read. It is not after `\\?\`, or before a separator, where it is a
        /// name like any other. Otherwise it is always a name like any other.
        ///
        /// Not to begin with, but like on Windows with [`MemoryFs::new_ntfs`].
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::Write;
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new_ntfs();
        /// fs.create(&w(r"C:\nul"))?.write_all(b"gone")?;
        /// assert!(fs.list(&w(r"C:\")).is_empty());
        ///
        /// fs.nul_device(false);
        /// fs.create(&w(r"C:\nul"))?.write_all(b"kept")?;
        /// assert_eq!(fs.list(&w(r"C:\")), [w(r"C:\nul")]);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn nul_device(&self, yes: bool) {
            self.inner.rules(|rules| rules.nul = yes);
        }

        /// Configure whether a link is followed only to what it was made to lead
        /// to, where it is the last name of a path. A link is made to lead to a
        /// directory or not by what is there when it is made, so one made where
        /// nothing is yet is not followed to a directory that is made there
        /// later, which fails with [`io::ErrorKind::PermissionDenied`], or with
        /// [`io::ErrorKind::NotADirectory`] where it is read as a directory.
        /// What is in that directory is still found through it. Otherwise a
        /// link is followed to whatever it leads to.
        ///
        /// Not to begin with, but like on Windows with [`MemoryFs::new_ntfs`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new_ntfs();
        /// fs.symlink(&w("dir"), &w(r"C:\link"))?;
        /// fs.create_dir_all(&w(r"C:\dir\sub"))?;
        /// let error = fs.metadata(&w(r"C:\link")).unwrap_err();
        /// assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        /// assert_eq!(fs.metadata(&w(r"C:\link\sub"))?.kind(), terrarium::Kind::Dir);
        /// let error = fs.read_dir(&w(r"C:\link")).map(drop).unwrap_err();
        /// assert_eq!(error.kind(), std::io::ErrorKind::NotADirectory);
        ///
        /// fs.typed_links(false);
        /// assert_eq!(fs.metadata(&w(r"C:\link"))?.kind(), terrarium::Kind::Dir);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn typed_links(&self, yes: bool) {
            self.inner.rules(|rules| rules.typed = yes);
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\nested\file"), b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\nested\file"))?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn put(&self, path: impl AsRef<WindowsPath>, data: &[u8]) -> io::Result<()> {
            let path = path.as_ref().as_wide();
            self.inner.put(path, data)
        }

        /// The paths of everything other than directories inside of `dir`, in order.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\a"), b"one")?;
        /// fs.put(&w(r"C:\b\c"), b"two")?;
        /// assert_eq!(fs.list(&w(r"C:\")), [w(r"C:\a"), w(r"C:\b\c")]);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn list(&self, dir: impl AsRef<WindowsPath>) -> Vec<Vec<u16>> {
            let dir = dir.as_ref().as_wide();
            self.inner.list(dir)
        }

        /// Whether making hard links fails, like on a filesystem that does not know of
        /// such things.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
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

        /// Make `times` reads from the filesystem fail with an error of `kind`, once
        /// `after` more of them have been made. Opening a file with [`MemoryFs::open`] or
        /// [`MemoryFs::open_with`] is a read, also when it is opened to write to it, and so is each
        /// call to [`Read::read`] on a file opened that way, [`MemoryFs::read_dir`] and
        /// [`MemoryFs::read_link`]. Looking at metadata is not, so something that can't be read can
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// let _ = fs.fail_reads(1, 1, ErrorKind::InvalidData);
        /// let mut file = fs.open(&w(r"C:\file"))?;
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.later(0, |fs| fs.put(&w(r"C:\meanwhile"), b"hello").unwrap());
        /// fs.create_dir_all(&w(r"C:\dir"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\meanwhile"))?.len(), 5);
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.open(&w(r"C:\file"))?;
        /// assert_eq!(fs.opened(), [windows::WindowsPath::new(&w(r"C:\file"))]);
        /// assert!(fs.opened().is_empty());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn opened(&self) -> Vec<WindowsPathBuf> {
            self.inner
                .opened()
                .into_iter()
                .map(WindowsPathBuf::from)
                .collect()
        }

        /// How many times the metadata of something has been asked for since the last
        /// time.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// assert_eq!(fs.current_dir(), windows::WindowsPath::new(&w(r"C:\")));
        /// ```
        #[must_use]
        pub fn current_dir(&self) -> WindowsPathBuf {
            WindowsPathBuf::from(self.inner.current_dir())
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\dir\file"), b"hello")?;
        /// fs.set_current_dir(&w(r"C:\dir"))?;
        /// assert_eq!(fs.metadata(&w(r"file"))?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_current_dir(&self, path: impl AsRef<WindowsPath>) -> io::Result<()> {
            let path = path.as_ref().as_wide();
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
        /// use terrarium::windows;
        /// use terrarium::Kind;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\link"))?.kind(), Kind::File);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn metadata(&self, path: impl AsRef<WindowsPath>) -> io::Result<windows::Metadata> {
            let path = path.as_ref().as_wide();
            self.inner.metadata(path).map(windows::Metadata::from)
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
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
        /// assert_eq!(fs.symlink_metadata(&w(r"C:\link"))?.kind(), Kind::Symlink);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn symlink_metadata(
            &self,
            path: impl AsRef<WindowsPath>,
        ) -> io::Result<windows::Metadata> {
            let path = path.as_ref().as_wide();
            self.inner
                .symlink_metadata(path)
                .map(windows::Metadata::from)
        }

        /// What the last name of a path is called in the directory that it is
        /// in, which can differ by case from how `path` writes it. It is not
        /// followed if it is a symbolic link.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or
        /// with [`io::ErrorKind::InvalidInput`] if `path` is the root of a
        /// volume.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\Dir\README.txt"), b"hello")?;
        /// assert_eq!(fs.file_name(&w(r"C:\dir\readme.TXT"))?, w("README.txt"));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn file_name(&self, path: impl AsRef<WindowsPath>) -> io::Result<Vec<u16>> {
            let path = path.as_ref().as_wide();
            self.inner.file_name(path)
        }

        /// Where a symbolic link leads, as it was made, other than that what does not
        /// start from where the link is was made whole then.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if
        /// it is not a symbolic link: [`io::ErrorKind::InvalidInput`], or what
        /// Windows gives if that is turned on with [`MemoryFs::native_errors`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.symlink(&w(r"target"), &w(r"C:\link"))?;
        /// assert_eq!(fs.read_link(&w(r"C:\link"))?, windows::WindowsPath::new(&w(r"target")));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn read_link(&self, path: impl AsRef<WindowsPath>) -> io::Result<WindowsPathBuf> {
            let path = path.as_ref().as_wide();
            self.inner.read_link(path).map(WindowsPathBuf::from)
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\dir\file"), b"hello")?;
        /// fs.symlink(&w(r"dir"), &w(r"C:\link"))?;
        /// assert_eq!(fs.canonicalize(&w(r"C:\link\file"))?, windows::WindowsPath::new(&w(r"\\?\C:\dir\file")));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn canonicalize(&self, path: impl AsRef<WindowsPath>) -> io::Result<WindowsPathBuf> {
            let path = path.as_ref().as_wide();
            self.inner.canonicalize(path).map(WindowsPathBuf::from)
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\dir\file"), b"hello")?;
        /// fs.create_dir_all(&w(r"C:\dir\sub"))?;
        /// let entries = fs.read_dir(&w(r"C:\dir"))?;
        /// let entries: Vec<_> = entries.map(|entry| entry.map(|entry| (entry.file_name().to_vec(), entry.file_type().unwrap().is_dir()))).collect::<std::io::Result<_>>()?;
        /// assert_eq!(entries, [(w(r"file"), false), (w(r"sub"), true)]);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn read_dir(&self, path: impl AsRef<WindowsPath>) -> io::Result<windows::ReadDir> {
            let path = path.as_ref().as_wide();
            let entries = self.inner.read_dir(path)?;
            Ok(windows::ReadDir::new(
                path,
                entries,
                crate::windows::read_dir::By(self.clone()),
            ))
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
        /// use terrarium::windows;
        /// use terrarium::Kind;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.create_dir_all(&w(r"C:\a\b"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\a\b"))?.kind(), Kind::Dir);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_dir_all(&self, path: impl AsRef<WindowsPath>) -> io::Result<()> {
            let path = path.as_ref().as_wide();
            self.inner.create_dir_all(path)
        }

        /// Create a directory as `builder` says, like
        /// [`std::fs::DirBuilder::create`]. Only the directory is created
        /// unless the builder is recursive, and it is an error if it is there
        /// already.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed,
        /// with [`io::ErrorKind::NotFound`] if what it is to be in is not there
        /// and the builder is not recursive, and with
        /// [`io::ErrorKind::AlreadyExists`] if something is there and the
        /// builder is not recursive.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// let mut builder = windows::DirBuilder::new();
        /// assert!(fs.create_dir_with(&w(r"C:\a\b"), &builder).is_err());
        /// fs.create_dir_with(&w(r"C:\a\b"), builder.recursive(true))?;
        /// assert!(fs.metadata(&w(r"C:\a\b")).is_ok());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_dir_with(
            &self,
            path: impl AsRef<WindowsPath>,
            builder: &windows::DirBuilder,
        ) -> io::Result<()> {
            let path = path.as_ref().as_wide();
            self.inner.create_dir_with(path, builder)
        }

        /// Set the times of what a path leads to, following symbolic links,
        /// like [`std::fs::set_times`], which Windows keeps in steps of 100
        /// nanoseconds. What is set to have been modified stays so until it is
        /// written to, or for a directory until something in it gets or loses
        /// a name.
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
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// let times = windows::FileTimes::new()
        ///     .set_modified(1_000_000_000)
        ///     .set_created(1_000_000_099);
        /// fs.set_times(&w(r"C:\file"), times)?;
        /// let metadata = fs.metadata(&w(r"C:\file"))?;
        /// assert_eq!(metadata.modified(), 1_000_000_000);
        /// assert_eq!(metadata.created(), Some(1_000_000_000));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_times(
            &self,
            path: impl AsRef<WindowsPath>,
            times: windows::FileTimes,
        ) -> io::Result<()> {
            let path = path.as_ref().as_wide();
            self.inner.set_times(path, times.0, true)
        }

        /// Set the times of what is at a path, which is not followed if it
        /// is a symbolic link, like [`std::fs::set_times_nofollow`].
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
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.symlink(&w("file"), &w(r"C:\link"))?;
        /// let times = windows::FileTimes::new().set_modified(1_000_000_000);
        /// fs.set_times_nofollow(&w(r"C:\link"), times)?;
        /// assert_eq!(fs.symlink_metadata(&w(r"C:\link"))?.modified(), 1_000_000_000);
        /// assert_ne!(fs.metadata(&w(r"C:\link"))?.modified(), 1_000_000_000);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_times_nofollow(
            &self,
            path: impl AsRef<WindowsPath>,
            times: windows::FileTimes,
        ) -> io::Result<()> {
            let path = path.as_ref().as_wide();
            self.inner.set_times(path, times.0, false)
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
        /// use terrarium::windows;
        /// use std::io::Read;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// let mut data = String::new();
        /// fs.open(&w(r"C:\file"))?.read_to_string(&mut data)?;
        /// assert_eq!(data, "hello");
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn open(&self, path: impl AsRef<WindowsPath>) -> io::Result<File> {
            let path = path.as_ref().as_wide();
            self.inner.open(path)
        }

        /// Open a file as `options` say, see [`windows::OpenOptions`].
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::InvalidInput`] if the options make no sense.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        /// use std::io::Write;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\log"), b"one\n")?;
        /// fs.open_with(&w(r"C:\log"), windows::OpenOptions::new().append(true))?.write_all(b"two\n")?;
        /// assert_eq!(fs.metadata(&w(r"C:\log"))?.len(), 8);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn open_with(
            &self,
            path: impl AsRef<WindowsPath>,
            options: &windows::OpenOptions,
        ) -> io::Result<File> {
            let path = path.as_ref().as_wide();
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
        /// use terrarium::windows;
        /// use std::io::Write;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.create(&w(r"C:\file"))?.write_all(b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.len(), 5);
        /// assert!(fs.create(&w(r"C:\file")).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create(&self, path: impl AsRef<WindowsPath>) -> io::Result<File> {
            let path = path.as_ref().as_wide();
            self.inner.create(path)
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\link"))?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn symlink(
            &self,
            target: impl AsRef<WindowsPath>,
            path: impl AsRef<WindowsPath>,
        ) -> io::Result<()> {
            let target = target.as_ref().as_wide();
            let path = path.as_ref().as_wide();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.hard_link(&w(r"C:\file"), &w(r"C:\other"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.id(), fs.metadata(&w(r"C:\other"))?.id());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn hard_link(
            &self,
            original: impl AsRef<WindowsPath>,
            path: impl AsRef<WindowsPath>,
        ) -> io::Result<()> {
            let original = original.as_ref().as_wide();
            let path = path.as_ref().as_wide();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.copy(&w(r"C:\file"), &w(r"C:\copy"))?;
        /// assert_ne!(fs.metadata(&w(r"C:\file"))?.id(), fs.metadata(&w(r"C:\copy"))?.id());
        /// assert_eq!(fs.metadata(&w(r"C:\copy"))?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn copy(
            &self,
            from: impl AsRef<WindowsPath>,
            to: impl AsRef<WindowsPath>,
        ) -> io::Result<()> {
            let from = from.as_ref().as_wide();
            let to = to.as_ref().as_wide();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\a"), b"one")?;
        /// fs.put(&w(r"C:\b"), b"two")?;
        /// fs.rename(&w(r"C:\a"), &w(r"C:\b"))?;
        /// assert_eq!(fs.list(&w(r"C:\")), [w(r"C:\b")]);
        /// assert_eq!(fs.metadata(&w(r"C:\b"))?.len(), 3);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn rename(
            &self,
            from: impl AsRef<WindowsPath>,
            to: impl AsRef<WindowsPath>,
        ) -> io::Result<()> {
            let from = from.as_ref().as_wide();
            let to = to.as_ref().as_wide();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\a"), b"a")?;
        /// fs.put(&w(r"C:\b"), b"bb")?;
        /// let error = fs.exchange(&w(r"C:\a"), &w(r"C:\b")).unwrap_err();
        /// assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn exchange(
            &self,
            a: impl AsRef<WindowsPath>,
            b: impl AsRef<WindowsPath>,
        ) -> io::Result<()> {
            let a = a.as_ref().as_wide();
            let b = b.as_ref().as_wide();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.remove_file(&w(r"C:\file"))?;
        /// assert!(fs.metadata(&w(r"C:\file")).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_file(&self, path: impl AsRef<WindowsPath>) -> io::Result<()> {
            let path = path.as_ref().as_wide();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.create_dir_all(&w(r"C:\dir"))?;
        /// fs.remove_dir(&w(r"C:\dir"))?;
        /// assert!(fs.metadata(&w(r"C:\dir")).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_dir(&self, path: impl AsRef<WindowsPath>) -> io::Result<()> {
            let path = path.as_ref().as_wide();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// fs.put(&w(r"C:\dir\sub\file"), b"hello")?;
        /// fs.remove_dir_all(&w(r"C:\dir"))?;
        /// assert!(fs.list(&w(r"C:\")).is_empty());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_dir_all(&self, path: impl AsRef<WindowsPath>) -> io::Result<()> {
            let path = path.as_ref().as_wide();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// let lock = fs.try_lock(&w(r"C:\lock"))?;
        /// assert!(lock.is_some());
        /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_none());
        /// drop(lock);
        /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_some());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn try_lock(&self, path: impl AsRef<WindowsPath>) -> io::Result<Option<Lock>> {
            let path = path.as_ref().as_wide();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::MemoryFs::new();
        /// let lock = fs.lock(&w(r"C:\lock"))?;
        /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_none());
        /// drop(lock);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn lock(&self, path: impl AsRef<WindowsPath>) -> io::Result<Lock> {
            let path = path.as_ref().as_wide();
            self.inner.lock(path)
        }
    }

    impl MemoryFs {
        /// What it does the way Windows does it.
        #[cfg(feature = "staged")]
        pub(crate) fn current_rules(&self) -> super::Rules {
            self.inner.current_rules()
        }

        /// Whether something is a symbolic link to a directory, see
        /// [`windows::Filesystem::is_symlink_dir`].
        ///
        /// [`windows::Filesystem::is_symlink_dir`]: crate::windows::Filesystem::is_symlink_dir
        pub(crate) fn is_dir_link(&self, path: &[u16]) -> io::Result<bool> {
            self.inner.is_dir_link(path)
        }

        /// Make a link that is to a directory or not, see
        /// [`windows::Filesystem::symlink_dir`].
        ///
        /// [`windows::Filesystem::symlink_dir`]: crate::windows::Filesystem::symlink_dir
        pub(crate) fn symlink_as(&self, target: &[u16], path: &[u16], dir: bool) -> io::Result<()> {
            self.inner.symlink_as(target, path, dir)
        }
    }
}
