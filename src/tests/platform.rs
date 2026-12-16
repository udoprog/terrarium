//! The rules of paths on each platform, which are tested on all of them.

use alloc::string::String;
use alloc::vec::Vec;

use crate::platform::windows::Volume;
use crate::platform::{Anchor, Parsed, Platform, Step, Unix, Windows};

fn unix(path: &str) -> Parsed<Unix> {
    Unix::parse(path.as_bytes()).unwrap()
}

/// Steps as text, with `..` and `.` for going up and staying.
fn names<U: Copy>(steps: &[Step<U>], text: impl Fn(&[U]) -> String) -> Vec<String> {
    let step = |step: &Step<U>| match step {
        Step::Name(name) => text(name),
        Step::Parent => String::from(".."),
        Step::Current => String::from("."),
    };

    steps.iter().map(step).collect()
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn text(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

fn windows(path: &str) -> Parsed<Windows> {
    Windows::parse(&units(path)).unwrap()
}

fn drive(letter: u8) -> Anchor<Volume> {
    Anchor::Absolute(Volume::Drive(letter))
}

fn share(server: &str, share: &str) -> Volume {
    Volume::Share {
        server: units(server),
        share: units(share),
    }
}

fn device(name: &str) -> Volume {
    Volume::Device(units(name))
}

#[test]
fn unix_paths() {
    let parsed = unix("/a//b/./../c/");
    assert_eq!(parsed.anchor, Anchor::Absolute(()));
    let steps = names(&parsed.steps, |name| {
        String::from_utf8_lossy(name).into_owned()
    });
    // Going up is done by what is there, not by what the path says.
    assert_eq!(steps, ["a", "b", ".", "..", "c"]);
    assert!(parsed.trailing);

    assert_eq!(unix("a/b").anchor, Anchor::Relative);
    assert!(!unix("/").trailing);
    assert!(unix("/").steps.is_empty());

    // A name is bytes, which do not have to be text.
    let parsed = Unix::parse(b"/\xff\xfe").unwrap();
    assert_eq!(parsed.steps, [Step::Name(Vec::from(*b"\xff\xfe"))]);

    // Only a slash means anything.
    assert_eq!(unix(r"C:\a").anchor, Anchor::Relative);
    assert_eq!(unix(r"C:\a").steps.len(), 1);

    assert!(Unix::parse(b"").is_err());
    assert!(Unix::parse(b"/a\0b").is_err());
}

#[test]
fn unix_writes_paths() {
    assert_eq!(Unix::write(&(), &[]), b"/");
    assert_eq!(Unix::write(&(), &[b"a", b"b"]), b"/a/b");
}

#[test]
fn windows_anchors() {
    assert_eq!(windows(r"C:\a").anchor, drive(b'C'));
    assert_eq!(windows("c:/a").anchor, drive(b'C'));
    assert_eq!(windows("C:a").anchor, Anchor::Current(Volume::Drive(b'C')));
    assert_eq!(windows("C:").anchor, Anchor::Current(Volume::Drive(b'C')));
    assert_eq!(windows(r"\a").anchor, Anchor::Root);
    assert_eq!(windows("/a").anchor, Anchor::Root);
    assert_eq!(windows("a").anchor, Anchor::Relative);

    let server = Anchor::Absolute(share("server", "share"));
    assert_eq!(windows(r"\\server\share\a").anchor, server);
    assert_eq!(windows("//server/share").anchor, server);
    assert_eq!(windows(r"\\?\UNC\server\share\a").anchor, server);

    assert_eq!(
        windows(r"\\.\pipe\a").anchor,
        Anchor::Absolute(device("pipe"))
    );
    assert_eq!(windows(r"\\.\C:\a").anchor, drive(b'C'));
    assert_eq!(windows(r"\\?\C:\a").anchor, drive(b'C'));
    let volume = device("Volume{1}");
    assert_eq!(windows(r"\\?\Volume{1}\a").anchor, Anchor::Absolute(volume));

    for invalid in ["", r"\\server", r"\\server\", r"\\?\", r"\\.\", "a\0"] {
        assert!(Windows::parse(&units(invalid)).is_err(), "{invalid:?}");
    }
}

#[test]
fn windows_steps() {
    let steps = |path: &str| names(&windows(path).steps, text);

    // Windows makes paths whole first, so going up takes away the name before.
    assert_eq!(steps(r"C:\a\b\..\c\.\d"), ["a", "c", "d"]);
    assert_eq!(steps(r"C:\..\..\a"), ["a"]);
    assert_eq!(steps(r"\..\a"), ["a"]);
    assert_eq!(steps(r"..\a\..\..\b"), ["..", "..", "b"]);
    assert_eq!(steps(r"C:..\a"), ["..", "a"]);
    assert_eq!(steps("C:/a//b/"), ["a", "b"]);
    assert!(windows(r"C:\a\").trailing);
    assert!(!windows(r"C:\").trailing);

    // Except if it starts with `\\?\`, where nothing is changed and only a
    // backslash separates names.
    assert_eq!(steps(r"\\?\C:\a\..\b/c\."), ["a", "..", "b/c", "."]);
}

#[test]
fn windows_names_are_not_text() {
    // An unpaired surrogate is a name like any other.
    let path = [u16::from(b'C'), u16::from(b':'), u16::from(b'\\'), 0xd800];
    let parsed = Windows::parse(&path).unwrap();
    assert_eq!(parsed.steps, [Step::Name(Vec::from([0xd800]))]);
    assert_eq!(Windows::fold(0xd800), 0xd800);
}

#[test]
fn windows_compares_names_without_case() {
    assert!(Windows::same_name(&units("File.TXT"), &units("file.txt")));
    assert!(Windows::same_name(&units("ÄÖ"), &units("äö")));
    assert!(!Windows::same_name(&units("a"), &units("b")));
    // Each unit on its own, so this is not the two letters that it is in
    // upper case.
    assert!(!Windows::same_name(&units("ß"), &units("SS")));

    assert_eq!(share("SERVER", "Share"), share("server", "share"));
    assert_eq!(device("PIPE"), device("pipe"));
    assert_ne!(Volume::Drive(b'C'), Volume::Drive(b'D'));
}

#[test]
fn windows_writes_paths() {
    let write = |volume: &Volume, names: &[&str]| {
        let names = names.iter().map(|name| units(name)).collect::<Vec<_>>();
        let names = names.iter().map(Vec::as_slice).collect::<Vec<_>>();
        text(&Windows::write(volume, &names))
    };

    assert_eq!(write(&Volume::Drive(b'C'), &[]), r"C:\");
    assert_eq!(write(&Volume::Drive(b'D'), &["a", "b"]), r"D:\a\b");
    assert_eq!(
        write(&share("server", "share"), &["a"]),
        r"\\server\share\a"
    );
    assert_eq!(write(&device("pipe"), &["a"]), r"\\.\pipe\a");
}

/// What Windows itself makes of absolute paths, which is what this has to
/// agree with.
#[cfg(windows)]
#[test]
fn windows_agrees_with_windows() {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    let paths = [
        r"C:\a\b\..\c",
        r"C:\..\a",
        "C:/a//b/",
        r"\\server\share\a\..\b",
        r"\\.\pipe\a",
        r"c:\A\.\b",
    ];

    for path in paths {
        let Anchor::Absolute(volume) = windows(path).anchor else {
            panic!("{path}");
        };

        let parsed = windows(path);
        let names = parsed.steps.iter().map(|step| match step {
            Step::Name(name) => name.as_slice(),
            _ => panic!("{path}"),
        });

        let ours = Windows::write(&volume, &names.collect::<Vec<_>>());
        let theirs = std::path::absolute(Path::new(path)).unwrap();
        let theirs = theirs.as_os_str().encode_wide().collect::<Vec<_>>();
        let theirs = theirs.strip_suffix(&[u16::from(b'\\')]).unwrap_or(&theirs);
        let ours = ours.strip_suffix(&[u16::from(b'\\')]).unwrap_or(&ours);
        assert!(
            Windows::same_name(ours, theirs),
            "{path}: {} {}",
            text(ours),
            text(theirs)
        );
    }
}
