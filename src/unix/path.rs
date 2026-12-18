//! Paths on Unix, which are bytes. Only `/` means anything, and a name is
//! whatever bytes are between them, which is not text in any encoding.

use core::fmt;
use std::io::{self, ErrorKind};
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
#[cfg(unix)]
use std::path::PathBuf as StdPathBuf;

use alloc::borrow::Cow;
use alloc::string::String;
#[cfg(any(test, feature = "staged"))]
use alloc::vec::Vec;

use crate::unix::memory::CaseFolding;

crate::platform_path::platform_path! {
    /// A path that behaves like on Unix, which is made of bytes.
    ///
    /// This is what the filesystems that behave like on Unix take paths as,
    /// which anything made of bytes can be borrowed as.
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
    Path,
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
    PathBuf,
    u8, as_bytes, debug,
    [str, String],
    unix, "", r#"b"/dir".to_vec()"#,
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

/// Whether something can be a path at all, which an empty one can't, nor one
/// with a zero in it.
///
/// # Errors
///
/// With [`ErrorKind::InvalidInput`] if it is not a path.
pub(crate) fn check(path: &[u8]) -> io::Result<()> {
    if path.is_empty() || path.contains(&0) {
        return Err(ErrorKind::InvalidInput.into());
    }

    Ok(())
}

/// Whether a path starts from the root, rather than the current directory.
pub(crate) fn is_absolute(path: &[u8]) -> bool {
    path.first() == Some(&SEPARATOR)
}

/// Where the next part of a path is in it, if there is one.
pub(crate) fn next(path: &[u8]) -> Option<(usize, usize)> {
    let start = path.iter().position(|unit| *unit != SEPARATOR)?;
    let len = path[start..]
        .iter()
        .position(|unit| *unit == SEPARATOR)
        .unwrap_or(path.len() - start);
    Some((start, start + len))
}

/// The next step of a path, and what is left of it after that.
pub(crate) fn step(path: &[u8]) -> Option<(Step<'_>, &[u8])> {
    let (start, end) = next(path)?;
    Some((Step::of(&path[start..end]), &path[end..]))
}

/// The steps of a path, in order.
#[cfg(test)]
pub(crate) fn steps(mut path: &[u8]) -> impl Iterator<Item = Step<'_>> {
    core::iter::from_fn(move || {
        let (step, rest) = step(path)?;
        path = rest;
        Some(step)
    })
}

/// What leads to the last name of a path, and that name. What leads there is
/// empty if it is the current directory.
///
/// # Errors
///
/// With [`ErrorKind::InvalidInput`] if it does not end with a name, like `/`
/// or `a/..`.
pub(crate) fn split_last(path: &[u8]) -> io::Result<(&[u8], &[u8])> {
    let mut rest = path;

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
        .map_or(0, |n| n + 1);

    match &rest[start..] {
        b".." => Err(ErrorKind::InvalidInput.into()),
        name => Ok((&rest[..start], name)),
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

/// How a path ends: what leads to its last part, which is empty for the
/// current directory, what that part is, and whether separators come after it,
/// which say that it has to be a directory.
///
/// # Errors
///
/// With [`ErrorKind::InvalidInput`] if it is not a path at all.
pub(crate) fn last(path: &[u8]) -> io::Result<(&[u8], Last<'_>, bool)> {
    check(path)?;

    let end = path
        .iter()
        .rposition(|unit| *unit != SEPARATOR)
        .map_or(0, |at| at + 1);

    if end == 0 {
        return Ok((&path[..1], Last::Root, false));
    }

    let slash = end < path.len();
    let start = path[..end]
        .iter()
        .rposition(|unit| *unit == SEPARATOR)
        .map_or(0, |at| at + 1);

    let last = match &path[start..end] {
        b"." => Last::Current,
        b".." => Last::Parent,
        name => Last::Name(name),
    };

    Ok((&path[..start], last, slash))
}

/// Whether a path ends with separators after a name, which says that it has
/// to be a directory, and that a link there is followed to see that it is.
pub(crate) fn trailing(path: &[u8]) -> bool {
    path.last() == Some(&SEPARATOR) && path.iter().any(|unit| *unit != SEPARATOR)
}

/// Write a path from the root.
#[cfg(any(test, feature = "staged"))]
pub(crate) fn write<N: AsRef<[u8]>>(names: &[N]) -> Vec<u8> {
    let mut out = Vec::from([SEPARATOR]);

    for (n, name) in names.iter().enumerate() {
        if n > 0 {
            out.push(SEPARATOR);
        }

        out.extend_from_slice(name.as_ref());
    }

    out
}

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
