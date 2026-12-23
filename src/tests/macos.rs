//! What macOS does where it differs from Linux, written down step by step, so
//! that [`unix::Memory::new_apfs`], and what is staged on top of it, are checked
//! to behave like it on every platform. On macOS the conformance tests also
//! check it against what is real.
//!
//! Each step is written as the conformance tests write them, with what it
//! did.

use std::io::{self, ErrorKind::*, Read};
use std::path::PathBuf;

use alloc::vec::Vec;
use alloc::{format, string::String};

use crate::{Filesystem, unix};

use super::conformance::step;
use super::{paths, unix_walked};

/// A script, as lines and what each did.
type Script<'a> = (&'a str, &'a [(&'a str, &'a str)]);

/// What a script is run in, along with a name for it.
fn subjects() -> Vec<(&'static str, Filesystem)> {
    let staged = unix::Staged::new(unix::Memory::new_apfs());

    Vec::from([
        (
            "memory",
            Filesystem::from(paths::Unix {
                inner: unix::Memory::new_apfs().into(),
            }),
        ),
        (
            "staged",
            paths::Unix {
                inner: staged.into(),
            }
            .into(),
        ),
    ])
}

fn root(fs: &Filesystem) -> PathBuf {
    let root = fs.current_dir().unwrap().join("tmp");
    fs.create_dir_all(&root).unwrap();
    root
}

/// Run every script, and fail with every step that did not do what it says.
fn check(scripts: &[Script<'_>]) {
    let mut failures = Vec::new();

    for (name, lines) in scripts {
        for (subject, fs) in subjects() {
            let root = root(&fs);

            for (n, (line, expected)) in lines.iter().enumerate() {
                let got = step(&fs, &root, line);

                if got != *expected {
                    failures.push(format!(
                        "{name}, step {n} `{line}`: expected `{expected}`, {subject} did `{got}`"
                    ));
                    break;
                }
            }
        }
    }

    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// A directory, or `.` and `..`, is not unlinked like a file, which is not
/// permitted rather than failing since it is a directory.
#[test]
fn directories_removed_as_files() {
    check(&[
        (
            "a directory",
            &[
                ("mkdir d", "ok "),
                ("rm d", "PermissionDenied"),
                ("ls .", "ok d"),
            ],
        ),
        (
            "dots",
            &[
                ("mkdir d", "ok "),
                ("rm d/.", "PermissionDenied"),
                ("rm d/..", "PermissionDenied"),
                ("ls .", "ok d"),
            ],
        ),
        (
            "a directory written as one",
            &[("mkdir d", "ok "), ("rm d/", "PermissionDenied")],
        ),
    ]);
}

/// `.` and `..` can't be renamed or be renamed to, which is invalid rather
/// than them being busy.
#[test]
fn dots_renamed() {
    check(&[
        (
            "from",
            &[
                ("mkdir d", "ok "),
                ("mv d/. e", "InvalidInput"),
                ("ls .", "ok d"),
            ],
        ),
        (
            "to",
            &[
                ("mkdir d", "ok "),
                ("write f", "ok "),
                ("mv f d/.", "InvalidInput"),
                ("ls .", "ok d,f"),
            ],
        ),
        (
            "from a parent",
            &[
                ("mkdir d/e", "ok "),
                ("mv d/e/.. f", "InvalidInput"),
                ("ls .", "ok d"),
            ],
        ),
    ]);
}

/// Names that differ only by case are the same name, by full case folding.
#[test]
fn case() {
    check(&[
        (
            "files",
            &[
                ("write File x", "ok "),
                ("cat file", "ok x"),
                ("cat FILE", "ok x"),
                ("ls .", "ok File"),
                ("new FILE", "AlreadyExists"),
                ("cat File", "ok x"),
            ],
        ),
        (
            "directories",
            &[
                ("mkdir Dir", "ok "),
                ("write dir/f", "ok "),
                ("ls DIR", "ok f"),
                ("mkdir DIR/e", "ok "),
                ("ls Dir", "ok e,f"),
            ],
        ),
        (
            "removed",
            &[("write File", "ok "), ("rm FILE", "ok "), ("ls .", "ok ")],
        ),
        (
            "linked",
            &[
                ("write File", "ok "),
                ("symlink file l", "ok "),
                ("cat l", "ok "),
                ("readlink l", "ok file"),
            ],
        ),
        (
            "canonical",
            &[("mkdir Dir/Sub", "ok "), ("canon dir/sub", "ok Dir/Sub")],
        ),
        (
            "beyond ASCII",
            &[
                ("write Ä x", "ok "),
                ("cat ä", "ok x"),
                ("write É y", "ok "),
                ("cat é", "ok y"),
                ("ls .", "ok Ä,É"),
            ],
        ),
        (
            "sharp s",
            &[
                ("write ß x", "ok "),
                ("cat SS", "ok x"),
                ("cat ss", "ok x"),
                ("cat ẞ", "ok x"),
                ("write SS", "AlreadyExists"),
                ("ls .", "ok ß"),
            ],
        ),
        (
            "sharp s in upper case",
            &[("write ẞ x", "ok "), ("cat ss", "ok x"), ("cat ß", "ok x")],
        ),
    ]);
}

/// What is renamed over something by another case of its name gets the name
/// that is there, unless it is itself.
#[test]
fn renaming_case() {
    check(&[
        (
            "a file over another case of another",
            &[
                ("write f a", "ok "),
                ("write G b", "ok "),
                ("mv f g", "ok "),
                ("ls .", "ok G"),
                ("cat g", "ok a"),
            ],
        ),
        (
            "a directory over another case of an empty one",
            &[
                ("mkdir d/x", "ok "),
                ("mkdir E", "ok "),
                ("mv d e", "ok "),
                ("ls .", "ok E"),
                ("ls e", "ok x"),
            ],
        ),
        (
            "a file to another case",
            &[("write f x", "ok "), ("mv f F", "ok "), ("ls .", "ok F")],
        ),
    ]);
}

/// A path that ends with separators says that it is a directory, which a
/// link there is followed to see, and which is then what is removed or
/// renamed. Nothing is made there, and nothing but a directory is moved
/// there.
#[test]
fn trailing_separators() {
    check(&[
        (
            "to move a file to",
            &[
                ("write f", "ok "),
                ("mv f g/", "NotFound"),
                ("mkdir d", "ok "),
                ("mv f d/", "IsADirectory"),
                ("write g", "ok "),
                ("mv f g/", "NotADirectory"),
                ("ls .", "ok d,f,g"),
            ],
        ),
        (
            "to move a directory to",
            &[("mkdir d", "ok "), ("mv d e/", "ok "), ("ls .", "ok e")],
        ),
        (
            "after what is written",
            &[
                ("write f/", "NotFound"),
                ("new g/", "NotFound"),
                ("mkdir d", "ok "),
                ("write d/", "AlreadyExists"),
                ("ls .", "ok d"),
            ],
        ),
        (
            "after a file that is written",
            &[
                ("write f x", "ok "),
                ("write f/", "NotADirectory"),
                ("append f/ y", "NotADirectory"),
                ("cat f", "ok x"),
            ],
        ),
        (
            "after where a copy is made",
            &[
                ("write f x", "ok "),
                ("cp f g/", "NotFound"),
                ("cp f/ g", "NotADirectory"),
                ("mkdir d", "ok "),
                ("cp f d/", "AlreadyExists"),
                ("ls .", "ok d,f"),
            ],
        ),
        (
            "after a file that a directory is made at",
            &[
                ("write f", "ok "),
                ("mkdir f/", "NotADirectory"),
                ("mkdir g/", "ok "),
                ("ls .", "ok f,g"),
            ],
        ),
        (
            "after a link that is removed",
            &[
                ("mkdir d", "ok "),
                ("symlink d l", "ok "),
                ("rm l/", "PermissionDenied"),
                ("ls .", "ok d,l"),
            ],
        ),
        (
            "after a link that is removed as a directory",
            &[
                ("mkdir d", "ok "),
                ("symlink d l", "ok "),
                ("rmdir l/", "ok "),
                ("ls .", "ok l"),
                ("lstat l", "ok Symlink"),
            ],
        ),
        (
            "after a link that is moved",
            &[
                ("mkdir d/x", "ok "),
                ("symlink d l", "ok "),
                ("mv l/ m", "ok "),
                ("ls .", "ok l,m"),
                ("ls m", "ok x"),
                ("stat l", "NotFound"),
            ],
        ),
        (
            "after a link to a file",
            &[
                ("write f", "ok "),
                ("symlink f l", "ok "),
                ("rm l/", "NotADirectory"),
                ("rmdir l/", "NotADirectory"),
                ("mv l/ m", "NotADirectory"),
                ("ls .", "ok f,l"),
            ],
        ),
        (
            "after a dangling link",
            &[
                ("symlink missing l", "ok "),
                ("stat l/", "NotFound"),
                ("lstat l/", "NotFound"),
                ("write l/", "NotFound"),
                ("rm l/", "NotFound"),
            ],
        ),
        (
            "after a dangling link that a directory is made at",
            &[
                ("symlink missing l", "ok "),
                ("mkdir l/", "ok "),
                ("ls .", "ok l,missing"),
            ],
        ),
    ]);
}

/// What is staged like this is applied to what is below as it is shown.
#[test]
fn applied() {
    let base = unix::Memory::new_apfs();
    base.put(b"/d/x", b"").unwrap();
    base.put(b"/e/y", b"").unwrap();
    base.put(b"/f", b"a").unwrap();
    base.put(b"/G", b"b").unwrap();
    base.symlink(b"d", b"/l").unwrap();
    base.symlink(b"e", b"/k").unwrap();

    let staged = unix::Staged::new(base.clone());
    staged.rename(b"/l/", b"/m").unwrap();
    staged.remove_file(b"/e/y").unwrap();
    staged.remove_dir(b"/k/").unwrap();
    staged.rename(b"/f", b"/g").unwrap();

    let shown = |fs: &unix::Filesystem| -> Vec<String> {
        let mut names = fs
            .read_dir(b"/")
            .unwrap()
            .map(|entry| String::from_utf8(entry.unwrap().file_name().to_vec()).unwrap())
            .collect::<Vec<_>>();
        names.sort();
        names
    };

    let expected = ["G", "k", "l", "m"];
    assert_eq!(shown(&staged.clone().into()), expected);
    staged.apply().unwrap();
    assert_eq!(shown(&base.clone().into()), expected);
    assert_eq!(unix_walked(base.clone(), b"/m"), [unix::Path::new(b"/m/x")]);
    let mut data = Vec::new();
    base.open(b"/G").unwrap().read_to_end(&mut data).unwrap();
    assert_eq!(data, b"a");
}

/// Each way that macOS differs can be set on its own, and set back to how
/// Linux does.
#[test]
fn settings() {
    let fs = unix::Memory::new_apfs();
    fs.create_dir_all(b"/d").unwrap();
    fs.put("/ß".as_bytes(), b"").unwrap();
    fs.put(b"/f", b"").unwrap();
    fs.put(b"/A", b"").unwrap();
    fs.put(b"/b", b"").unwrap();

    let kind = |result: io::Result<()>| result.unwrap_err().kind();

    assert_eq!(kind(fs.remove_file(b"/d")), PermissionDenied);
    fs.deny_unlinking_dirs(false);
    assert_eq!(kind(fs.remove_file(b"/d")), IsADirectory);

    assert_eq!(kind(fs.rename(b"/d/.", b"/e")), InvalidInput);
    fs.reject_renaming_dots(false);
    assert_eq!(kind(fs.rename(b"/d/.", b"/e")), ResourceBusy);

    assert!(fs.metadata(b"/SS").is_ok());
    fs.case_folding(unix::CaseFolding::Lowercase);
    assert!(fs.metadata(b"/SS").is_err());
    assert!(fs.metadata("/ẞ".as_bytes()).is_ok());

    assert_eq!(kind(fs.create_new(b"/g/").map(drop)), NotFound);
    fs.trailing_separators(unix::TrailingSeparators::Linux);
    assert_eq!(kind(fs.create_new(b"/g/").map(drop)), IsADirectory);

    fs.rename(b"/f", b"/a").unwrap();
    assert!(unix_walked(fs.clone(), b"/").contains(&unix::PathBuf::from(b"/A".to_vec())));
    fs.keep_replaced_case(false);
    fs.rename(b"/a", b"/B").unwrap();
    assert!(unix_walked(fs.clone(), b"/").contains(&unix::PathBuf::from(b"/B".to_vec())));

    fs.case_sensitive(true);
    assert!(fs.metadata(b"/b").is_err());
}

/// Everything in a directory below, as it is called there, sorted.
fn listed(fs: &impl unix::filesystem::Dispatch, dir: &[u8]) -> Vec<String> {
    let mut names = fs
        .read_dir(unix::Path::new(dir))
        .unwrap()
        .map(|entry| String::from_utf8(entry.unwrap().file_name().to_vec()).unwrap())
        .collect::<Vec<_>>();
    names.sort();
    names
}

fn contents(fs: &impl unix::filesystem::Dispatch, path: &[u8]) -> Vec<u8> {
    let mut data = Vec::new();
    fs.open(unix::Path::new(path))
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    data
}

/// Write over what is somewhere, or make it.
fn write(fs: &impl unix::filesystem::Dispatch, path: &[u8], data: &[u8]) {
    use std::io::Write;

    let mut options = unix::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    fs.open_with(unix::Path::new(path), &options)
        .unwrap()
        .write_all(data)
        .unwrap();
}

/// Applies what is staged and checks that `dirs` are then listed below as
/// they were staged.
fn applies_as_shown(staged: &unix::Staged, base: &unix::Memory, dirs: &[&[u8]]) {
    let shown = dirs
        .iter()
        .map(|dir| listed(staged, dir))
        .collect::<Vec<_>>();
    staged.apply().unwrap();
    let found = dirs.iter().map(|dir| listed(base, dir)).collect::<Vec<_>>();
    assert_eq!(found, shown);
}

/// What is written through another case of its name and then given that case
/// is called by it once applied, even though what it replaces below keeps its
/// own name when something is moved over it.
#[test]
fn applied_case_after_writing() {
    let base = unix::Memory::new_apfs();
    base.put(b"/notes.txt", b"x").unwrap();
    let staged = unix::Staged::new(base.clone());

    write(&staged, b"/Notes.txt", b"hi");
    staged.rename(b"/notes.txt", b"/Notes.txt").unwrap();

    assert_eq!(listed(&staged, b"/"), ["Notes.txt"]);

    // It replaces what is there by another case, and is then given its case.
    let operations = staged
        .operations()
        .iter()
        .map(|operation| (operation.name(), operation.path().as_bytes().to_vec()))
        .collect::<Vec<_>>();
    let expected = [
        ("create", b"/.terrarium-0".to_vec()),
        ("rename", b"/Notes.txt".to_vec()),
        ("rename", b"/Notes.txt".to_vec()),
    ];
    assert_eq!(operations, expected);

    applies_as_shown(&staged, &base, &[b"/"]);
    assert_eq!(contents(&base, b"/Notes.txt"), b"hi");
}

/// The same for a directory that is given another case after something in it
/// is written.
#[test]
fn applied_dir_case_after_writing() {
    let base = unix::Memory::new_apfs();
    base.put(b"/dir/a", b"x").unwrap();
    let staged = unix::Staged::new(base.clone());

    write(&staged, b"/DIR/a", b"hi");
    write(&staged, b"/DIR/b", b"b");
    staged.rename(b"/dir", b"/Dir").unwrap();

    assert_eq!(listed(&staged, b"/"), ["Dir"]);
    applies_as_shown(&staged, &base, &[b"/", b"/Dir"]);
    assert_eq!(contents(&base, b"/Dir/a"), b"hi");
}

/// What is moved over another case of another name, after it is written, is
/// called as what it replaces is, as when it is not written.
#[test]
fn applied_replaced_case_after_writing() {
    let base = unix::Memory::new_apfs();
    base.put(b"/f", b"a").unwrap();
    base.put(b"/G", b"b").unwrap();
    let staged = unix::Staged::new(base.clone());

    write(&staged, b"/f", b"c");
    staged.rename(b"/f", b"/g").unwrap();

    assert_eq!(listed(&staged, b"/"), ["G"]);
    applies_as_shown(&staged, &base, &[b"/"]);
    assert_eq!(contents(&base, b"/G"), b"c");
}

/// What is moved over another case of another name, and then given the case
/// that it was moved by, is called by that once applied, whether it was below
/// or not.
#[test]
fn applied_moved_case_after_replacing() {
    let base = unix::Memory::new_apfs();
    base.put(b"/f", b"a").unwrap();
    base.put(b"/notes.txt", b"b").unwrap();
    base.symlink(b"x", b"/l").unwrap();
    let staged = unix::Staged::new(base.clone());

    staged.rename(b"/f", b"/Notes.txt").unwrap();
    staged.symlink(b"y", b"/k").unwrap();
    staged.rename(b"/k", b"/L").unwrap();
    assert_eq!(listed(&staged, b"/"), ["l", "notes.txt"]);
    staged.rename(b"/notes.txt", b"/Notes.txt").unwrap();
    staged.rename(b"/l", b"/L").unwrap();

    assert_eq!(listed(&staged, b"/"), ["L", "Notes.txt"]);
    applies_as_shown(&staged, &base, &[b"/"]);
    assert_eq!(contents(&base, b"/Notes.txt"), b"a");
    assert_eq!(base.read_link(b"/L").unwrap().as_bytes(), b"y");
}
