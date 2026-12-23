//! Options for opening files in a filesystem that behaves like one on Unix.

crate::open_options::options!(unix { mode: u32 = 0o666 }, "", r#"b"/file""#);

impl OpenOptions {
    /// The permission bits (`0o7777`) that a file which is created gets, less
    /// what the umask takes away, like [`OpenOptionsExt::mode`]. They are
    /// `0o666` unless this is set, and the umask is `0o022` in memory. A file
    /// that is already there keeps those it has.
    ///
    /// This is how a file is made that nobody else can open: setting them
    /// after it is created leaves a moment where it can be opened, and what is
    /// opened stays open.
    ///
    /// [`OpenOptionsExt::mode`]: https://doc.rust-lang.org/std/os/unix/fs/trait.OpenOptionsExt.html#tymethod.mode
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let mut options = unix::OpenOptions::new();
    /// options.write(true).create_new(true).mode(0o600);
    /// fs.open_with(b"/secret", &options)?.write_all(b"hidden")?;
    /// assert_eq!(fs.metadata(b"/secret")?.mode(), 0o600);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub const fn mode(&mut self, mode: u32) -> &mut Self {
        self.mode = mode;
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn given_mode(&self) -> u32 {
        self.mode
    }
}
