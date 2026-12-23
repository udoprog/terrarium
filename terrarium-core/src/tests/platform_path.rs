//! The paths of each platform, which are borrowed from what they are made of
//! by a cast, which is what Miri runs these for.

use std::collections::HashSet;

use alloc::borrow::{Cow, ToOwned};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::unix;
use crate::windows;

fn unix(path: impl AsRef<unix::Path>) -> Vec<u8> {
    path.as_ref().as_bytes().to_vec()
}

fn windows(path: impl AsRef<windows::Path>) -> Vec<u16> {
    path.as_ref().as_wide().to_vec()
}

fn w(path: &str) -> Vec<u16> {
    path.encode_utf16().collect()
}

/// Whatever paths were given as before is taken as a path.
#[test]
fn borrowed_from_what_they_are_made_of() {
    let vec = b"/a".to_vec();
    let owned = unix::PathBuf::from(vec.clone());
    let borrowed: Cow<'_, unix::Path> = Cow::Borrowed(unix::Path::new("/a"));

    for path in [
        unix("/a"),
        unix(String::from("/a")),
        unix(b"/a"),
        unix(&b"/a"[..]),
        unix(vec),
        unix(unix::Path::new("/a")),
        unix(&owned),
        unix(&borrowed),
        unix(owned.clone()),
    ] {
        assert_eq!(path, b"/a");
    }

    let units = w(r"C:\a");
    let owned = windows::PathBuf::from(units.clone());

    for path in [
        windows(&units),
        windows(&units[..]),
        windows(units.clone()),
        windows([u16::from(b'a')]),
        windows(windows::Path::new(&units)),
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
    let path = unix::Path::new(b"/dir/\xff");
    let owned = path.to_owned();
    assert_eq!(owned, path);
    assert_eq!(path, owned);
    assert_eq!(owned.as_path(), path);
    assert_eq!(&*owned, path);
    assert_eq!(owned.clone().into_vec(), b"/dir/\xff");
    assert_eq!(Vec::from(owned.clone()), b"/dir/\xff");

    let set = HashSet::from([owned]);
    assert!(set.contains(path));
    assert!(!set.contains(unix::Path::new("/dir")));

    let units = [u16::from(b'C'), u16::from(b':'), 0xd800];
    let path = windows::Path::new(&units);
    let owned = path.to_path_buf();
    assert_eq!(owned, path);
    assert_eq!(owned.as_wide(), units);
    assert_eq!(owned.into_vec(), units);

    assert!(unix::Path::new("/a") < unix::Path::new("/b"));
    assert_eq!(unix::PathBuf::default().into_vec(), b"");
    assert_eq!(unix::Path::new("").as_bytes(), b"");
}

/// A shared path is the path it was made from, and keeps what it is made of
/// for as long as any clone of it is around.
#[test]
fn shared() {
    let shared = Arc::<unix::Path>::from(unix::Path::new(b"/dir/\xff"));
    let clone = shared.clone();
    drop(shared);
    assert_eq!(clone.as_bytes(), b"/dir/\xff");
    assert_eq!(clone.to_path_buf(), unix::Path::new(b"/dir/\xff"));

    let shared = Arc::<unix::Path>::from(unix::PathBuf::default());
    assert_eq!(shared.as_bytes(), b"");

    let units = [u16::from(b'C'), u16::from(b':'), 0xd800];
    let shared = Arc::<windows::Path>::from(windows::PathBuf::from(units.to_vec()));
    let weak = Arc::downgrade(&shared);
    assert_eq!(shared.as_wide(), units);
    drop(shared);
    assert!(weak.upgrade().is_none());
}

/// They are shown like strings, with what does not make one escaped, rather
/// than lost.
#[test]
fn shown_as_they_are() {
    assert_eq!(format!("{:?}", unix::Path::new("/a b")), r#""/a b""#);
    assert_eq!(
        format!("{:?}", unix::PathBuf::from(b"/\"\xff\n".to_vec())),
        r#""/\"\xff\n""#
    );

    let mut units = w(r"C:\é");
    units.push(0xdc00);
    assert_eq!(
        format!("{:?}", windows::Path::new(&units)),
        r#""C:\\é\u{dc00}""#
    );
}

/// What a path is on Unix is what it is made of, whatever that is.
#[cfg(unix)]
#[test]
fn are_paths_on_unix() {
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    let path = PathBuf::from(unix::PathBuf::from(b"/dir/\xff".to_vec()));
    assert_eq!(path.as_os_str().as_bytes(), b"/dir/\xff");
    assert_eq!(
        unix::PathBuf::from(path.clone()).into_vec(),
        path.as_os_str().as_bytes()
    );
    assert_eq!(
        PathBuf::from(unix::PathBuf::from(Path::new("/a").to_path_buf())),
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
    let path = PathBuf::from(windows::PathBuf::from(units.clone()));
    assert_eq!(path.as_os_str().encode_wide().collect::<Vec<_>>(), units);
    assert_eq!(windows::PathBuf::from(path).into_vec(), units);
}

/// A path is written out on the stack until it is too long, and is the same
/// either way.
#[test]
#[cfg(windows)]
fn written_out() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    for len in [0, 1, 255, 256, 257, 511, 512, 513, 2000] {
        let mut units = (0..len).map(|n| 0x61 + n % 26).collect::<Vec<u16>>();

        // Which is not valid on its own, and is kept anyway.
        if let Some(last) = units.last_mut() {
            *last = 0xd800;
        }

        let path = std::path::PathBuf::from(OsString::from_wide(&units));
        assert_eq!(crate::native::path(&path).as_wide(), units, "{len}");
    }
}
