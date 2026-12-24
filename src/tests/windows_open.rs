//! What is open by a name in a filesystem that behaves like Windows, which has
//! to do the same in what is staged as in what it is staged on.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom, Write};

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::{File, windows};

/// What something that can only be read has.
const READONLY: windows::Permissions = windows::Permissions::from_readonly(true);

/// What each step of a script does to `fs`. What is opened stays open by the
/// name that it was opened by, until it is closed or the script ends.
fn run(fs: &windows::Filesystem, settle: &dyn Fn(), script: &[&'static str]) -> Vec<String> {
    let mut open = HashMap::<&str, File>::new();

    let mut step = |line: &'static str| -> io::Result<String> {
        let words = line.split(' ').collect::<Vec<_>>();
        let path = |n: usize| {
            let path = format!(r"C:\{}", words[n]);
            path.encode_utf16().collect::<Vec<_>>()
        };

        match words[0] {
            "settle" => settle(),
            "write" => fs.create_new(path(1))?.write_all(words[2].as_bytes())?,
            "append" => fs
                .open_with(path(1), windows::OpenOptions::new().append(true))?
                .write_all(words[2].as_bytes())?,
            "truncate" => {
                let options = windows::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .clone();
                fs.open_with(path(1), &options)?;
            }
            "link" => fs.hard_link(path(1), path(2))?,
            "cp" => fs.copy(path(1), path(2))?,
            "rm" => fs.remove_file(path(1))?,
            "mv" => fs.rename(path(1), path(2))?,
            "reader" => _ = open.insert(words[1], fs.open(path(1))?),
            "writer" => {
                let options = windows::OpenOptions::new().read(true).write(true).clone();
                open.insert(words[1], fs.open_with(path(1), &options)?);
            }
            "close" => _ = open.remove(words[1]),
            "lock" => drop(fs.lock(path(1))?),
            "readonly" | "writable" => {
                let permissions = windows::Permissions::from_readonly(words[0] == "readonly");
                fs.set_permissions(path(1), permissions)?;
            }
            "isreadonly" => {
                let metadata = fs.metadata(path(1))?;
                return Ok(metadata.permissions().readonly().to_string());
            }
            "over" => {
                let mut file = &open[words[1]];
                file.seek(SeekFrom::Start(0))?;
                file.write_all(words[2].as_bytes())?;
            }
            "resize" => open[words[1]].set_len(words[2].parse().unwrap())?,
            "next" => {
                let mut buf = vec![0; words[2].parse().unwrap()];
                let count = (&open[words[1]]).read(&mut buf)?;
                return Ok(String::from_utf8_lossy(&buf[..count]).into_owned());
            }
            "all" => {
                let mut file = &open[words[1]];
                let mut data = String::new();
                file.seek(SeekFrom::Start(0))?;
                file.read_to_string(&mut data)?;
                return Ok(data);
            }
            "tell" => return Ok((&open[words[1]]).stream_position()?.to_string()),
            "len" => return Ok(open[words[1]].metadata()?.len().to_string()),
            "cat" => {
                let mut data = String::new();
                fs.open(path(1))?.read_to_string(&mut data)?;
                return Ok(data);
            }
            other => panic!("there is no step called {other}"),
        }

        Ok(String::new())
    };

    let steps = script.iter().map(|line| match step(line) {
        Ok(out) => format!("{line}: {out}"),
        Err(error) => format!("{line}: {:?}", error.kind()),
    });

    steps.collect()
}

/// Check that each script does the same in what is staged as in memory, where
/// what is staged is applied by each `settle`.
fn check(scripts: &[(&str, &[&'static str])]) {
    let mut wrong = Vec::new();

    for (name, script) in scripts {
        let memory = windows::Memory::new_ntfs();
        let expected = run(&memory.into(), &|| {}, script);

        let staged = windows::Staged::new(windows::Memory::new_ntfs());
        let settle = || staged.apply().unwrap();
        let actual = run(&staged.clone().into(), &settle, script);

        if expected != actual {
            wrong.push(format!("{name}:\n  {expected:?}\n  {actual:?}"));
        }
    }

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What is open to read shows what is written to it, also where it was opened
/// before it was put in memory to be written to.
#[test]
fn written_while_read() {
    check(&[
        (
            "by path",
            &[
                "write f hello",
                "settle",
                "reader f",
                "next f 2",
                "append f !",
                "tell f",
                "next f 9",
                "len f",
                "next f 9",
            ],
        ),
        (
            "through another handle",
            &[
                "write f hello",
                "settle",
                "reader f",
                "writer F",
                "over F J",
                "all f",
                "resize F 3",
                "all f",
                "close F",
                "all f",
            ],
        ),
        (
            "truncated",
            &[
                "write f hello",
                "settle",
                "reader f",
                "next f 2",
                "truncate f",
                "next f 5",
                "append f abc",
                "next f 5",
                "all f",
            ],
        ),
        (
            "removed",
            &[
                "write f hello",
                "settle",
                "reader f",
                "writer F",
                "rm f",
                "all f",
                "over F J",
                "all f",
                "len f",
            ],
        ),
        (
            "removed and made again",
            &[
                "write f hello",
                "settle",
                "reader f",
                "rm f",
                "write f x",
                "all f",
                "cat f",
            ],
        ),
        (
            "moved",
            &[
                "write f hello",
                "settle",
                "reader f",
                "mv f g",
                "append g !",
                "all f",
            ],
        ),
        (
            "by another name",
            &[
                "write f hello",
                "link f g",
                "settle",
                "reader g",
                "append f !",
                "all g",
            ],
        ),
        (
            "by another name once it is removed",
            &[
                "write f hello",
                "link f g",
                "settle",
                "reader g",
                "rm g",
                "append f !",
                "all g",
            ],
        ),
        (
            "a copy",
            &[
                "write f hello",
                "settle",
                "cp f g",
                "reader g",
                "next g 2",
                "append g !",
                "next g 9",
                "append f ?",
                "all g",
            ],
        ),
    ]);
}

/// What was opened to write to can still be written to once it is removed.
#[test]
fn written_once_removed() {
    check(&[
        (
            "its only name",
            &[
                "write f hello",
                "settle",
                "writer f",
                "rm f",
                "over f J",
                "all f",
                "len f",
                "close f",
                "settle",
                "cat f",
            ],
        ),
        (
            "each of its names",
            &[
                "write f hello",
                "link f g",
                "settle",
                "writer f",
                "writer g",
                "rm f",
                "rm g",
                "over f J",
                "all g",
                "close f",
                "over g C",
                "all g",
                "settle",
                "cat f",
                "cat g",
            ],
        ),
        (
            "one of its names",
            &[
                "write f hello",
                "link f g",
                "settle",
                "writer f",
                "rm f",
                "over f J",
                "cat g",
                "settle",
                "cat g",
            ],
        ),
        (
            "while it is replaced by something new",
            &[
                "write f hello",
                "settle",
                "writer f",
                "rm f",
                "write f x",
                "over f J",
                "settle",
                "cat f",
            ],
        ),
    ]);
}

/// A name that is open can be replaced by another name of the same file.
#[test]
fn renamed_over_the_same_file() {
    check(&[
        (
            "that nothing has written to",
            &[
                "write f hello",
                "link f g",
                "settle",
                "reader g",
                "mv f g",
                "cat f",
                "cat g",
                "settle",
                "cat g",
            ],
        ),
        (
            "that has been written to",
            &[
                "write f hello",
                "link f g",
                "settle",
                "append f !",
                "reader g",
                "mv f g",
                "cat f",
                "cat g",
                "settle",
                "cat g",
            ],
        ),
        (
            "but not by another file",
            &[
                "write f hello",
                "write g x",
                "settle",
                "reader g",
                "mv f g",
                "cat f",
                "cat g",
            ],
        ),
    ]);
}

/// Write to a file that has no other name, or move another over it, both of
/// which replace it when what is staged is applied. `only_read` is done to the
/// file before that. Gives whether it can only be read after.
pub(super) fn replaces(
    base: impl Into<windows::Filesystem>,
    root: &str,
    moved: bool,
    only_read: impl FnOnce(&windows::Filesystem, &windows::Path),
) -> bool {
    fn read(fs: &windows::Filesystem, path: &[u16]) -> String {
        let mut data = String::new();
        let mut file = fs.open(path).unwrap();
        file.read_to_string(&mut data).unwrap();
        data
    }

    let base = base.into();
    let path = |name: &str| format!("{root}\\{name}").encode_utf16().collect::<Vec<_>>();
    let (a, b) = (path("a"), path("b"));

    for (path, data) in [(&a, "hello"), (&b, "other")] {
        let mut file = base.create_new(path.as_slice()).unwrap();
        file.write_all(data.as_bytes()).unwrap();
    }

    only_read(&base, windows::Path::new(&a));

    let staged = windows::Staged::new(base.clone());

    let expected = if moved {
        staged.rename(&b, &a).unwrap();
        "other"
    } else {
        let append = windows::OpenOptions::new().append(true).clone();
        let mut file = staged.open_with(&a, &append).unwrap();
        file.write_all(b"!").unwrap();
        "hello!"
    };

    staged.apply().unwrap();
    assert_eq!(read(&base, &a), expected);
    assert_eq!(base.metadata(&b).is_ok(), !moved);
    base.metadata(&a).unwrap().permissions().readonly()
}

/// What is written to can only be read if it could before, also where it is
/// staged on what is staged, and what is moved is what it was.
#[test]
fn only_read_is_kept() {
    for moved in [false, true] {
        let memory = windows::Memory::new_ntfs();
        let staged = windows::Staged::new(memory.clone());

        for base in [memory.clone().into(), staged.clone().into()] {
            let base: windows::Filesystem = base;

            for only_read in [false, true] {
                let set = |fs: &windows::Filesystem, a: &windows::Path| {
                    if only_read {
                        fs.set_permissions(a, READONLY).unwrap();
                    }
                };

                let found = replaces(base.clone(), "C:", moved, set);
                assert_eq!(found, only_read && !moved);

                for name in [r"C:\a", r"C:\b"] {
                    _ = base.remove_file(name.encode_utf16().collect::<Vec<_>>());
                }
            }
        }
    }
}

/// What each step did, without what it was.
fn did(steps: &[String]) -> Vec<&str> {
    let steps = steps.iter();
    steps.map(|step| step.split_once(": ").unwrap().1).collect()
}

/// What a file that can only be read is kept from in memory, like on Windows,
/// where what is staged is not.
#[test]
fn only_read_is_denied() {
    let writes = &[
        "write f hello",
        "write g other",
        "readonly f",
        "append f !",
        "truncate f",
        "writer f",
        "lock f",
        "mv g f",
        "cat f",
        // What is done to a name of it rather than to it is fine, and so is what
        // is done once it no longer can only be read.
        "link f h",
        "mv h i",
        "mv f i",
        "append i !",
        "writable i",
        "append i !",
        "cat i",
        "readonly i",
        "rm i",
        "cat f",
    ];

    let fs = windows::Memory::new_ntfs().into();
    assert_eq!(
        did(&run(&fs, &|| (), writes)),
        [
            "",
            "",
            "",
            "PermissionDenied",
            "PermissionDenied",
            "PermissionDenied",
            "PermissionDenied",
            "PermissionDenied",
            "hello",
            "",
            "",
            "",
            "PermissionDenied",
            "",
            "",
            "hello!",
            "",
            "",
            "NotFound",
        ]
    );

    let staged = windows::Staged::new(windows::Memory::new_ntfs());
    let fs = staged.clone().into();
    let settle = || staged.apply().unwrap();

    let script = [
        "write f hello",
        "write g other",
        "readonly f",
        "append f !",
        "cat f",
        "settle",
        "append f !",
        "settle",
        "cat f",
        "isreadonly f",
        "mv g f",
        "settle",
        "cat f",
        "isreadonly f",
    ];

    assert_eq!(
        did(&run(&fs, &settle, &script)),
        [
            "", "", "", "", "hello!", "", "", "", "hello!!", "true", "", "", "other", "false"
        ]
    );
}

/// What is in a directory that can only be read can be changed, and what has a
/// file open that is made one that can only be read keeps writing to it.
#[test]
fn only_read_does_not_stop() {
    let fs = windows::Memory::new_ntfs();
    let path = |name: &str| name.encode_utf16().collect::<Vec<_>>();
    fs.create_dir_all(path(r"C:\dir")).unwrap();
    fs.set_permissions(path(r"C:\dir"), READONLY).unwrap();
    let mut file = fs.create_new(path(r"C:\dir\file")).unwrap();
    fs.set_permissions(path(r"C:\dir\file"), READONLY).unwrap();
    file.write_all(b"hello").unwrap();
    drop(file);
    assert_eq!(fs.metadata(path(r"C:\dir\file")).unwrap().len(), 5);
    fs.rename(path(r"C:\dir"), path(r"C:\moved")).unwrap();
    let metadata = fs.metadata(path(r"C:\moved")).unwrap();
    assert!(metadata.permissions().readonly());
    fs.remove_dir_all(path(r"C:\moved")).unwrap();
    assert!(!fs.exists(path(r"C:\moved")));
}

/// A directory that can only be read, or a link to one, is not removed by itself
/// in memory, like on Windows, but is along with what is in it, and by what is
/// staged.
#[test]
fn only_read_directories() {
    let path = |name: &str| name.encode_utf16().collect::<Vec<_>>();
    let base = windows::Memory::new_ntfs();

    let make = || {
        base.create_dir_all(path(r"C:\dir\sub")).unwrap();
        base.create_dir_all(path(r"C:\empty")).unwrap();
        base.symlink_dir(path("dir"), path(r"C:\link")).unwrap();

        for name in [r"C:\dir\sub", r"C:\dir", r"C:\empty", r"C:\link"] {
            base.set_permissions(path(name), READONLY).unwrap();
        }
    };

    make();

    for name in [r"C:\dir", r"C:\empty", r"C:\link"] {
        let error = base.remove_dir(path(name)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{name}");
    }

    for name in [r"C:\link", r"C:\dir", r"C:\empty"] {
        base.remove_dir_all(path(name)).unwrap();
        assert!(base.symlink_metadata(path(name)).is_err(), "{name}");
    }

    make();
    let staged = windows::Staged::new(base.clone());

    for name in [r"C:\link", r"C:\dir\sub", r"C:\dir", r"C:\empty"] {
        staged.remove_dir(path(name)).unwrap();
    }

    staged.apply().unwrap();
    assert!(base.read_dir(path(r"C:\")).unwrap().next().is_none());
}

/// What it is a copy of can only be read, so a copy can as well.
#[test]
fn only_read_is_copied() {
    let path = |name: &str| name.encode_utf16().collect::<Vec<_>>();
    let base = windows::Memory::new_ntfs();
    base.put(path(r"C:\a"), b"hello").unwrap();
    base.set_permissions(path(r"C:\a"), READONLY).unwrap();

    let staged = windows::Staged::new(base.clone());
    staged.copy(path(r"C:\a"), path(r"C:\b")).unwrap();
    let append = windows::OpenOptions::new().append(true).clone();
    let mut file = staged.open_with(path(r"C:\b"), &append).unwrap();
    file.write_all(b"!").unwrap();
    drop(file);
    staged.apply().unwrap();

    let metadata = base.metadata(path(r"C:\b")).unwrap();
    assert_eq!(
        (metadata.len(), metadata.permissions().readonly()),
        (6, true)
    );
}

/// What is hidden below is so in what is staged, and still is once it has been
/// moved, copied, or written to where it is. A file that is replaced by what is
/// written to it is a new one.
#[test]
fn hidden_is_kept() {
    const HIDDEN: u32 = 0x2;

    let path = |name: &str| name.encode_utf16().collect::<Vec<_>>();
    let base = windows::Memory::new_ntfs();
    base.create_dir_all(path(r"C:\dir")).unwrap();

    for name in [r"C:\copied", r"C:\linked", r"C:\moved", r"C:\written"] {
        base.put(path(name), b"hello").unwrap();
        base.set_hidden(path(name), true).unwrap();
    }

    base.set_hidden(path(r"C:\dir"), true).unwrap();
    base.put(path(r"C:\plain"), b"hello").unwrap();
    base.hard_link(path(r"C:\linked"), path(r"C:\other"))
        .unwrap();

    let hidden = |fs: &windows::Filesystem| {
        let entries = fs.read_dir(path(r"C:\")).unwrap().map(|entry| {
            let entry = entry.unwrap();
            let attributes = entry.file_attributes().unwrap();
            let metadata = entry.metadata().unwrap();
            assert_eq!(attributes, metadata.file_attributes());
            (entry, attributes & HIDDEN != 0)
        });

        let mut names = entries
            .filter(|(_, hidden)| *hidden)
            .map(|(entry, _)| String::from_utf16(entry.file_name()).unwrap())
            .collect::<Vec<_>>();
        names.sort();
        names
    };

    let staged = windows::Staged::new(base.clone());
    let fs = windows::Filesystem::from(staged.clone());
    let base = windows::Filesystem::from(base);
    let below = ["copied", "dir", "linked", "moved", "other", "written"];
    assert_eq!(hidden(&base), below);
    assert_eq!(hidden(&fs), below);

    fs.rename(path(r"C:\moved"), path(r"C:\new")).unwrap();
    fs.rename(path(r"C:\dir"), path(r"C:\sub")).unwrap();
    fs.copy(path(r"C:\copied"), path(r"C:\copy")).unwrap();
    // What is shown goes along with being made read-only.
    fs.set_permissions(path(r"C:\new"), READONLY).unwrap();

    let append = windows::OpenOptions::new().append(true).clone();

    for name in [r"C:\linked", r"C:\written"] {
        let mut file = fs.open_with(path(name), &append).unwrap();
        file.write_all(b"!").unwrap();
    }

    let expected = ["copied", "copy", "linked", "new", "other", "sub", "written"];
    assert_eq!(hidden(&fs), expected);
    assert_eq!(hidden(&base), below);

    staged.apply().unwrap();
    assert_eq!(hidden(&base), expected[..6]);
}
