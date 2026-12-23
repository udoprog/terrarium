//! How paths are read on each platform, which is tested on all of them.

use alloc::string::String;
use alloc::vec::Vec;

use crate::unix::memory::CaseFolding;
use crate::unix::path::{self as unix};
use crate::windows::path::{self as windows, Anchor, Volume};

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn text(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

fn parse(path: &str) -> windows::Parsed {
    crate::windows::path::parse(crate::windows::Path::new(&units(path))).unwrap()
}

fn drive(letter: u8) -> Anchor {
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

/// Steps as text, with `..` for going up.
fn steps(path: &str) -> Vec<String> {
    let step = |step: &windows::Step| match step {
        windows::Step::Name(name) => text(name),
        windows::Step::Parent => String::from(".."),
    };

    parse(path).steps.iter().map(step).collect()
}

#[test]
fn unix_paths() {
    use unix::Step::{Current, Name, Parent};

    let steps = |path: &'static [u8]| {
        crate::unix::path::steps(crate::unix::Path::new(path)).collect::<Vec<_>>()
    };

    // Going up is done by what is there, not by what the path says.
    assert_eq!(
        steps(b"/a//b/./../c/"),
        [Name(b"a"), Name(b"b"), Current, Parent, Name(b"c")]
    );
    assert!(crate::unix::path::is_absolute(crate::unix::Path::new(
        b"/a"
    )));
    assert!(!crate::unix::path::is_absolute(crate::unix::Path::new(
        b"a/b"
    )));
    assert!(steps(b"/").is_empty());

    // A name is bytes, which do not have to be text.
    assert_eq!(steps(b"/\xff\xfe"), [Name(b"\xff\xfe")]);

    // Only a slash means anything.
    assert!(!crate::unix::path::is_absolute(crate::unix::Path::new(
        br"C:\a"
    )));
    assert_eq!(steps(br"C:\a").len(), 1);

    assert!(crate::unix::path::check(crate::unix::Path::new(b"")).is_err());
    assert!(crate::unix::path::check(crate::unix::Path::new(b"/a\0b")).is_err());
    assert!(crate::unix::path::check(crate::unix::Path::new(b"a")).is_ok());

    // What leads to the last name, which is borrowed from the path.
    let split = |path: &'static [u8]| {
        let split = crate::unix::path::split_last(crate::unix::Path::new(path)).ok();
        split.map(|(leading, name)| (leading.as_bytes(), name))
    };
    assert_eq!(split(b"/a/b"), Some((b"/a/".as_slice(), b"b".as_slice())));
    assert_eq!(
        split(b"/a/b/./"),
        Some((b"/a/".as_slice(), b"b".as_slice()))
    );
    assert_eq!(split(b"a"), Some((b"".as_slice(), b"a".as_slice())));
    assert_eq!(split(b"/a"), Some((b"/".as_slice(), b"a".as_slice())));

    for path in [b"/".as_slice(), b".", b"a/..", b"./.", b"//"] {
        assert_eq!(split(path), None, "{path:?}");
    }
}

#[test]
fn unix_writes_paths() {
    assert_eq!(
        crate::unix::path::from_names::<&[u8]>(&[]),
        crate::unix::Path::new(b"/")
    );
    assert_eq!(
        crate::unix::path::from_names(&[b"a", b"b"]),
        crate::unix::Path::new(b"/a/b")
    );
}

#[test]
fn unix_compares_names_without_case() {
    for folding in [CaseFolding::Lowercase, CaseFolding::Full] {
        assert!(unix::same_name(b"File", b"fILE", folding));
        assert!(unix::same_name("ÄÖ".as_bytes(), "äö".as_bytes(), folding));
        assert!(unix::same_name("\u{212a}".as_bytes(), b"k", folding));
        assert!(!unix::same_name(b"a", b"b", folding));
        assert!(!unix::same_name(b"\xff", b"\xfe", folding));
    }
}

/// Where one character is several in another case, like `ß` is `SS`, those
/// are the same name by full case folding, like on APFS, but not by what is
/// lower case.
#[test]
fn unix_folds_sharp_s_only_fully() {
    let names = ["ß", "ẞ", "SS", "ss", "Ss", "sS"].map(str::as_bytes);

    for a in names {
        for b in names {
            assert!(unix::same_name(a, b, CaseFolding::Full), "{a:?} {b:?}");
        }
    }

    assert!(!unix::same_name(
        "ß".as_bytes(),
        b"SS",
        CaseFolding::Lowercase
    ));
    assert!(!unix::same_name(
        "ẞ".as_bytes(),
        b"ss",
        CaseFolding::Lowercase
    ));
    assert!(unix::same_name(
        "ẞ".as_bytes(),
        "ß".as_bytes(),
        CaseFolding::Lowercase
    ));

    // What is several characters in upper case either way.
    let ligature = "\u{fb00}".as_bytes();
    assert!(unix::same_name(ligature, b"FF", CaseFolding::Full));
    assert!(!unix::same_name(ligature, b"FF", CaseFolding::Lowercase));
    assert!(!unix::same_name("ß".as_bytes(), b"s", CaseFolding::Full));
}

/// Names are folded to the same thing exactly when they are the same name
/// where case does not matter, so that they sort and hash alike.
#[test]
fn unix_folds_names_like_it_compares_them() {
    let names: [&[u8]; 13] = [
        b"File",
        b"fILE",
        "ÄÖ".as_bytes(),
        "äö".as_bytes(),
        b"\xffA",
        b"\xffa",
        b"\xfe",
        b"a",
        b"b",
        "ß".as_bytes(),
        "ẞ".as_bytes(),
        b"SS",
        b"s\xff",
    ];

    for folding in [CaseFolding::Lowercase, CaseFolding::Full] {
        for a in names {
            for b in names {
                let folded = unix::fold(a, folding) == unix::fold(b, folding);
                let same = unix::same_name(a, b, folding);
                assert_eq!(folded, same, "{a:?} {b:?} {folding:?}");
            }
        }
    }
}

#[test]
fn windows_anchors() {
    assert_eq!(parse(r"C:\a").anchor, drive(b'C'));
    assert_eq!(parse("c:/a").anchor, drive(b'C'));
    assert_eq!(parse("C:a").anchor, Anchor::Current(Volume::Drive(b'C')));
    assert_eq!(parse("C:").anchor, Anchor::Current(Volume::Drive(b'C')));
    assert_eq!(parse(r"\a").anchor, Anchor::Root);
    assert_eq!(parse("/a").anchor, Anchor::Root);
    assert_eq!(parse("a").anchor, Anchor::Relative);

    let server = Anchor::Absolute(share("server", "share"));
    assert_eq!(parse(r"\\server\share\a").anchor, server);
    assert_eq!(parse("//server/share").anchor, server);
    assert_eq!(parse(r"\\?\UNC\server\share\a").anchor, server);

    assert_eq!(
        parse(r"\\.\pipe\a").anchor,
        Anchor::Absolute(device("pipe"))
    );
    assert_eq!(parse(r"\\.\C:\a").anchor, drive(b'C'));
    assert_eq!(parse(r"\\?\C:\a").anchor, drive(b'C'));
    // Which is not taken as it is unless it is written exactly like that.
    assert_eq!(parse("//?/C:/a").anchor, drive(b'C'));
    let volume = device("Volume{1}");
    assert_eq!(parse(r"\\?\Volume{1}\a").anchor, Anchor::Absolute(volume));

    for invalid in ["", r"\\server", r"\\server\", r"\\?\", r"\\.\", "a\0"] {
        assert!(
            crate::windows::path::parse(crate::windows::Path::new(&units(invalid))).is_err(),
            "{invalid:?}"
        );
    }
}

#[test]
fn windows_steps() {
    // Windows makes paths whole first, so going up takes away the name before.
    assert_eq!(steps(r"C:\a\b\..\c\.\d"), ["a", "c", "d"]);
    assert_eq!(steps(r"C:\..\..\a"), ["a"]);
    assert_eq!(steps(r"\..\a"), ["a"]);
    assert_eq!(steps(r"..\a\..\..\b"), ["..", "..", "b"]);
    assert_eq!(steps(r"C:..\a"), ["..", "a"]);
    assert_eq!(steps("C:/a//b/"), ["a", "b"]);
    assert!(parse(r"C:\a\").trailing);
    assert!(!parse(r"C:\").trailing);
    assert_eq!(steps("//?/C:/a/../b"), ["b"]);

    // The last name does not end with dots or spaces.
    assert_eq!(steps(r"C:\a. \b. ."), ["a. ", "b"]);
    assert_eq!(steps(r"C:\a\..."), ["a"]);

    // Except if it starts with `\\?\`, where nothing is changed and only a
    // backslash separates names.
    assert_eq!(
        steps(r"\\?\C:\a\..\b/c\.\d."),
        ["a", "..", "b/c", ".", "d."]
    );
}

#[test]
fn windows_links() {
    let link = |target: &str| {
        crate::windows::path::parse_target(crate::windows::Path::new(&units(target))).unwrap()
    };

    // Only a backslash separates names in a relative one.
    let parsed = link(r"a/b\..\c");
    assert_eq!(parsed.anchor, Anchor::Relative);
    assert_eq!(parsed.steps, [windows::Step::Name(units("c").into())]);

    let parsed = link(r"..\a.");
    assert_eq!(
        parsed.steps,
        [
            windows::Step::Parent,
            windows::Step::Name(units("a.").into())
        ]
    );

    assert_eq!(link("C:/a/b").steps.len(), 2);
}

/// What a relative link leads to is from the directory that it is in, which
/// for one at `C:link` is the current directory of the drive.
#[test]
fn windows_links_are_from_where_they_are() {
    for (path, target, expected) in [
        ("link", "to", "to"),
        (r"dir\link", "to", r"dir\to"),
        (r"C:\link", "to", r"C:\to"),
        (r"C:\dir\link", "to", r"C:\dir\to"),
        ("C:link", "to", "C:to"),
        (r"C:dir\link", "to", r"C:dir\to"),
        // Windows goes up in these when they are made whole.
        (r"C:\dir\link", r"..\to", r"C:\dir\..\to"),
        (r"C:\dir\link", r"D:\to", r"D:\to"),
        (r"\\?\C:\dir\link", r"D:\a\..\to", r"D:\a\..\to"),
        (r"\\?\C:\dir\link", r"\to", r"\to"),
        // But not in what starts with `\\?\`.
        (r"\\?\C:\dir\link", "to", r"\\?\C:\dir\to"),
        (r"\\?\C:\dir\link", r"..\to", r"\\?\C:\to"),
        (r"\\?\C:\a\b\link", r".\..\c\.\d\..\to", r"\\?\C:\a\c\to"),
        (r"\\?\C:\a\b\link", r"..\..\..\to", r"\\?\C:\to"),
        (r"\\?\C:\dir\link", "..", r"\\?\C:\"),
        (r"\\?\C:\dir\link", ".", r"\\?\C:\dir"),
        (
            r"\\?\UNC\server\share\dir\link",
            r"..\..\to",
            r"\\?\UNC\server\share\to",
        ),
        (r"\\?\Volume{1}\dir\link", r"..\to", r"\\?\Volume{1}\to"),
        // Which does not separate names in what a link leads to, so nothing
        // is found there, like in memory.
        (r"\\?\C:\dir\link", "../to", r"\\?\C:\dir\../to"),
        (r"\\?\C:\dir\link", "a/to", r"\\?\C:\dir\a/to"),
    ] {
        let (path_units, target_units) = (units(path), units(target));
        let resolved = crate::windows::path::resolve(
            crate::windows::Path::new(&path_units),
            crate::windows::Path::new(&target_units),
        );
        assert_eq!(text(resolved.as_wide()), expected, "{path} to {target}");
    }
}

#[test]
fn windows_names_are_not_text() {
    // An unpaired surrogate is a name like any other.
    let path = [u16::from(b'C'), u16::from(b':'), u16::from(b'\\'), 0xd800];
    let parsed = crate::windows::path::parse(crate::windows::Path::new(&path)).unwrap();
    assert_eq!(
        parsed.steps,
        [windows::Step::Name([0xd800].as_slice().into())]
    );
    assert_eq!(windows::fold(0xd800), 0xd800);
}

#[test]
fn windows_compares_names_without_case() {
    assert!(windows::same_name(&units("File.TXT"), &units("file.txt")));
    assert!(windows::same_name(&units("ÄÖ"), &units("äö")));
    assert!(!windows::same_name(&units("a"), &units("b")));
    // Each unit on its own, so this is not the two letters that it is in
    // upper case.
    assert!(!windows::same_name(&units("ß"), &units("SS")));

    assert_eq!(share("SERVER", "Share"), share("server", "share"));
    assert_eq!(device("PIPE"), device("pipe"));
    assert_ne!(
        Volume::<Vec<u16>>::Drive(b'C'),
        Volume::<Vec<u16>>::Drive(b'D')
    );
}

#[test]
fn windows_writes_paths() {
    let names = |names: &[&str]| names.iter().map(|name| units(name)).collect::<Vec<_>>();
    let write = |volume: &Volume, n: &[&str]| text(volume.path(&names(n)).as_wide());
    let canonical = |volume: &Volume, n: &[&str]| text(volume.canonical(&names(n)).as_wide());

    assert_eq!(write(&Volume::Drive(b'C'), &[]), r"C:\");
    assert_eq!(write(&Volume::Drive(b'D'), &["a", "b"]), r"D:\a\b");
    assert_eq!(
        write(&share("server", "share"), &["a"]),
        r"\\server\share\a"
    );
    assert_eq!(write(&device("pipe"), &["a"]), r"\\.\pipe\a");

    assert_eq!(canonical(&Volume::Drive(b'C'), &["a"]), r"\\?\C:\a");
    let unc = canonical(&share("server", "share"), &["a"]);
    assert_eq!(unc, r"\\?\UNC\server\share\a");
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
        r"C:\a. \b. .",
        r"C:\a\...",
    ];

    for path in paths {
        let parsed = parse(path);

        let Anchor::Absolute(volume) = &parsed.anchor else {
            panic!("{path}");
        };

        let names = parsed.steps.iter().map(|step| match step {
            windows::Step::Name(name) => &name[..],
            windows::Step::Parent => panic!("{path}"),
        });

        let ours = volume.path(&names.collect::<Vec<_>>());
        let ours = ours.as_wide();
        let theirs = std::path::absolute(Path::new(path)).unwrap();
        let theirs = theirs.as_os_str().encode_wide().collect::<Vec<_>>();
        let theirs = theirs.strip_suffix(&[u16::from(b'\\')]).unwrap_or(&theirs);
        let ours = ours.strip_suffix(&[u16::from(b'\\')]).unwrap_or(ours);
        let (ours, theirs) = (text(ours), text(theirs));
        assert!(
            ours.eq_ignore_ascii_case(&theirs),
            "{path}: {ours} {theirs}"
        );
    }
}

/// What leads to the last part of a path on Unix, as [`std::path::Path::parent`]
/// finds it there, which is what directories are made along with.
const UNIX_PARENTS: &[(&str, Option<&str>)] = &[
    ("", None),
    ("/", None),
    ("//", None),
    ("a", Some("")),
    ("a/", Some("")),
    ("a//", Some("")),
    ("a/b", Some("a")),
    ("a//b", Some("a")),
    ("a/b/", Some("a")),
    ("/a", Some("/")),
    ("//a", Some("/")),
    (".", Some("")),
    ("./", Some("")),
    ("./a", Some(".")),
    ("./.", Some("")),
    ("..", Some("")),
    ("../a", Some("..")),
    ("a/..", Some("a")),
    ("a/.", Some("")),
    ("a/./b", Some("a")),
    ("a/./", Some("")),
    ("/a/b/.", Some("/a")),
    (".a", Some("")),
    ("a/b/../c", Some("a/b/..")),
    ("/.", None),
    ("/..", Some("/")),
    ("/./a", Some("/")),
];

/// What leads to the last part of a path on Windows, as
/// [`std::path::Path::parent`] finds it there.
const WINDOWS_PARENTS: &[(&str, Option<&str>)] = &[
    ("", None),
    ("C:", None),
    (r"C:\", None),
    ("C:a", Some("C:")),
    (r"C:\a", Some(r"C:\")),
    (r"C:\a\b", Some(r"C:\a")),
    ("C:/a/b/", Some("C:/a")),
    (r"C:\a\..", Some(r"C:\a")),
    ("C:.", None),
    (r"C:.\a", Some("C:.")),
    (r"a\b", Some("a")),
    ("a/b", Some("a")),
    (r"\a", Some(r"\")),
    (".", Some("")),
    (r".\a", Some(".")),
    (r"h\.", Some("")),
    (r"\\server\share", None),
    (r"\\server\share\a", Some(r"\\server\share\")),
    (r"\\server\share\a\b", Some(r"\\server\share\a")),
    (r"\\server", Some(r"\")),
    (r"\\?\C:", None),
    (r"\\?\C:\a", Some(r"\\?\C:\")),
    (r"\\?\C:\a\.", Some(r"\\?\C:\a")),
    (r"\\?\C:\a/b", Some(r"\\?\C:\")),
    (r"\\?\UNC\server\share\a", Some(r"\\?\UNC\server\share\")),
    (r"\\?\pipe\a", Some(r"\\?\pipe\")),
    (r"\\.\COM1\a", Some(r"\\.\COM1\")),
    ("//./COM1/a", Some("//./COM1/")),
];

#[test]
fn unix_parents() {
    for (path, expected) in UNIX_PARENTS {
        let parent = crate::unix::path::parent(crate::unix::Path::new(path.as_bytes()));
        let parent = parent.map(|parent| String::from_utf8_lossy(parent.as_bytes()));
        assert_eq!(parent.as_deref(), *expected, "{path:?}");
    }
}

#[test]
fn windows_parents() {
    for (path, expected) in WINDOWS_PARENTS {
        let path_units = units(path);
        let parent = crate::windows::path::parent(crate::windows::Path::new(&path_units));
        let parent = parent.map(|parent| text(parent.as_wide()));
        assert_eq!(parent.as_deref(), *expected, "{path:?}");
    }
}

/// What std says on the platform that this is built for, which is what the
/// parents above are written down from.
#[test]
fn parents_agree_with_std() {
    use std::path::Path;

    let parents = if cfg!(windows) {
        WINDOWS_PARENTS
    } else {
        UNIX_PARENTS
    };

    for (path, expected) in parents {
        let parent = Path::new(path).parent().and_then(Path::to_str);
        assert_eq!(parent, *expected, "{path:?}");
    }
}
