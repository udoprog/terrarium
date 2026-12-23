//! Options for creating directories in a filesystem that behaves like one on
//! Unix.

crate::dir_builder::dir_builder!(unix { mode: u32 = 0o777 }, "", r#"b"/dir""#, r#"b"/a/b""#);

impl DirBuilder {
    /// The permission bits (`0o7777`) that each directory which is created
    /// gets, less what the umask takes away, like [`DirBuilderExt::mode`].
    /// They are `0o777` unless this is set, and the umask is `0o022` in
    /// memory. A directory that is already there keeps those it has.
    ///
    /// This is how a directory is made that nobody else can put anything in or
    /// go through: setting them after it is created leaves a moment where they
    /// can.
    ///
    /// [`DirBuilderExt::mode`]: https://doc.rust-lang.org/std/os/unix/fs/trait.DirBuilderExt.html#tymethod.mode
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.create_dir_with(b"/private/deeper", unix::DirBuilder::new().recursive(true).mode(0o700))?;
    /// assert_eq!(fs.metadata(b"/private")?.mode(), 0o700);
    /// assert_eq!(fs.metadata(b"/private/deeper")?.mode(), 0o700);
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
