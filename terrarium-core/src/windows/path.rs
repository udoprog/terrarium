//! Paths on Windows, which are 16-bit units that do not have to be valid
//! UTF-16. Both `\` and `/` separate names, and a path can start from a drive,
//! a share, or a device, each of which is written in a few ways.
//!
//! Windows makes paths whole before anything looks at them, so `..` takes
//! away the name before it no matter what that is, unless the path starts with
//! `\\?\`, which is taken as it is.

use core::borrow::Borrow;
use core::fmt;
use core::ops::Deref;
use core::ptr;
#[cfg(windows)]
use std::os::windows::ffi::{OsStrExt, OsStringExt};
#[cfg(windows)]
use std::path::PathBuf as StdPathBuf;

use alloc::borrow::ToOwned;
use alloc::sync::Arc;
use alloc::vec::Vec;

const BACKSLASH: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;
const COLON: u16 = b':' as u16;

fn is_separator(unit: u16) -> bool {
    unit == BACKSLASH || unit == SLASH
}

/// A path that behaves like on Windows, which is made of the units of
/// UTF-16, which need not pair up.
///
/// This is what the filesystems that behave like on Windows take paths
/// as, which anything made of such units can be borrowed as.
///
/// It has none of the operations of [`std::path::Path`] that work on what
/// it is made of, since what a path means is up to the filesystem it is
/// given to. It only says what is a path where something takes or gives one.
///
/// # Examples
///
/// ```
/// use terrarium::windows;
///
/// let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
///
/// let fs = windows::Memory::new();
/// fs.create_dir_all(windows::Path::new(&w(r"C:\dir")))?;
/// fs.create_dir_all(w(r"C:\other"))?;
/// assert_eq!(fs.canonicalize(w(r"C:\DIR"))?, windows::Path::new(&w(r"\\?\C:\dir")));
/// # Ok::<(), std::io::Error>(())
/// ```
#[repr(transparent)]
#[derive(PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Path {
    inner: [u16],
}

impl Path {
    /// Wrap what a path is made of, like [`Path::new`].
    ///
    /// [`Path::new`]: std::path::Path::new
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let units = w(r"C:\dir");
    /// let path = windows::Path::new(&units);
    /// assert_eq!(path.as_wide(), units);
    /// ```
    #[inline]
    pub fn new<S>(units: &S) -> &Self
    where
        S: ?Sized + AsRef<[u16]>,
    {
        let units: &[u16] = units.as_ref();
        // SAFETY: The path is a transparent wrapper of the slice, so a
        // reference to one is a reference to the other.
        unsafe { &*(ptr::from_ref(units) as *const Self) }
    }

    /// What the path is made of.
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
    /// assert_eq!(fs.current_dir().as_wide(), w(r"C:\dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    #[must_use]
    pub const fn as_wide(&self) -> &[u16] {
        &self.inner
    }

    /// An owned copy of the path.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let units = w(r"C:\dir");
    /// let owned: windows::PathBuf = windows::Path::new(&units).to_path_buf();
    /// assert_eq!(owned.into_vec(), units);
    /// ```
    #[inline]
    #[must_use]
    pub fn to_path_buf(&self) -> PathBuf {
        PathBuf::from(self.inner.to_vec())
    }

    /// The path of a name in the directory at this path, which is written
    /// like [`Path::join`] writes it, so `C:` and a name is `C:name`.
    ///
    /// [`Path::join`]: std::path::Path::join
    #[doc(hidden)]
    #[must_use]
    pub fn join_name(&self, name: &[u16]) -> PathBuf {
        let dir = self.as_wide();
        let drive = matches!(dir, [letter, colon] if u8::try_from(*letter).is_ok_and(|letter| letter.is_ascii_alphabetic()) && *colon == COLON);

        let mut path = Vec::with_capacity(dir.len().saturating_add(name.len()).saturating_add(1));
        path.extend_from_slice(dir);

        if !drive && dir.last().is_some_and(|&unit| !is_separator(unit)) {
            path.push(BACKSLASH);
        }

        path.extend_from_slice(name);
        PathBuf::from(path)
    }
}

impl fmt::Debug for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(&self.inner, f)
    }
}

impl ToOwned for Path {
    type Owned = PathBuf;

    #[inline]
    fn to_owned(&self) -> PathBuf {
        self.to_path_buf()
    }
}

impl AsRef<Path> for Path {
    #[inline]
    fn as_ref(&self) -> &Path {
        self
    }
}

impl AsRef<[u16]> for Path {
    #[inline]
    fn as_ref(&self) -> &[u16] {
        &self.inner
    }
}

impl AsRef<Path> for [u16] {
    #[inline]
    fn as_ref(&self) -> &Path {
        Path::new(self)
    }
}

impl<const N: usize> AsRef<Path> for [u16; N] {
    #[inline]
    fn as_ref(&self) -> &Path {
        Path::new(self)
    }
}

impl AsRef<Path> for Vec<u16> {
    #[inline]
    fn as_ref(&self) -> &Path {
        Path::new(self)
    }
}

/// An owned [`Path`], which is what filesystems that behave like on
/// Windows give paths as.
///
/// On Windows it is a [`PathBuf`](std::path::PathBuf), and back.
///
/// # Examples
///
/// ```
/// use terrarium::windows;
///
/// let fs = windows::Memory::new();
/// assert_eq!(String::from_utf16(&fs.current_dir().into_vec()).unwrap(), r"C:\");
/// ```
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PathBuf {
    inner: Vec<u16>,
}

impl PathBuf {
    /// The path, borrowed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let units = w(r"C:\dir");
    /// let owned = windows::PathBuf::from(units.clone());
    /// assert_eq!(owned.as_path(), windows::Path::new(&units));
    /// ```
    #[inline]
    #[must_use]
    pub fn as_path(&self) -> &Path {
        Path::new(&self.inner)
    }

    /// What the path is made of, like [`PathBuf::into_os_string`].
    ///
    /// [`PathBuf::into_os_string`]: std::path::PathBuf::into_os_string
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
    /// assert_eq!(fs.current_dir().into_vec(), w(r"C:\dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    #[must_use]
    pub fn into_vec(self) -> Vec<u16> {
        self.inner
    }
}

impl fmt::Debug for PathBuf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug(&self.inner, f)
    }
}

impl Deref for PathBuf {
    type Target = Path;

    #[inline]
    fn deref(&self) -> &Path {
        self.as_path()
    }
}

impl Borrow<Path> for PathBuf {
    #[inline]
    fn borrow(&self) -> &Path {
        self.as_path()
    }
}

impl AsRef<Path> for PathBuf {
    #[inline]
    fn as_ref(&self) -> &Path {
        self.as_path()
    }
}

impl AsRef<[u16]> for PathBuf {
    #[inline]
    fn as_ref(&self) -> &[u16] {
        &self.inner
    }
}

impl From<Vec<u16>> for PathBuf {
    #[inline]
    fn from(inner: Vec<u16>) -> Self {
        Self { inner }
    }
}

impl From<&Path> for PathBuf {
    #[inline]
    fn from(path: &Path) -> Self {
        path.to_path_buf()
    }
}

impl FromIterator<u16> for PathBuf {
    /// Collect what a path is made of into one, like a [`Vec`] is collected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let units = w(r"C:\dir");
    /// let path = units.clone().into_iter().collect::<windows::PathBuf>();
    /// assert_eq!(path, windows::Path::new(&units));
    /// ```
    #[inline]
    fn from_iter<I>(iter: I) -> Self
    where
        I: IntoIterator<Item = u16>,
    {
        Self {
            inner: iter.into_iter().collect(),
        }
    }
}

impl<'a> FromIterator<&'a u16> for PathBuf {
    /// Collect what a path is made of into one, from references to it.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::windows;
    ///
    /// # fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }
    /// let units = w(r"C:\dir");
    /// let path = units.iter().collect::<windows::PathBuf>();
    /// assert_eq!(path, windows::Path::new(&units));
    /// ```
    #[inline]
    fn from_iter<I>(iter: I) -> Self
    where
        I: IntoIterator<Item = &'a u16>,
    {
        Self {
            inner: iter.into_iter().copied().collect(),
        }
    }
}

impl From<&Path> for Arc<Path> {
    /// Copy the path into a shared one, like [`Arc<Path>`](std::path::Path)
    /// can be.
    #[inline]
    fn from(path: &Path) -> Self {
        let units: Arc<[u16]> = Arc::from(&path.inner);
        // SAFETY: The path is a transparent wrapper of the slice, so a shared
        // slice is a shared path, with the same layout and the same reference
        // counts in front of it.
        unsafe { Arc::from_raw(Arc::into_raw(units) as *const Path) }
    }
}

impl From<PathBuf> for Arc<Path> {
    #[inline]
    fn from(path: PathBuf) -> Self {
        Arc::from(path.as_path())
    }
}

impl From<PathBuf> for Vec<u16> {
    #[inline]
    fn from(path: PathBuf) -> Self {
        path.inner
    }
}

impl PartialEq<Path> for PathBuf {
    #[inline]
    fn eq(&self, other: &Path) -> bool {
        self.as_path() == other
    }
}

impl PartialEq<&Path> for PathBuf {
    #[inline]
    fn eq(&self, other: &&Path) -> bool {
        self.as_path() == *other
    }
}

impl PartialEq<PathBuf> for Path {
    #[inline]
    fn eq(&self, other: &PathBuf) -> bool {
        self == other.as_path()
    }
}

impl PartialEq<PathBuf> for &Path {
    #[inline]
    fn eq(&self, other: &PathBuf) -> bool {
        *self == other.as_path()
    }
}

/// Like a string, with units that do not pair up escaped.
fn debug(units: &[u16], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("\"")?;

    for c in char::decode_utf16(units.iter().copied()) {
        match c {
            Ok(c) => fmt::Display::fmt(&c.escape_debug(), f)?,
            Err(error) => write!(f, "\\u{{{:x}}}", error.unpaired_surrogate())?,
        }
    }

    f.write_str("\"")
}

#[cfg(windows)]
impl From<PathBuf> for StdPathBuf {
    #[inline]
    fn from(path: PathBuf) -> Self {
        StdPathBuf::from(std::ffi::OsString::from_wide(&path.into_vec()))
    }
}

#[cfg(windows)]
impl From<StdPathBuf> for PathBuf {
    #[inline]
    fn from(path: StdPathBuf) -> Self {
        PathBuf::from(
            path.as_os_str()
                .encode_wide()
                .collect::<alloc::vec::Vec<_>>(),
        )
    }
}
