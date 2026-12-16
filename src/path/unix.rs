//! Paths on Unix, which are bytes. Only `/` means anything, and a name is
//! whatever bytes are between them, which is not text in any encoding.

use std::io::{self, ErrorKind};

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

const SEPARATOR: u8 = b'/';

/// A path that has been read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Parsed {
    /// Whether it starts from the root, rather than the current directory.
    pub(crate) absolute: bool,
    pub(crate) steps: Vec<Step>,
    /// Whether it ends with a separator, which says that it is a directory.
    pub(crate) trailing: bool,
}

impl Parsed {
    /// The steps up to the last name, and that name.
    ///
    /// # Errors
    ///
    /// If it does not end with a name, like `/` or `a/..`.
    pub(crate) fn split_last(mut self) -> io::Result<(Self, Box<[u8]>)> {
        while let Some(Step::Current) = self.steps.last() {
            self.steps.pop();
        }

        match self.steps.pop() {
            Some(Step::Name(name)) => Ok((self, name)),
            _ => Err(ErrorKind::InvalidInput.into()),
        }
    }
}

/// One part of a path. Going up is done by what is there, since a symbolic
/// link can lead somewhere else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Name(Box<[u8]>),
    Parent,
    Current,
}

/// Read a path.
///
/// # Errors
///
/// If it is not a path at all, like an empty one.
pub(crate) fn parse(path: &[u8]) -> io::Result<Parsed> {
    if path.is_empty() || path.contains(&0) {
        return Err(ErrorKind::InvalidInput.into());
    }

    let steps = path
        .split(|unit| *unit == SEPARATOR)
        .filter(|name| !name.is_empty())
        .map(|name| match name {
            b"." => Step::Current,
            b".." => Step::Parent,
            name => Step::Name(name.into()),
        });

    let steps = steps.collect::<Vec<_>>();
    let trailing = path.last() == Some(&SEPARATOR) && !steps.is_empty();

    Ok(Parsed {
        absolute: path.first() == Some(&SEPARATOR),
        steps,
        trailing,
    })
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

    let lower = |text: &str| {
        text.chars()
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    lower(a) == lower(b)
}

/// A path made of bytes. On Unix that is what it is made of, and elsewhere,
/// where this is only tested, it is text with `/` between names.
#[cfg(feature = "staged")]
pub(crate) fn to_path(units: &[u8]) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(units).into()
    }

    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(units).into_owned().into()
    }
}

/// What a path is made of, see [`to_path`].
#[cfg(feature = "staged")]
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
