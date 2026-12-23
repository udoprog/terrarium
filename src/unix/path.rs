//! Paths on Unix, which are bytes. Only `/` means anything, and a name is
//! whatever bytes are between them, which is not text in any encoding.

#![cfg_attr(
    not(any(feature = "memory", feature = "staged")),
    allow(
        dead_code,
        reason = "how paths are read is for the filesystems in memory"
    )
)]

use core::mem;
use std::io::{self, ErrorKind};

#[cfg(any(feature = "memory", feature = "staged"))]
use alloc::borrow::Cow;
#[cfg(any(feature = "memory", feature = "staged"))]
use alloc::string::String;
#[cfg(any(feature = "memory", feature = "staged"))]
use alloc::vec::Vec;

#[cfg(any(feature = "memory", feature = "staged"))]
use crate::unix::memory::CaseFolding;
use crate::unix::{Path, PathBuf};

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

/// Whether something can be a path at all, which an empty one can't, nor
/// one with a zero in it.
///
/// # Errors
///
/// With [`ErrorKind::InvalidInput`] if it is not a path.
pub(crate) fn check(path: &Path) -> io::Result<()> {
    let bytes = path.as_bytes();

    if bytes.is_empty() || bytes.contains(&0) {
        return Err(ErrorKind::InvalidInput.into());
    }

    Ok(())
}

/// Whether there is nothing in the path, which is where what is left of
/// one can be, but which is not a path that can be given.
pub(crate) fn is_empty(path: &Path) -> bool {
    path.as_bytes().is_empty()
}

/// Whether the path starts from the root, rather than the current
/// directory.
pub(crate) fn is_absolute(path: &Path) -> bool {
    path.as_bytes().first() == Some(&SEPARATOR)
}

/// Where the next part of the path is in it, if there is one.
pub(crate) fn part(path: &Path) -> Option<(usize, usize)> {
    let bytes = path.as_bytes();
    let start = bytes.iter().position(|unit| *unit != SEPARATOR)?;
    let rest = bytes.get(start..)?;
    let len = rest
        .iter()
        .position(|unit| *unit == SEPARATOR)
        .unwrap_or(rest.len());
    Some((start, start.saturating_add(len)))
}

/// The next step of the path, and what is left of it after that.
pub(crate) fn step(path: &Path) -> Option<(Step<'_>, &Path)> {
    let (start, end) = part(path)?;
    let bytes = path.as_bytes();
    Some((
        Step::of(bytes.get(start..end)?),
        Path::new(bytes.get(end..)?),
    ))
}

/// The steps of the path, in order.
#[cfg(test)]
pub(crate) fn steps(path: &Path) -> impl Iterator<Item = Step<'_>> {
    let mut path = path;

    core::iter::from_fn(move || {
        let (step, rest) = crate::unix::path::step(path)?;
        path = rest;
        Some(step)
    })
}

/// What leads to the last part of the path, like
/// [`std::path::Path::parent`]: without separators that come after it or
/// are doubled, or `.` other than at the start. The root and the empty
/// path lead nowhere, and `.` leads to the empty path.
pub(crate) fn parent(path: &Path) -> Option<&Path> {
    let bytes = path.as_bytes();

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

    bytes.get(..len).map(Path::new)
}

/// What leads to the last name of the path, and that name. What leads
/// there is empty if it is the current directory.
///
/// # Errors
///
/// With [`ErrorKind::InvalidInput`] if it does not end with a name, like
/// `/` or `a/..`.
pub(crate) fn split_last(path: &Path) -> io::Result<(&Path, &[u8])> {
    let mut rest = path.as_bytes();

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
        Some((leading, name)) => Ok((Path::new(leading), name)),
    }
}

/// How the path ends: what leads to its last part, which is empty for the
/// current directory, what that part is, and whether separators come
/// after it, which say that it has to be a directory.
///
/// # Errors
///
/// With [`ErrorKind::InvalidInput`] if it is not a path at all.
pub(crate) fn last(path: &Path) -> io::Result<(&Path, Last<'_>, bool)> {
    check(path)?;
    let bytes = path.as_bytes();

    let end = bytes
        .iter()
        .rposition(|unit| *unit != SEPARATOR)
        .map_or(0, |at| at.saturating_add(1));

    if end == 0 {
        return Ok((
            Path::new(bytes.get(..1).unwrap_or_default()),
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

    Ok((Path::new(leading), last, slash))
}

/// Whether the path ends with separators after a name, which says that it
/// has to be a directory, and that a link there is followed to see that it
/// is.
pub(crate) fn trailing(path: &Path) -> bool {
    let bytes = path.as_bytes();
    bytes.last() == Some(&SEPARATOR) && bytes.iter().any(|unit| *unit != SEPARATOR)
}

/// What is left of the path from `at` on, which is where a part of it
/// starts or ends.
pub(crate) fn tail(path: &Path, at: usize) -> &Path {
    Path::new(path.as_bytes().get(at..).unwrap_or_default())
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
pub(crate) fn trim_end_separators(path: &Path) -> &Path {
    let bytes = path.as_bytes();
    let end = bytes
        .iter()
        .rposition(|unit| *unit != SEPARATOR)
        .map_or(bytes.len().min(1), |at| at.saturating_add(1));
    Path::new(bytes.get(..end).unwrap_or_default())
}

/// Add a name after a separator, which is how a path is written from the
/// root, where the root itself is empty until it is [`rooted`].
pub(crate) fn push_name(out: &mut PathBuf, name: &[u8]) {
    let mut path = mem::take(out).into_vec();
    path.push(SEPARATOR);
    path.extend_from_slice(name);
    *out = PathBuf::from(path);
}

/// Take away the last name and the separator before it.
pub(crate) fn pop_name(out: &mut PathBuf) {
    let mut path = mem::take(out).into_vec();
    let end = path
        .iter()
        .rposition(|unit| *unit == SEPARATOR)
        .unwrap_or(0);
    path.truncate(end);
    *out = PathBuf::from(path);
}

/// Take away every name.
pub(crate) fn clear(out: &mut PathBuf) {
    let mut path = mem::take(out).into_vec();
    path.clear();
    *out = PathBuf::from(path);
}

/// The path written by [`push_name`], which is `/` for the root.
pub(crate) fn rooted(path: PathBuf) -> PathBuf {
    let mut path = path.into_vec();

    if path.is_empty() {
        path.push(SEPARATOR);
    }

    PathBuf::from(path)
}

/// The path from the root through `names`.
#[cfg(any(feature = "memory", feature = "staged"))]
pub(crate) fn from_names<N: AsRef<[u8]>>(names: &[N]) -> PathBuf {
    let mut out = Vec::from([SEPARATOR]);

    for (n, name) in names.iter().enumerate() {
        if n > 0 {
            out.push(SEPARATOR);
        }

        out.extend_from_slice(name.as_ref());
    }

    PathBuf::from(out)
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
