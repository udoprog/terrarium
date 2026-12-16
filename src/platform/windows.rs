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

use alloc::vec::Vec;

use super::{Anchor, Parsed, Platform, Step};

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
        let fold = |name: &[u16]| name.iter().map(|unit| Windows::fold(*unit)).collect();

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Windows;

impl Platform for Windows {
    type Unit = u16;
    type Volume = Volume;

    fn parse(path: &[u16]) -> io::Result<Parsed<Self>> {
        if path.is_empty() || path.contains(&0) {
            return Err(ErrorKind::InvalidInput.into());
        }

        if let Some(rest) = strip(path, r"\\?\") {
            return verbatim(rest);
        }

        let (anchor, rest) = anchor(path)?;
        let rooted = matches!(anchor, Anchor::Absolute(..) | Anchor::Root);
        let mut steps = Vec::new();

        for name in rest.split(|unit| is_separator(*unit)) {
            match name {
                [] => {}
                [dot] if *dot == u16::from(b'.') => {}
                [a, b] if *a == u16::from(b'.') && *b == u16::from(b'.') => match steps.last() {
                    Some(Step::Name(..)) => drop(steps.pop()),
                    // There is nothing above the root.
                    _ if rooted => {}
                    _ => steps.push(Step::Parent),
                },
                name => steps.push(Step::Name(name.to_vec())),
            }
        }

        let trailing = path.last().is_some_and(|unit| is_separator(*unit)) && !steps.is_empty();

        Ok(Parsed {
            anchor,
            steps,
            trailing,
        })
    }

    fn write(volume: &Volume, names: &[&[u16]]) -> Vec<u16> {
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

        out.push(BACKSLASH);

        for (n, name) in names.iter().enumerate() {
            if n > 0 {
                out.push(BACKSLASH);
            }

            out.extend_from_slice(name);
        }

        out
    }

    /// Like the table that NTFS compares names by, which makes each unit upper
    /// case on its own.
    fn fold(unit: u16) -> u16 {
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
}

/// What is after something that is written in ASCII, where case does not
/// matter.
fn strip<'a>(path: &'a [u16], prefix: &str) -> Option<&'a [u16]> {
    let len = prefix.len();
    let head = path.get(..len)?;
    let same = head
        .iter()
        .zip(ascii(prefix))
        .all(|(a, b)| Windows::fold(*a) == Windows::fold(b));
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

/// A path that starts with `\\?\`, of which nothing is changed.
fn verbatim(rest: &[u16]) -> io::Result<Parsed<Windows>> {
    let is_backslash = |unit| unit == BACKSLASH;

    let (volume, rest) = if let Some(rest) = strip(rest, r"UNC\") {
        let (server, rest) = first(rest, is_backslash);
        let (share, rest) = first(rest, is_backslash);
        (share_volume(server, share)?, rest)
    } else {
        let (name, rest) = first(rest, is_backslash);

        let volume = match drive(name) {
            Some(letter) => Volume::Drive(letter),
            None if name.is_empty() => return Err(ErrorKind::InvalidInput.into()),
            None => Volume::Device(name.to_vec()),
        };

        (volume, rest)
    };

    let steps = rest
        .split(|unit| *unit == BACKSLASH)
        .filter(|name| !name.is_empty())
        .map(|name| Step::Name(name.to_vec()))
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
fn anchor(path: &[u16]) -> io::Result<(Anchor<Volume>, &[u16])> {
    match path {
        [a, b, rest @ ..] if is_separator(*a) && is_separator(*b) => {
            // A device, like `\\.\pipe`.
            if let [dot, separator, rest @ ..] = rest
                && *dot == u16::from(b'.')
                && is_separator(*separator)
            {
                let (name, rest) = first(rest, is_separator);

                let volume = match drive(name) {
                    Some(letter) => Volume::Drive(letter),
                    None if name.is_empty() => return Err(ErrorKind::InvalidInput.into()),
                    None => Volume::Device(name.to_vec()),
                };

                return Ok((Anchor::Absolute(volume), rest));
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
