//! What only [`windows::RealFs`] does, which is compared with what std does.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use alloc::vec::Vec;

use crate::windows;

fn units(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().collect()
}

/// The name and path of each entry in a directory.
type Entries = Vec<(OsString, OsString)>;

/// The names and paths in a directory, by what is read with `windows::RealFs`
/// and with std.
fn both(path: &Path) -> (Entries, Entries) {
    let mut ours = windows::RealFs
        .read_dir(units(path))
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                OsString::from_wide(entry.file_name()),
                std::path::PathBuf::from(entry.path()).into_os_string(),
            )
        })
        .collect::<Vec<_>>();

    let mut std = std::fs::read_dir(path)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), entry.path().into_os_string())
        })
        .collect::<Vec<_>>();

    ours.sort();
    std.sort();
    (ours, std)
}

#[test]
fn read_dir_like_std() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("file"), b"hello").unwrap();

    let (ours, std) = both(dir.path());
    assert_eq!(ours, std);
    assert_eq!(ours.len(), 2);

    // With what separates names at the end.
    let mut trailing = dir.path().as_os_str().to_os_string();
    trailing.push("\\");
    let (ours, std) = both(Path::new(&trailing));
    assert_eq!(ours, std);
}

/// A drive on its own is the current directory on it, and not its root.
#[test]
fn read_dir_of_a_drive_is_its_current_directory() {
    let current = std::env::current_dir().unwrap();
    let wide = units(&current);
    let drive = match wide.as_slice() {
        [letter, colon, ..] if *colon == u16::from(b':') => [*letter, *colon],
        _ => return,
    };
    let drive = OsString::from_wide(&drive);

    let (ours, std) = both(Path::new(&drive));
    assert_eq!(ours, std);

    let (here, _) = both(&current);
    let names = |entries: &Entries| {
        entries
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&ours), names(&here));
}

#[test]
fn read_dir_of_nothing_is_not_found() {
    let ours = windows::RealFs.read_dir([]).unwrap_err();
    let std = std::fs::read_dir("").unwrap_err();
    assert_eq!(ours.kind(), std.kind());
    assert_eq!(ours.raw_os_error(), std.raw_os_error());
}
