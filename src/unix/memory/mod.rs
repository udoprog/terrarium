//! The filesystem in memory that behaves like one on Unix, see
//! [`Memory`].

#[cfg(feature = "memory")]
pub(crate) mod mount;
mod rules;
#[cfg(feature = "memory")]
mod settings;
mod upper;

pub use self::rules::CaseFolding;
pub(crate) use self::rules::Rules;
#[cfg(feature = "memory")]
pub use self::rules::TrailingSeparators;
#[cfg(feature = "memory")]
pub use self::settings::QuotaConfig;
pub(crate) use self::upper::Upper;
#[cfg(feature = "staged")]
pub(crate) use self::upper::{Dir, Node, Overlay, Slot};

#[cfg(feature = "memory")]
pub use self::public::Memory;

#[cfg(feature = "memory")]
mod public {
    use std::io;

    use alloc::vec::Vec;

    use crate::Capabilities;
    use crate::metadata::Owner;
    use crate::unix;
    use crate::unix::filesystem::Dispatch;
    use crate::unix::{CaseFolding, DiskQuota, QuotaConfig, StatFs, StatVfs, TrailingSeparators};
    use crate::unix::{Path, PathBuf};
    use crate::{Clock, File, Lock, Operation};

    use super::Upper;

    /// A filesystem which only exists in memory, and behaves like one on Unix
    /// on every platform. Paths are bytes, there is one root, and symbolic
    /// links are followed when going up through them.
    ///
    /// To begin with it behaves like Linux does, which can be changed where
    /// platforms differ, like with [`Memory::case_sensitive`].
    /// [`Memory::new_apfs`] behaves like APFS on macOS instead.
    ///
    /// Clones refer to the same filesystem. Open files read the current
    /// contents of the shared underlying file. [`Memory`] is this one on
    /// Unix, with paths.
    ///
    /// Times come from its [`Clock`], which to begin with goes by the time of
    /// the system. Every change gets a time later than the one before it, by a
    /// nanosecond if need be. Writing to a file moves when it was modified, and
    /// changing anything about it, such as its permission bits or names, moves
    /// when it was changed. A directory's times both move whenever something in it
    /// gets or loses a name. Give it a [`Clock::manual`] or a [`Clock::frozen`]
    /// with [`Memory::set_clock`] to have time move only when a test moves it.
    /// What is in a virtual mount has [times of its own](crate::unix::ProcFs#times).
    ///
    /// [`Memory`]: crate::Memory
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.put(b"/dir/file", b"hello")?;
    /// fs.symlink(b"dir", b"/link")?;
    ///
    /// let mut data = String::new();
    /// fs.open(b"/link/file")?.read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[derive(Clone, Default)]
    pub struct Memory {
        inner: Upper,
    }

    impl crate::unix::filesystem::sealed::Sealed for Memory {
        fn rules(&self) -> terrarium_core::backend::unix::Rules {
            self.inner.rules().into()
        }

        fn now(&self) -> crate::unix::SystemTime {
            self.inner.clock().now()
        }
    }

    impl Memory {
        /// Construct a filesystem with nothing in it but its root.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// assert!(fs.read_dir(b"/")?.next().is_none());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// Where it gets the time from, which is the same clock that it was given
        /// with [`Self::set_clock`], or a [system](Clock::system) one.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        /// use std::time::Duration;
        /// use terrarium::Clock;
        ///
        /// let fs = unix::Memory::new();
        /// fs.set_clock(Clock::frozen());
        /// fs.clock().advance(Duration::from_secs(1))?;
        /// fs.put(b"/file", b"hello")?;
        /// assert_eq!(fs.metadata(b"/file")?.modified(), unix::SystemTime::from_secs(1));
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
        /// use terrarium::unix;
        /// use terrarium::Clock;
        ///
        /// let clock = Clock::frozen();
        /// let fs = unix::Memory::new();
        /// fs.set_clock(clock.clone());
        /// fs.put(b"/file", b"hello")?;
        /// assert_eq!(fs.metadata(b"/file")?.modified(), unix::SystemTime::UNIX_EPOCH);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_clock(&self, clock: Clock) {
            self.inner.set_clock(clock);
        }

        /// Configure whether names that differ only by case are different ones.
        ///
        /// To begin with they are different, like on the filesystems that are usually
        /// used on Unix. In what [`Memory::add_procfs`] and [`Memory::add_sysfs`]
        /// mount they always are.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.case_sensitive(false);
        /// fs.put(b"/File", b"hello")?;
        /// assert_eq!(fs.metadata(b"/file")?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn case_sensitive(&self, yes: bool) {
            self.inner.set_rules(|rules| rules.case_sensitive = yes);
        }

        /// Construct a filesystem with nothing in it but its root, which
        /// behaves like APFS on macOS, where that differs from Linux:
        /// names that differ only by case are the same name by
        /// [`CaseFolding::Full`], what is renamed over something keeps its
        /// name ([`Memory::keep_replaced_case`]), directories are not removed
        /// as files ([`Memory::deny_unlinking_dirs`]), `.` and `..` are not
        /// renamed ([`Memory::reject_renaming_dots`]), paths that end with
        /// separators are treated like [`TrailingSeparators::MacOs`], and when
        /// something was created can be set ([`Memory::set_created`]). Each
        /// can be changed after.
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::ErrorKind;
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new_apfs();
        /// fs.put("/ß".as_bytes(), b"hello")?;
        /// assert_eq!(fs.metadata(b"/SS")?.len(), 5);
        /// fs.create_dir_all(b"/dir")?;
        /// let e = fs.remove_file(b"/dir").unwrap_err();
        /// assert_eq!(e.kind(), ErrorKind::PermissionDenied);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        #[must_use]
        pub fn new_apfs() -> Self {
            let fs = Self::new();
            fs.inner.set_rules(|rules| *rules = super::Rules::APFS);
            fs
        }

        /// Configure how names are compared where names that differ only by
        /// case are the same name, see [`Memory::case_sensitive`].
        ///
        /// To begin with it is [`CaseFolding::Lowercase`].
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.case_sensitive(false);
        /// fs.put("/ß".as_bytes(), b"hello")?;
        /// assert!(fs.metadata(b"/SS").is_err());
        ///
        /// fs.case_folding(unix::CaseFolding::Full);
        /// assert_eq!(fs.metadata(b"/SS")?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn case_folding(&self, folding: CaseFolding) {
            self.inner.set_rules(|rules| rules.case_folding = folding);
        }

        /// Configure whether what is renamed over something, by a name that
        /// only differs by case from what it replaces, gets the name of what
        /// it replaces, like on APFS.
        ///
        /// To begin with it gets the name that it is given, which only
        /// differs where case does not matter.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.case_sensitive(false);
        /// fs.keep_replaced_case(true);
        /// fs.put(b"/from", b"a")?;
        /// fs.put(b"/To", b"b")?;
        /// fs.rename(b"/from", b"/to")?;
        /// let mut entries = fs.read_dir(b"/")?;
        /// assert_eq!(entries.next().unwrap()?.file_name(), b"To");
        /// assert!(entries.next().is_none());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn keep_replaced_case(&self, yes: bool) {
            self.inner.set_rules(|rules| rules.keep_replaced_case = yes);
        }

        /// Configure whether removing a directory as if it is a file, which
        /// includes `.` and `..`, fails with
        /// [`ErrorKind::PermissionDenied`] like on macOS, rather than with
        /// [`ErrorKind::IsADirectory`] like on Linux.
        ///
        /// To begin with it is like on Linux.
        ///
        /// [`ErrorKind::PermissionDenied`]: std::io::ErrorKind::PermissionDenied
        /// [`ErrorKind::IsADirectory`]: std::io::ErrorKind::IsADirectory
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::ErrorKind;
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.create_dir_all(b"/dir")?;
        /// let e = fs.remove_file(b"/dir").unwrap_err();
        /// assert_eq!(e.kind(), ErrorKind::IsADirectory);
        ///
        /// fs.deny_unlinking_dirs(true);
        /// let e = fs.remove_file(b"/dir").unwrap_err();
        /// assert_eq!(e.kind(), ErrorKind::PermissionDenied);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn deny_unlinking_dirs(&self, yes: bool) {
            self.inner
                .set_rules(|rules| rules.deny_unlinking_dirs = yes);
        }

        /// Configure whether renaming `.` or `..`, or renaming something to
        /// them, fails with [`ErrorKind::InvalidInput`] like on macOS, rather
        /// than with [`ErrorKind::ResourceBusy`] like on Linux.
        ///
        /// To begin with it is like on Linux.
        ///
        /// [`ErrorKind::InvalidInput`]: std::io::ErrorKind::InvalidInput
        /// [`ErrorKind::ResourceBusy`]: std::io::ErrorKind::ResourceBusy
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::ErrorKind;
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.create_dir_all(b"/dir")?;
        /// let e = fs.rename(b"/dir/.", b"/other").unwrap_err();
        /// assert_eq!(e.kind(), ErrorKind::ResourceBusy);
        ///
        /// fs.reject_renaming_dots(true);
        /// let e = fs.rename(b"/dir/.", b"/other").unwrap_err();
        /// assert_eq!(e.kind(), ErrorKind::InvalidInput);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn reject_renaming_dots(&self, yes: bool) {
            self.inner
                .set_rules(|rules| rules.reject_renaming_dots = yes);
        }

        /// Configure how paths that end with separators are treated.
        ///
        /// To begin with it is [`TrailingSeparators::Linux`].
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::ErrorKind;
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.create_dir_all(b"/dir")?;
        /// fs.symlink(b"dir", b"/link")?;
        /// let e = fs.remove_dir(b"/link/").unwrap_err();
        /// assert_eq!(e.kind(), ErrorKind::NotADirectory);
        ///
        /// fs.trailing_separators(unix::TrailingSeparators::MacOs);
        /// fs.remove_dir(b"/link/")?;
        /// assert!(fs.metadata(b"/dir").is_err());
        /// assert!(fs.symlink_metadata(b"/link").is_ok());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn trailing_separators(&self, separators: TrailingSeparators) {
            self.inner
                .set_rules(|rules| rules.trailing_separators = separators);
        }

        /// Configure whether when something was created can be set with
        /// [`Memory::set_times`], which it can on macOS but not on Linux.
        ///
        /// To begin with it can't, like on Linux, where that is
        /// [`ErrorKind::Unsupported`].
        ///
        /// [`ErrorKind::Unsupported`]: std::io::ErrorKind::Unsupported
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::ErrorKind;
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// let times = unix::FileTimes::new().set_created(unix::SystemTime::UNIX_EPOCH);
        /// let e = fs.set_times(b"/file", times).unwrap_err();
        /// assert_eq!(e.kind(), ErrorKind::Unsupported);
        ///
        /// fs.set_created(true);
        /// fs.set_times(b"/file", times)?;
        /// assert_eq!(fs.metadata(b"/file")?.created(), Some(unix::SystemTime::UNIX_EPOCH));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_created(&self, yes: bool) {
            self.inner.set_rules(|rules| rules.set_created = yes);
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/nested/file", b"hello")?;
        /// assert_eq!(fs.metadata(b"/nested/file")?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn put(&self, path: impl AsRef<Path>, data: &[u8]) -> io::Result<()> {
            let path = path.as_ref();
            self.inner.put(path, data)
        }

        /// Give a file capabilities in place of those that it has, like
        /// `setcap` does, for testing what looks at them.
        ///
        /// # Errors
        ///
        /// With [`io::ErrorKind::NotFound`] if nothing is there. It can fail for
        /// other reasons as well.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::{Capabilities, unix};
        ///
        /// let fs = unix::Memory::new();
        /// let raw = Capabilities::parse(["net_raw"]).unwrap();
        /// fs.put(b"/program", b"binary")?;
        /// fs.set_capabilities(b"/program", raw)?;
        /// assert_eq!(fs.capabilities(b"/program")?, raw);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_capabilities(
            &self,
            path: impl AsRef<Path>,
            capabilities: Capabilities,
        ) -> io::Result<()> {
            let path = path.as_ref();
            self.inner.set_capabilities(path, capabilities)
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.create_dir_all(b"/dir")?;
        /// fs.set_owner(b"/dir", 1000, 100)?;
        /// let metadata = fs.metadata(b"/dir")?;
        /// assert_eq!((metadata.uid(), metadata.gid()), (1000, 100));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_owner(&self, path: impl AsRef<Path>, uid: u32, gid: u32) -> io::Result<()> {
            let path = path.as_ref();
            self.inner.set_owner(path, Owner { uid, gid })
        }

        /// Set how many bytes there are on the filesystem that a path is on, which is
        /// what [`Memory::statvfs`] says, rounded down to whole blocks. Each one that
        /// is added with [`Memory::add_filesystem`] has its own.
        ///
        /// To begin with it is 1 TiB. Nothing fails if there is more on it than that,
        /// for which there is [`Memory::fail`].
        ///
        /// # Errors
        ///
        /// With [`io::ErrorKind::NotFound`] if nothing is there, and
        /// [`io::ErrorKind::PermissionDenied`] in a virtual mount. It can fail for
        /// other reasons as well.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.set_capacity(b"/", 8192)?;
        /// fs.put(b"/file", b"hello")?;
        ///
        /// let stat = fs.statvfs(b"/")?;
        /// assert_eq!((stat.blocks(), stat.blocks_free()), (2, 1));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_capacity(&self, path: impl AsRef<Path>, bytes: u64) -> io::Result<()> {
            self.inner.set_capacity(path.as_ref(), bytes)
        }

        /// Set how many of the bytes that are free on the filesystem that a path is on
        /// only the superuser can use, which is how much less [`blocks_available`] is than
        /// [`blocks_free`], rounded up to whole blocks. To begin with there are none.
        ///
        /// [`blocks_available`]: StatVfs::blocks_available
        /// [`blocks_free`]: StatVfs::blocks_free
        ///
        /// # Errors
        ///
        /// With [`io::ErrorKind::NotFound`] if nothing is there, and
        /// [`io::ErrorKind::PermissionDenied`] in a virtual mount. It can fail for
        /// other reasons as well.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.set_capacity(b"/", 40960)?;
        /// fs.set_reserved(b"/", 8192)?;
        ///
        /// let stat = fs.statvfs(b"/")?;
        /// assert_eq!((stat.blocks_free(), stat.blocks_available()), (10, 8));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_reserved(&self, path: impl AsRef<Path>, bytes: u64) -> io::Result<()> {
            self.inner.set_reserved(path.as_ref(), bytes)
        }

        /// Set what type of filesystem a path is on, which is the [`fs_type`] that
        /// [`Memory::statfs`] gives. To begin with it is that of tmpfs, `0x01021994`.
        ///
        /// [`fs_type`]: StatFs::fs_type
        ///
        /// # Errors
        ///
        /// With [`io::ErrorKind::NotFound`] if nothing is there, and
        /// [`io::ErrorKind::PermissionDenied`] in a virtual mount. It can fail for
        /// other reasons as well.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// const TMPFS_MAGIC: u64 = 0x0102_1994;
        /// const EXT4_SUPER_MAGIC: u64 = 0xef53;
        ///
        /// let fs = unix::Memory::new();
        /// fs.add_filesystem(b"/tmp")?;
        /// fs.set_fs_type(b"/", EXT4_SUPER_MAGIC)?;
        /// assert_eq!(fs.statfs(b"/")?.fs_type(), EXT4_SUPER_MAGIC);
        /// assert_eq!(fs.statfs(b"/tmp")?.fs_type(), TMPFS_MAGIC);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_fs_type(&self, path: impl AsRef<Path>, fs_type: u64) -> io::Result<()> {
            self.inner.set_fs_type(path.as_ref(), fs_type)
        }

        /// Give a user a quota on the filesystem that a path is on, in place of the one
        /// that it has. To begin with nobody has any.
        ///
        /// # Errors
        ///
        /// With [`io::ErrorKind::NotFound`] if nothing is there, and
        /// [`io::ErrorKind::PermissionDenied`] in a virtual mount. It can fail for
        /// other reasons as well.
        ///
        /// # Examples
        ///
        /// ```
        /// use std::num::NonZero;
        ///
        /// use terrarium::unix::{self, QuotaConfig};
        ///
        /// let fs = unix::Memory::new();
        /// fs.set_user_quota(b"/", 1000, QuotaConfig::new().with_hard_limit(NonZero::new(1 << 20)))?;
        /// assert_eq!(fs.user_quota(b"/", 1000)?.hard_limit(), NonZero::new(1 << 20));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_user_quota(
            &self,
            path: impl AsRef<Path>,
            uid: u32,
            quota: QuotaConfig,
        ) -> io::Result<()> {
            self.inner.set_user_quota(path.as_ref(), uid, Some(quota))
        }

        /// Take away the quota that a user has on the filesystem that a path is on, if
        /// it has any.
        ///
        /// # Errors
        ///
        /// With [`io::ErrorKind::NotFound`] if nothing is there, and
        /// [`io::ErrorKind::PermissionDenied`] in a virtual mount. It can fail for
        /// other reasons as well.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix::{self, QuotaConfig};
        ///
        /// let fs = unix::Memory::new();
        /// fs.set_user_quota(b"/", 1000, QuotaConfig::new())?;
        /// fs.clear_user_quota(b"/", 1000)?;
        /// assert!(fs.user_quota(b"/", 1000).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn clear_user_quota(&self, path: impl AsRef<Path>, uid: u32) -> io::Result<()> {
            self.inner.set_user_quota(path.as_ref(), uid, None)
        }

        /// Whether making hard links and exchanging things fails, like on a filesystem
        /// that does not know of such things.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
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
        /// use terrarium::unix;
        ///
        /// const EPERM: i32 = 1;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        ///
        /// fs.before_change(|_, change| match change.name() {
        ///     "hard_link" => Err(io::Error::from_raw_os_error(EPERM)),
        ///     _ => Ok(()),
        /// });
        ///
        /// let error = fs.hard_link(b"/file", b"/link").unwrap_err();
        /// assert_eq!(error.raw_os_error(), Some(EPERM));
        /// fs.copy(b"/file", b"/link")?;
        /// # Ok::<(), std::io::Error>(())
        /// ```
        ///
        /// Take a name right before something is linked to it:
        ///
        /// ```
        /// use std::io::ErrorKind;
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        ///
        /// fs.before_change(|fs, change| match change.name() {
        ///     "hard_link" => fs.put(change.path(), b"taken"),
        ///     _ => Ok(()),
        /// });
        ///
        /// let error = fs.hard_link(b"/file", b"/link").unwrap_err();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.add_filesystem(b"/mnt")?;
        ///
        /// let error = fs.rename(b"/file", b"/mnt/file").unwrap_err();
        /// assert_eq!(error.kind(), ErrorKind::CrossesDevices);
        ///
        /// fs.copy(b"/file", b"/mnt/file")?;
        /// assert_ne!(fs.metadata(b"/file")?.dev(), fs.metadata(b"/mnt/file")?.dev());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn add_filesystem(&self, path: impl AsRef<Path>) -> io::Result<()> {
            self.inner.add_filesystem(path.as_ref())
        }

        /// Mount a structured virtual procfs at `path`, creating it and any
        /// missing parent directories.
        ///
        /// Returns a cloneable [`ProcFs`](crate::unix::ProcFs) handle whose
        /// structured state is what the files, directories and symbolic links in
        /// it are made from. It is empty until something is added through the
        /// handle, and read-only through the filesystem.
        ///
        /// # Errors
        ///
        /// Returns [`io::ErrorKind::DirectoryNotEmpty`] if the directory is not
        /// empty, [`io::ErrorKind::NotADirectory`] if a non-directory exists at
        /// `path`, [`io::ErrorKind::ResourceBusy`] if `path` is `/` or already a
        /// mountpoint, or [`io::ErrorKind::PermissionDenied`] if `path` lies
        /// inside an existing virtual mount.
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::Read;
        /// use terrarium::unix::{self, Process};
        ///
        /// let fs = unix::Memory::new();
        /// let procfs = fs.add_procfs(b"/proc")?;
        /// procfs.insert_process(10, Process::new().with_parent_pid(1).with_args(["/bin/sh"]))?;
        /// procfs.set_current_pid(10)?;
        ///
        /// let mut stat = String::new();
        /// fs.open(b"/proc/self/stat")?.read_to_string(&mut stat)?;
        /// assert!(stat.starts_with("10 (sh) S 1 10 "));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn add_procfs(&self, path: impl AsRef<Path>) -> io::Result<unix::ProcFs> {
            self.inner.add_procfs(path.as_ref())
        }

        /// Mount a structured virtual sysfs at `path`, creating it and any
        /// missing parent directories.
        ///
        /// Returns a cloneable [`SysFs`](crate::unix::SysFs) handle whose CPU
        /// topology and cgroup v2 state are what the files and directories in it
        /// are made from. It is empty until something is added through the
        /// handle, and read-only through the filesystem.
        ///
        /// # Errors
        ///
        /// Returns [`io::ErrorKind::DirectoryNotEmpty`] if the directory is not
        /// empty, [`io::ErrorKind::NotADirectory`] if a non-directory exists at
        /// `path`, [`io::ErrorKind::ResourceBusy`] if `path` is `/` or already a
        /// mountpoint, or [`io::ErrorKind::PermissionDenied`] if `path` lies
        /// inside an existing virtual mount.
        ///
        /// # Examples
        ///
        /// ```
        /// use std::io::Read;
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// let sysfs = fs.add_sysfs(b"/sys")?;
        /// sysfs.set_online_cpus(&[0, 1, 2, 3])?;
        ///
        /// let mut cpus = String::new();
        /// fs.open(b"/sys/devices/system/cpu/online")?.read_to_string(&mut cpus)?;
        /// assert_eq!(cpus, "0-3\n");
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn add_sysfs(&self, path: impl AsRef<Path>) -> io::Result<unix::SysFs> {
            self.inner.add_sysfs(path.as_ref())
        }

        /// Every file that has been opened to be read since the last time.
        ///
        /// Each time that one is opened is kept until this takes it, which is
        /// something to call now and then where many are.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.open(b"/file")?;
        /// assert_eq!(fs.opened(), [unix::Path::new("/file")]);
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// assert_eq!(fs.current_dir(), unix::Path::new("/"));
        /// ```
        #[must_use]
        pub fn current_dir(&self) -> PathBuf {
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/dir/file", b"hello")?;
        /// fs.set_current_dir(b"/dir")?;
        /// assert_eq!(fs.metadata(b"file")?.len(), 5);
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.symlink(b"file", b"/link")?;
        /// assert!(fs.metadata(b"/link")?.is_file());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<unix::Metadata> {
            let path = path.as_ref();
            self.inner.metadata(path).map(unix::Metadata::from)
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.symlink(b"file", b"/link")?;
        /// assert!(fs.symlink_metadata(b"/link")?.is_symlink());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<unix::Metadata> {
            let path = path.as_ref();
            self.inner.symlink_metadata(path).map(unix::Metadata::from)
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.symlink(b"file", b"/link")?;
        /// assert!(fs.is_file(b"/link"));
        /// assert!(!fs.is_file(b"/missing"));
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.create_dir_all(b"/dir")?;
        /// assert!(fs.is_dir(b"/dir"));
        /// assert!(!fs.is_dir(b"/file"));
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.symlink(b"missing", b"/link")?;
        /// assert!(fs.is_symlink(b"/link"));
        /// assert!(!fs.is_symlink(b"/file"));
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.symlink(b"missing", b"/link")?;
        /// assert!(fs.exists(b"/file"));
        /// assert!(!fs.exists(b"/link"));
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// assert!(fs.try_exists(b"/file")?);
        /// assert!(!fs.try_exists(b"/missing")?);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn try_exists(&self, path: impl AsRef<Path>) -> io::Result<bool> {
            crate::metadata::found(self.metadata(path))
        }

        /// What the last name of a path is called in the directory that it is
        /// in, which can differ by case from how `path` writes it if case is
        /// ignored, see [`Memory::case_sensitive`]. It is not followed if it
        /// is a symbolic link.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or
        /// with [`io::ErrorKind::InvalidInput`] if the path does not end in a
        /// name.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.case_sensitive(false);
        /// fs.put(b"/Dir/README.txt", b"hello")?;
        /// assert_eq!(fs.file_name(b"/dir/readme.TXT")?, b"README.txt");
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn file_name(&self, path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
            let path = path.as_ref();
            self.inner.file_name(path)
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.symlink(b"target", b"/link")?;
        /// assert_eq!(fs.read_link(b"/link")?, unix::Path::new("target"));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn read_link(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
            let path = path.as_ref();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/dir/file", b"hello")?;
        /// fs.symlink(b"dir", b"/link")?;
        /// assert_eq!(fs.canonicalize(b"/link/file")?, unix::Path::new("/dir/file"));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
            let path = path.as_ref();
            self.inner.canonicalize(path)
        }

        /// A path from the root, like [`std::path::absolute`] on Unix, which goes by
        /// what the path says and the current directory rather than by what is there.
        /// So symbolic links stay in it, as does `..`, since that goes up from where
        /// a link leads.
        ///
        /// # Errors
        ///
        /// With [`io::ErrorKind::InvalidInput`] if the path is empty.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.create_dir_all(b"/dir")?;
        /// fs.set_current_dir(b"/dir")?;
        /// assert_eq!(fs.absolute(b"./link//../file")?, unix::Path::new("/dir/link/../file"));
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn absolute(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
            terrarium_core::backend::unix::absolute(path.as_ref(), || Ok(self.current_dir()))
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/dir/file", b"hello")?;
        /// fs.create_dir_all(b"/dir/sub")?;
        /// let entries = fs.read_dir(b"/dir")?;
        /// let entries: Vec<_> = entries.map(|entry| entry.map(|entry| (entry.file_name().to_vec(), entry.file_type().unwrap().is_dir()))).collect::<std::io::Result<_>>()?;
        /// assert_eq!(entries, [(b"file".to_vec(), false), (b"sub".to_vec(), true)]);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<unix::ReadDir> {
            let path = path.as_ref();
            let entries = self.inner.read_dir(path)?;
            Ok(crate::unix::read_dir::erase(
                path,
                entries,
                self.clone().into(),
            ))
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/program", b"binary")?;
        /// assert!(fs.capabilities(b"/program")?.is_empty());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn capabilities(&self, path: impl AsRef<Path>) -> io::Result<Capabilities> {
            let path = path.as_ref();
            self.inner.capabilities(path)
        }

        /// How much room there is on the filesystem that a path is on, following
        /// symbolic links, which is `statvfs` in C.
        ///
        /// What is used is what files take, each of which takes whole blocks of 4096
        /// bytes. One with several names is only counted once, and one that has been
        /// removed is counted for as long as it is open. Directories and symbolic links
        /// take nothing. A virtual mount has no blocks.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// let before = fs.statvfs(b"/")?;
        /// fs.put(b"/file", b"hello")?;
        /// assert_eq!(fs.statvfs(b"/")?.blocks_free(), before.blocks_free() - 1);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn statvfs(&self, path: impl AsRef<Path>) -> io::Result<StatVfs> {
            self.inner.statvfs(path.as_ref())
        }

        /// What is known about the filesystem that a path is on, following symbolic
        /// links, which is `statfs` in C on Linux.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// const PROC_SUPER_MAGIC: u64 = 0x9fa0;
        ///
        /// let fs = unix::Memory::new();
        /// fs.add_procfs(b"/proc")?;
        /// assert_eq!(fs.statfs(b"/proc")?.fs_type(), PROC_SUPER_MAGIC);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn statfs(&self, path: impl AsRef<Path>) -> io::Result<StatFs> {
            self.inner.statfs(path.as_ref())
        }

        /// The quota that a user has been given with [`Memory::set_user_quota`] on the
        /// filesystem that a path is on, following symbolic links, which is
        /// `quotactl_fd` in C on Linux with `Q_GETQUOTA` and `USRQUOTA`.
        ///
        /// What is used is what the files that belong to the user take, counted like
        /// [`Memory::statvfs`] does, and what the quota says is used elsewhere.
        ///
        /// # Errors
        ///
        /// Having no quota is an error, which on Unix is `ESRCH`, or `ENOSYS` in a
        /// virtual mount. It can fail for other reasons as well.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix::{self, QuotaConfig};
        ///
        /// let fs = unix::Memory::new();
        /// assert!(fs.user_quota(b"/", 1000).is_err());
        ///
        /// fs.set_user_quota(b"/", 1000, QuotaConfig::new())?;
        /// fs.put(b"/file", b"hello")?;
        /// fs.set_owner(b"/file", 1000, 1000)?;
        /// assert_eq!(fs.user_quota(b"/", 1000)?.used(), 4096);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn user_quota(&self, path: impl AsRef<Path>, uid: u32) -> io::Result<DiskQuota> {
            self.inner.user_quota(path.as_ref(), uid)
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.create_dir_all(b"/a/b")?;
        /// assert!(fs.metadata(b"/a/b")?.is_dir());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
            Dispatch::create_dir_all(self, path.as_ref())
        }

        /// Create a directory as `builder` says, like
        /// [`std::fs::DirBuilder::create`]. Only the directory is created
        /// unless the builder is recursive, and it is an error if it is there
        /// already. What is created gets the permission bits of the builder
        /// less `0o022`, which is the umask in memory.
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// let mut builder = unix::DirBuilder::new();
        /// assert!(fs.create_dir_with(b"/a/b", builder.mode(0o700)).is_err());
        /// fs.create_dir_with(b"/a/b", builder.recursive(true))?;
        /// assert_eq!(fs.metadata(b"/a/b")?.permissions().mode(), 0o700);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_dir_with(
            &self,
            path: impl AsRef<Path>,
            builder: &unix::DirBuilder,
        ) -> io::Result<()> {
            Dispatch::create_dir_with(self, path.as_ref(), builder)
        }

        /// Create a directory by itself, with `mode` less the umask, which is
        /// what directories are made along with those that lead to them by.
        pub(crate) fn create_dir(&self, path: &Path, mode: u32) -> io::Result<()> {
            self.inner.create_dir(path, mode)
        }

        /// Set what may be done with what a path leads to, following symbolic
        /// links, like [`std::fs::set_permissions`]. Nothing is denied by it.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.create_dir_all(b"/dir")?;
        /// fs.set_permissions(b"/dir", unix::Permissions::from_mode(0o700))?;
        /// assert_eq!(fs.metadata(b"/dir")?.permissions().mode(), 0o700);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_permissions(
            &self,
            path: impl AsRef<Path>,
            permissions: unix::Permissions,
        ) -> io::Result<()> {
            let path = path.as_ref();
            self.inner.set_mode(path, permissions.mode())
        }

        /// Set the times of what a path leads to, following symbolic links,
        /// like [`std::fs::set_times`]. What is set to have been modified
        /// stays so until it is written to, or for a directory until something
        /// in it gets or loses a name.
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed,
        /// and [`io::ErrorKind::Unsupported`] if it is to be set when it was
        /// created, unless it behaves like [APFS](Self::new_apfs). Something
        /// has to be there even if no times are set, which Linux does not look
        /// at.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// let time = unix::SystemTime::from_secs(1);
        /// let times = unix::FileTimes::new().set_modified(time);
        /// fs.set_times(b"/file", times)?;
        /// assert_eq!(fs.metadata(b"/file")?.modified(), time);
        ///
        /// let created = unix::FileTimes::new().set_created(unix::SystemTime::UNIX_EPOCH);
        /// assert!(fs.set_times(b"/file", created).is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_times(&self, path: impl AsRef<Path>, times: unix::FileTimes) -> io::Result<()> {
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.symlink(b"file", b"/link")?;
        /// let time = unix::SystemTime::from_secs(1);
        /// let times = unix::FileTimes::new().set_modified(time);
        /// fs.set_times_nofollow(b"/link", times)?;
        /// assert_eq!(fs.symlink_metadata(b"/link")?.modified(), time);
        /// assert_ne!(fs.metadata(b"/link")?.modified(), time);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn set_times_nofollow(
            &self,
            path: impl AsRef<Path>,
            times: unix::FileTimes,
        ) -> io::Result<()> {
            let path = path.as_ref();
            self.inner.set_times(path, times.try_into()?, false)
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
        /// use terrarium::unix;
        /// use std::io::Read;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// let mut data = String::new();
        /// fs.open(b"/file")?.read_to_string(&mut data)?;
        /// assert_eq!(data, "hello");
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
            let path = path.as_ref();
            self.inner.open(path)
        }

        /// Open a file as `options` say, see [`unix::OpenOptions`].
        ///
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed, or with
        /// [`io::ErrorKind::InvalidInput`] if the options make no sense.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        /// use std::io::Write;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/log", b"one\n")?;
        /// fs.open_with(b"/log", unix::OpenOptions::new().append(true))?.write_all(b"two\n")?;
        /// assert_eq!(fs.metadata(b"/log")?.len(), 8);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn open_with(
            &self,
            path: impl AsRef<Path>,
            options: &unix::OpenOptions,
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
        /// use terrarium::unix;
        /// use std::io::Write;
        ///
        /// let fs = unix::Memory::new();
        /// fs.create_new(b"/file")?.write_all(b"hello")?;
        /// assert_eq!(fs.metadata(b"/file")?.len(), 5);
        /// assert!(fs.create_new(b"/file").is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn create_new(&self, path: impl AsRef<Path>) -> io::Result<File> {
            let path = path.as_ref();
            self.inner.create_new(path)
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.symlink(b"file", b"/link")?;
        /// assert_eq!(fs.metadata(b"/link")?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn symlink(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
            let target = target.as_ref();
            let path = path.as_ref();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.hard_link(b"/file", b"/other")?;
        /// assert_eq!(fs.metadata(b"/file")?.id(), fs.metadata(b"/other")?.id());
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.copy(b"/file", b"/copy")?;
        /// assert_ne!(fs.metadata(b"/file")?.id(), fs.metadata(b"/copy")?.id());
        /// assert_eq!(fs.metadata(b"/copy")?.len(), 5);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn copy(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
            let from = from.as_ref();
            let to = to.as_ref();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/a", b"one")?;
        /// fs.put(b"/b", b"two")?;
        /// fs.rename(b"/a", b"/b")?;
        /// let mut entries = fs.read_dir(b"/")?;
        /// assert_eq!(entries.next().unwrap()?.file_name(), b"b");
        /// assert!(entries.next().is_none());
        /// assert_eq!(fs.metadata(b"/b")?.len(), 3);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
            let from = from.as_ref();
            let to = to.as_ref();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/a", b"a")?;
        /// fs.put(b"/b", b"bb")?;
        /// fs.exchange(b"/a", b"/b")?;
        /// assert_eq!(fs.metadata(b"/a")?.len(), 2);
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn exchange(&self, a: impl AsRef<Path>, b: impl AsRef<Path>) -> io::Result<()> {
            let a = a.as_ref();
            let b = b.as_ref();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/file", b"hello")?;
        /// fs.remove_file(b"/file")?;
        /// assert!(fs.metadata(b"/file").is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
            let path = path.as_ref();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.create_dir_all(b"/dir")?;
        /// fs.remove_dir(b"/dir")?;
        /// assert!(fs.metadata(b"/dir").is_err());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
            let path = path.as_ref();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// fs.put(b"/dir/sub/file", b"hello")?;
        /// fs.remove_dir_all(b"/dir")?;
        /// assert!(fs.read_dir(b"/")?.next().is_none());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn remove_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
            Dispatch::remove_dir_all(self, path.as_ref())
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// let lock = fs.try_lock(b"/lock")?;
        /// assert!(lock.is_some());
        /// assert!(fs.try_lock(b"/lock")?.is_none());
        /// drop(lock);
        /// assert!(fs.try_lock(b"/lock")?.is_some());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn try_lock(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
            let path = path.as_ref();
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
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// let lock = fs.lock(b"/lock")?;
        /// assert!(fs.try_lock(b"/lock")?.is_none());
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
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// let one = fs.try_lock_shared(b"/lock")?;
        /// let two = fs.try_lock_shared(b"/lock")?;
        /// assert!(one.is_some() && two.is_some());
        /// assert!(fs.try_lock(b"/lock")?.is_none());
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
        /// # Errors
        ///
        /// Returns an error if the filesystem operation cannot be completed.
        ///
        /// # Examples
        ///
        /// ```
        /// use terrarium::unix;
        ///
        /// let fs = unix::Memory::new();
        /// let one = fs.lock_shared(b"/lock")?;
        /// let two = fs.lock_shared(b"/lock")?;
        /// drop(one);
        /// assert!(fs.try_lock(b"/lock")?.is_none());
        /// drop(two);
        /// assert!(fs.try_lock(b"/lock")?.is_some());
        /// # Ok::<(), std::io::Error>(())
        /// ```
        pub fn lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
            let path = path.as_ref();
            self.inner.lock_shared(path)
        }
    }
}
