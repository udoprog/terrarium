//! Paths on Unix, which are bytes. Only `/` means anything, and a name is
//! whatever bytes are between them, which is not text in any encoding.

#![cfg_attr(
    not(any(feature = "memory", feature = "staged")),
    allow(
        dead_code,
        reason = "how paths are read is for the filesystems in memory"
    )
)]

use core::borrow::Borrow;
use core::fmt;
use core::ops::Deref;
use core::ptr;
use std::io::{self, ErrorKind};
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
#[cfg(unix)]
use std::path::PathBuf as StdPathBuf;

#[cfg(any(feature = "memory", feature = "staged"))]
use alloc::borrow::Cow;
use alloc::borrow::ToOwned;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

#[cfg(any(feature = "memory", feature = "staged"))]
use crate::unix::memory::CaseFolding;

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
    /// use terrarium::unix;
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
    /// use terrarium::unix;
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
    /// use terrarium::unix;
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
    /// use terrarium::unix;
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
    /// use terrarium::unix;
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

const SEPARATOR: u8 = b'/';

/// One part of a path, which borrows its name from it. Going up is done by
/// what is there, since a symbolic link can lead somewhere else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step<'a> {
    Name(&'a [u8]),
    Parent,
    Current,
}

impl<'a> Step<'a> {
    /// What a part of a path between separators is.
    fn of(part: &'a [u8]) -> Self {
        match part {
            b"." => Self::Current,
            b".." => Self::Parent,
            name => Self::Name(name),
        }
    }
}

/// What the last part of a path is, which says what can be done with it
/// where something is made, removed or moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Last<'a> {
    Name(&'a [u8]),
    /// `.`, which is the directory that it is in.
    Current,
    /// `..`.
    Parent,
    /// Nothing but separators, which is the root.
    Root,
}

impl Path {
    /// Whether something can be a path at all, which an empty one can't, nor
    /// one with a zero in it.
    ///
    /// # Errors
    ///
    /// With [`ErrorKind::InvalidInput`] if it is not a path.
    pub(crate) fn check(&self) -> io::Result<()> {
        let bytes = self.as_bytes();

        if bytes.is_empty() || bytes.contains(&0) {
            return Err(ErrorKind::InvalidInput.into());
        }

        Ok(())
    }

    /// Whether there is nothing in the path, which is where what is left of
    /// one can be, but which is not a path that can be given.
    pub(crate) fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }

    /// Whether the path starts from the root, rather than the current
    /// directory.
    pub(crate) fn is_absolute(&self) -> bool {
        self.as_bytes().first() == Some(&SEPARATOR)
    }

    /// Where the next part of the path is in it, if there is one.
    pub(crate) fn part(&self) -> Option<(usize, usize)> {
        let bytes = self.as_bytes();
        let start = bytes.iter().position(|unit| *unit != SEPARATOR)?;
        let rest = bytes.get(start..)?;
        let len = rest
            .iter()
            .position(|unit| *unit == SEPARATOR)
            .unwrap_or(rest.len());
        Some((start, start.saturating_add(len)))
    }

    /// The next step of the path, and what is left of it after that.
    pub(crate) fn step(&self) -> Option<(Step<'_>, &Self)> {
        let (start, end) = self.part()?;
        let bytes = self.as_bytes();
        Some((
            Step::of(bytes.get(start..end)?),
            Self::new(bytes.get(end..)?),
        ))
    }

    /// The steps of the path, in order.
    #[cfg(test)]
    pub(crate) fn steps(&self) -> impl Iterator<Item = Step<'_>> {
        let mut path = self;

        core::iter::from_fn(move || {
            let (step, rest) = path.step()?;
            path = rest;
            Some(step)
        })
    }

    /// What leads to the last part of the path, like
    /// [`std::path::Path::parent`]: without separators that come after it or
    /// are doubled, or `.` other than at the start. The root and the empty
    /// path lead nowhere, and `.` leads to the empty path.
    pub(crate) fn parent(&self) -> Option<&Self> {
        let bytes = self.as_bytes();

        let (before, current) = match bytes {
            [SEPARATOR, ..] => (1, None),
            [b'.'] | [b'.', SEPARATOR, ..] => (1, Some(0)),
            _ => (0, None),
        };

        let len = crate::platform_path::parent(
            bytes,
            before,
            current,
            b'.',
            |unit| unit == SEPARATOR,
            false,
        )?;

        bytes.get(..len).map(Self::new)
    }

    /// What leads to the last name of the path, and that name. What leads
    /// there is empty if it is the current directory.
    ///
    /// # Errors
    ///
    /// With [`ErrorKind::InvalidInput`] if it does not end with a name, like
    /// `/` or `a/..`.
    pub(crate) fn split_last(&self) -> io::Result<(&Self, &[u8])> {
        let mut rest = self.as_bytes();

        loop {
            while let [init @ .., SEPARATOR] = rest {
                rest = init;
            }

            match rest {
                [] | [b'.'] => return Err(ErrorKind::InvalidInput.into()),
                [init @ .., SEPARATOR, b'.'] => rest = init,
                _ => break,
            }
        }

        let start = rest
            .iter()
            .rposition(|unit| *unit == SEPARATOR)
            .map_or(0, |n| n.saturating_add(1));

        match rest.split_at_checked(start) {
            None | Some((_, b"..")) => Err(ErrorKind::InvalidInput.into()),
            Some((leading, name)) => Ok((Self::new(leading), name)),
        }
    }

    /// How the path ends: what leads to its last part, which is empty for the
    /// current directory, what that part is, and whether separators come
    /// after it, which say that it has to be a directory.
    ///
    /// # Errors
    ///
    /// With [`ErrorKind::InvalidInput`] if it is not a path at all.
    pub(crate) fn last(&self) -> io::Result<(&Self, Last<'_>, bool)> {
        self.check()?;
        let bytes = self.as_bytes();

        let end = bytes
            .iter()
            .rposition(|unit| *unit != SEPARATOR)
            .map_or(0, |at| at.saturating_add(1));

        if end == 0 {
            return Ok((
                Self::new(bytes.get(..1).unwrap_or_default()),
                Last::Root,
                false,
            ));
        }

        let slash = end < bytes.len();
        let named = bytes.get(..end).unwrap_or_default();
        let start = named
            .iter()
            .rposition(|unit| *unit == SEPARATOR)
            .map_or(0, |at| at.saturating_add(1));

        let (leading, last) = named.split_at_checked(start).unwrap_or_default();

        let last = match last {
            b"." => Last::Current,
            b".." => Last::Parent,
            name => Last::Name(name),
        };

        Ok((Self::new(leading), last, slash))
    }

    /// Whether the path ends with separators after a name, which says that it
    /// has to be a directory, and that a link there is followed to see that it
    /// is.
    pub(crate) fn trailing(&self) -> bool {
        let bytes = self.as_bytes();
        bytes.last() == Some(&SEPARATOR) && bytes.iter().any(|unit| *unit != SEPARATOR)
    }

    /// What is left of the path from `at` on, which is where a part of it
    /// starts or ends.
    pub(crate) fn tail(&self, at: usize) -> &Self {
        Self::new(self.as_bytes().get(at..).unwrap_or_default())
    }

    /// The path of a name in the directory at this path.
    pub(crate) fn join_name(&self, name: &[u8]) -> PathBuf {
        let dir = self.as_bytes();
        let mut path = Vec::with_capacity(dir.len().saturating_add(name.len()).saturating_add(1));
        path.extend_from_slice(dir);

        if dir.last().is_some_and(|&unit| unit != SEPARATOR) {
            path.push(SEPARATOR);
        }

        path.extend_from_slice(name);
        PathBuf::from(path)
    }

    /// The path without the separators that it ends with, unless it is
    /// nothing but them.
    #[cfg_attr(
        not(unix),
        expect(
            dead_code,
            reason = "only the real filesystem looks a path up without them"
        )
    )]
    pub(crate) fn trim_end_separators(&self) -> &Self {
        let bytes = self.as_bytes();
        let end = bytes
            .iter()
            .rposition(|unit| *unit != SEPARATOR)
            .map_or(bytes.len().min(1), |at| at.saturating_add(1));
        Self::new(bytes.get(..end).unwrap_or_default())
    }
}

impl PathBuf {
    /// Add a name after a separator, which is how a path is written from the
    /// root, where the root itself is empty until it is [`Self::rooted`].
    pub(crate) fn push_name(&mut self, name: &[u8]) {
        self.inner.push(SEPARATOR);
        self.inner.extend_from_slice(name);
    }

    /// Take away the last name and the separator before it.
    pub(crate) fn pop_name(&mut self) {
        let end = self
            .inner
            .iter()
            .rposition(|unit| *unit == SEPARATOR)
            .unwrap_or(0);
        self.inner.truncate(end);
    }

    /// Take away every name.
    pub(crate) fn clear(&mut self) {
        self.inner.clear();
    }

    /// The path written by [`Self::push_name`], which is `/` for the root.
    pub(crate) fn rooted(mut self) -> Self {
        if self.inner.is_empty() {
            self.inner.push(SEPARATOR);
        }

        self
    }

    /// The path from the root through `names`.
    #[cfg(any(feature = "memory", feature = "staged"))]
    pub(crate) fn from_names<N: AsRef<[u8]>>(names: &[N]) -> Self {
        let mut out = Vec::from([SEPARATOR]);

        for (n, name) in names.iter().enumerate() {
            if n > 0 {
                out.push(SEPARATOR);
            }

            out.extend_from_slice(name.as_ref());
        }

        Self::from(out)
    }
}

#[cfg(any(feature = "memory", feature = "staged"))]
/// What a name is compared by where case does not matter, which is the same
/// for two names exactly when [`same_name`] says that they are. Only what is
/// text has case beyond ASCII.
pub(crate) fn fold(name: &[u8], folding: CaseFolding) -> Cow<'_, [u8]> {
    match str::from_utf8(name) {
        Ok(text) if !name.is_ascii() => {
            let lower = text.chars().flat_map(char::to_lowercase);

            let folded = match folding {
                CaseFolding::Lowercase => lower.collect::<String>(),
                // Going up to upper case and down again folds what is one
                // character in lower case and several in upper case, like `ß`
                // and `SS`. What is lower case first, so that `ẞ` is `ß`
                // before it is `SS`.
                CaseFolding::Full => lower
                    .flat_map(char::to_uppercase)
                    .flat_map(char::to_lowercase)
                    .collect::<String>(),
            };

            Cow::Owned(folded.into_bytes())
        }
        _ if name.iter().any(u8::is_ascii_uppercase) => Cow::Owned(name.to_ascii_lowercase()),
        _ => Cow::Borrowed(name),
    }
}

#[cfg(any(feature = "memory", feature = "staged"))]
/// Whether two names are the same where case does not matter, which like on
/// macOS is by what is text in each of them.
pub(crate) fn same_name(a: &[u8], b: &[u8], folding: CaseFolding) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }

    if a.is_ascii() && b.is_ascii() {
        return false;
    }

    fold(a, folding) == fold(b, folding)
}
