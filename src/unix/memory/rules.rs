//! How a filesystem that behaves like one on Unix treats what platforms
//! differ on, which [`Memory`](super::Memory) is told and which is what
//! [`Staged`](crate::unix::Staged) finds in the filesystem below it.

#[cfg(feature = "staged")]
use terrarium_core::backend::unix::Rules as CoreRules;

/// How names are compared where names that differ only by case are the same
/// name, see [`Memory::case_folding`].
///
/// [`Memory::case_folding`]: crate::unix::Memory::case_folding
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
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CaseFolding {
    /// Names are compared by what each character is in lower case, so `ß`
    /// and `SS` are different names.
    #[default]
    Lowercase,
    /// Names are compared by full case folding, like APFS does, where one
    /// character can be the same as several, so `ß`, `ẞ`, `SS` and `ss` are
    /// all the same name.
    Full,
}

/// How a path that ends with separators is treated, see
/// [`Memory::trailing_separators`].
///
/// [`Memory::trailing_separators`]: crate::unix::Memory::trailing_separators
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
/// let error = fs.remove_dir(b"/link/").unwrap_err();
/// assert_eq!(error.kind(), ErrorKind::NotADirectory);
///
/// fs.trailing_separators(unix::TrailingSeparators::MacOs);
/// fs.remove_dir(b"/link/")?;
/// assert!(fs.metadata(b"/dir").is_err());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TrailingSeparators {
    /// Like Linux, where a symbolic link that is removed or renamed is never
    /// followed, and a file is not made where a path says that a directory
    /// is.
    #[default]
    Linux,
    /// Like macOS, where a symbolic link to a directory that is written as a
    /// directory is followed, so that it is what it leads to that is removed
    /// or renamed. A file is not made where a path says that a directory is,
    /// which then is not found, and nothing but a directory is moved to
    /// where nothing is.
    MacOs,
}

/// Everything a filesystem that behaves like one on Unix can be set up to
/// treat differently. What it is to begin with is how Linux and the
/// filesystems usually used there behave.
#[derive(Debug, Clone, Copy)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a setting of its own"
)]
pub struct Rules {
    /// Whether names that differ only by case are different ones.
    pub(crate) case_sensitive: bool,
    /// How names are compared where they are not.
    pub(crate) case_folding: CaseFolding,
    /// Whether what is renamed over something by a name that differs from
    /// its name only by case gets the name of what it replaces.
    pub(crate) keep_replaced_case: bool,
    /// Whether removing a directory as if it is a file is not permitted,
    /// rather than failing because it is a directory.
    pub(crate) deny_unlinking_dirs: bool,
    /// Whether renaming `.` or `..`, or to them, is invalid, rather than
    /// failing because they are busy.
    pub(crate) reject_renaming_dots: bool,
    /// How paths that end with separators are treated.
    pub(crate) trailing_separators: TrailingSeparators,
    /// Whether when something was created can be set.
    pub(crate) set_created: bool,
}

impl Rules {
    /// How macOS behaves on APFS, which ignores case unless it is made not
    /// to.
    pub(crate) const APFS: Self = Self {
        case_sensitive: false,
        case_folding: CaseFolding::Full,
        keep_replaced_case: true,
        deny_unlinking_dirs: true,
        reject_renaming_dots: true,
        trailing_separators: TrailingSeparators::MacOs,
        set_created: true,
    };

    /// How names are compared where case does not matter, which is nowhere
    /// if it does.
    pub(crate) fn folding(self) -> Option<CaseFolding> {
        (!self.case_sensitive).then_some(self.case_folding)
    }
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            case_sensitive: true,
            case_folding: CaseFolding::Lowercase,
            keep_replaced_case: false,
            deny_unlinking_dirs: false,
            reject_renaming_dots: false,
            trailing_separators: TrailingSeparators::Linux,
            set_created: false,
        }
    }
}

#[cfg(feature = "staged")]
impl From<Rules> for CoreRules {
    fn from(rules: Rules) -> Self {
        Self::new()
            .with_case_sensitive(rules.case_sensitive)
            .with_full_case_folding(rules.case_folding == CaseFolding::Full)
            .with_keep_replaced_case(rules.keep_replaced_case)
            .with_deny_unlinking_dirs(rules.deny_unlinking_dirs)
            .with_reject_renaming_dots(rules.reject_renaming_dots)
            .with_follow_trailing_separators(rules.trailing_separators == TrailingSeparators::MacOs)
            .with_set_created(rules.set_created)
    }
}

#[cfg(feature = "staged")]
impl From<CoreRules> for Rules {
    fn from(rules: CoreRules) -> Self {
        Self {
            case_sensitive: rules.case_sensitive(),
            case_folding: if rules.full_case_folding() {
                CaseFolding::Full
            } else {
                CaseFolding::Lowercase
            },
            keep_replaced_case: rules.keep_replaced_case(),
            deny_unlinking_dirs: rules.deny_unlinking_dirs(),
            reject_renaming_dots: rules.reject_renaming_dots(),
            trailing_separators: if rules.follow_trailing_separators() {
                TrailingSeparators::MacOs
            } else {
                TrailingSeparators::Linux
            },
            set_created: rules.set_created(),
        }
    }
}
