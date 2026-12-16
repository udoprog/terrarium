//! Paths on Windows, which are 16-bit units that do not have to be valid
//! UTF-16. Both `\` and `/` separate names, and a path can start from a drive,
//! a share, or a device, each of which is written in a few ways.
//!
//! Windows makes paths whole before anything looks at them, so `..` takes
//! away the name before it no matter what that is, unless the path starts with
//! `\\?\`, which is taken as it is.

use core::cmp::Ordering;
use core::hash::{Hash, Hasher};
use std::io::{self, ErrorKind};

use alloc::boxed::Box;
use alloc::vec::Vec;

const BACKSLASH: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;
const COLON: u16 = b':' as u16;

fn is_separator(unit: u16) -> bool {
    unit == BACKSLASH || unit == SLASH
}

/// The units of something that is written in ASCII.
fn ascii(text: &str) -> impl Iterator<Item = u16> + '_ {
    text.bytes().map(u16::from)
}

/// What a path starts from.
#[derive(Debug, Clone)]
pub(crate) enum Volume {
    /// A drive, by its letter in upper case.
    Drive(u8),
    /// A share on a server, like `\\server\share`.
    Share { server: Vec<u16>, share: Vec<u16> },
    /// Something else, like `\\.\pipe` or `\\?\Volume{...}`.
    Device(Vec<u16>),
}

impl Volume {
    /// What it is compared by, where case does not matter.
    fn key(&self) -> (u8, Vec<u16>, Vec<u16>) {
        let fold = |name: &[u16]| name.iter().map(|unit| fold(*unit)).collect();

        match self {
            Self::Drive(letter) => (0, Vec::from([u16::from(*letter)]), Vec::new()),
            Self::Share { server, share } => (1, fold(server), fold(share)),
            Self::Device(name) => (2, fold(name), Vec::new()),
        }
    }
}

impl PartialEq for Volume {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Volume {}

impl PartialOrd for Volume {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Volume {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
    }
}

impl Hash for Volume {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

/// Where a path starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Anchor {
    /// The current directory.
    Relative,
    /// The root of the volume that the current directory is on.
    Root,
    /// The current directory of a drive, like `C:a`.
    Current(Volume),
    /// The root of a volume.
    Absolute(Volume),
}

/// One part of a path. Going up only remains where there is nothing before
/// it to take away, at the start of a relative path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Name(Box<[u16]>),
    Parent,
}

/// A path that has been read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Parsed {
    pub(crate) anchor: Anchor,
    pub(crate) steps: Vec<Step>,
    /// Whether it ends with a separator, which says that it is a directory.
    pub(crate) trailing: bool,
}

/// Read a path, which is made whole first.
///
/// # Errors
///
/// If it is not a path at all, like an empty one.
pub(crate) fn parse(path: &[u16]) -> io::Result<Parsed> {
    if path.is_empty() || path.contains(&0) {
        return Err(ErrorKind::InvalidInput.into());
    }

    if let Some(rest) = strip(path, r"\\?\") {
        return verbatim(rest);
    }

    let (anchor, rest) = anchor(path)?;
    let mut steps = steps(rest, is_separator, &anchor);
    let trailing = path.last().is_some_and(|unit| is_separator(*unit)) && !steps.is_empty();

    // The last name does not end with dots or spaces, which are taken away.
    if !trailing && let Some(Step::Name(name)) = steps.last_mut() {
        let kept = name
            .iter()
            .rposition(|unit| !matches!(u8::try_from(*unit), Ok(b'.' | b' ')))
            .map_or(0, |at| at + 1);

        if kept == 0 {
            steps.pop();
        } else if kept < name.len() {
            *name = name[..kept].into();
        }
    }

    Ok(Parsed {
        anchor,
        steps,
        trailing,
    })
}

/// Read what a symbolic link leads to. Only a backslash separates names in
/// one that is relative, and nothing else is changed in it but going up.
///
/// # Errors
///
/// If it is not a path at all, like an empty one.
pub(crate) fn parse_link(target: &[u16]) -> io::Result<Parsed> {
    if target.is_empty() || target.contains(&0) {
        return Err(ErrorKind::InvalidInput.into());
    }

    if let Some(rest) = strip(target, r"\\?\") {
        return verbatim(rest);
    }

    let (anchor, rest) = anchor(target)?;

    let steps = match anchor {
        Anchor::Relative => steps(rest, |unit| unit == BACKSLASH, &anchor),
        _ => steps(rest, is_separator, &anchor),
    };

    let trailing = target.last() == Some(&BACKSLASH) && !steps.is_empty();

    Ok(Parsed {
        anchor,
        steps,
        trailing,
    })
}

/// Write a path from the root of a volume.
pub(crate) fn write<N: AsRef<[u16]>>(volume: &Volume, names: &[N]) -> Vec<u16> {
    let mut out = Vec::new();

    match volume {
        Volume::Drive(letter) => {
            out.extend([u16::from(*letter), COLON]);
        }
        Volume::Share { server, share } => {
            out.extend([BACKSLASH, BACKSLASH]);
            out.extend_from_slice(server);
            out.push(BACKSLASH);
            out.extend_from_slice(share);
        }
        Volume::Device(name) => {
            out.extend(ascii(r"\\.\"));
            out.extend_from_slice(name);
        }
    }

    push_names(&mut out, names);
    out
}

/// Write a path from the root of a volume the way that a canonical one is,
/// which is the same except that it starts with `\\?\`.
pub(crate) fn canonical<N: AsRef<[u16]>>(volume: &Volume, names: &[N]) -> Vec<u16> {
    let mut out = Vec::from_iter(ascii(r"\\?\"));

    match volume {
        Volume::Drive(letter) => {
            out.extend([u16::from(*letter), COLON]);
        }
        Volume::Share { server, share } => {
            out.extend(ascii(r"UNC\"));
            out.extend_from_slice(server);
            out.push(BACKSLASH);
            out.extend_from_slice(share);
        }
        Volume::Device(name) => {
            out.extend_from_slice(name);
        }
    }

    push_names(&mut out, names);
    out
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

/// The steps of a path that is not taken as it is, where going up takes away
/// the name before.
fn steps(rest: &[u16], separator: impl Fn(u16) -> bool, anchor: &Anchor) -> Vec<Step> {
    let rooted = matches!(anchor, Anchor::Absolute(..) | Anchor::Root);
    let mut steps = Vec::new();

    for name in rest.split(|unit| separator(*unit)) {
        match name {
            [] => {}
            [dot] if *dot == u16::from(b'.') => {}
            [a, b] if *a == u16::from(b'.') && *b == u16::from(b'.') => match steps.last() {
                Some(Step::Name(..)) => drop(steps.pop()),
                // There is nothing above the root.
                _ if rooted => {}
                _ => steps.push(Step::Parent),
            },
            name => steps.push(Step::Name(name.into())),
        }
    }

    steps
}

/// What is after something that is written in ASCII, where case does not
/// matter.
fn strip<'a>(path: &'a [u16], prefix: &str) -> Option<&'a [u16]> {
    let len = prefix.len();
    let head = path.get(..len)?;
    let same = head
        .iter()
        .zip(ascii(prefix))
        .all(|(a, b)| fold(*a) == fold(b));
    same.then(|| &path[len..])
}

/// The first name, and what is after the separator that follows it.
fn first(path: &[u16], separator: impl Fn(u16) -> bool) -> (&[u16], &[u16]) {
    match path.iter().position(|unit| separator(*unit)) {
        Some(at) => (&path[..at], &path[at + 1..]),
        None => (path, &[]),
    }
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
fn device(name: &[u16]) -> io::Result<Volume> {
    match drive(name) {
        Some(letter) => Ok(Volume::Drive(letter)),
        None if name.is_empty() => Err(ErrorKind::InvalidInput.into()),
        None => Ok(Volume::Device(name.to_vec())),
    }
}

/// A path that starts with `\\?\`, of which nothing is changed.
fn verbatim(rest: &[u16]) -> io::Result<Parsed> {
    let is_backslash = |unit| unit == BACKSLASH;

    let (volume, rest) = if let Some(rest) = strip(rest, r"UNC\") {
        let (server, rest) = first(rest, is_backslash);
        let (share, rest) = first(rest, is_backslash);
        (share_volume(server, share)?, rest)
    } else {
        let (name, rest) = first(rest, is_backslash);
        (device(name)?, rest)
    };

    let steps = rest
        .split(|unit| *unit == BACKSLASH)
        .filter(|name| !name.is_empty())
        .map(|name| Step::Name(name.into()))
        .collect::<Vec<_>>();

    let trailing = rest.last() == Some(&BACKSLASH) && !steps.is_empty();

    Ok(Parsed {
        anchor: Anchor::Absolute(volume),
        steps,
        trailing,
    })
}

fn share_volume(server: &[u16], share: &[u16]) -> io::Result<Volume> {
    if server.is_empty() || share.is_empty() {
        return Err(ErrorKind::InvalidInput.into());
    }

    Ok(Volume::Share {
        server: server.to_vec(),
        share: share.to_vec(),
    })
}

/// Where a path that is not taken as it is starts from, and the rest of it.
fn anchor(path: &[u16]) -> io::Result<(Anchor, &[u16])> {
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

/// A path made of 16-bit units. On Windows that is what it is made of, and
/// elsewhere, where this is only tested, it is text with `/` between names,
/// which is what separates them there.
pub(crate) fn to_path(units: &[u16]) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(units).into()
    }

    #[cfg(not(windows))]
    {
        alloc::string::String::from_utf16_lossy(units)
            .replace('\\', "/")
            .into()
    }
}

/// What a path is made of, see [`to_path`].
pub(crate) fn from_path(path: &std::path::Path) -> Vec<u16> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().collect()
    }

    #[cfg(not(windows))]
    {
        path.to_string_lossy()
            .replace('/', "\\")
            .encode_utf16()
            .collect()
    }
}

/// What a path is made of, which can't be borrowed, since that is not how
/// Windows paths are kept by [`std`]. See [`from_path`].
pub(crate) fn units(path: &std::path::Path) -> alloc::borrow::Cow<'_, [u16]> {
    alloc::borrow::Cow::Owned(from_path(path))
}
