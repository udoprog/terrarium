//! Paths on Unix, which are bytes. Only `/` means anything, and a name is
//! whatever bytes are between them, which is not text in any encoding.

use std::io::{self, ErrorKind};

use alloc::vec::Vec;

use super::{Anchor, Parsed, Platform, Step};

const SEPARATOR: u8 = b'/';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unix;

impl Platform for Unix {
    type Unit = u8;
    /// There is only one.
    type Volume = ();

    fn parse(path: &[u8]) -> io::Result<Parsed<Self>> {
        if path.is_empty() || path.contains(&0) {
            return Err(ErrorKind::InvalidInput.into());
        }

        let anchor = match path.first() {
            Some(&SEPARATOR) => Anchor::Absolute(()),
            _ => Anchor::Relative,
        };

        // Going up is done by what is there, since a symbolic link can lead
        // somewhere else.
        let steps = path
            .split(|unit| *unit == SEPARATOR)
            .filter(|name| !name.is_empty())
            .map(|name| match name {
                b"." => Step::Current,
                b".." => Step::Parent,
                name => Step::Name(name.to_vec()),
            });

        let steps = steps.collect::<Vec<_>>();
        let trailing = path.last() == Some(&SEPARATOR) && !steps.is_empty();

        Ok(Parsed {
            anchor,
            steps,
            trailing,
        })
    }

    fn write((): &(), names: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::from([SEPARATOR]);

        for (n, name) in names.iter().enumerate() {
            if n > 0 {
                out.push(SEPARATOR);
            }

            out.extend_from_slice(name);
        }

        out
    }

    fn fold(unit: u8) -> u8 {
        unit.to_ascii_uppercase()
    }
}
