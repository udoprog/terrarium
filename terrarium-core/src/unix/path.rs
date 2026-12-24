//! Paths on Unix, which are bytes. Only `/` means anything, and a name is
//! whatever bytes are between them, which is not text in any encoding.

use std::io;

use core::borrow::Borrow;
use core::fmt;
use core::ops::Deref;
use core::ptr;
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
#[cfg(unix)]
use std::path::PathBuf as StdPathBuf;

use alloc::borrow::ToOwned;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

const SEPARATOR: u8 = b'/';

/// A path that behaves like on Unix, which is made of bytes.
///
/// This is what the filesystems that behave like on Unix take paths as,
/// which anything made of bytes can be borrowed as.
///
/// It has none of the operations of [`std::path::Path`] that work on what
/// it is made of, since what a path means is up to the filesystem it is
/// given to. It only says what is a path where something takes or gives one.
///
/// # Examples
///
/// ```
/// use terrarium::unix;
///
/// let fs = unix::Memory::new();
/// fs.create_dir_all(unix::Path::new("/dir"))?;
/// fs.create_dir_all(b"/other")?;
/// assert_eq!(fs.canonicalize("/dir")?, unix::Path::new(b"/dir"));
/// # Ok::<(), std::io::Error>(())
/// ```
#[repr(transparent)]
#[derive(PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Path {
    inner: [u8],
}

impl Path {
    /// Wrap what a path is made of, like [`Path::new`].
    ///
    /// [`Path::new`]: std::path::Path::new
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::unix;
    ///
    /// let units = b"/dir".to_vec();
    /// let path = unix::Path::new(&units);
    /// assert_eq!(path.as_bytes(), units);
    /// ```
    #[inline]
    pub fn new<S>(units: &S) -> &Self
    where
        S: ?Sized + AsRef<[u8]>,
    {
        let units: &[u8] = units.as_ref();
        // SAFETY: The path is a transparent wrapper of the slice, so a
        // reference to one is a reference to the other.
        unsafe { &*(ptr::from_ref(units) as *const Self) }
    }

    /// What the path is made of.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.create_dir_all(&b"/dir".to_vec())?;
    /// fs.set_current_dir(&b"/dir".to_vec())?;
    /// assert_eq!(fs.current_dir().as_bytes(), b"/dir".to_vec());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8] {
        &self.inner
    }

    /// An owned copy of the path.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::unix;
    ///
    /// let units = b"/dir".to_vec();
    /// let owned: unix::PathBuf = unix::Path::new(&units).to_path_buf();
    /// assert_eq!(owned.into_vec(), units);
    /// ```
    #[inline]
    #[must_use]
    pub fn to_path_buf(&self) -> PathBuf {
        PathBuf::from(self.inner.to_vec())
    }

    /// The path of a name in the directory at this path.
    #[doc(hidden)]
    #[must_use]
    pub fn join_name(&self, name: &[u8]) -> PathBuf {
        let dir = self.as_bytes();
        let mut path = Vec::with_capacity(dir.len().saturating_add(name.len()).saturating_add(1));
        path.extend_from_slice(dir);

        if dir.last().is_some_and(|&unit| unit != SEPARATOR) {
            path.push(SEPARATOR);
        }

        path.extend_from_slice(name);
        PathBuf::from(path)
    }
}

/// Make a path absolute like [`std::path::absolute`] does on Unix, from what
/// `current_dir` gives if it is relative.
///
/// POSIX leaves it to the system what exactly two separators at the start mean,
/// so they stay, and what a path that ends with one leads to has to be a
/// directory, so that stays as well.
///
/// # Errors
///
/// With [`io::ErrorKind::InvalidInput`] if the path is empty, and like
/// `current_dir` if that fails.
#[doc(hidden)]
pub fn absolute(
    path: &Path,
    current_dir: impl FnOnce() -> io::Result<PathBuf>,
) -> io::Result<PathBuf> {
    let bytes = path.as_bytes();

    let mut out = match bytes {
        [] => return Err(io::ErrorKind::InvalidInput.into()),
        [SEPARATOR, SEPARATOR, rest @ ..] if rest.first() != Some(&SEPARATOR) => {
            Vec::from([SEPARATOR, SEPARATOR])
        }
        [SEPARATOR, ..] => Vec::from([SEPARATOR]),
        _ => current_dir()?.into_vec(),
    };

    let separate = |out: &mut Vec<u8>| {
        if out.last() != Some(&SEPARATOR) {
            out.push(SEPARATOR);
        }
    };

    for part in bytes.split(|unit| *unit == SEPARATOR) {
        if !matches!(part, b"" | b".") {
            separate(&mut out);
            out.extend_from_slice(part);
        }
    }

    if bytes.last() == Some(&SEPARATOR) {
        separate(&mut out);
    }

    Ok(PathBuf::from(out))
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

impl AsRef<[u8]> for Path {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        &self.inner
    }
}

impl AsRef<Path> for [u8] {
    #[inline]
    fn as_ref(&self) -> &Path {
        Path::new(self)
    }
}

impl<const N: usize> AsRef<Path> for [u8; N] {
    #[inline]
    fn as_ref(&self) -> &Path {
        Path::new(self)
    }
}

impl AsRef<Path> for Vec<u8> {
    #[inline]
    fn as_ref(&self) -> &Path {
        Path::new(self)
    }
}

impl AsRef<Path> for str {
    #[inline]
    fn as_ref(&self) -> &Path {
        Path::new(self)
    }
}

impl AsRef<Path> for String {
    #[inline]
    fn as_ref(&self) -> &Path {
        Path::new(self)
    }
}

/// An owned [`Path`], which is what filesystems that behave like on
/// Unix give paths as.
///
/// On Unix it is a [`PathBuf`](std::path::PathBuf), and back.
///
/// # Examples
///
/// ```
/// use terrarium::unix;
///
/// let fs = unix::Memory::new();
/// assert_eq!(fs.current_dir().into_vec(), b"/");
/// ```
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PathBuf {
    inner: Vec<u8>,
}

impl PathBuf {
    /// The path, borrowed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::unix;
    ///
    /// let units = b"/dir".to_vec();
    /// let owned = unix::PathBuf::from(units.clone());
    /// assert_eq!(owned.as_path(), unix::Path::new(&units));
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
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.create_dir_all(&b"/dir".to_vec())?;
    /// fs.set_current_dir(&b"/dir".to_vec())?;
    /// assert_eq!(fs.current_dir().into_vec(), b"/dir".to_vec());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[inline]
    #[must_use]
    pub fn into_vec(self) -> Vec<u8> {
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

impl AsRef<[u8]> for PathBuf {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        &self.inner
    }
}

impl From<Vec<u8>> for PathBuf {
    #[inline]
    fn from(inner: Vec<u8>) -> Self {
        Self { inner }
    }
}

impl From<&Path> for PathBuf {
    #[inline]
    fn from(path: &Path) -> Self {
        path.to_path_buf()
    }
}

impl FromIterator<u8> for PathBuf {
    /// Collect what a path is made of into one, like a [`Vec`] is collected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::unix;
    ///
    /// let units = b"/dir".to_vec();
    /// let path = units.clone().into_iter().collect::<unix::PathBuf>();
    /// assert_eq!(path, unix::Path::new(&units));
    /// ```
    #[inline]
    fn from_iter<I>(iter: I) -> Self
    where
        I: IntoIterator<Item = u8>,
    {
        Self {
            inner: iter.into_iter().collect(),
        }
    }
}

impl<'a> FromIterator<&'a u8> for PathBuf {
    /// Collect what a path is made of into one, from references to it.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::unix;
    ///
    /// let units = b"/dir".to_vec();
    /// let path = units.iter().collect::<unix::PathBuf>();
    /// assert_eq!(path, unix::Path::new(&units));
    /// ```
    #[inline]
    fn from_iter<I>(iter: I) -> Self
    where
        I: IntoIterator<Item = &'a u8>,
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
        let units: Arc<[u8]> = Arc::from(&path.inner);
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

impl From<PathBuf> for Vec<u8> {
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

/// Like a string, with what is not UTF-8 escaped.
fn debug(bytes: &[u8], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("\"")?;

    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            fmt::Display::fmt(&c.escape_debug(), f)?;
        }

        for byte in chunk.invalid() {
            write!(f, "\\x{byte:02x}")?;
        }
    }

    f.write_str("\"")
}

#[cfg(unix)]
impl From<PathBuf> for StdPathBuf {
    #[inline]
    fn from(path: PathBuf) -> Self {
        StdPathBuf::from(std::ffi::OsString::from_vec(path.into_vec()))
    }
}

#[cfg(unix)]
impl From<StdPathBuf> for PathBuf {
    #[inline]
    fn from(path: StdPathBuf) -> Self {
        PathBuf::from(path.into_os_string().into_vec())
    }
}
