//! The paths of each platform, which are borrowed from what they are made of
//! by a cast, which is what Miri runs these for along with [`super::vtable`].

use std::collections::HashSet;

use alloc::borrow::{Cow, ToOwned};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::unix::{UnixPath, UnixPathBuf};
use crate::windows::{WindowsPath, WindowsPathBuf};

fn unix(path: impl AsRef<UnixPath>) -> Vec<u8> {
    path.as_ref().as_bytes().to_vec()
}

fn windows(path: impl AsRef<WindowsPath>) -> Vec<u16> {
    path.as_ref().as_wide().to_vec()
}

fn w(path: &str) -> Vec<u16> {
    path.encode_utf16().collect()
}

/// Whatever paths were given as before is taken as a path.
#[test]
fn borrowed_from_what_they_are_made_of() {
    let vec = b"/a".to_vec();
    let owned = UnixPathBuf::from(vec.clone());
    let borrowed: Cow<'_, UnixPath> = Cow::Borrowed(UnixPath::new("/a"));

    for path in [
        unix("/a"),
        unix(String::from("/a")),
        unix(b"/a"),
        unix(&b"/a"[..]),
        unix(vec),
        unix(UnixPath::new("/a")),
        unix(&owned),
        unix(&borrowed),
        unix(owned.clone()),
    ] {
        assert_eq!(path, b"/a");
    }

    let units = w(r"C:\a");
    let owned = WindowsPathBuf::from(units.clone());

    for path in [
        windows(&units),
        windows(&units[..]),
        windows(units.clone()),
        windows([u16::from(b'a')]),
        windows(WindowsPath::new(&units)),
        windows(&owned),
        windows(owned.clone()),
    ] {
        assert!(path == units || path == [u16::from(b'a')]);
    }
}

/// What is owned is what is borrowed, and the other way around, and what it is
/// made of is given back as it is.
#[test]
fn owned_and_borrowed() {
    let path = UnixPath::new(b"/dir/\xff");
    let owned = path.to_owned();
    assert_eq!(owned, path);
    assert_eq!(path, owned);
    assert_eq!(owned.as_path(), path);
    assert_eq!(&*owned, path);
    assert_eq!(owned.clone().into_vec(), b"/dir/\xff");
    assert_eq!(Vec::from(owned.clone()), b"/dir/\xff");

    let set = HashSet::from([owned]);
    assert!(set.contains(path));
    assert!(!set.contains(UnixPath::new("/dir")));

    let units = [u16::from(b'C'), u16::from(b':'), 0xd800];
    let path = WindowsPath::new(&units);
    let owned = path.to_path_buf();
    assert_eq!(owned, path);
    assert_eq!(owned.as_wide(), units);
    assert_eq!(owned.into_vec(), units);

    assert!(UnixPath::new("/a") < UnixPath::new("/b"));
    assert_eq!(UnixPathBuf::default().into_vec(), b"");
    assert_eq!(UnixPath::new("").as_bytes(), b"");
}

/// They are shown like strings, with what does not make one escaped, rather
/// than lost.
#[test]
fn shown_as_they_are() {
    assert_eq!(format!("{:?}", UnixPath::new("/a b")), r#""/a b""#);
    assert_eq!(
        format!("{:?}", UnixPathBuf::from(b"/\"\xff\n".to_vec())),
        r#""/\"\xff\n""#
    );

    let mut units = w(r"C:\é");
    units.push(0xdc00);
    assert_eq!(
        format!("{:?}", WindowsPath::new(&units)),
        r#""C:\\é\u{dc00}""#
    );
}

/// What a path is on Unix is what it is made of, whatever that is.
#[cfg(unix)]
#[test]
fn are_paths_on_unix() {
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    let path = PathBuf::from(UnixPathBuf::from(b"/dir/\xff".to_vec()));
    assert_eq!(path.as_os_str().as_bytes(), b"/dir/\xff");
    assert_eq!(
        UnixPathBuf::from(path.clone()).into_vec(),
        path.as_os_str().as_bytes()
    );
    assert_eq!(
        PathBuf::from(UnixPathBuf::from(Path::new("/a").to_path_buf())),
        Path::new("/a")
    );
}

/// What a path is on Windows is what it is made of, even what does not pair
/// up.
#[cfg(windows)]
#[test]
fn are_paths_on_windows() {
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    let mut units = w(r"C:\dir\");
    units.push(0xd800);
    let path = PathBuf::from(WindowsPathBuf::from(units.clone()));
    assert_eq!(path.as_os_str().encode_wide().collect::<Vec<_>>(), units);
    assert_eq!(WindowsPathBuf::from(path).into_vec(), units);
}
