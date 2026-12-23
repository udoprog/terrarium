//! How a filesystem that behaves like one on Unix treats what platforms differ
//! on.

/// How a filesystem treats what platforms differ on, which is built with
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
    case_sensitive: bool,
    full_case_folding: bool,
    keep_replaced_case: bool,
    deny_unlinking_dirs: bool,
    reject_renaming_dots: bool,
    follow_trailing_separators: bool,
    set_created: bool,
}

impl Rules {
    /// How Linux and the filesystems that are usually used there behave.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            case_sensitive: true,
            full_case_folding: false,
            keep_replaced_case: false,
            deny_unlinking_dirs: false,
            reject_renaming_dots: false,
            follow_trailing_separators: false,
            set_created: false,
        }
    }

    #[must_use]
    pub const fn with_case_sensitive(mut self, case_sensitive: bool) -> Self {
        self.case_sensitive = case_sensitive;
        self
    }

    /// Whether names that differ only by case are different ones.
    #[must_use]
    pub const fn case_sensitive(&self) -> bool {
        self.case_sensitive
    }

    #[must_use]
    pub const fn with_full_case_folding(mut self, full_case_folding: bool) -> Self {
        self.full_case_folding = full_case_folding;
        self
    }

    /// Whether names are compared by full case folding where case does not
    /// matter, rather than by what each character is in lower case.
    #[must_use]
    pub const fn full_case_folding(&self) -> bool {
        self.full_case_folding
    }

    #[must_use]
    pub const fn with_keep_replaced_case(mut self, keep_replaced_case: bool) -> Self {
        self.keep_replaced_case = keep_replaced_case;
        self
    }

    /// Whether what is renamed over something by a name that differs from its
    /// name only by case gets the name of what it replaces.
    #[must_use]
    pub const fn keep_replaced_case(&self) -> bool {
        self.keep_replaced_case
    }

    #[must_use]
    pub const fn with_deny_unlinking_dirs(mut self, deny_unlinking_dirs: bool) -> Self {
        self.deny_unlinking_dirs = deny_unlinking_dirs;
        self
    }

    /// Whether removing a directory as if it is a file is not permitted, rather
    /// than failing because it is a directory.
    #[must_use]
    pub const fn deny_unlinking_dirs(&self) -> bool {
        self.deny_unlinking_dirs
    }

    #[must_use]
    pub const fn with_reject_renaming_dots(mut self, reject_renaming_dots: bool) -> Self {
        self.reject_renaming_dots = reject_renaming_dots;
        self
    }

    /// Whether renaming `.` or `..`, or to them, is invalid, rather than failing
    /// because they are busy.
    #[must_use]
    pub const fn reject_renaming_dots(&self) -> bool {
        self.reject_renaming_dots
    }

    #[must_use]
    pub const fn with_follow_trailing_separators(
        mut self,
        follow_trailing_separators: bool,
    ) -> Self {
        self.follow_trailing_separators = follow_trailing_separators;
        self
    }

    /// Whether a symbolic link to a directory that is written as a directory is
    /// followed where it is removed or renamed, like on macOS.
    #[must_use]
    pub const fn follow_trailing_separators(&self) -> bool {
        self.follow_trailing_separators
    }

    #[must_use]
    pub const fn with_set_created(mut self, set_created: bool) -> Self {
        self.set_created = set_created;
        self
    }

    /// Whether when something was created can be set.
    #[must_use]
    pub const fn set_created(&self) -> bool {
        self.set_created
    }
}

impl Default for Rules {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}
