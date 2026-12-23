//! What a filesystem that behaves like one on Windows does the way that Windows
//! does it.

/// What a filesystem does the way that Windows does it, which is built with
/// [`Rules::new`] and what sets each of them.
///
/// What is staged on top of a filesystem goes by these. One that is added
/// later is only for what knows to ask for it, and nothing else goes by it.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a setting of its own"
)]
pub struct Rules {
    trailing: bool,
    errors: bool,
    nul: bool,
    typed: bool,
    open: bool,
}

impl Rules {
    /// Everything done like NTFS, as Win32 sees it.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            trailing: true,
            errors: true,
            nul: true,
            typed: true,
            open: true,
        }
    }

    #[must_use]
    pub const fn with_trailing(mut self, trailing: bool) -> Self {
        self.trailing = trailing;
        self
    }

    /// Whether what a path that ends with a separator leads to has to be a
    /// directory.
    #[must_use]
    pub const fn trailing(&self) -> bool {
        self.trailing
    }

    #[must_use]
    pub const fn with_errors(mut self, errors: bool) -> Self {
        self.errors = errors;
        self
    }

    /// Whether errors are those that Windows gives where another would do as
    /// well.
    #[must_use]
    pub const fn errors(&self) -> bool {
        self.errors
    }

    #[must_use]
    pub const fn with_nul(mut self, nul: bool) -> Self {
        self.nul = nul;
        self
    }

    /// Whether `NUL` is the null device.
    #[must_use]
    pub const fn nul(&self) -> bool {
        self.nul
    }

    #[must_use]
    pub const fn with_typed(mut self, typed: bool) -> Self {
        self.typed = typed;
        self
    }

    /// Whether a link that is the last name of a path is followed only to what it
    /// was made to lead to, a directory or not.
    #[must_use]
    pub const fn typed(&self) -> bool {
        self.typed
    }

    #[must_use]
    pub const fn with_open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// Whether what is open is not replaced, and what it is in not moved.
    #[must_use]
    pub const fn open(&self) -> bool {
        self.open
    }
}

impl Default for Rules {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}
