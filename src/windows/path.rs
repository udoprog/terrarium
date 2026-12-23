//! Paths on Windows, which are 16-bit units that do not have to be valid
//! UTF-16. Both `\` and `/` separate names, and a path can start from a drive,
//! a share, or a device, each of which is written in a few ways.
//!
//! Windows makes paths whole before anything looks at them, so `..` takes
//! away the name before it no matter what that is, unless the path starts with
//! `\\?\`, which is taken as it is.

#![cfg_attr(
    not(any(feature = "memory", feature = "staged")),
    allow(
        dead_code,
        reason = "how paths are read is for the filesystems in memory"
    )
)]

use core::borrow::Borrow;
use core::cmp::Ordering;
use core::fmt;
use core::hash::{Hash, Hasher};
use core::ops::Deref;
use core::ptr;
use std::io::{self, ErrorKind};
#[cfg(windows)]
use std::os::windows::ffi::{OsStrExt, OsStringExt};
#[cfg(windows)]
use std::path::PathBuf as StdPathBuf;

use alloc::borrow::ToOwned;
#[cfg(test)]
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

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
    /// use terrarium::windows;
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
    /// use terrarium::windows;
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
    /// use terrarium::windows;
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
    /// use terrarium::windows;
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
    /// use terrarium::windows;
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

const BACKSLASH: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;
const COLON: u16 = b':' as u16;
const DOT: u16 = b'.' as u16;

fn is_separator(unit: u16) -> bool {
    unit == BACKSLASH || unit == SLASH
}

/// The units of something that is written in ASCII.
fn ascii(text: &str) -> impl Iterator<Item = u16> + '_ {
    text.bytes().map(u16::from)
}

/// What a path starts from, where `S` is what the names in it are kept in.
#[derive(Debug, Clone)]
pub(crate) enum Volume<S = Vec<u16>> {
    /// A drive, by its letter in upper case.
    Drive(u8),
    /// A share on a server, like `\\server\share`.
    Share { server: S, share: S },
    /// Something else, like `\\.\pipe` or `\\?\Volume{...}`.
    Device(S),
}

impl<S> Volume<S>
where
    S: AsRef<[u16]>,
{
    fn tag(&self) -> u8 {
        match self {
            Self::Drive(..) => 0,
            Self::Share { .. } => 1,
            Self::Device(..) => 2,
        }
    }

    /// How it compares to another, where case does not matter, which is done
    /// a unit at a time.
    fn compare<T>(&self, other: &Volume<T>) -> Ordering
    where
        T: AsRef<[u16]>,
    {
        fn folded(name: &[u16]) -> impl Iterator<Item = u16> + '_ {
            name.iter().map(|unit| fold(*unit))
        }

        match (self, other) {
            (Self::Drive(a), Volume::Drive(b)) => a.cmp(b),
            (
                Self::Share { server, share },
                Volume::Share {
                    server: s,
                    share: t,
                },
            ) => folded(server.as_ref())
                .cmp(folded(s.as_ref()))
                .then_with(|| folded(share.as_ref()).cmp(folded(t.as_ref()))),
            (Self::Device(a), Volume::Device(b)) => folded(a.as_ref()).cmp(folded(b.as_ref())),
            _ => self.tag().cmp(&other.tag()),
        }
    }

    /// One that keeps its names.
    pub(crate) fn owned(&self) -> Volume {
        match self {
            Self::Drive(letter) => Volume::Drive(*letter),
            Self::Share { server, share } => Volume::Share {
                server: server.as_ref().to_vec(),
                share: share.as_ref().to_vec(),
            },
            Self::Device(name) => Volume::Device(name.as_ref().to_vec()),
        }
    }

    /// Write a path from the root of a volume.
    pub(crate) fn path<N: AsRef<[u16]>>(&self, names: &[N]) -> PathBuf {
        let mut out = Vec::new();

        match self {
            Volume::Drive(letter) => {
                out.extend([u16::from(*letter), COLON]);
            }
            Volume::Share { server, share } => {
                out.extend([BACKSLASH, BACKSLASH]);
                out.extend_from_slice(server.as_ref());
                out.push(BACKSLASH);
                out.extend_from_slice(share.as_ref());
            }
            Volume::Device(name) => {
                out.extend(ascii(r"\\.\"));
                out.extend_from_slice(name.as_ref());
            }
        }

        push_names(&mut out, names);
        PathBuf::from(out)
    }

    /// Write a path from the root of a volume the way that a canonical one is,
    /// which is the same except that it starts with `\\?\`.
    pub(crate) fn canonical<N: AsRef<[u16]>>(&self, names: &[N]) -> PathBuf {
        let mut out = Vec::from_iter(ascii(r"\\?\"));

        match self {
            Volume::Drive(letter) => {
                out.extend([u16::from(*letter), COLON]);
            }
            Volume::Share { server, share } => {
                out.extend(ascii(r"UNC\"));
                out.extend_from_slice(server.as_ref());
                out.push(BACKSLASH);
                out.extend_from_slice(share.as_ref());
            }
            Volume::Device(name) => {
                out.extend_from_slice(name.as_ref());
            }
        }

        push_names(&mut out, names);
        PathBuf::from(out)
    }
}

impl<S, T> PartialEq<Volume<T>> for Volume<S>
where
    S: AsRef<[u16]>,
    T: AsRef<[u16]>,
{
    fn eq(&self, other: &Volume<T>) -> bool {
        self.compare(other) == Ordering::Equal
    }
}

impl<S> Eq for Volume<S> where S: AsRef<[u16]> {}

impl<S> PartialOrd for Volume<S>
where
    S: AsRef<[u16]>,
{
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<S> Ord for Volume<S>
where
    S: AsRef<[u16]>,
{
    fn cmp(&self, other: &Self) -> Ordering {
        self.compare(other)
    }
}

impl<S> Hash for Volume<S>
where
    S: AsRef<[u16]>,
{
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut name = |name: &[u16]| {
            state.write_usize(name.len());
            for unit in name {
                state.write_u16(fold(*unit));
            }
        };

        match self {
            Self::Drive(letter) => name(&[u16::from(*letter)]),
            Self::Share { server, share } => {
                name(server.as_ref());
                name(share.as_ref());
            }
            Self::Device(device) => name(device.as_ref()),
        }

        state.write_u8(self.tag());
    }
}

/// Where a path starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Anchor<S = Vec<u16>>
where
    S: AsRef<[u16]>,
{
    /// The current directory.
    Relative,
    /// The root of the volume that the current directory is on.
    Root,
    /// The current directory of a drive, like `C:a`.
    Current(Volume<S>),
    /// The root of a volume.
    Absolute(Volume<S>),
}

#[cfg(test)]
impl Anchor<&[u16]> {
    fn owned(&self) -> Anchor {
        match self {
            Self::Relative => Anchor::Relative,
            Self::Root => Anchor::Root,
            Self::Current(volume) => Anchor::Current(volume.owned()),
            Self::Absolute(volume) => Anchor::Absolute(volume.owned()),
        }
    }
}

/// One part of a path. Going up only remains where there is nothing before
/// it to take away, at the start of a relative path.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Name(Box<[u16]>),
    Parent,
}

/// A path that has been read.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Parsed {
    pub(crate) anchor: Anchor,
    pub(crate) steps: Vec<Step>,
    /// Whether it ends with a separator, which says that it is a directory.
    pub(crate) trailing: bool,
}

/// How the names of a path are read.
#[derive(Debug, Clone, Copy)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is how one thing is read"
)]
struct Form {
    /// Whether `/` separates names as well as `\`.
    slash: bool,
    /// Whether `.` and `..` are names, which they are after `\\?\`.
    literal: bool,
    /// Whether dots and spaces at the end of the last name are taken away.
    trim: bool,
    /// Whether one dot at the end of any other name is taken away.
    dot: bool,
    /// Whether going up from the start is dropped, which it is from a root.
    rooted: bool,
}

/// One step of a path, by where it is in the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum At {
    Name(usize, usize),
    Parent,
}

/// Where the next step of a path is, and how it is read. The path is kept
/// apart from it, so that it can be shared rather than borrowed.
///
/// The steps are those of the path made whole, without anything being kept of
/// it: a name is left out if going up later takes it away, which is found by
/// reading ahead.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cursor {
    at: usize,
    form: Form,
    /// How many names have been left out that are yet to be gone up from.
    skipped: usize,
}

impl Cursor {
    /// The next part between separators, which is where it is in the path.
    fn part(&mut self, path: &[u16]) -> Option<(usize, usize)> {
        let separator = |unit: &u16| *unit == BACKSLASH || (self.form.slash && *unit == SLASH);
        let rest = path.get(self.at..)?;
        let before = rest.iter().position(|unit| !separator(unit))?;
        let start = self.at.saturating_add(before);
        let len = path.get(start..)?.iter().position(separator);
        let end = len.map_or(path.len(), |len| start.saturating_add(len));
        self.at = end;
        Some((start, end))
    }

    /// Whether a name that has just been read stays, and if it is the last
    /// that does.
    fn stays(mut self, path: &[u16]) -> Option<bool> {
        let mut names = 0usize;

        while let Some((start, end)) = self.part(path) {
            match path.get(start..end)? {
                [dot] if *dot == DOT => {}
                [a, b] if *a == DOT && *b == DOT => names = names.checked_sub(1)?,
                _ => names = names.saturating_add(1),
            }
        }

        Some(names == 0)
    }

    /// The next step of a path.
    pub(crate) fn next(&mut self, path: &Path) -> Option<At> {
        let path = path.as_wide();

        loop {
            let (start, end) = self.part(path)?;

            if self.form.literal {
                return Some(At::Name(start, end));
            }

            match path.get(start..end)? {
                [dot] if *dot == DOT => {}
                [a, b] if *a == DOT && *b == DOT => {
                    if let Some(left) = self.skipped.checked_sub(1) {
                        self.skipped = left;
                    } else if !self.form.rooted {
                        return Some(At::Parent);
                    }
                }
                name => match self.stays(path) {
                    None => self.skipped = self.skipped.saturating_add(1),
                    // The last name does not end with dots or spaces, which
                    // are taken away, and it is left out if it is nothing
                    // but those.
                    Some(true) if self.form.trim => {
                        let kept = trimmed(name).map_or(name.len(), <[u16]>::len);

                        if kept > 0 {
                            return Some(At::Name(start, start.saturating_add(kept)));
                        }
                    }
                    // Any other name that ends with one dot does not have it.
                    Some(..) => match name {
                        [.., a, b] if self.form.dot && *b == DOT && *a != DOT => {
                            return Some(At::Name(start, end.saturating_sub(1)));
                        }
                        _ => return Some(At::Name(start, end)),
                    },
                },
            }
        }
    }

    /// How many times what is left of a path goes up before any name.
    pub(crate) fn parents(mut self, path: &Path) -> usize {
        let mut count = 0usize;

        while let Some(At::Parent) = self.next(path) {
            count = count.saturating_add(1);
        }

        count
    }
}

impl Path {
    /// Read where a path starts, and where its steps start after that, which is
    /// made whole first.
    ///
    /// # Errors
    ///
    /// If it is not a path at all, like an empty one.
    pub(crate) fn read(&self) -> io::Result<(Anchor<&[u16]>, Cursor)> {
        let path = self.as_wide();

        if path.is_empty() || path.contains(&0) {
            return Err(ErrorKind::InvalidInput.into());
        }

        if let Some(rest) = strip(path, r"\\?\") {
            return verbatim(path, rest);
        }

        let (anchor, rest) = anchor(path)?;
        let trailing = path.last().is_some_and(|unit| is_separator(*unit));

        let form = Form {
            slash: true,
            literal: false,
            trim: !trailing,
            dot: true,
            rooted: matches!(anchor, Anchor::Absolute(..) | Anchor::Root),
        };

        Ok((anchor, cursor(path, rest, form)))
    }

    /// Read what a symbolic link leads to. Only a backslash separates names in
    /// one that is relative, and nothing else is changed in it but going up.
    ///
    /// # Errors
    ///
    /// If it is not a path at all, like an empty one.
    pub(crate) fn read_target(&self) -> io::Result<(Anchor<&[u16]>, Cursor)> {
        let target = self.as_wide();

        if target.is_empty() || target.contains(&0) {
            return Err(ErrorKind::InvalidInput.into());
        }

        if let Some(rest) = strip(target, r"\\?\") {
            return verbatim(target, rest);
        }

        let (anchor, rest) = anchor(target)?;

        let form = Form {
            slash: anchor != Anchor::Relative,
            literal: false,
            trim: false,
            dot: false,
            rooted: matches!(anchor, Anchor::Absolute(..) | Anchor::Root),
        };

        Ok((anchor, cursor(target, rest, form)))
    }

    /// Read a path, which is made whole first. See [`Self::read`].
    ///
    /// # Errors
    ///
    /// If it is not a path at all, like an empty one.
    #[cfg(test)]
    pub(crate) fn parse(&self) -> io::Result<Parsed> {
        let (anchor, cursor) = self.read()?;
        Ok(parsed(self, &anchor, cursor))
    }

    /// Read what a symbolic link leads to. See [`Self::read_target`].
    ///
    /// # Errors
    ///
    /// If it is not a path at all, like an empty one.
    #[cfg(test)]
    pub(crate) fn parse_target(&self) -> io::Result<Parsed> {
        let (anchor, cursor) = self.read_target()?;
        Ok(parsed(self, &anchor, cursor))
    }

    /// Whether a path ends with a separator, which says that what it leads to is
    /// a directory. Only a backslash is one after `\\?\`.
    pub(crate) fn trailing(&self) -> bool {
        let verbatim = self.is_verbatim();
        let path = self.as_wide();

        path.last()
            .is_some_and(|unit| *unit == BACKSLASH || (!verbatim && *unit == SLASH))
    }

    /// What leads to the last part of the path, like
    /// [`std::path::Path::parent`] on Windows: without separators that come
    /// after it or are doubled, or `.` other than at the start unless the path
    /// starts with `\\?\`. A drive, a share or a device that it starts from is
    /// kept, and leads nowhere by itself, like the root and the empty path.
    pub(crate) fn parent(&self) -> Option<&Self> {
        let path = self.as_wide();
        let (prefix, verbatim, drive) = std_prefix(path).unwrap_or((0, false, false));
        let separator = move |unit| unit == BACKSLASH || (!verbatim && unit == SLASH);

        // A separator after the prefix is the root whether or not the path is
        // verbatim, and every prefix but a drive has one anyway.
        let root = path.get(prefix).is_some_and(|unit| is_separator(*unit));
        let rooted = root || (prefix > 0 && !drive);
        let start = prefix.saturating_add(usize::from(root));
        let rest = path.get(start..)?;
        let dot = !rooted
            && matches!(rest, [DOT] | [DOT, ..] if rest.get(1).is_none_or(|unit| separator(*unit)));

        let before = start.saturating_add(usize::from(dot));
        let current = (dot && prefix == 0).then_some(0);
        let len = crate::platform_path::parent(path, before, current, DOT, separator, verbatim)?;
        path.get(..len).map(Self::new)
    }

    /// Where a link at this path leads to, which is `target` unless that is
    /// relative. A link at `C:link` is in the current directory of the drive,
    /// and what it leads to is from there.
    #[cfg(any(windows, test))]
    pub(crate) fn resolve(&self, target: &Self) -> PathBuf {
        let units = target.as_wide();
        let absolute = units.first().copied().is_some_and(is_separator)
            || units.get(1).is_some_and(|unit| *unit == COLON);

        if absolute {
            return target.to_path_buf();
        }

        if self.is_verbatim()
            && let Some(path) = self.resolve_verbatim(target)
        {
            return path;
        }

        self.parent()
            .map_or_else(|| target.to_path_buf(), |dir| dir.join_name(units))
    }

    /// Where a relative `target` leads from a link at this path, which starts
    /// with `\\?\`. Windows would take `..` after that as a name, so it is gone
    /// up from here, which stops at the root.
    #[cfg(any(windows, test))]
    fn resolve_verbatim(&self, target: &Self) -> Option<PathBuf> {
        let (Anchor::Absolute(volume), mut cursor) = self.read().ok()? else {
            return None;
        };

        let mut names = Vec::new();

        while let Some(at) = cursor.next(self) {
            if let At::Name(start, end) = at {
                names.push(self.as_wide().get(start..end)?);
            }
        }

        // The link itself.
        names.pop();

        let (_, mut cursor) = target.read_target().ok()?;

        while let Some(at) = cursor.next(target) {
            match at {
                At::Name(start, end) => names.push(target.as_wide().get(start..end)?),
                At::Parent => drop(names.pop()),
            }
        }

        Some(volume.canonical(&names))
    }

    /// Whether a path starts with `\\?\`, after which it is taken as it is.
    pub(crate) fn is_verbatim(&self) -> bool {
        strip(self.as_wide(), r"\\?\").is_some()
    }

    /// Whether a path is the null device, which `NUL` is in any directory and in
    /// any case, unless the path starts with `\\?\` or ends with a separator.
    /// `\\.\NUL` and `\\?\NUL` are it too.
    pub(crate) fn is_nul(&self) -> bool {
        let nul = |name: &[u16]| same_name(name, &[0x4e, 0x55, 0x4c]);

        let Ok((anchor, mut cursor)) = self.read() else {
            return false;
        };

        let mut last = None;

        while let Some(at) = cursor.next(self) {
            last = Some(at);
        }

        match (anchor, last) {
            (Anchor::Absolute(Volume::Device(name)), None) => nul(name),
            (_, Some(At::Name(start, end))) if !cursor.form.literal && !self.trailing() => {
                self.as_wide().get(start..end).is_some_and(nul)
            }
            _ => false,
        }
    }

    /// The path of a name in the directory at this path, which is written
    /// like [`Path::join`] writes it, so `C:` and a name is `C:name`.
    ///
    /// [`Path::join`]: std::path::Path::join
    pub(crate) fn join_name(&self, name: &[u16]) -> PathBuf {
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

/// Where the steps that are `rest` of a path start in it.
fn cursor(path: &[u16], rest: &[u16], form: Form) -> Cursor {
    Cursor {
        at: path.len().saturating_sub(rest.len()),
        form,
        skipped: 0,
    }
}

/// The steps of a path that has been read, which are kept.
#[cfg(test)]
fn parsed(path: &Path, anchor: &Anchor<&[u16]>, mut cursor: Cursor) -> Parsed {
    let mut steps = Vec::new();

    while let Some(at) = cursor.next(path) {
        let path = path.as_wide();
        steps.push(match at {
            At::Name(start, end) => Step::Name(path[start..end].into()),
            At::Parent => Step::Parent,
        });
    }

    let separator = if cursor.form.slash {
        is_separator
    } else {
        |unit| unit == BACKSLASH
    };

    let trailing = path.as_wide().last().is_some_and(|unit| separator(*unit)) && !steps.is_empty();

    Parsed {
        anchor: anchor.owned(),
        steps,
        trailing,
    }
}

/// Whether a name is longer than a name can be.
pub(crate) fn too_long(name: &[u16]) -> bool {
    name.len() > NAME_MAX
}

/// A name as it is when it is the last of a path, which does not end with
/// dots or spaces, if that differs from how it is on the way to something
/// else.
pub(crate) fn trimmed(name: &[u16]) -> Option<&[u16]> {
    let kept = name
        .iter()
        .rposition(|unit| !matches!(u8::try_from(*unit), Ok(b'.' | b' ')))
        .map_or(0, |at| at.saturating_add(1));

    (kept < name.len()).then(|| name.get(..kept).unwrap_or_default())
}

/// The longest that a name can be, in units.
const NAME_MAX: usize = 255;

/// Check that something can be called `name`, like NTFS does.
///
/// # Errors
///
/// With [`ErrorKind::InvalidFilename`] if it is longer than 255 units or has
/// a character in it that is not allowed in names, and with
/// [`ErrorKind::Unsupported`] if it has a colon in it, which says that it is
/// a stream of a file, since those are not kept.
pub(crate) fn check_name(name: &[u16]) -> io::Result<()> {
    if name.len() > NAME_MAX {
        return Err(ErrorKind::InvalidFilename.into());
    }

    for &unit in name {
        match u8::try_from(unit) {
            Ok(b':') => return Err(ErrorKind::Unsupported.into()),
            Ok(0..0x20 | b'<' | b'>' | b'"' | b'|' | b'?' | b'*' | b'/' | b'\\') => {
                return Err(ErrorKind::InvalidFilename.into());
            }
            _ => {}
        }
    }

    Ok(())
}

/// What a unit is compared by, like in the table that NTFS compares names by,
/// which makes each unit upper case on its own.
pub(crate) fn fold(unit: u16) -> u16 {
    if let Ok(byte) = u8::try_from(unit)
        && byte.is_ascii()
    {
        return u16::from(byte.to_ascii_uppercase());
    }

    let Some(char) = char::from_u32(u32::from(unit)) else {
        return unit;
    };

    let mut upper = char.to_uppercase();

    match (upper.next(), upper.next()) {
        (Some(upper), None) => u16::try_from(u32::from(upper)).unwrap_or(unit),
        _ => unit,
    }
}

/// Whether two names are the same where case does not matter.
pub(crate) fn same_name(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| fold(*a) == fold(*b))
}

/// The names after the root, each after a backslash.
fn push_names<N: AsRef<[u16]>>(out: &mut Vec<u16>, names: &[N]) {
    out.push(BACKSLASH);

    for (n, name) in names.iter().enumerate() {
        if n > 0 {
            out.push(BACKSLASH);
        }

        out.extend_from_slice(name.as_ref());
    }
}

/// How long the prefix of a path is the way [`std::path::Path`] reads it,
/// whether it is verbatim, and whether it is only a drive. Only the first
/// eight units are read with `/` as `\`, and case matters, like in std.
fn std_prefix(path: &[u16]) -> Option<(usize, bool, bool)> {
    let unit = |at: usize| {
        let unit = *path.get(at)?;
        Some(if at < 8 && unit == SLASH {
            BACKSLASH
        } else {
            unit
        })
    };

    let starts = |at: usize, text: &str| {
        ascii(text)
            .enumerate()
            .all(|(n, expected)| unit(at.saturating_add(n)) == Some(expected))
    };

    let next = |path, verbatim: bool| {
        first(path, |unit| {
            unit == BACKSLASH || (!verbatim && unit == SLASH)
        })
    };

    let is_drive = |path: &[u16]| matches!(path, [letter, colon, ..] if u8::try_from(*letter).is_ok_and(|letter| letter.is_ascii_alphabetic()) && *colon == COLON);

    if !starts(0, r"\\") {
        return is_drive(path).then_some((2, false, true));
    }

    if starts(2, r"?\") && !path.get(..4)?.contains(&SLASH) {
        if starts(4, r"UNC\") {
            let (server, rest) = next(path.get(8..)?, true);
            let (share, _) = next(rest, true);
            let mut len = server.len().saturating_add(8);

            if !share.is_empty() {
                len = len.saturating_add(share.len()).saturating_add(1);
            }

            return Some((len, true, false));
        }

        let rest = path.get(4..)?;

        if is_drive(rest) && rest.get(2).is_none_or(|unit| *unit == BACKSLASH) {
            return Some((6, true, false));
        }

        let (name, _) = next(rest, true);
        return Some((name.len().saturating_add(4), true, false));
    }

    if starts(2, r".\") {
        let (name, _) = next(path.get(4..)?, false);
        return Some((name.len().saturating_add(4), false, false));
    }

    let (server, rest) = next(path.get(2..)?, false);
    let (share, _) = next(rest, false);
    let unc = !server.is_empty() && !share.is_empty();
    let len = server.len().saturating_add(share.len()).saturating_add(3);
    unc.then_some((len, false, false))
}

/// What is after something that is written in ASCII, where case does not
/// matter.
fn strip<'a>(path: &'a [u16], prefix: &str) -> Option<&'a [u16]> {
    let (head, rest) = path.split_at_checked(prefix.len())?;
    let same = head
        .iter()
        .zip(ascii(prefix))
        .all(|(a, b)| fold(*a) == fold(b));
    same.then_some(rest)
}

/// The first name, and what is after the separator that follows it.
fn first(path: &[u16], separator: impl Fn(u16) -> bool) -> (&[u16], &[u16]) {
    let mut parts = path.splitn(2, |unit| separator(*unit));

    (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    )
}

/// A drive letter, like `C:`, in upper case.
fn drive(name: &[u16]) -> Option<u8> {
    let [letter, colon] = name else {
        return None;
    };

    let letter = u8::try_from(*letter).ok()?;
    (letter.is_ascii_alphabetic() && *colon == COLON).then(|| letter.to_ascii_uppercase())
}

/// A volume in the namespace of devices, like `C:` or `pipe`.
fn device(name: &[u16]) -> io::Result<Volume<&[u16]>> {
    match drive(name) {
        Some(letter) => Ok(Volume::Drive(letter)),
        None if name.is_empty() => Err(ErrorKind::InvalidInput.into()),
        None => Ok(Volume::Device(name)),
    }
}

/// A path that starts with `\\?\`, of which nothing is changed.
fn verbatim<'a>(path: &'a [u16], rest: &'a [u16]) -> io::Result<(Anchor<&'a [u16]>, Cursor)> {
    let is_backslash = |unit| unit == BACKSLASH;

    let (volume, rest) = if let Some(rest) = strip(rest, r"UNC\") {
        let (server, rest) = first(rest, is_backslash);
        let (share, rest) = first(rest, is_backslash);
        (share_volume(server, share)?, rest)
    } else {
        let (name, rest) = first(rest, is_backslash);
        (device(name)?, rest)
    };

    let form = Form {
        slash: false,
        literal: true,
        trim: false,
        dot: false,
        rooted: true,
    };

    Ok((Anchor::Absolute(volume), cursor(path, rest, form)))
}

fn share_volume<'a>(server: &'a [u16], share: &'a [u16]) -> io::Result<Volume<&'a [u16]>> {
    if server.is_empty() || share.is_empty() {
        return Err(ErrorKind::InvalidInput.into());
    }

    Ok(Volume::Share { server, share })
}

/// Where a path that is not taken as it is starts from, and the rest of it.
fn anchor(path: &[u16]) -> io::Result<(Anchor<&[u16]>, &[u16])> {
    match path {
        [a, b, rest @ ..] if is_separator(*a) && is_separator(*b) => {
            // A device, like `\\.\pipe`, which `?` also is when it is not
            // written exactly like `\\?\`.
            if let [dot, separator, rest @ ..] = rest
                && (*dot == u16::from(b'.') || *dot == u16::from(b'?'))
                && is_separator(*separator)
            {
                let (name, rest) = first(rest, is_separator);
                return Ok((Anchor::Absolute(device(name)?), rest));
            }

            let (server, rest) = first(rest, is_separator);
            let (share, rest) = first(rest, is_separator);
            Ok((Anchor::Absolute(share_volume(server, share)?), rest))
        }
        [letter, colon, rest @ ..] if let Some(letter) = drive(&[*letter, *colon]) => match rest {
            [separator, rest @ ..] if is_separator(*separator) => {
                Ok((Anchor::Absolute(Volume::Drive(letter)), rest))
            }
            rest => Ok((Anchor::Current(Volume::Drive(letter)), rest)),
        },
        [separator, rest @ ..] if is_separator(*separator) => Ok((Anchor::Root, rest)),
        rest => Ok((Anchor::Relative, rest)),
    }
}
