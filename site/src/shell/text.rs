//! Formatting shared by both shells.

use std::io;

use terrarium::unix::SystemTime;
use terrarium::{unix, windows};

/// What a Unix tool says an error is, like `strerror`.
pub(crate) fn unix_error(error: &io::Error) -> String {
    use io::ErrorKind::*;

    let text = match error.kind() {
        NotFound => "No such file or directory",
        AlreadyExists => "File exists",
        NotADirectory => "Not a directory",
        IsADirectory => "Is a directory",
        DirectoryNotEmpty => "Directory not empty",
        PermissionDenied => "Permission denied",
        InvalidInput => "Invalid argument",
        InvalidFilename => "File name too long",
        ResourceBusy => "Device or resource busy",
        StorageFull => "No space left on device",
        Unsupported => "Operation not supported",
        CrossesDevices => "Invalid cross-device link",
        _ => return error.to_string(),
    };

    String::from(text)
}

/// What `cmd.exe` says an error is, like `FormatMessage`.
pub(crate) fn windows_error(error: &io::Error) -> String {
    use io::ErrorKind::*;

    let text = match error.kind() {
        NotFound => "The system cannot find the file specified.",
        AlreadyExists => "Cannot create a file when that file already exists.",
        PermissionDenied | IsADirectory => "Access is denied.",
        DirectoryNotEmpty => "The directory is not empty.",
        NotADirectory => "The directory name is invalid.",
        InvalidInput | InvalidFilename => {
            "The filename, directory name, or volume label syntax is incorrect."
        }
        ResourceBusy => {
            "The process cannot access the file because it is being used by another process."
        }
        StorageFull => "There is not enough space on the disk.",
        Unsupported => "The request is not supported.",
        CrossesDevices => "The system cannot move the file to a different disk drive.",
        _ => return error.to_string(),
    };

    String::from(text)
}

/// Whether `name` matches `pattern`, where `*` is anything and `?` is any one
/// character. `fold` ignores ASCII case, as Windows does.
pub(crate) fn wildcard(pattern: &str, name: &str, fold: bool) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let same = |a: char, b: char| {
        if fold {
            a.eq_ignore_ascii_case(&b)
        } else {
            a == b
        }
    };

    let (mut p, mut n) = (0usize, 0usize);
    // Where the last `*` was, and where in the name it matched up to.
    let mut star: Option<(usize, usize)> = None;

    loop {
        match (pattern.get(p), name.get(n)) {
            (Some('*'), _) => {
                p = p.saturating_add(1);
                star = Some((p, n));
            }
            (Some('?'), Some(_)) => {
                p = p.saturating_add(1);
                n = n.saturating_add(1);
            }
            (Some(&a), Some(&b)) if a != '?' && same(a, b) => {
                p = p.saturating_add(1);
                n = n.saturating_add(1);
            }
            (None, None) => return true,
            _ => {
                let Some((after, matched)) = star else {
                    return false;
                };

                if matched >= name.len() {
                    return false;
                }

                p = after;
                n = matched.saturating_add(1);
                star = Some((after, n));
            }
        }
    }
}

/// `names` in columns as wide as `width`, down then across like `ls`.
pub(crate) fn columns(names: &[String], width: usize) -> String {
    let lengths: Vec<usize> = names.iter().map(|name| name.chars().count()).collect();

    let mut layout = None;

    for rows in 1..=names.len() {
        let Some(widths) = column_widths(&lengths, rows) else {
            continue;
        };

        let total = widths.iter().fold(0usize, |total, width| {
            total.saturating_add(*width).saturating_add(2)
        });

        if total.saturating_sub(2) <= width || rows == names.len() {
            layout = Some((rows, widths));
            break;
        }
    }

    let Some((rows, widths)) = layout else {
        return String::new();
    };

    let mut out = String::new();

    for row in 0..rows {
        let mut line = String::new();

        for (column, width) in widths.iter().enumerate() {
            let index = column.saturating_mul(rows).saturating_add(row);

            let Some(name) = names.get(index) else {
                continue;
            };

            if !line.is_empty() {
                line.push_str("  ");
            }

            line.push_str(name);

            let next = index.saturating_add(rows);

            if next < names.len() {
                let length = lengths.get(index).copied().unwrap_or_default();
                line.extend(core::iter::repeat_n(' ', width.saturating_sub(length)));
            }
        }

        out.push_str(&line);
        out.push('\n');
    }

    out
}

fn column_widths(lengths: &[usize], rows: usize) -> Option<Vec<usize>> {
    let columns = lengths.len().div_ceil(rows.max(1));

    // Leave out layouts with an empty last column, as `ls` does.
    if columns.saturating_sub(1).saturating_mul(rows) >= lengths.len() && columns > 1 {
        return None;
    }

    Some(
        lengths
            .chunks(rows.max(1))
            .map(|chunk| chunk.iter().copied().max().unwrap_or_default())
            .collect(),
    )
}

/// When something was, as a date and a time in UTC.
pub(crate) fn date(time: SystemTime) -> (i64, u32, u32, u32, u32, u32) {
    let seconds = time.secs();
    let days = seconds.div_euclid(86_400);
    let time = seconds.rem_euclid(86_400);

    // Days to a civil date, after Howard Hinnant's algorithm.
    let z = days.wrapping_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = doe
        .wrapping_sub(doe / 1_460)
        .wrapping_add(doe / 36_524)
        .wrapping_sub(doe / 146_096)
        / 365;
    let doy = doe.wrapping_sub(
        yoe.wrapping_mul(365)
            .wrapping_add(yoe / 4)
            .wrapping_sub(yoe / 100),
    );
    let mp = doy.wrapping_mul(5).wrapping_add(2) / 153;
    let day = doy
        .wrapping_sub(mp.wrapping_mul(153).wrapping_add(2) / 5)
        .wrapping_add(1);
    let month = if mp < 10 {
        mp.wrapping_add(3)
    } else {
        mp.wrapping_sub(9)
    };
    let year = yoe
        .wrapping_add(era.wrapping_mul(400))
        .wrapping_add(i64::from(month <= 2));

    let small = |value: i64| u32::try_from(value).unwrap_or_default();

    (
        year,
        small(month),
        small(day),
        small(time / 3_600),
        small(time.rem_euclid(3_600) / 60),
        small(time.rem_euclid(60)),
    )
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A time the way `ls -l` shows it.
pub(crate) fn short_date(time: SystemTime) -> String {
    let (_, month, day, hour, minute, _) = date(time);
    let month = usize::try_from(month.saturating_sub(1))
        .ok()
        .and_then(|month| MONTHS.get(month))
        .copied()
        .unwrap_or("???");
    format!("{month} {day:>2} {hour:02}:{minute:02}")
}

/// A time the way `stat` shows it.
pub(crate) fn long_date(time: SystemTime) -> String {
    let (year, month, day, hour, minute, second) = date(time);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

/// What something is, as far as the shells tell things apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Dir,
    Symlink,
    Other,
}

impl From<unix::FileType> for Kind {
    fn from(file_type: unix::FileType) -> Self {
        if file_type.is_dir() {
            Self::Dir
        } else if file_type.is_symlink() {
            Self::Symlink
        } else if file_type.is_file() {
            Self::File
        } else {
            Self::Other
        }
    }
}

impl From<windows::FileType> for Kind {
    fn from(file_type: windows::FileType) -> Self {
        if file_type.is_dir() {
            Self::Dir
        } else if file_type.is_symlink() {
            Self::Symlink
        } else if file_type.is_file() {
            Self::File
        } else {
            Self::Other
        }
    }
}

/// What something is and its permission bits, like `ls -l` shows them.
pub(crate) fn mode_string(kind: Kind, mode: u32) -> String {
    let mut out = String::with_capacity(10);

    out.push(match kind {
        Kind::Dir => 'd',
        Kind::Symlink => 'l',
        Kind::File => '-',
        _ => '?',
    });

    let bit = |mask: u32| mode & mask != 0;

    for (shift, special, set, unset) in [
        (6u32, 0o4000, 's', 'S'),
        (3, 0o2000, 's', 'S'),
        (0, 0o1000, 't', 'T'),
    ] {
        out.push(if bit(0o4 << shift) { 'r' } else { '-' });
        out.push(if bit(0o2 << shift) { 'w' } else { '-' });
        out.push(match (bit(0o1 << shift), bit(special)) {
            (true, true) => set,
            (false, true) => unset,
            (true, false) => 'x',
            (false, false) => '-',
        });
    }

    out
}

/// What something is, in words.
pub(crate) fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Dir => "directory",
        Kind::Symlink => "symbolic link",
        Kind::File => "regular file",
        _ => "special file",
    }
}

/// The lines of `text`, each with its line ending.
pub(crate) fn lines(text: &[u8]) -> Vec<&[u8]> {
    text.split_inclusive(|&b| b == b'\n').collect()
}

#[cfg(test)]
mod tests {
    use super::{Kind, columns, date, mode_string, wildcard};

    #[test]
    fn wildcards() {
        assert!(wildcard("*.txt", "notes.txt", false));
        assert!(!wildcard("*.txt", "notes.TXT", false));
        assert!(wildcard("*.txt", "notes.TXT", true));
        assert!(wildcard("a?c", "abc", false));
        assert!(!wildcard("a?c", "ac", false));
        assert!(wildcard("*", "", false));
        assert!(wildcard("a*b*c", "aXbYbZc", false));
        assert!(!wildcard("a*b*c", "aXbYbZ", false));
        assert!(wildcard("*.*", "a.b.c", false));
    }

    #[test]
    fn layout() {
        let names: Vec<String> = ["a", "bb", "ccc", "d"].map(String::from).into();
        assert_eq!(columns(&names, 80), "a  bb  ccc  d\n");
        assert_eq!(columns(&names, 8), "a   ccc\nbb  d\n");
        assert_eq!(columns(&names, 1), "a\nbb\nccc\nd\n");
        assert_eq!(columns(&[], 80), "");
    }

    #[test]
    fn dates() {
        use terrarium::unix::SystemTime;

        const NANO: std::time::Duration = std::time::Duration::from_nanos(1);

        assert_eq!(date(SystemTime::UNIX_EPOCH), (1970, 1, 1, 0, 0, 0));
        assert_eq!(
            date(SystemTime::from_secs(951_782_400)),
            (2000, 2, 29, 0, 0, 0)
        );
        assert_eq!(
            date(SystemTime::from_secs(1_797_478_325) - NANO),
            (2026, 12, 17, 3, 32, 4)
        );
        assert_eq!(
            date(SystemTime::UNIX_EPOCH - NANO),
            (1969, 12, 31, 23, 59, 59)
        );
    }

    #[test]
    fn modes() {
        assert_eq!(mode_string(Kind::Dir, 0o755), "drwxr-xr-x");
        assert_eq!(mode_string(Kind::File, 0o4755), "-rwsr-xr-x");
        assert_eq!(mode_string(Kind::Dir, 0o1777), "drwxrwxrwt");
        assert_eq!(mode_string(Kind::File, 0o1644), "-rw-r--r-T");
    }
}
