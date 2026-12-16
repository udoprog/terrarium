//! Paths on Unix, which are bytes. Only `/` means anything, and a name is
//! whatever bytes are between them, which is not text in any encoding.

use std::io::{self, ErrorKind};

use alloc::vec::Vec;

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

/// Write a path from the root.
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

/// Whether two names are the same where case does not matter, which like on
/// macOS is by what is text in each of them.
pub(crate) fn same_name(a: &[u8], b: &[u8]) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }

    let (Ok(a), Ok(b)) = (str::from_utf8(a), str::from_utf8(b)) else {
        return false;
    };

    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

/// A path made of bytes. On Unix that is what it is made of, and elsewhere,
/// where this is only tested, it is text with `/` between names.
pub(crate) fn to_path(units: &[u8]) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(units).into()
    }

    #[cfg(not(unix))]
    {
        alloc::string::String::from_utf8_lossy(units)
            .into_owned()
            .into()
    }
}

/// What a path is made of, see [`to_path`].
pub(crate) fn from_path(path: &std::path::Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }

    #[cfg(not(unix))]
    {
        path.to_string_lossy().replace('\\', "/").into_bytes()
    }
}

/// What a path is made of, which is borrowed on Unix. See [`from_path`].
pub(crate) fn units(path: &std::path::Path) -> alloc::borrow::Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        alloc::borrow::Cow::Borrowed(path.as_os_str().as_bytes())
    }

    #[cfg(not(unix))]
    {
        alloc::borrow::Cow::Owned(from_path(path))
    }
}

/// A path made of bytes, which is borrowed on Unix. See [`to_path`].
pub(crate) fn as_path(units: &[u8]) -> alloc::borrow::Cow<'_, std::path::Path> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        alloc::borrow::Cow::Borrowed(std::path::Path::new(std::ffi::OsStr::from_bytes(units)))
    }

    #[cfg(not(unix))]
    {
        alloc::borrow::Cow::Owned(to_path(units))
    }
}
