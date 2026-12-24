//! The filesystem in memory that behaves like one on Windows, see
//! [`Memory`].

mod upper;

#[cfg(feature = "staged")]
pub(crate) use self::upper::{Dir, Node, Overlay, Slot};
pub(crate) use self::upper::{Rules, Upper};

#[cfg(feature = "memory")]
pub use self::public::Memory;

#[cfg(feature = "memory")]
mod public {
    use std::io;

    use alloc::vec::Vec;

    use crate::windows;
    use crate::windows::filesystem::Dispatch;
    use crate::windows::path::{self, Anchor, Volume};
    use crate::windows::{Path, PathBuf};
    use crate::{Clock, File, Lock, Operation};

    use super::Upper;

    /// A filesystem which only exists in memory, and behaves like one on
    /// Windows on every platform. Paths are 16-bit units which do not have to
    /// be valid UTF-16, there are volumes like drives that each have a root,
    /// each drive has a current directory, and paths are made whole before
    /// anything looks at them. Names that differ by case are the same unless
    /// that is changed with [`Memory::case_sensitive`].
    ///
    /// A path can start from a drive, a share or a device, so `C:file` is in
    /// the current directory of `C:` and not in its root. Both `\` and `/`
    /// separate names, and `..` takes away the name before it before anything
    /// is looked up, unless the path starts with `\\?\`. A symbolic link is
    /// made to a file or to a directory, and is removed like what it is to.
    /// Creating a file where a directory is fails as denied rather than as
    /// already existing. Something can be made one that can only be read, with
    /// [`Memory::set_permissions`], and there are no permission bits.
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
    /// [`Memory::new_ntfs`] does all of: what [`strict_trailing_separators`],
    /// [`native_errors`] and [`nul_device`] say. What is open is in the way of
    /// what moves it like on Windows to begin with, see [`strict_open_files`].
    ///
    /// [`strict_trailing_separators`]: Memory::strict_trailing_separators
    /// [`native_errors`]: Memory::native_errors
    /// [`nul_device`]: Memory::nul_device
    /// [`strict_open_files`]: Memory::strict_open_files
    ///
    /// Clones refer to the same filesystem. Open files read the current
    /// contents of the shared underlying file. [`Memory`] is this one on
    /// Windows, with paths.
    ///
    /// Times come from its [`Clock`], which to begin with goes by the time of
    /// the system. Every change gets a time later than the one before it, by
    /// 100 nanoseconds if need be. Writing to a file moves when it was
    /// modified, and changing anything about it, such as its names, moves when
    /// it was changed. A directory's times both move whenever something in it
    /// gets or loses a name. Give it a [`Clock::manual`] or a [`Clock::frozen`]
    /// with [`Memory::set_clock`] to have time move only when a test moves it.
    ///
    /// [`Memory`]: crate::Memory
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let fs = windows::Memory::new();
    /// fs.put(&w(r"C:\dir\file"), b"hello")?;
    /// fs.set_current_dir(&w(r"C:\dir"))?;
    ///
    /// let mut data = String::new();
    /// fs.open(&w(r"FILE"))?.read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[derive(Clone, Default)]
    pub struct Memory {
        inner: Upper,
    }

    impl Memory {
        /// Construct a filesystem with nothing in it but drive `C`.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// assert!(fs.read_dir(&w(r"C:\"))?.next().is_none());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// Construct a filesystem with nothing in it but drive `C`, which behaves
        /// like NTFS does as Win32 sees it, with everything that can be done like
        /// Windows does it turned on. This is what [`Memory`] is on Windows.
        ///
        /// [`Memory`]: crate::Memory
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new_ntfs();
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
        /// let fs = windows::Memory::new();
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
        /// let fs = windows::Memory::new();
        /// fs.add_root(&w(r"\\server\share\"))?;
        /// fs.put(&w(r"\\server\share\file"), b"shared")?;
        /// assert_eq!(fs.metadata(&w(r"\\?\UNC\SERVER\share\file"))?.len(), 6);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn add_root(&self, path: impl AsRef<Path>) -> io::Result<()> {
            let path = path.as_ref();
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
        /// let fs = windows::Memory::new();
        /// fs.set_clock(Clock::frozen());
        /// fs.clock().advance(Duration::from_secs(1))?;
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.modified(), windows::SystemTime::UNIX_EPOCH + Duration::from_secs(1));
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
        /// let fs = windows::Memory::new();
        /// fs.set_clock(clock.clone());
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.modified(), windows::SystemTime::UNIX_EPOCH);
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
        /// let fs = windows::Memory::new();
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
        /// Not to begin with, but like on Windows with [`Memory::new_ntfs`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new_ntfs();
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

        /// Configure whether what is open is in the way like it is on Windows,
        /// which fails with [`io::ErrorKind::PermissionDenied`]:
        ///
        /// * Moving something over a file that is open, or that is locked.
        /// * Moving a directory that has something in it that is open, however
        ///   deep, which goes for a directory that is being read as well.
        ///
        /// A file that is open can still be moved and removed itself. It is open
        /// until every [`File`] or [`Lock`] of it is dropped, and only by the name
        /// that it was opened by: its other names are not in the way.
        ///
        /// It is to begin with, also without [`Memory::new_ntfs`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\old"), b"old")?;
        /// fs.put(&w(r"C:\new"), b"new")?;
        ///
        /// let open = fs.open(&w(r"C:\old"))?;
        /// let error = fs.rename(&w(r"C:\new"), &w(r"C:\old")).unwrap_err();
        /// assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        ///
        /// fs.strict_open_files(false);
        /// fs.rename(&w(r"C:\new"), &w(r"C:\old"))?;
        /// # drop(open);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn strict_open_files(&self, yes: bool) {
            self.inner.rules(|rules| rules.open = yes);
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
        /// * Reading or writing what is in a file that is locked, or only writing
        ///   it if the lock is shared, fails with `ERROR_LOCK_VIOLATION`, as a raw
        ///   OS error as well, rather than with [`io::ErrorKind::ResourceBusy`].
        ///
        /// Not to begin with, but like on Windows with [`Memory::new_ntfs`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new_ntfs();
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

        /// Configure whether `NUL`, in any directory and in any case, is the null
        /// device, which throws away what is written to it and has nothing in it
        /// to read. It is not after `\\?\`, or before a separator, where it is a
        /// name like any other. Otherwise it is always a name like any other.
        ///
        /// Not to begin with, but like on Windows with [`Memory::new_ntfs`].
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::Write;
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new_ntfs();
        /// fs.create_new(&w(r"C:\nul"))?.write_all(b"gone")?;
        /// assert!(fs.read_dir(&w(r"C:\"))?.next().is_none());
        ///
        /// fs.nul_device(false);
        /// fs.create_new(&w(r"C:\nul"))?.write_all(b"kept")?;
        /// let mut entries = fs.read_dir(&w(r"C:\"))?;
        /// assert_eq!(entries.next().unwrap()?.file_name(), w("nul"));
        /// assert!(entries.next().is_none());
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
        /// Not to begin with, but like on Windows with [`Memory::new_ntfs`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new_ntfs();
        /// fs.symlink(&w("dir"), &w(r"C:\link"))?;
        /// fs.create_dir_all(&w(r"C:\dir\sub"))?;
        /// let error = fs.metadata(&w(r"C:\link")).unwrap_err();
        /// assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        /// assert!(fs.metadata(&w(r"C:\link\sub"))?.is_dir());
        /// let error = fs.read_dir(&w(r"C:\link")).map(drop).unwrap_err();
        /// assert_eq!(error.kind(), std::io::ErrorKind::NotADirectory);
        ///
        /// fs.typed_links(false);
        /// assert!(fs.metadata(&w(r"C:\link"))?.is_dir());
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\nested\file"), b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\nested\file"))?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn put(&self, path: impl AsRef<Path>, data: &[u8]) -> io::Result<()> {
            let path = path.as_ref();
            self.inner.put(path, data)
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
        /// let fs = windows::Memory::new();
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
        /// let fs = windows::Memory::new();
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
        /// `after` more of them have been made. Opening a file with [`Memory::open`] or
        /// [`Memory::open_with`] is a read, also when it is opened to write to it, and so is each
        /// call to [`Read::read`] on a file opened that way, [`Memory::read_dir`] and
        /// [`Memory::read_link`]. Looking at metadata is not, so something that can't be read can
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
        /// let fs = windows::Memory::new();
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
        /// let fs = windows::Memory::new();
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

        /// Call `f` right before each change, with what is about to be done, which
        /// fails with the error that `f` returns if it does. This replaces what was
        /// previously set.
        ///
        /// It is called for what [`Memory::fail`] counts as a change and did not
        /// make fail, also if the change then turns out not to be possible, and it
        /// sees paths as they were given. It can make changes of its own, for which
        /// it is not called. Changes made on other threads meanwhile wait for it, so it
        /// can't wait for those.
        ///
        /// # Examples
        ///
        /// Refuse hard links, like where the user may not make them:
        ///
        /// ```
        /// use std::io;
        /// use terrarium::windows;
        ///
        /// const ERROR_INVALID_FUNCTION: i32 = 1;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        ///
        /// fs.before_change(|_, change| match change.name() {
        ///     "hard_link" => Err(io::Error::from_raw_os_error(ERROR_INVALID_FUNCTION)),
        ///     _ => Ok(()),
        /// });
        ///
        /// let error = fs.hard_link(&w(r"C:\file"), &w(r"C:\link")).unwrap_err();
        /// assert_eq!(error.raw_os_error(), Some(ERROR_INVALID_FUNCTION));
        /// fs.copy(&w(r"C:\file"), &w(r"C:\link"))?;
        /// # Ok::<(), std::io::Error>(())
        /// ```
        ///
        /// Take a name right before something is linked to it:
        ///
        /// ```
        /// use std::io::ErrorKind;
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        ///
        /// fs.before_change(|fs, change| match change.name() {
        ///     "hard_link" => fs.put(change.path(), b"taken"),
        ///     _ => Ok(()),
        /// });
        ///
        /// let error = fs.hard_link(&w(r"C:\file"), &w(r"C:\link")).unwrap_err();
        /// assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn before_change(
            &self,
            mut f: impl FnMut(&Self, &Operation<PathBuf>) -> io::Result<()> + Send + 'static,
        ) {
            self.inner.before_change(move |inner, kind| {
                let fs = Self {
                    inner: inner.clone(),
                };

                f(&fs, &Operation::new(kind))
            });
        }

        /// Have a directory be the root of another filesystem, like one that is mounted
        /// there. It is made if it is not there, and so is what it is in.
        ///
        /// Nothing can be moved, exchanged or hard linked between it and what is around
        /// it, which fails with [`io::ErrorKind::CrossesDevices`], and it can't be moved
        /// or removed itself, which fails with [`io::ErrorKind::ResourceBusy`].
        /// Drives are filesystems of their own as well.
        ///
        /// # Errors
        ///
        /// Returns an error with [`io::ErrorKind::DirectoryNotEmpty`] if there is
        /// something in the directory, and with [`io::ErrorKind::NotADirectory`] if it is
        /// not one.
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::ErrorKind;
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.add_filesystem(&w(r"C:\mnt"))?;
        ///
        /// let error = fs.rename(&w(r"C:\file"), &w(r"C:\mnt\file")).unwrap_err();
        /// assert_eq!(error.kind(), ErrorKind::CrossesDevices);
        ///
        /// fs.copy(&w(r"C:\file"), &w(r"C:\mnt\file"))?;
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn add_filesystem(&self, path: impl AsRef<Path>) -> io::Result<()> {
            self.inner.add_filesystem(path.as_ref())
        }

        /// Every file that has been opened to be read since the last time.
        ///
        /// Each time that one is opened is kept until this takes it, which is
        /// something to call now and then where many are.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.open(&w(r"C:\file"))?;
        /// assert_eq!(fs.opened(), [windows::Path::new(&w(r"C:\file"))]);
        /// assert!(fs.opened().is_empty());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn opened(&self) -> Vec<PathBuf> {
            self.inner.opened()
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
        /// let fs = windows::Memory::new();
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
        /// let fs = windows::Memory::new();
        /// assert_eq!(fs.current_dir(), windows::Path::new(&w(r"C:\")));
        /// ```
        #[must_use]
        pub fn current_dir(&self) -> PathBuf {
            self.inner.current_dir()
        }

        /// The current directory of a drive, by its letter in upper case.
        pub(crate) fn current_dir_of(&self, drive: u8) -> io::Result<PathBuf> {
            self.inner.current_dir_of(drive)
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\dir\file"), b"hello")?;
        /// fs.set_current_dir(&w(r"C:\dir"))?;
        /// assert_eq!(fs.metadata(&w(r"file"))?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_current_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
            let path = path.as_ref();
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
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
        /// assert!(fs.metadata(&w(r"C:\link"))?.is_file());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<windows::Metadata> {
            let path = path.as_ref();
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
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
        /// assert!(fs.symlink_metadata(&w(r"C:\link"))?.is_symlink());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<windows::Metadata> {
            let path = path.as_ref();
            self.inner
                .symlink_metadata(path)
                .map(windows::Metadata::from)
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\Dir\README.txt"), b"hello")?;
        /// assert_eq!(fs.file_name(&w(r"C:\dir\readme.TXT"))?, w("README.txt"));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn file_name(&self, path: impl AsRef<Path>) -> io::Result<Vec<u16>> {
            let path = path.as_ref();
            self.inner.file_name(path)
        }

        /// Where a symbolic link leads, as it was made, other than that what does not
        /// start from where the link is was made whole then.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or if
        /// it is not a symbolic link: [`io::ErrorKind::InvalidInput`], or what
        /// Windows gives if that is turned on with [`Memory::native_errors`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.symlink(&w(r"target"), &w(r"C:\link"))?;
        /// assert_eq!(fs.read_link(&w(r"C:\link"))?, windows::Path::new(&w(r"target")));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn read_link(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
            let path = path.as_ref();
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
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\dir\file"), b"hello")?;
        /// fs.symlink(&w(r"dir"), &w(r"C:\link"))?;
        /// assert_eq!(fs.canonicalize(&w(r"C:\link\file"))?, windows::Path::new(&w(r"\\?\C:\dir\file")));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
            let path = path.as_ref();
            self.inner.canonicalize(path)
        }

        /// A path from the root of what it is on, like [`std::path::absolute`] on
        /// Windows, which goes by what the path says and the current directory rather
        /// than by what is there. So symbolic links stay in it, while `..` takes away
        /// the name before it. A path that starts with `\\?\` is given as it is.
        ///
        /// # Errors
        ///
        /// With [`io::ErrorKind::InvalidInput`] if it is not a path at all, like an
        /// empty one.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.create_dir_all(&w(r"C:\dir"))?;
        /// fs.set_current_dir(&w(r"C:\dir"))?;
        /// assert_eq!(fs.absolute(&w(r"C:link\..\file"))?, windows::Path::new(&w(r"C:\dir\file")));
        /// assert_eq!(fs.absolute(&w(r"\file"))?, windows::Path::new(&w(r"C:\file")));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn absolute(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
            self.inner.absolute(path.as_ref())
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\dir\file"), b"hello")?;
        /// fs.create_dir_all(&w(r"C:\dir\sub"))?;
        /// let entries = fs.read_dir(&w(r"C:\dir"))?;
        /// let entries: Vec<_> = entries.map(|entry| entry.map(|entry| (entry.file_name().to_vec(), entry.file_type().unwrap().is_dir()))).collect::<std::io::Result<_>>()?;
        /// assert_eq!(entries, [(w(r"file"), false), (w(r"sub"), true)]);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<windows::ReadDir> {
            let path = path.as_ref();
            let entries = self.inner.read_dir(path)?;
            Ok(crate::windows::read_dir::erase(
                path,
                entries,
                self.clone().into(),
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
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.create_dir_all(&w(r"C:\a\b"))?;
        /// assert!(fs.metadata(&w(r"C:\a\b"))?.is_dir());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
            Dispatch::create_dir_all(self, path.as_ref())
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
        /// let fs = windows::Memory::new();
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

        /// Create a directory by itself, which is what directories are made
        /// along with those that lead to them by.
        pub(crate) fn create_dir(&self, path: &Path) -> io::Result<()> {
            self.inner.create_dir(path)
        }

        /// Set whether what is at a path can only be read, like
        /// [`std::fs::set_permissions`] on Windows. A symbolic link is not
        /// followed, so this is about the link itself.
        ///
        /// A file that can only be read can't be opened to write to it, be
        /// locked, or be replaced by renaming something over it. It can still
        /// be renamed, linked and removed, and what has it open already can
        /// still write to it. A directory that can only be read, or a link to
        /// one, can't be removed by [`Self::remove_dir`], but is by
        /// [`Self::remove_dir_all`], and is otherwise like any other.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::ErrorKind;
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.put(&w(r"C:\other"), b"other")?;
        /// let mut permissions = fs.metadata(&w(r"C:\file"))?.permissions();
        /// permissions.set_readonly(true);
        /// fs.set_permissions(&w(r"C:\file"), permissions)?;
        ///
        /// let error = fs.rename(&w(r"C:\other"), &w(r"C:\file")).unwrap_err();
        /// assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        /// fs.remove_file(&w(r"C:\file"))?;
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_permissions(
            &self,
            path: impl AsRef<Path>,
            permissions: windows::Permissions,
        ) -> io::Result<()> {
            let path = path.as_ref();
            self.inner.set_only_read(path, permissions.readonly())
        }

        /// Set whether something has the attribute for what is hidden, like
        /// `attrib +h` does, which [`windows::Metadata::file_attributes`] and
        /// [`windows::DirEntry::file_attributes`] show. A symbolic link is not
        /// followed, so this is about the link itself. Nothing is done differently
        /// with what is hidden, so this is for testing what looks at it.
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
        /// const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.set_hidden(&w(r"C:\file"), true)?;
        /// fs.rename(&w(r"C:\file"), &w(r"C:\other"))?;
        /// let attributes = fs.metadata(&w(r"C:\other"))?.file_attributes();
        /// assert_ne!(attributes & FILE_ATTRIBUTE_HIDDEN, 0);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_hidden(&self, path: impl AsRef<Path>, hidden: bool) -> io::Result<()> {
            self.inner.set_hidden(path.as_ref(), hidden)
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
        /// use std::time::Duration;
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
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
        pub fn set_times(
            &self,
            path: impl AsRef<Path>,
            times: windows::FileTimes,
        ) -> io::Result<()> {
            let path = path.as_ref();
            self.inner.set_times(path, times.try_into()?, true)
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
        /// use std::time::Duration;
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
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
            self.inner.set_times(path, times.try_into()?, false)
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// let mut data = String::new();
        /// fs.open(&w(r"C:\file"))?.read_to_string(&mut data)?;
        /// assert_eq!(data, "hello");
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
            let path = path.as_ref();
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\log"), b"one\n")?;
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
        /// let fs = windows::Memory::new();
        /// fs.create_new(&w(r"C:\file"))?.write_all(b"hello")?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.len(), 5);
        /// assert!(fs.create_new(&w(r"C:\file")).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_new(&self, path: impl AsRef<Path>) -> io::Result<File> {
            let path = path.as_ref();
            self.inner.create_new(path)
        }

        /// Rename something over a file, also if that can only be read.
        pub(crate) fn replace(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.replace(from, to)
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.symlink(&w(r"file"), &w(r"C:\link"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\link"))?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn symlink(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
            let target = target.as_ref();
            let path = path.as_ref();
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.hard_link(&w(r"C:\file"), &w(r"C:\other"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\file"))?.id(), fs.metadata(&w(r"C:\other"))?.id());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn hard_link(
            &self,
            original: impl AsRef<Path>,
            path: impl AsRef<Path>,
        ) -> io::Result<()> {
            let original = original.as_ref();
            let path = path.as_ref();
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.copy(&w(r"C:\file"), &w(r"C:\copy"))?;
        /// assert_ne!(fs.metadata(&w(r"C:\file"))?.id(), fs.metadata(&w(r"C:\copy"))?.id());
        /// assert_eq!(fs.metadata(&w(r"C:\copy"))?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn copy(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
            let from = from.as_ref();
            let to = to.as_ref();
            self.inner.copy(from, to)
        }

        /// Move what is at `from` to `to`, replacing what is there unless that is a
        /// directory or a link to one. A directory can't be moved into itself.
        /// [`Self::rename_new`] replaces nothing.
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
        /// fs.put(&w(r"C:\a"), b"one")?;
        /// fs.put(&w(r"C:\b"), b"two")?;
        /// fs.rename(&w(r"C:\a"), &w(r"C:\b"))?;
        /// let mut entries = fs.read_dir(&w(r"C:\"))?;
        /// assert_eq!(entries.next().unwrap()?.file_name(), w("b"));
        /// assert!(entries.next().is_none());
        /// assert_eq!(fs.metadata(&w(r"C:\b"))?.len(), 3);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
            let from = from.as_ref();
            let to = to.as_ref();
            self.inner.rename(from, to)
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
        /// it is an empty directory or a symbolic link that leads nowhere, and
        /// [`io::ErrorKind::NotFound`] if nothing is at `from`. It can fail for
        /// other reasons as well.
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::ErrorKind;
        /// use terrarium::windows;
        ///
        /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\a"), b"one")?;
        /// fs.put(&w(r"C:\b"), b"longer")?;
        /// let error = fs.rename_new(&w(r"C:\a"), &w(r"C:\b")).unwrap_err();
        /// assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        /// fs.rename_new(&w(r"C:\a"), &w(r"C:\c"))?;
        /// assert_eq!(fs.metadata(&w(r"C:\c"))?.len(), 3);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn rename_new(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
            let from = from.as_ref();
            let to = to.as_ref();
            self.inner.rename_new(from, to)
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\a"), b"a")?;
        /// fs.put(&w(r"C:\b"), b"bb")?;
        /// let error = fs.exchange(&w(r"C:\a"), &w(r"C:\b")).unwrap_err();
        /// assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn exchange(&self, a: impl AsRef<Path>, b: impl AsRef<Path>) -> io::Result<()> {
            let a = a.as_ref();
            let b = b.as_ref();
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\file"), b"hello")?;
        /// fs.remove_file(&w(r"C:\file"))?;
        /// assert!(fs.metadata(&w(r"C:\file")).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
            let path = path.as_ref();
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
        /// let fs = windows::Memory::new();
        /// fs.create_dir_all(&w(r"C:\dir"))?;
        /// fs.remove_dir(&w(r"C:\dir"))?;
        /// assert!(fs.metadata(&w(r"C:\dir")).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
            let path = path.as_ref();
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
        /// let fs = windows::Memory::new();
        /// fs.put(&w(r"C:\dir\sub\file"), b"hello")?;
        /// fs.remove_dir_all(&w(r"C:\dir"))?;
        /// assert!(fs.read_dir(&w(r"C:\"))?.next().is_none());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
            Dispatch::remove_dir_all(self, path.as_ref())
        }

        /// Lock a file, which is made if it is not there, unless it is locked already.
        /// The lock is held until what is returned is dropped. Until then nothing can
        /// read or write what is in the file, or replace it by moving something over
        /// it, like on Windows.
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
        /// let lock = fs.try_lock(&w(r"C:\lock"))?;
        /// assert!(lock.is_some());
        /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_none());
        /// drop(lock);
        /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_some());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn try_lock(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
            let path = path.as_ref();
            self.inner.try_lock(path)
        }

        /// Lock a file, which is made if it is not there, waiting until nothing else
        /// holds it. The lock is held until what is returned is dropped. Until then
        /// nothing can read or write what is in the file, or replace it by moving
        /// something over it, like on Windows.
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
        /// let lock = fs.lock(&w(r"C:\lock"))?;
        /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_none());
        /// drop(lock);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn lock(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
            let path = path.as_ref();
            self.inner.lock(path)
        }

        /// Share a lock on a file, which is made if it is not there, unless something
        /// holds it with [`Self::lock`]. Any number can share it at once, and
        /// [`Self::lock`] waits for all of them.
        ///
        /// Until then what is in the file can be read, but not written or replaced by
        /// moving something over it, like on Windows.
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
        /// let one = fs.try_lock_shared(&w(r"C:\lock"))?;
        /// let two = fs.try_lock_shared(&w(r"C:\lock"))?;
        /// assert!(one.is_some() && two.is_some());
        /// assert!(fs.try_lock(&w(r"C:\lock"))?.is_none());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn try_lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
            let path = path.as_ref();
            self.inner.try_lock_shared(path)
        }

        /// Share a lock on a file, which is made if it is not there, waiting until
        /// nothing holds it with [`Self::lock`]. Any number can share it at once, and
        /// [`Self::lock`] waits for all of them.
        ///
        /// Until then what is in the file can be read, but not written or replaced by
        /// moving something over it, like on Windows.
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
            self.inner.lock_shared(path)
        }
    }

    impl Memory {
        /// What it does the way Windows does it.
        pub(crate) fn current_rules(&self) -> super::Rules {
            self.inner.current_rules()
        }

        /// Whether something is a symbolic link to a directory, see
        /// [`windows::Filesystem::is_symlink_dir`].
        ///
        /// [`windows::Filesystem::is_symlink_dir`]: crate::windows::Filesystem::is_symlink_dir
        pub(crate) fn is_dir_link(&self, path: &Path) -> io::Result<bool> {
            self.inner.is_dir_link(path)
        }

        /// Make a link that is to a directory or not, see
        /// [`windows::Filesystem::symlink_dir`].
        ///
        /// [`windows::Filesystem::symlink_dir`]: crate::windows::Filesystem::symlink_dir
        pub(crate) fn symlink_as(&self, target: &Path, path: &Path, dir: bool) -> io::Result<()> {
            self.inner.symlink_as(target, path, dir)
        }
    }
}
