//! Scripts that are run against the real filesystem of the platform that this
//! is built for, and against the filesystem in memory for it, which has to do
//! exactly what the real one does at every step.
//!
//! The real filesystem is what is right, so nothing here says what any step is
//! expected to do. It is run on every platform, which makes it the check that
//! what is in memory behaves like Linux, macOS and Windows each do, including
//! in how they differ from each other. What can be told apart on the real
//! filesystem, like whether case matters, is looked for first, and what is in
//! memory is set up the same way, so that it is also checked that it behaves
//! like it is set up to.
//!
//! What is staged on top of either of them has to do the same as well.
//!
//! A script is lines of an operation and the paths that it is given, which
//! are under a directory that is made for it. Paths in it are written with
//! `/`, which every platform separates names with.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[cfg(unix)]
use crate::Permissions;
use crate::metadata::Stat;
use crate::time::Time;
#[cfg(unix)]
use crate::unix::{MetadataExt, PermissionsExt};
use crate::{
    File, FileTimes, Filesystem, Lock, Memory, OpenOptions, ReadDir, Real, Reason, Staged,
};

/// How the real filesystem behaves where it can be set up to behave
/// differently, which is what is in memory is set up to do as well.
#[derive(Debug, Clone, Copy)]
struct Profile {
    case_sensitive: bool,
}

impl Profile {
    /// Find out how the filesystem that `root` is in behaves.
    fn of(fs: &Filesystem, root: &Path) -> Self {
        let probe = root.join("CaseProbe");
        fs.create_new(&probe).unwrap();
        let case_sensitive = fs.symlink_metadata(root.join("caseprobe")).is_err();
        fs.remove_file(&probe).unwrap();
        Self { case_sensitive }
    }
}

/// What a filesystem says that something is.
fn asked(file: bool, dir: bool, symlink: bool, exists: bool, tried: io::Result<bool>) -> String {
    let tried = tried.map_err(|error| error.kind());
    format!("file={file} dir={dir} symlink={symlink} exists={exists} tried={tried:?}")
}

/// What a step did, written so that it can be compared.
pub(super) fn step(fs: &Filesystem, root: &Path, line: &str) -> String {
    let words = line.split(' ').collect::<Vec<_>>();
    let path = |n: usize| -> PathBuf { root.join(words[n]) };

    let result = (|| -> io::Result<String> {
        let out = match words[0] {
            "mkdir" => fs.create_dir_all(path(1)).map(|()| String::new())?,
            "write" => {
                let mut file = fs.create_new(path(1))?;
                file.write_all(words.get(2).unwrap_or(&"").as_bytes())?;
                String::new()
            }
            "new" => {
                let options = OpenOptions::new().write(true).create_new(true).clone();
                fs.open_with(path(1), &options)?;
                String::new()
            }
            "put" => fs
                .write(path(1), words.get(2).unwrap_or(&""))
                .map(|()| String::new())?,
            "append" => {
                let options = OpenOptions::new().append(true).clone();
                fs.open_with(path(1), &options)?
                    .write_all(words.get(2).unwrap_or(&"").as_bytes())?;
                String::new()
            }
            "open" => {
                let mut data = String::new();
                fs.open(path(1))?.read_to_string(&mut data)?;
                data
            }
            "cat" => fs.read_to_string(path(1))?,
            "rm" => fs.remove_file(path(1)).map(|()| String::new())?,
            "rmdir" => fs.remove_dir(path(1)).map(|()| String::new())?,
            "rmall" => fs.remove_dir_all(path(1)).map(|()| String::new())?,
            "mv" => fs.rename(path(1), path(2)).map(|()| String::new())?,
            "mvnew" => fs.rename_new(path(1), path(2)).map(|()| String::new())?,
            "swap" => fs.exchange(path(1), path(2)).map(|()| String::new())?,
            "cp" => fs.copy(path(1), path(2)).map(|()| String::new())?,
            "symlink" => {
                let target = super::link_target(words[1]);
                fs.symlink(&target, path(2)).map(|()| String::new())?
            }
            // What a link leads to as it is written, separators and all.
            "rawlink" => fs
                .symlink(Path::new(words[1]), path(2))
                .map(|()| String::new())?,
            "link" => fs.hard_link(path(1), path(2)).map(|()| String::new())?,
            "stat" => format!("{:?}", super::kind(fs.metadata(path(1))?)),
            "lstat" => format!("{:?}", super::kind(fs.symlink_metadata(path(1))?)),
            "ask" => {
                let path = path(1);
                asked(
                    fs.is_file(&path),
                    fs.is_dir(&path),
                    fs.is_symlink(&path),
                    fs.exists(&path),
                    fs.try_exists(&path),
                )
            }
            "readonly" | "writable" => {
                let mut permissions = fs.symlink_metadata(path(1))?.permissions();
                permissions.set_readonly(words[0] == "readonly");
                fs.set_permissions(path(1), permissions)?;
                String::new()
            }
            "isreadonly" => fs.metadata(path(1))?.permissions().readonly().to_string(),
            "lisreadonly" => fs
                .symlink_metadata(path(1))?
                .permissions()
                .readonly()
                .to_string(),
            #[cfg(unix)]
            "mode" => format!("{:o}", fs.metadata(path(1))?.mode()),
            "size" => fs.metadata(path(1))?.len().to_string(),
            "nlink" => {
                let metadata = fs.metadata(path(1))?;
                #[cfg(unix)]
                let nlink = metadata.nlink().to_string();
                // Which Windows does not say.
                #[cfg(not(unix))]
                let nlink = format!("{:?}", super::kind(metadata));
                nlink
            }
            "touch" => fs
                .set_times(
                    path(1),
                    FileTimes::new().set_modified(super::at(words[2].parse().unwrap())),
                )
                .map(|()| String::new())?,
            "mtime" => super::nanos(fs.metadata(path(1))?.modified()?).to_string(),
            "ls" => {
                let mut names = fs
                    .read_dir(path(1))?
                    .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
                    .collect::<io::Result<Vec<_>>>()?;
                names.sort();
                names.join(",")
            }
            "canon" => {
                let real = fs.canonicalize(path(1))?;
                let root = fs.canonicalize(root)?;

                match real.strip_prefix(&root) {
                    Ok(rest) => rest.to_string_lossy().replace('\\', "/"),
                    Err(..) => String::from("<outside>"),
                }
            }
            "readlink" => fs.read_link(path(1))?.to_string_lossy().replace('\\', "/"),
            "same" => {
                let a = fs.metadata(path(1))?.id();
                let b = fs.metadata(path(2))?.id();
                (a == b).to_string()
            }
            other => panic!("there is no step called {other}"),
        };

        Ok(out)
    })();

    match result {
        Ok(out) => format!("ok {out}"),
        Err(error) => format!("{:?}", error.kind()),
    }
}

/// A filesystem that a script is run against, and the directory that it is
/// run in.
struct Subject {
    name: &'static str,
    fs: Filesystem,
    /// The same as `fs`, if that is what is staged.
    staged: Option<Staged>,
    root: PathBuf,
    /// What is kept alive for as long as it is used.
    _keep: Option<tempfile::TempDir>,
}

/// A directory to run a script in on the real filesystem, which is not
/// reached through a link, since what is staged is where it really is.
fn real_root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let mut root = dir.path().to_path_buf();

    if !cfg!(windows) {
        root = root.canonicalize().unwrap();
    }

    (dir, root)
}

fn memory(profile: Profile) -> (Memory, PathBuf) {
    let fs = Memory::new_platform();
    fs.case_sensitive(profile.case_sensitive);
    let root = fs.current_dir().unwrap().join("tmp");
    fs.create_dir_all(&root).unwrap();
    (fs, root)
}

/// Everything that a script is compared on, with the real filesystem first.
fn subjects() -> Vec<Subject> {
    let (dir, root) = real_root();
    let profile = Profile::of(&Real::new().into(), &root);

    let mut out = Vec::from([Subject {
        name: "real",
        fs: Real::new().into(),
        staged: None,
        root,
        _keep: Some(dir),
    }]);

    let (fs, root) = memory(profile);
    out.push(Subject {
        name: "memory",
        fs: fs.into(),
        staged: None,
        root,
        _keep: None,
    });

    let (dir, root) = real_root();
    let staged = Staged::new(Real::new());
    out.push(Subject {
        name: "staged on real",
        fs: staged.clone().into(),
        staged: Some(staged),
        root,
        _keep: Some(dir),
    });

    let (base, root) = memory(profile);
    let staged = Staged::new(base);
    out.push(Subject {
        name: "staged on memory",
        fs: staged.clone().into(),
        staged: Some(staged),
        root,
        _keep: None,
    });

    out
}

/// What is kept between the steps of a script that locks files or has them
/// open, by the name that each was locked or opened by.
#[derive(Default)]
struct Kept {
    locks: Vec<(String, Lock)>,
    files: Vec<(String, File)>,
    dirs: Vec<(String, ReadDir)>,
    /// When things were modified and changed.
    marks: Vec<(String, (Time, Time))>,
}

/// When what is at a path was last modified and changed.
fn times(fs: &Filesystem, path: &Path) -> io::Result<(Time, Time)> {
    let stat = Stat::from(fs.symlink_metadata(path)?.into_native());
    Ok((stat.modified, stat.changed))
}

impl Kept {
    /// Do a step that locks something or uses what is open, or any other.
    fn step(&mut self, subject: &Subject, line: &str) -> String {
        // What is done to what is below what is staged.
        if let Some(line) = line.strip_prefix("below ") {
            let below = subject.staged.as_ref().unwrap().base();
            return step(below, &subject.root, line);
        }

        let words = line.split(' ').collect::<Vec<_>>();
        let path = || subject.root.join(words[1]);

        let result = (|| -> io::Result<String> {
            Ok(match words[0] {
                "lock" => match subject.fs.try_lock(path())? {
                    Some(lock) => {
                        self.locks.push((words[1].to_string(), lock));
                        String::from("taken")
                    }
                    None => String::from("held"),
                },
                "share" => match subject.fs.try_lock_shared(path())? {
                    Some(lock) => {
                        self.locks.push((words[1].to_string(), lock));
                        String::from("shared")
                    }
                    None => String::from("held"),
                },
                "unlock" => {
                    self.locks.retain(|(name, _)| name != words[1]);
                    String::new()
                }
                "reading" => {
                    let entries = subject.fs.read_dir(path())?;
                    self.dirs.push((words[1].to_string(), entries));
                    String::new()
                }
                "close" => {
                    self.files.retain(|(name, _)| name != words[1]);
                    self.dirs.retain(|(name, _)| name != words[1]);
                    String::new()
                }
                "reader" => {
                    let file = subject.fs.open(path())?;
                    self.files.push((words[1].to_string(), file));
                    String::new()
                }
                "writer" => {
                    let options = OpenOptions::new().read(true).write(true).clone();
                    let file = subject.fs.open_with(path(), &options)?;
                    self.files.push((words[1].to_string(), file));
                    String::new()
                }
                "appender" => {
                    let options = OpenOptions::new().read(true).append(true).clone();
                    let file = subject.fs.open_with(path(), &options)?;
                    self.files.push((words[1].to_string(), file));
                    String::new()
                }
                // Remember when something was changed, to tell whether it is
                // later on, which has to be long enough for the time to move.
                "mark" => {
                    let mark = times(&subject.fs, &path())?;
                    self.marks.push((words[1].to_string(), mark));
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    String::new()
                }
                // Which times have moved since what is called this was marked,
                // by what it is called now.
                "since" => {
                    let now = times(&subject.fs, &subject.root.join(words[2]))?;
                    let mark = self.marks.iter().rfind(|(name, _)| name == words[1]);
                    let (_, was) = mark.unwrap();
                    let modified = if now.0 == was.0 { "" } else { "modified" };
                    let changed = if now.1 == was.1 { "" } else { "changed" };
                    format!("{modified} {changed}")
                }
                #[cfg(unix)]
                "chmod" => {
                    let mode = u32::from_str_radix(words[2], 8).unwrap();
                    let permissions = Permissions::from_mode(mode);
                    subject.fs.set_permissions(path(), permissions)?;
                    String::new()
                }
                // Write nothing, which is not the same as not writing.
                "nothing" => self.file(words[1]).write(&[])?.to_string(),
                "seek" => {
                    let to = SeekFrom::Start(words[2].parse().unwrap());
                    self.file(words[1]).seek(to)?.to_string()
                }
                "tell" => self.file(words[1]).stream_position()?.to_string(),
                "stamp" => {
                    let time = super::at(words[2].parse().unwrap());
                    self.file(words[1]).set_modified(time)?;
                    String::new()
                }
                "stamped" => {
                    let metadata = self.file(words[1]).metadata()?;
                    super::nanos(metadata.modified()?).to_string()
                }
                #[cfg(unix)]
                "fchmod" => {
                    let mode = u32::from_str_radix(words[2], 8).unwrap();
                    self.file(words[1])
                        .set_permissions(Permissions::from_mode(mode))?;
                    String::new()
                }
                #[cfg(unix)]
                "fmode" => format!("{:o}", self.file(words[1]).metadata()?.mode()),
                // Like "readonly" and "writable", for what is open.
                "protect" | "unprotect" => {
                    let file = self.file(words[1]);
                    let mut permissions = file.metadata()?.permissions();
                    permissions.set_readonly(words[0] == "protect");
                    file.set_permissions(permissions)?;
                    String::new()
                }
                "protected" => {
                    let metadata = self.file(words[1]).metadata()?;
                    metadata.permissions().readonly().to_string()
                }
                #[cfg(unix)]
                "names" => self.file(words[1]).metadata()?.nlink().to_string(),
                // Have what is staged be below, if anything is.
                "settle" => {
                    if let Some(staged) = &subject.staged {
                        staged.apply().unwrap();
                    }

                    String::new()
                }
                "truncate" => {
                    let options = OpenOptions::new().write(true).truncate(true).clone();
                    subject.fs.open_with(path(), &options)?;
                    String::new()
                }
                // As much as is said from the start.
                "read" => {
                    let mut buf = Vec::from([0; 16]);
                    buf.truncate(words[2].parse().unwrap());
                    let file = self.file(words[1]);
                    file.seek(SeekFrom::Start(0))?;
                    let count = file.read(&mut buf)?;
                    String::from_utf8_lossy(&buf[..count]).into_owned()
                }
                // As much as is said from where it is.
                "next" => {
                    let mut buf = Vec::from([0; 16]);
                    buf.truncate(words[2].parse().unwrap());
                    let count = self.file(words[1]).read(&mut buf)?;
                    String::from_utf8_lossy(&buf[..count]).into_owned()
                }
                "overwrite" => {
                    let file = self.file(words[1]);
                    file.seek(SeekFrom::Start(0))?;
                    let data = words.get(2).unwrap_or(&"");
                    file.write(data.as_bytes())?.to_string()
                }
                "apply" => match subject.staged.as_ref().unwrap().apply() {
                    Ok(()) => String::new(),
                    Err(error) => match error.reason {
                        Reason::Changed(..) => String::from("changed"),
                        Reason::Failed(error) => return Err(error),
                    },
                },
                "resize" => {
                    self.file(words[1]).set_len(words[2].parse().unwrap())?;
                    String::new()
                }
                _ => return Ok(step(&subject.fs, &subject.root, line)),
            })
        })();

        result.unwrap_or_else(|error| format!("{:?}", error.kind()))
    }

    fn file(&mut self, name: &str) -> &mut File {
        let found = self.files.iter_mut().find(|(at, _)| at == name);
        &mut found.unwrap().1
    }
}

/// Run every script that locks files on what is real and in memory, or on what
/// is `staged` on each of them. What is staged is not compared with what is
/// not, since a lock is on what is below.
fn check_locking(staged: bool, scripts: &[(&str, &[&str])]) {
    check_kept(|subject| subject.staged.is_some() == staged, scripts);
}

/// Run every script that keeps things between its steps on each of what is
/// `compared`, with the first of them.
fn check_kept(compared: impl Fn(&Subject) -> bool, scripts: &[(&str, &[&str])]) {
    let mut failures = Vec::new();

    for (name, lines) in scripts {
        let subjects = subjects().into_iter().filter(&compared).collect::<Vec<_>>();
        let mut kept = subjects.iter().map(|_| Kept::default()).collect::<Vec<_>>();
        let mut transcript = Vec::new();

        'lines: for (n, line) in lines.iter().enumerate() {
            let expected = kept[0].step(&subjects[0], line);

            for (subject, kept) in subjects.iter().zip(&mut kept).skip(1) {
                let got = kept.step(subject, line);

                if got != expected {
                    failures.push(format!(
                        "{name}, step {n} `{line}`: {} did `{expected}`, {} did `{got}`\n  after: {transcript:?}",
                        subjects[0].name, subject.name
                    ));
                    break 'lines;
                }
            }

            transcript.push(format!("{line} => {expected}"));
        }
    }

    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// Run every script, and fail with every one where something did not do
/// what the real filesystem did, at the first step where it did not.
fn check(scripts: &[(&str, &[&str])]) {
    let mut failures = Vec::new();

    for (name, lines) in scripts {
        let subjects = subjects();
        let mut transcript = Vec::new();

        'lines: for (n, line) in lines.iter().enumerate() {
            let expected = step(&subjects[0].fs, &subjects[0].root, line);

            for subject in &subjects[1..] {
                let got = step(&subject.fs, &subject.root, line);

                if got != expected {
                    failures.push(format!(
                        "{name}, step {n} `{line}`: real did `{expected}`, {} did `{got}`\n  after: {transcript:?}",
                        subject.name
                    ));
                    break 'lines;
                }
            }

            transcript.push(format!("{line} => {expected}"));
        }
    }

    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// What a step does through [`std::fs`], for what the real filesystem does on
/// its own rather than leaving to the system, and through it for the rest.
fn std_step(root: &Path, line: &str) -> String {
    let words = line.split(' ').collect::<Vec<_>>();

    let result = match words[0] {
        "mkdir" => std::fs::create_dir_all(root.join(words[1])),
        "rmall" => std::fs::remove_dir_all(root.join(words[1])),
        "ask" => {
            let path = root.join(words[1]);
            let asked = asked(
                path.is_file(),
                path.is_dir(),
                path.is_symlink(),
                path.exists(),
                path.try_exists(),
            );
            return format!("ok {asked}");
        }
        _ => return step(&Real::new().into(), root, line),
    };

    match result {
        Ok(()) => String::from("ok "),
        Err(error) => format!("{:?}", error.kind()),
    }
}

/// Run every script on the real filesystem and through [`std::fs`], and fail
/// with every one where they did not do the same, at the first step where they
/// did not.
fn like_std(scripts: &[(&str, &[&str])]) {
    let mut failures = Vec::new();

    for (name, lines) in scripts {
        let (_real, real) = real_root();
        let (_std, std) = real_root();
        let mut transcript = Vec::new();

        for (n, line) in lines.iter().enumerate() {
            let expected = std_step(&std, line);
            let got = step(&Real::new().into(), &real, line);

            if got != expected {
                failures.push(format!(
                    "{name}, step {n} `{line}`: std did `{expected}`, real did `{got}`\n  after: {transcript:?}"
                ));
                break;
            }

            transcript.push(format!("{line} => {expected}"));
        }
    }

    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// What is in memory is set up like the real filesystem to begin with, as far
/// as that can be told.
#[test]
fn set_up_like_what_is_real() {
    let (_dir, root) = real_root();
    let real = Profile::of(&Real::new().into(), &root);

    let fs = Memory::new_platform();
    let root = fs.current_dir().unwrap().join("tmp");
    fs.create_dir_all(&root).unwrap();
    let memory = Profile::of(&fs.into(), &root);

    assert_eq!(
        memory.case_sensitive, real.case_sensitive,
        "whether case matters, in memory and on what is real"
    );
}

#[test]
fn files() {
    check(&[
        (
            "written and read",
            &["write f hello", "cat f", "size f", "append f !", "cat f"],
        ),
        ("made anew", &["write f", "new f", "new g", "ls ."]),
        ("appended where nothing is", &["append f x", "ls ."]),
        (
            "read where nothing is",
            &["cat missing", "open missing", "size missing"],
        ),
        (
            "written into nothing",
            &["write missing/f", "new missing/f"],
        ),
        (
            "written into a file",
            &["write f", "write f/g", "new f/g", "cat f/g"],
        ),
    ]);
}

#[test]
fn modified_times() {
    check(&[
        (
            "of a file",
            &[
                "write f x",
                "touch f 1000000000",
                "mtime f",
                "cat f",
                "touch f 1234567800",
                "mtime f",
            ],
        ),
        (
            "of a directory",
            &["mkdir d", "touch d 1000000000", "mtime d", "ls ."],
        ),
        (
            "through a link",
            &[
                "write f x",
                "symlink f l",
                "touch l 1000000000",
                "mtime f",
                "mtime l",
            ],
        ),
        (
            "kept when moved",
            &["write f x", "touch f 1000000000", "mv f g", "mtime g"],
        ),
        (
            "before the epoch",
            &["write f x", "touch f -1000000000", "mtime f"],
        ),
        (
            "where nothing is",
            &[
                "touch missing 1000000000",
                "symlink missing l",
                "touch l 1000000000",
                "touch missing/f 1000000000",
                "ls .",
            ],
        ),
    ]);
}

#[test]
fn directories_as_files() {
    check(&[
        ("written", &["mkdir d", "write d", "new d", "append d x"]),
        ("read", &["mkdir d", "cat d", "open d"]),
        ("removed as a file", &["mkdir d", "rm d", "ls ."]),
        (
            "files removed as directories",
            &["write f", "rmdir f", "rmall f", "ls ."],
        ),
        ("files listed", &["write f", "ls f"]),
    ]);
}

#[test]
fn trailing_separators() {
    check(&[
        (
            "after a file",
            &["write f x", "stat f/", "lstat f/", "cat f/", "size f/"],
        ),
        (
            "after a file that is removed",
            &["write f", "rm f/", "rmdir f/", "ls ."],
        ),
        (
            "after a file that is moved",
            &["write f", "mv f/ g", "ls ."],
        ),
        (
            "to move a file to",
            &["write f", "mv f g/", "mkdir d", "mv f d/", "ls ."],
        ),
        (
            "after what is written",
            &["write f/", "new g/", "mkdir d", "write d/", "ls ."],
        ),
        (
            "after a directory",
            &[
                "mkdir d", "stat d/", "lstat d/", "ls d/", "mv d/ e/", "ls .",
            ],
        ),
        (
            "after a directory that is removed",
            &["mkdir d", "rmdir d/", "ls ."],
        ),
        (
            "after a link to a file",
            &["write f x", "symlink f l", "stat l/", "lstat l/", "cat l/"],
        ),
        (
            "after a link to a directory",
            &["mkdir d", "symlink d l", "stat l/", "lstat l/", "ls l/"],
        ),
        (
            "after a link that is removed",
            &["mkdir d", "symlink d l", "rm l/", "ls ."],
        ),
        (
            "after a link that is removed as a directory",
            &["mkdir d", "symlink d l", "rmdir l/", "ls ."],
        ),
        (
            "after a link that is moved",
            &["mkdir d", "symlink d l", "mv l/ m", "ls ."],
        ),
        (
            "after a dangling link",
            &["symlink missing l", "stat l/", "lstat l/", "write l/"],
        ),
        (
            "doubled",
            &["mkdir d", "write d//f x", "cat d//f", "stat d//"],
        ),
        (
            "after a file that is written",
            &["write f x", "write f/", "append f/ y", "cat f"],
        ),
        (
            "after where a link is made",
            &["write f", "symlink f l/", "mkdir d", "symlink f d/", "ls ."],
        ),
        (
            "after where a hard link is made",
            &["write f", "link f g/", "link f/ g", "ls ."],
        ),
        (
            "after where a copy is made",
            &[
                "write f x",
                "cp f g/",
                "cp f/ g",
                "mkdir d",
                "cp f d/",
                "ls .",
            ],
        ),
        (
            "after a file that a directory is made at",
            &["write f", "mkdir f/", "mkdir g/", "ls ."],
        ),
        (
            "after files that are exchanged",
            &["write f", "write g", "swap f/ g", "swap f g/"],
        ),
    ]);
}

#[test]
fn dots() {
    check(&[
        (
            "made",
            &["mkdir .", "mkdir ..", "write .", "mkdir d", "write d/."],
        ),
        ("removed", &["mkdir d", "rmdir d/.", "ls ."]),
        ("parents removed", &["mkdir d/e", "rmdir d/e/..", "ls d"]),
        (
            "removed as files",
            &["mkdir d", "rm d/.", "rm d/..", "ls ."],
        ),
        ("moved", &["mkdir d", "mv d/. e", "ls ."]),
        ("moved to", &["mkdir d", "write f", "mv f d/.", "ls ."]),
        ("parents moved", &["mkdir d/e", "mv d/e/.. f", "ls ."]),
        (
            "looked through",
            &[
                "mkdir d/e",
                "stat d/./e/..",
                "canon d/../d/./e",
                "stat d/e/../../d",
            ],
        ),
        (
            "after a file",
            &[
                "write f",
                "stat f/.",
                "stat f/..",
                "canon f/..",
                "cat f/../f",
            ],
        ),
        (
            "after a missing name",
            &[
                "mkdir d",
                "stat d/missing/..",
                "canon d/missing/..",
                "write d/missing/../f",
            ],
        ),
        ("in names", &["write ...", "write .f", "write f.", "ls ."]),
    ]);
}

#[test]
fn removing() {
    check(&[
        (
            "directories with something in them",
            &["mkdir d", "write d/f", "rmdir d", "rmall d", "ls ."],
        ),
        (
            "what is not there",
            &[
                "rm missing",
                "rmdir missing",
                "rmall missing",
                "rm missing/f",
            ],
        ),
        (
            "everything below a link",
            &[
                "mkdir d",
                "write d/f",
                "symlink d l",
                "rmall l",
                "ls .",
                "ls d",
            ],
        ),
        (
            "a link to a directory as one",
            &["mkdir d", "symlink d l", "rmdir l", "ls ."],
        ),
        (
            "a link to a directory as a file",
            &["mkdir d", "symlink d l", "rm l", "ls ."],
        ),
        (
            "the directory that is current",
            &["mkdir d/e", "rmdir d", "rmall d/e", "ls d"],
        ),
    ]);
}

#[test]
fn renaming() {
    check(&[
        (
            "a file over a file",
            &["write f a", "write g b", "mv f g", "cat g", "ls ."],
        ),
        (
            "a file over a directory",
            &["write f", "mkdir d", "mv f d", "ls ."],
        ),
        (
            "a directory over a file",
            &["write f", "mkdir d", "mv d f", "ls ."],
        ),
        (
            "a directory over an empty one",
            &["mkdir d/x", "mkdir e", "mv d e", "ls e"],
        ),
        (
            "a directory over one with something in it",
            &["mkdir d", "mkdir e/x", "mv d e", "ls ."],
        ),
        (
            "a directory into itself",
            &["mkdir d/e", "mv d d/e/f", "mv d d", "ls ."],
        ),
        ("to itself", &["write f", "mv f f", "ls ."]),
        (
            "to another name of itself",
            &["write f", "link f g", "mv f g", "ls ."],
        ),
        (
            "what is not there",
            &["mv missing x", "write f", "mv f missing/x", "ls ."],
        ),
        (
            "a link",
            &["mkdir d", "symlink d l", "mv l m", "readlink m", "ls ."],
        ),
        (
            "over a link",
            &[
                "write f",
                "mkdir d",
                "symlink d l",
                "mv f l",
                "lstat l",
                "ls d",
            ],
        ),
        ("into a file", &["write f", "write g", "mv f g/h", "ls ."]),
    ]);
}

#[test]
fn renaming_to_new() {
    check(&[
        (
            "a file to where nothing is",
            &["write f a", "mvnew f g", "cat g", "ls ."],
        ),
        (
            "a directory to where nothing is",
            &["mkdir d/x", "mkdir e", "mvnew d e/d", "ls .", "ls e/d"],
        ),
        (
            "a link to where nothing is",
            &["symlink missing l", "mvnew l m", "readlink m", "ls ."],
        ),
        (
            "over a file",
            &[
                "write f a",
                "write g b",
                "mkdir d",
                "mvnew f g",
                "mvnew d g",
                "cat f",
                "cat g",
                "ls .",
            ],
        ),
        (
            "over an empty directory",
            &[
                "write f",
                "mkdir d",
                "mkdir e/x",
                "mvnew f d",
                "mvnew e d",
                "ls d",
                "ls e",
                "ls .",
            ],
        ),
        (
            "over a link that leads nowhere",
            &[
                "write f",
                "symlink missing l",
                "mvnew f l",
                "readlink l",
                "ls .",
            ],
        ),
        (
            "to itself",
            &["write f a", "mvnew f f", "cat f", "mkdir d", "mvnew d d"],
        ),
        (
            "to another name of itself",
            &["write f", "link f g", "mvnew f g", "ls ."],
        ),
        (
            "to another case",
            &["write f a", "mvnew f F", "mkdir d/x", "mvnew d D", "ls ."],
        ),
        (
            "to another case of another",
            &["write f a", "write G b", "mvnew f g", "ls ."],
        ),
        (
            "a directory into itself",
            &["mkdir d/e", "mvnew d d/f", "mvnew d d/e/f", "ls .", "ls d"],
        ),
        (
            "what is not there",
            &[
                "mvnew missing x",
                "write f",
                "mvnew missing f",
                "mvnew f missing/x",
                "ls .",
            ],
        ),
        (
            "to what is gone",
            &[
                "write f a",
                "write g b",
                "rm g",
                "mvnew f g",
                "cat g",
                "ls .",
            ],
        ),
    ]);
}

/// Which of what is wrong is said is up to the system.
#[cfg(unix)]
#[test]
fn renaming_to_new_and_more() {
    check(&[
        (
            "a directory over what is in it",
            &["mkdir d/e", "mvnew d d/e", "mvnew d/e d", "ls d"],
        ),
        (
            "written as directories",
            &[
                "write f",
                "write g",
                "mkdir d",
                "mvnew f h/",
                "mvnew f g/",
                "mvnew f d/",
                "mvnew d e/",
                "ls .",
            ],
        ),
    ]);
}

#[cfg(target_os = "linux")]
#[test]
fn renaming_to_new_dots() {
    check(&[(
        "to dots",
        &[
            "mkdir d/e",
            "write f",
            "mvnew f d/.",
            "mvnew f d/e/..",
            "mvnew d/. g",
            "ls .",
        ],
    )]);
}

#[test]
fn renaming_case() {
    check(&[
        (
            "a file to another case",
            &["write f x", "mv f F", "ls .", "cat F"],
        ),
        (
            "a directory to another case",
            &["mkdir d/x", "mv d D", "ls .", "ls D"],
        ),
        (
            "a file over another case of another",
            &["write f a", "write G b", "mv f g", "ls ."],
        ),
    ]);
}

#[test]
fn case() {
    check(&[
        (
            "files",
            &[
                "write File x",
                "cat file",
                "cat FILE",
                "ls .",
                "new FILE",
                "write FILE y",
                "ls .",
                "cat File",
            ],
        ),
        (
            "directories",
            &[
                "mkdir Dir",
                "write dir/f",
                "ls DIR",
                "mkdir DIR/e",
                "ls Dir",
            ],
        ),
        ("removed", &["write File", "rm FILE", "ls ."]),
        (
            "linked",
            &["write File", "symlink file l", "cat l", "readlink l"],
        ),
        ("canonical", &["mkdir Dir/Sub", "canon dir/sub"]),
        (
            "beyond ASCII",
            &["write Ä x", "cat ä", "write É y", "cat é", "ls ."],
        ),
        ("sharp s", &["write ß x", "cat SS", "cat ẞ", "ls ."]),
    ]);
}

#[test]
fn symbolic_links() {
    check(&[
        (
            "to where a slash is in what it leads to",
            &["mkdir d", "write d/f x", "rawlink d/f l", "cat l", "ls d"],
        ),
        (
            "to a file",
            &[
                "write f x",
                "symlink f l",
                "cat l",
                "lstat l",
                "stat l",
                "readlink l",
            ],
        ),
        (
            "dangling",
            &[
                "symlink missing l",
                "stat l",
                "lstat l",
                "cat l",
                "write l x",
                "ls .",
                "cat missing",
            ],
        ),
        (
            "to a directory made after them",
            &[
                "symlink d l",
                "mkdir d/e",
                "lstat l",
                "stat l",
                "canon l",
                "stat l/e",
                "canon l/e",
                "ls l",
                "mkdir l",
            ],
        ),
        (
            "dangling into nothing",
            &["symlink missing/f l", "write l x", "mkdir l", "ls ."],
        ),
        (
            "in a loop",
            &[
                "symlink a b",
                "symlink b a",
                "stat a",
                "lstat a",
                "cat a",
                "canon a",
                "write a",
                "mkdir a/x",
            ],
        ),
        ("to themselves", &["symlink l l", "stat l", "rm l", "ls ."]),
        (
            "in the way of what is made",
            &["write f", "symlink f l", "new l", "mkdir l", "symlink f l"],
        ),
        (
            "to a directory gone up from",
            &[
                "mkdir d/e",
                "write d/f x",
                "symlink d/e l",
                "cat l/../f",
                "canon l/..",
                "stat l/../e",
            ],
        ),
        (
            "made relative to where they are",
            &[
                "mkdir d",
                "write f x",
                "symlink ../f d/l",
                "cat d/l",
                "canon d/l",
            ],
        ),
        (
            "read when they are not links",
            &[
                "write f",
                "readlink f",
                "mkdir d",
                "readlink d",
                "readlink missing",
            ],
        ),
        (
            "removed",
            &["write f", "symlink f l", "rm l", "ls .", "cat f"],
        ),
        (
            "copied",
            &["write f x", "symlink f l", "cp l g", "lstat g", "cat g"],
        ),
        (
            "copied when dangling",
            &["symlink missing l", "cp l g", "ls ."],
        ),
    ]);
}

/// Asking what something is says the same as [`Path`] does.
#[test]
fn asking_what_is_there() {
    const SCRIPTS: &[(&str, &[&str])] = &[
        ("nothing", &["ask missing", "ask missing/f", "ask missing/"]),
        (
            "a file",
            &["write f x", "ask f", "ask f/", "ask f/g", "ask f/.."],
        ),
        (
            "a directory",
            &["mkdir d", "ask d", "ask d/", "ask d/.", "ask d/..", "ask ."],
        ),
        (
            "a link to a file",
            &["write f x", "symlink f l", "ask l", "ask l/", "ask l/g"],
        ),
        (
            "a link to a directory",
            &[
                "mkdir d",
                "write d/f x",
                "symlink d l",
                "ask l",
                "ask l/",
                "ask l/f",
                "ask l/missing",
            ],
        ),
        (
            "a dangling link",
            &["symlink missing l", "ask l", "ask l/", "ask l/f"],
        ),
        (
            "a link through a file",
            &["write f x", "symlink f/g l", "ask l"],
        ),
        (
            "links in a loop",
            &["symlink a b", "symlink b a", "ask a", "ask a/f"],
        ),
        (
            "what is changed",
            &[
                "write f x",
                "symlink f l",
                "rm f",
                "ask f",
                "ask l",
                "mkdir f",
                "ask f",
                "ask l",
                "mv f g",
                "ask f",
                "ask g",
                "ask l",
            ],
        ),
        ("what can't be a name", &["ask a\0b"]),
    ];

    check(SCRIPTS);
    like_std(SCRIPTS);
}

/// A file is made where a link leads when it is opened to be made if it is not
/// there.
#[test]
fn creating_through_links() {
    check(&[
        (
            "in a chain",
            &[
                "symlink missing l",
                "symlink l m",
                "append m x",
                "put m x",
                "ls .",
                "lstat l",
                "cat missing",
            ],
        ),
        (
            "relative to where they are",
            &[
                "mkdir d",
                "mkdir e",
                "symlink ../e/f d/l",
                "symlink d k",
                "put k/l x",
                "ls d",
                "cat e/f",
            ],
        ),
        (
            "into nothing",
            &["symlink missing/f l", "put l x", "write f", "ls ."],
        ),
        (
            "in a loop",
            &["symlink a b", "symlink b a", "put a x", "ls ."],
        ),
    ]);
}

/// What a link says is a directory is not where a file is made.
#[cfg(unix)]
#[test]
fn creating_through_links_to_directories() {
    check(&[
        (
            "with a separator after what is missing",
            &["rawlink missing/ l", "put l x", "put l/ x", "ls ."],
        ),
        (
            "with a separator after a link",
            &["symlink missing l", "rawlink l/ m", "put m x", "ls ."],
        ),
        (
            "with a separator after a file",
            &["write f y", "rawlink f/ l", "put l x", "cat f"],
        ),
        (
            "with a separator after a directory",
            &["mkdir d", "rawlink d/ l", "put l x", "ls d"],
        ),
        (
            "with a separator after a missing directory",
            &["rawlink missing/f/ l", "put l x", "ls ."],
        ),
        (
            "with dots",
            &[
                "mkdir d",
                "rawlink missing/. l",
                "put l x",
                "rawlink missing/.. m",
                "put m x",
                "rawlink d/.. n",
                "put n x",
                "rawlink d/../f o",
                "put o x",
                "ls .",
            ],
        ),
        (
            "into a file",
            &["write f", "symlink f/g l", "put l x", "ls ."],
        ),
    ]);
}

#[test]
fn hard_links() {
    check(&[
        (
            "to a file",
            &["write f x", "link f g", "same f g", "append g y", "cat f"],
        ),
        ("to a directory", &["mkdir d", "link d e", "ls ."]),
        ("to what is not there", &["link missing g", "ls ."]),
        (
            "over something",
            &["write f", "write g", "link f g", "mkdir d", "link f d"],
        ),
        ("to themselves", &["write f", "link f f"]),
        (
            "to a link",
            &[
                "write f",
                "symlink f l",
                "link l m",
                "lstat m",
                "readlink m",
            ],
        ),
        (
            "that are removed",
            &["write f x", "link f g", "rm f", "cat g"],
        ),
    ]);
}

#[test]
fn copying() {
    check(&[
        (
            "a file",
            &[
                "write f hello",
                "cp f g",
                "cat g",
                "write h x",
                "cp f h",
                "cat h",
            ],
        ),
        ("to itself", &["write f x", "cp f f", "cat f"]),
        (
            "to another name of itself",
            &["write f x", "link f g", "cp f g", "cat f"],
        ),
        ("to a directory", &["write f", "mkdir d", "cp f d", "ls d"]),
        ("a directory", &["mkdir d", "cp d e", "ls ."]),
        (
            "what is not there",
            &["cp missing g", "write f", "cp f missing/g", "ls ."],
        ),
    ]);
}

#[test]
fn counting_names() {
    check(&[
        (
            "linked and removed",
            &[
                "write f", "nlink f", "link f g", "nlink f", "nlink g", "rm f", "nlink g",
            ],
        ),
        (
            "replaced",
            &[
                "write f", "link f g", "write h", "mv h f", "nlink f", "nlink g",
            ],
        ),
        (
            "moved over another name",
            &["write f", "link f g", "mv f g", "nlink f", "nlink g"],
        ),
        (
            "replaced by another name",
            &[
                "write f", "link f g", "write h", "mv g h", "nlink f", "nlink h",
            ],
        ),
        (
            "moved in a directory",
            &["mkdir d", "write f", "link f d/g", "mv d e", "nlink e/g"],
        ),
        (
            "removed with a directory",
            &[
                "mkdir d/e",
                "write f",
                "link f d/g",
                "link f d/e/h",
                "nlink f",
                "rmall d",
                "nlink f",
            ],
        ),
        (
            "copied",
            &["write f x", "link f g", "cp f h", "nlink g", "nlink h"],
        ),
        (
            "written",
            &["write f x", "link f g", "put f y", "append g z", "nlink f"],
        ),
        (
            "through a symbolic link",
            &["write f", "link f g", "symlink f l", "nlink l"],
        ),
        (
            "written with another case",
            &["write f", "link f g", "mv f F", "nlink F", "nlink g"],
        ),
    ]);
}

/// Nothing is locked again after it has been unlocked, since tests that start a
/// process have what is open in it for a moment, which keeps it locked on Unix.
#[test]
fn locking() {
    check_locking(
        false,
        &[
            (
                "locked twice",
                &["lock f", "lock f", "link f g", "lock g", "ls ."],
            ),
            (
                "read",
                &["write f hello", "lock f", "cat f", "unlock f", "cat f"],
            ),
            ("read with nothing in it", &["lock f", "cat f"]),
            (
                "read by another name",
                &["write f hello", "link f g", "lock f", "cat g"],
            ),
            (
                "read through what was open",
                &[
                    "write f hello",
                    "reader f",
                    "lock f",
                    "read f 5",
                    "unlock f",
                    "read f 5",
                ],
            ),
            (
                "nothing read or written",
                &[
                    "write f hello",
                    "writer f",
                    "lock f",
                    "read f 0",
                    "overwrite f",
                ],
            ),
            (
                "written",
                &[
                    "write f hello",
                    "writer f",
                    "lock f",
                    "overwrite f HELLO",
                    "unlock f",
                    "cat f",
                ],
            ),
            (
                "appended",
                &["write f hello", "lock f", "append f !", "unlock f", "cat f"],
            ),
            (
                "opened to truncate",
                &["write f hello", "lock f", "truncate f", "unlock f", "cat f"],
            ),
            (
                "made shorter",
                &[
                    "write f hello",
                    "writer f",
                    "lock f",
                    "resize f 2",
                    "unlock f",
                    "cat f",
                ],
            ),
            (
                "made longer",
                &[
                    "write f hello",
                    "writer f",
                    "lock f",
                    "resize f 9",
                    "unlock f",
                    "size f",
                ],
            ),
            (
                "copied",
                &["write f hello", "lock f", "cp f g", "unlock f", "ls ."],
            ),
            (
                "copied with nothing in it",
                &["lock f", "cp f g", "unlock f", "ls ."],
            ),
            (
                "looked at",
                &["write f hello", "lock f", "size f", "stat f"],
            ),
            ("removed", &["write f hello", "lock f", "rm f", "ls ."]),
            (
                "renamed",
                &["write f hello", "lock f", "mv f g", "cat g", "lock g"],
            ),
            (
                "renamed over",
                &["write f hello", "write g x", "lock f", "mv g f", "ls ."],
            ),
        ],
    );
}

/// The same as [`locking`] for a lock that is shared, which on Windows only
/// keeps what is in a file from being written.
#[test]
fn sharing_locks() {
    check_locking(
        false,
        &[
            (
                "shared twice",
                &["share f", "link f g", "share g", "lock f", "lock g", "ls ."],
            ),
            (
                "one of two let go",
                &["share f", "link f g", "share g", "unlock f", "lock f"],
            ),
            (
                "locked alone",
                &["lock f", "share f", "link f g", "share g"],
            ),
            (
                "read",
                &["write f hello", "link f g", "share f", "cat f", "cat g"],
            ),
            (
                "read through what was open",
                &["write f hello", "reader f", "share f", "read f 5"],
            ),
            (
                "nothing read or written",
                &[
                    "write f hello",
                    "writer f",
                    "share f",
                    "read f 0",
                    "overwrite f",
                ],
            ),
            (
                "written",
                &[
                    "write f hello",
                    "writer f",
                    "share f",
                    "overwrite f HELLO",
                    "cat f",
                ],
            ),
            (
                "written while one of two is left",
                &[
                    "write f hello",
                    "link f g",
                    "share f",
                    "share g",
                    "unlock f",
                    "append f !",
                    "cat f",
                    "unlock g",
                    "append f !",
                    "cat f",
                ],
            ),
            (
                "opened to truncate",
                &["write f hello", "share f", "truncate f", "cat f"],
            ),
            (
                "resized",
                &[
                    "write f hello",
                    "writer f",
                    "share f",
                    "resize f 2",
                    "cat f",
                    "resize f 9",
                    "size f",
                ],
            ),
            (
                "copied",
                &["write f hello", "share f", "cp f g", "cat g", "ls ."],
            ),
            ("removed", &["write f hello", "share f", "rm f", "ls ."]),
            (
                "renamed",
                &["write f hello", "share f", "mv f g", "cat g", "lock g"],
            ),
            (
                "renamed over",
                &["write f hello", "write g x", "share f", "mv g f", "ls ."],
            ),
        ],
    );
}

/// What is staged locks what is below, which keeps what is there from being
/// read and replaced, but not what is staged from being changed.
#[test]
fn locking_below_what_is_staged() {
    check_locking(
        true,
        &[
            (
                "read",
                &[
                    "below write f hello",
                    "lock f",
                    "cat f",
                    "unlock f",
                    "cat f",
                ],
            ),
            (
                "read once it is staged",
                &["below write f hello", "append f !", "lock f", "cat f"],
            ),
            (
                "appended",
                &["below write f hello", "lock f", "append f !", "cat f"],
            ),
            (
                "truncated",
                &["below write f hello", "lock f", "truncate f", "cat f"],
            ),
            (
                "something else applied",
                &["lock f", "write g hello", "apply", "below cat g"],
            ),
            (
                "replaced",
                &[
                    "below write f hello",
                    "append f !",
                    "lock f",
                    "apply",
                    "unlock f",
                    "below cat f",
                ],
            ),
            (
                "removed",
                &[
                    "below write f hello",
                    "rm f",
                    "lock f",
                    "apply",
                    "below ls .",
                ],
            ),
            (
                "renamed",
                &[
                    "below write f hello",
                    "mv f g",
                    "lock f",
                    "apply",
                    "below ls .",
                ],
            ),
            (
                "copied",
                &[
                    "below write f hello",
                    "cp f g",
                    "lock f",
                    "apply",
                    "below ls .",
                ],
            ),
            (
                "shared",
                &["share f", "share f", "lock f", "below ls .", "ls ."],
            ),
            (
                "read and staged while shared",
                &[
                    "below write f hello",
                    "share f",
                    "cat f",
                    "append f !",
                    "cat f",
                ],
            ),
            (
                "replaced while shared",
                &[
                    "below write f hello",
                    "append f !",
                    "share f",
                    "apply",
                    "below cat f",
                ],
            ),
            (
                "copied while shared",
                &[
                    "below write f hello",
                    "cp f g",
                    "share f",
                    "apply",
                    "below cat g",
                ],
            ),
        ],
    );
}

/// What is open is in the way of some of what is done to it on Windows.
#[test]
fn open_files() {
    check_kept(
        |_| true,
        &[
            (
                "replaced while it is read",
                &[
                    "write f hello",
                    "write g x",
                    "reader f",
                    "mv g f",
                    "read f 5",
                    "ls .",
                ],
            ),
            (
                "replaced while it is written",
                &["write f hello", "write g x", "writer f", "mv g f", "ls ."],
            ),
            (
                "replaced once it is closed",
                &[
                    "write f hello",
                    "write g x",
                    "reader f",
                    "close f",
                    "mv g f",
                    "cat f",
                ],
            ),
            (
                "replaced by another name that is not open",
                &[
                    "write f hello",
                    "link f h",
                    "write g x",
                    "reader h",
                    "mv g f",
                    "ls .",
                ],
            ),
            (
                "replaced by another name of itself",
                &["write f hello", "link f g", "reader f", "mv g f", "cat f"],
            ),
            (
                "replaced where it was opened through a link",
                &[
                    "write f hello",
                    "symlink f l",
                    "write g x",
                    "reader l",
                    "mv g f",
                    "ls .",
                ],
            ),
            (
                "replaced after another has got its name",
                &[
                    "write f hello",
                    "reader f",
                    "rm f",
                    "write f x",
                    "write g y",
                    "mv g f",
                    "cat f",
                ],
            ),
            (
                "replaced where it has been moved to",
                &[
                    "write f hello",
                    "write g x",
                    "reader f",
                    "mv f h",
                    "mv g h",
                    "ls .",
                ],
            ),
            (
                "locked by another name",
                &[
                    "write f hello",
                    "link f h",
                    "write g x",
                    "lock h",
                    "mv g f",
                    "ls .",
                ],
            ),
            (
                "replaces something",
                &["write f hello", "write g x", "reader g", "mv g f", "cat f"],
            ),
            (
                "moved",
                &["write f hello", "reader f", "mv f g", "read f 5", "ls ."],
            ),
            (
                "moved into a directory",
                &["write f hello", "mkdir d", "reader f", "mv f d/f", "ls d"],
            ),
            (
                "in a directory that is moved",
                &["mkdir d", "write d/f hello", "reader d/f", "mv d e", "ls ."],
            ),
            (
                "deep in a directory that is moved",
                &[
                    "mkdir d/e",
                    "write d/e/f hello",
                    "writer d/e/f",
                    "mv d g",
                    "ls .",
                ],
            ),
            (
                "open by another name than in a directory that is moved",
                &[
                    "mkdir d",
                    "write f hello",
                    "link f d/f",
                    "reader f",
                    "mv d e",
                    "ls .",
                ],
            ),
            (
                "removed from a directory that is moved",
                &[
                    "mkdir d",
                    "write d/f hello",
                    "reader d/f",
                    "rm d/f",
                    "mv d e",
                    "ls .",
                ],
            ),
            (
                "removed",
                &[
                    "write f hello",
                    "reader f",
                    "rm f",
                    "ls .",
                    "read f 5",
                    "write f x",
                ],
            ),
            (
                "removed along with what it is in",
                &[
                    "mkdir d",
                    "write d/f hello",
                    "reader d/f",
                    "rmall d",
                    "ls .",
                ],
            ),
            (
                "a directory that is read and moved",
                &["mkdir d/e", "reading d", "mv d f", "ls ."],
            ),
            (
                "a directory that is read in one that is moved",
                &["mkdir d/e", "reading d/e", "mv d f", "ls ."],
            ),
            (
                "a directory that is read and removed",
                &["mkdir d", "reading d", "rmdir d", "ls ."],
            ),
            (
                "truncated",
                &["write f hello", "reader f", "truncate f", "read f 5"],
            ),
            (
                "copied and linked",
                &["write f hello", "writer f", "cp f g", "link f h", "ls ."],
            ),
        ],
    );
}

/// What is below is open for as long as it is read through what is staged.
#[test]
fn open_below_what_is_staged() {
    check_kept(
        |subject| subject.staged.is_some(),
        &[
            (
                "replaced",
                &[
                    "below write f hello",
                    "reader f",
                    "append f !",
                    "apply",
                    "below cat f",
                ],
            ),
            (
                "replaced once it is closed",
                &[
                    "below write f hello",
                    "reader f",
                    "append f !",
                    "close f",
                    "apply",
                    "below cat f",
                ],
            ),
            (
                "in a directory that is moved",
                &[
                    "below mkdir d",
                    "below write d/f hello",
                    "mv d e",
                    "reader e/f",
                    "apply",
                ],
            ),
            (
                "removed",
                &[
                    "below write f hello",
                    "reader f",
                    "rm f",
                    "apply",
                    "below ls .",
                ],
            ),
        ],
    );
}

/// What is written by one name of a file is what every other name of it has,
/// also where it got them before anything was staged.
#[test]
fn writing_to_linked() {
    check_kept(
        |_| true,
        &[
            (
                "by one name",
                &[
                    "write f hello",
                    "link f g",
                    "settle",
                    "append f !",
                    "cat g",
                    "same f g",
                    "nlink f",
                    "nlink g",
                    "settle",
                    "cat f",
                    "cat g",
                    "same f g",
                    "nlink g",
                ],
            ),
            (
                "by a name that is alone in having been looked up",
                &[
                    "write f hello",
                    "mkdir d",
                    "link f d/g",
                    "settle",
                    "append f !",
                    "settle",
                    "cat d/g",
                    "same f d/g",
                ],
            ),
            (
                "by each name in turn",
                &[
                    "write f hello",
                    "link f g",
                    "settle",
                    "cat g",
                    "append f !",
                    "append g ?",
                    "cat f",
                    "put f x",
                    "cat g",
                    "settle",
                    "cat f",
                    "cat g",
                ],
            ),
            #[cfg(unix)]
            (
                "by both once they are removed",
                &[
                    "write f hello",
                    "link f g",
                    "settle",
                    "writer f",
                    "writer g",
                    "rm f",
                    "rm g",
                    "overwrite f J",
                    "read g 5",
                    "names g",
                    "close f",
                    "overwrite g C",
                    "read g 5",
                    "settle",
                    "ls .",
                ],
            ),
            (
                "by one that is removed after",
                &[
                    "write f hello",
                    "link f g",
                    "settle",
                    "writer f",
                    "rm f",
                    "overwrite f J",
                    "cat g",
                    "nlink g",
                    "settle",
                    "cat g",
                    "ls .",
                ],
            ),
            (
                "and moved, linked and replaced",
                &[
                    "write f hello",
                    "link f g",
                    "link f h",
                    "write x other",
                    "settle",
                    "append f !",
                    "mv f i",
                    "link i j",
                    "mv x h",
                    "nlink g",
                    "mv g i",
                    "ls .",
                    "settle",
                    "ls .",
                    "cat g",
                    "cat i",
                    "cat j",
                    "cat h",
                    "same g j",
                    "nlink j",
                ],
            ),
            (
                "and copied before and after",
                &[
                    "write f hello",
                    "link f g",
                    "settle",
                    "cp f a",
                    "append f !",
                    "cp g b",
                    "settle",
                    "cat a",
                    "cat b",
                    "cat g",
                ],
            ),
            (
                "and stamped",
                &[
                    "write f hello",
                    "link f g",
                    "settle",
                    "append f !",
                    "touch g 5000",
                    "mtime f",
                    "settle",
                    "mtime f",
                    "mtime g",
                    "cat g",
                ],
            ),
            #[cfg(unix)]
            (
                "that can't be written to later or before",
                &[
                    "write f hello",
                    "link f g",
                    "chmod f 444",
                    "settle",
                    "chmod f 644",
                    "append f !",
                    "chmod g 400",
                    "settle",
                    "cat g",
                    "same f g",
                ],
            ),
            (
                "in a directory that is moved",
                &[
                    "mkdir d",
                    "write d/f hello",
                    "link d/f g",
                    "settle",
                    "mv d e",
                    "append e/f !",
                    "cat g",
                    "settle",
                    "cat e/f",
                    "cat g",
                    "same e/f g",
                ],
            ),
        ],
    );
}

/// What is open to read shows what is written to it, also where it was opened
/// before it was put in memory to be written to.
#[test]
fn written_while_read() {
    check_kept(
        |_| true,
        &[
            (
                "by path",
                &[
                    "write f hello",
                    "settle",
                    "reader f",
                    "append f !",
                    "read f 6",
                ],
            ),
            (
                "from where it was",
                &[
                    "write f hello",
                    "settle",
                    "reader f",
                    "next f 2",
                    "append f !",
                    "tell f",
                    "next f 2",
                    "append f ?",
                    "next f 9",
                    "tell f",
                    "next f 9",
                    "seek f 1",
                    "next f 3",
                ],
            ),
            (
                "through another handle",
                &[
                    "write f hello",
                    "symlink f l",
                    "settle",
                    "reader f",
                    "writer l",
                    "read f 5",
                    "overwrite l J",
                    "read f 5",
                    "resize l 3",
                    "read f 5",
                    "close l",
                    "read f 5",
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
                    "tell f",
                    "append f abc",
                    "next f 5",
                    "read f 5",
                ],
            ),
            (
                "written over",
                &[
                    "write f hello",
                    "settle",
                    "reader f",
                    "write f x",
                    "read f 5",
                ],
            ),
            #[cfg(unix)]
            (
                "removed",
                &[
                    "write f hello",
                    "symlink f l",
                    "settle",
                    "reader f",
                    "writer l",
                    "rm f",
                    "read f 5",
                    "overwrite l J",
                    "read f 5",
                    "names f",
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
                    "read f 5",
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
                    "read f 6",
                ],
            ),
            (
                "replaced",
                &[
                    "write f hello",
                    "write g x",
                    "settle",
                    "reader f",
                    "mv g f",
                    "append f !",
                    "read f 6",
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
                    "read g 6",
                ],
            ),
            (
                "by another name that is removed",
                &[
                    "write f hello",
                    "link f g",
                    "settle",
                    "reader g",
                    "rm g",
                    "append f !",
                    "read g 6",
                ],
            ),
            #[cfg(unix)]
            (
                "and applied",
                &[
                    "write f hello",
                    "settle",
                    "reader f",
                    "append f !",
                    "settle",
                    "read f 6",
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
                    "truncate g",
                    "read g 5",
                    "append f ?",
                    "read g 5",
                ],
            ),
        ],
    );
}

/// Writing nothing is not a change.
#[test]
fn writing_nothing() {
    check_kept(
        |_| true,
        &[
            (
                "to what is there",
                &[
                    "write f hello",
                    "settle",
                    "mark f",
                    "writer f",
                    "nothing f",
                    "since f f",
                    "read f 5",
                ],
            ),
            (
                "past the end",
                &[
                    "write f hello",
                    "writer f",
                    "seek f 20",
                    "nothing f",
                    "tell f",
                    "size f",
                ],
            ),
            (
                "past where anything can be",
                &[
                    "write f hello",
                    "writer f",
                    "seek f 9223372036854775808",
                    "seek f 18446744073709551615",
                    "tell f",
                    "close f",
                    "reader f",
                    "seek f 9223372036854775808",
                    "tell f",
                ],
            ),
        ],
    );
}

/// Which is not at the end after writing nothing there.
#[cfg(unix)]
#[test]
fn appending_nothing() {
    check_kept(
        |_| true,
        &[(
            "to what is there",
            &[
                "write f hello",
                "settle",
                "mark f",
                "appender f",
                "nothing f",
                "tell f",
                "since f f",
            ],
        )],
    );
}

/// What can only be read, which is by its permission bits on Unix and by an
/// attribute on Windows. What that keeps from being done is up to the platform
/// and who is asking, so that is in [`denying_only_read`].
#[test]
fn only_read() {
    check_kept(
        |_| true,
        &[
            (
                "a file",
                &[
                    "write f hello",
                    "isreadonly f",
                    "readonly f",
                    "isreadonly f",
                    "cat f",
                    "writable f",
                    "isreadonly f",
                    "append f !",
                    "cat f",
                ],
            ),
            (
                "a file below",
                &[
                    "write f hello",
                    "settle",
                    "readonly f",
                    "isreadonly f",
                    "settle",
                    "isreadonly f",
                    "writable f",
                    "settle",
                    "isreadonly f",
                    "append f !",
                    "cat f",
                ],
            ),
            (
                "a directory",
                &[
                    "mkdir d",
                    "isreadonly d",
                    "readonly d",
                    "isreadonly d",
                    "ls d",
                    "settle",
                    "isreadonly d",
                    "writable d",
                    "isreadonly d",
                    "settle",
                    "write d/f",
                    "ls d",
                ],
            ),
            (
                "through a link or not",
                &[
                    "write f",
                    "symlink f l",
                    "readonly l",
                    "lisreadonly l",
                    "isreadonly l",
                    "isreadonly f",
                    "settle",
                    "lisreadonly l",
                    "isreadonly f",
                    "writable l",
                    "lisreadonly l",
                    "isreadonly f",
                    "settle",
                    "isreadonly l",
                ],
            ),
            (
                "a link to nothing",
                &["symlink missing l", "readonly l", "lisreadonly l"],
            ),
            ("nothing", &["readonly missing", "isreadonly missing"]),
            (
                "by another name",
                &[
                    "write f",
                    "link f g",
                    "readonly g",
                    "isreadonly f",
                    "settle",
                    "isreadonly f",
                    "writable f",
                    "isreadonly g",
                    "settle",
                    "isreadonly g",
                ],
            ),
            (
                "a copy",
                &[
                    "write f hello",
                    "readonly f",
                    "cp f g",
                    "isreadonly g",
                    "settle",
                    "isreadonly g",
                    "cp f h",
                    "writable h",
                    "isreadonly h",
                    "settle",
                    "isreadonly h",
                    "isreadonly f",
                    "cat h",
                ],
            ),
            (
                "what is renamed",
                &[
                    "write f",
                    "readonly f",
                    "mv f g",
                    "isreadonly g",
                    "settle",
                    "mv g h",
                    "isreadonly h",
                    "settle",
                    "isreadonly h",
                ],
            ),
            (
                "what is removed",
                &[
                    "write f",
                    "readonly f",
                    "rm f",
                    "ask f",
                    "mkdir d",
                    "readonly d",
                    "rmall d",
                    "ask d",
                    "mkdir e/d",
                    "write e/f",
                    "readonly e/f",
                    "readonly e/d",
                    "settle",
                    "rmall e",
                    "ask e",
                ],
            ),
            (
                "what is made where it was",
                &[
                    "mkdir d",
                    "readonly d",
                    "settle",
                    "rmall d",
                    "mkdir d",
                    "isreadonly d",
                    "settle",
                    "isreadonly d",
                ],
            ),
            (
                "its times",
                &[
                    "write f",
                    "readonly f",
                    "touch f 100",
                    "mtime f",
                    "settle",
                    "isreadonly f",
                    "mtime f",
                    "touch f 200",
                    "settle",
                    "mtime f",
                ],
            ),
            (
                "when a file is changed",
                &["write f", "mark f", "readonly f", "since f f"],
            ),
            (
                "when a directory is changed",
                &["mkdir d", "mark d", "readonly d", "since d d"],
            ),
            (
                "when what is below is changed",
                &[
                    "write f",
                    "mkdir d",
                    "settle",
                    "mark f",
                    "mark d",
                    "readonly f",
                    "readonly d",
                    "since f f",
                    "since d d",
                ],
            ),
            (
                "what is open already",
                &[
                    "write f hello",
                    "writer f",
                    "readonly f",
                    "overwrite f HE",
                    "read f 5",
                    "close f",
                    "isreadonly f",
                    "cat f",
                ],
            ),
        ],
    );
}

/// What Windows does not do with what can only be read, which what is staged
/// does anyway.
#[cfg(windows)]
#[test]
fn denying_only_read() {
    check_locking(
        false,
        &[
            (
                "writing",
                &[
                    "write f hello",
                    "readonly f",
                    "append f !",
                    "put f other",
                    "truncate f",
                    "writer f",
                    "appender f",
                    "new f",
                    "write f",
                    "reader f",
                    "cat f",
                ],
            ),
            (
                "locking",
                &[
                    "write f",
                    "readonly f",
                    "lock f",
                    "share f",
                    "writable f",
                    "lock f",
                ],
            ),
            (
                "replacing",
                &[
                    "write f hello",
                    "write g other",
                    "readonly f",
                    "mv g f",
                    "cat f",
                    "mv f g",
                    "cat g",
                    "isreadonly g",
                ],
            ),
            (
                "replacing by another name",
                &["write f hello", "link f g", "readonly f", "mv f g", "ls ."],
            ),
            (
                "replacing a link",
                &[
                    "write f",
                    "symlink f l",
                    "readonly l",
                    "mv f l",
                    "readlink l",
                ],
            ),
            (
                "removing a directory",
                &[
                    "mkdir d",
                    "readonly d",
                    "rmdir d",
                    "isreadonly d",
                    "writable d",
                    "rmdir d",
                    "ls .",
                ],
            ),
            (
                "removing a directory with something in it",
                &["mkdir d", "write d/f", "readonly d", "rmdir d", "ls d"],
            ),
            (
                "removing a directory with everything in it",
                &[
                    "mkdir d/e",
                    "write d/f",
                    "readonly d/f",
                    "readonly d/e",
                    "readonly d",
                    "rmall d",
                    "ls .",
                ],
            ),
            (
                "removing a link to a directory",
                &[
                    "mkdir d",
                    "symlink d l",
                    "readonly l",
                    "rmdir l",
                    "ls .",
                    "rmall l",
                    "ls .",
                ],
            ),
            (
                "writing through a link",
                &[
                    "write f",
                    "symlink f l",
                    "readonly l",
                    "append l !",
                    "cat f",
                ],
            ),
            (
                "linking",
                &[
                    "write f",
                    "readonly f",
                    "link f g",
                    "append g !",
                    "rm f",
                    "isreadonly g",
                ],
            ),
            (
                "in a directory",
                &[
                    "mkdir d",
                    "write d/a",
                    "readonly d",
                    "write d/f hello",
                    "append d/f !",
                    "mv d/f d/g",
                    "rm d/a",
                    "ls d",
                    "mv d e",
                    "isreadonly e",
                    "rmall e",
                    "ask e",
                ],
            ),
        ],
    );
}

#[cfg(unix)]
#[test]
fn changing_modes() {
    check_kept(
        |_| true,
        &[
            (
                "with what kind of thing it is",
                &[
                    "write f",
                    "chmod f 640",
                    "mode f",
                    "mkdir d",
                    "chmod d 1750",
                    "mode d",
                    "settle",
                    "mode f",
                    "mode d",
                    "readonly f",
                    "mode f",
                    "writable f",
                    "mode f",
                ],
            ),
            (
                "of a directory",
                &["mkdir d", "mark d", "chmod d 700", "since d d"],
            ),
            (
                "of a directory below",
                &["mkdir d", "settle", "mark d", "chmod d 700", "since d d"],
            ),
            (
                "of a file",
                &["write f", "mark f", "chmod f 600", "since f f"],
            ),
            (
                "of a file below",
                &["write f", "settle", "mark f", "chmod f 600", "since f f"],
            ),
            (
                "before something is made in a directory",
                &[
                    "mkdir d",
                    "settle",
                    "chmod d 700",
                    "mark d",
                    "write d/f",
                    "since d d",
                ],
            ),
        ],
    );
}

/// What is open is what gets the permissions, and only Unix lets that be done
/// through what is only open to read.
#[test]
fn permissions_of_what_is_open() {
    check_kept(
        |_| true,
        &[
            (
                "to write",
                &[
                    "write f hello",
                    "writer f",
                    "protect f",
                    "protected f",
                    "isreadonly f",
                    "overwrite f HE",
                    "read f 5",
                    "close f",
                    "settle",
                    "isreadonly f",
                    "cat f",
                ],
            ),
            (
                "to write below",
                &[
                    "write f hello",
                    "settle",
                    "writer f",
                    "protect f",
                    "protected f",
                    "isreadonly f",
                    "read f 5",
                    "overwrite f HE",
                    "close f",
                    "settle",
                    "isreadonly f",
                    "cat f",
                ],
            ),
            (
                "to write below without doing so",
                &[
                    "write f hello",
                    "settle",
                    "writer f",
                    "protect f",
                    "close f",
                    "settle",
                    "isreadonly f",
                    "cat f",
                ],
            ),
            (
                "to append",
                &[
                    "write f hello",
                    "settle",
                    "appender f",
                    "protect f",
                    "isreadonly f",
                    "unprotect f",
                    "isreadonly f",
                    "close f",
                    "settle",
                    "isreadonly f",
                ],
            ),
            (
                "to read",
                &[
                    "write f hello",
                    "reader f",
                    "protect f",
                    "isreadonly f",
                    "protected f",
                    "close f",
                    "settle",
                    "isreadonly f",
                ],
            ),
            (
                "to read below",
                &[
                    "write f hello",
                    "settle",
                    "reader f",
                    "protect f",
                    "isreadonly f",
                    "protected f",
                    "close f",
                    "settle",
                    "isreadonly f",
                ],
            ),
            (
                "which changes it",
                &["write f", "writer f", "mark f", "protect f", "since f f"],
            ),
            (
                "which changes it below",
                &[
                    "write f",
                    "settle",
                    "writer f",
                    "mark f",
                    "protect f",
                    "since f f",
                ],
            ),
            (
                "by another name",
                &[
                    "write f",
                    "link f g",
                    "settle",
                    "writer g",
                    "protect g",
                    "isreadonly f",
                    "close g",
                    "settle",
                    "isreadonly f",
                    "same f g",
                ],
            ),
        ],
    );
}

/// The file gets them whatever it is called, if anything, and not what has taken
/// its name.
#[cfg(unix)]
#[test]
fn modes_of_what_is_open() {
    check_kept(
        |_| true,
        &[
            (
                "by its bits",
                &[
                    "write f hello",
                    "writer f",
                    "fchmod f 600",
                    "fmode f",
                    "mode f",
                    "overwrite f J",
                    "mode f",
                    "close f",
                    "settle",
                    "mode f",
                    "cat f",
                ],
            ),
            (
                "once it is moved",
                &[
                    "write f",
                    "writer f",
                    "mv f g",
                    "fchmod f 600",
                    "mode g",
                    "close f",
                    "settle",
                    "mode g",
                ],
            ),
            (
                "once it is moved below",
                &[
                    "write f",
                    "settle",
                    "reader f",
                    "mv f g",
                    "fchmod f 600",
                    "mode g",
                    "close f",
                    "settle",
                    "mode g",
                ],
            ),
            (
                "once it is replaced",
                &[
                    "write f a",
                    "write g b",
                    "chmod g 640",
                    "settle",
                    "reader f",
                    "mv g f",
                    "fchmod f 600",
                    "fmode f",
                    "mode f",
                    "close f",
                    "settle",
                    "mode f",
                ],
            ),
            (
                "once a link has taken its name",
                &[
                    "write f",
                    "write secret",
                    "chmod secret 640",
                    "writer f",
                    "rm f",
                    "symlink secret f",
                    "fchmod f 604",
                    "fmode f",
                    "mode f",
                    "mode secret",
                    "close f",
                    "settle",
                    "mode secret",
                ],
            ),
            (
                "once a link has taken its name below",
                &[
                    "write f",
                    "write secret",
                    "chmod secret 640",
                    "settle",
                    "reader f",
                    "mv f g",
                    "symlink secret f",
                    "fchmod f 604",
                    "fmode f",
                    "mode g",
                    "mode secret",
                    "close f",
                    "settle",
                    "mode g",
                    "mode secret",
                ],
            ),
            (
                "once it is removed",
                &[
                    "write f",
                    "reader f",
                    "rm f",
                    "fchmod f 600",
                    "fmode f",
                    "ls .",
                ],
            ),
            (
                "once it is removed below",
                &[
                    "write f",
                    "settle",
                    "reader f",
                    "rm f",
                    "fchmod f 600",
                    "fmode f",
                    "close f",
                    "settle",
                    "ls .",
                ],
            ),
            (
                "of a directory",
                &[
                    "mkdir d",
                    "reader d",
                    "mark d",
                    "fchmod d 700",
                    "since d d",
                    "fmode d",
                    "mode d",
                    "close d",
                    "settle",
                    "mode d",
                ],
            ),
            (
                "of a directory below",
                &[
                    "mkdir d",
                    "settle",
                    "reader d",
                    "mark d",
                    "fchmod d 700",
                    "since d d",
                    "mode d",
                    "close d",
                    "settle",
                    "mode d",
                ],
            ),
            (
                "of a directory that is removed",
                &["mkdir d", "reader d", "rmdir d", "fchmod d 700", "fmode d"],
            ),
        ],
    );
}

/// Whether something is changed by getting or losing a name is up to the
/// system, and it is on Linux.
#[cfg(target_os = "linux")]
#[test]
fn renaming_changes() {
    let scripts: &[(&str, &[&str])] = &[
        ("a file", &["write f", "mark f", "mv f g", "since f g"]),
        ("a directory", &["mkdir d", "mark d", "mv d e", "since d e"]),
        (
            "a directory into another",
            &["mkdir d", "mkdir e", "mark d", "mv d e/d", "since d e/d"],
        ),
        (
            "a directory over another",
            &["mkdir d", "mkdir e", "mark d", "mv d e", "since d e"],
        ),
        (
            "a link",
            &["symlink missing l", "mark l", "mv l m", "since l m"],
        ),
        (
            "a link that gets and loses a name",
            &[
                "symlink missing l",
                "mark l",
                "link l m",
                "since l l",
                "mark l",
                "rm m",
                "since l l",
            ],
        ),
        (
            "a directory and a link that are exchanged",
            &[
                "mkdir d",
                "symlink missing l",
                "mark d",
                "mark l",
                "swap d l",
                "since d l",
                "since l d",
            ],
        ),
    ];

    check_kept(|_| true, scripts);

    // The same where it is below what is staged.
    for (name, lines) in scripts {
        let marked = lines.iter().position(|line| line.starts_with("mark"));
        let mut lines = lines.to_vec();
        lines.insert(marked.unwrap(), "settle");
        check_kept(|_| true, &[(name, &lines)]);
    }
}

/// What is open is still what it was once it has no name.
#[cfg(unix)]
#[test]
fn removed_while_open() {
    check_kept(
        |_| true,
        &[
            (
                "to write",
                &[
                    "write f hello",
                    "writer f",
                    "rm f",
                    "stamp f 5000",
                    "stamped f",
                    "overwrite f J",
                    "read f 5",
                    "resize f 3",
                    "read f 5",
                    "names f",
                    "ls .",
                ],
            ),
            (
                "to write below",
                &[
                    "write f hello",
                    "settle",
                    "writer f",
                    "rm f",
                    "read f 5",
                    "stamp f 5000",
                    "stamped f",
                    "names f",
                    "overwrite f J",
                    "read f 5",
                    "names f",
                    "ls .",
                ],
            ),
            (
                "to read",
                &[
                    "write f hello",
                    "reader f",
                    "rm f",
                    "stamp f 5000",
                    "stamped f",
                    "names f",
                    "read f 5",
                ],
            ),
            (
                "to read below",
                &[
                    "write f hello",
                    "settle",
                    "reader f",
                    "rm f",
                    "stamp f 5000",
                    "stamped f",
                    "names f",
                    "read f 5",
                ],
            ),
            (
                "by both of its names",
                &[
                    "write f hello",
                    "settle",
                    "link f g",
                    "writer f",
                    "writer g",
                    "rm f",
                    "names g",
                    "rm g",
                    "overwrite f J",
                    "read g 5",
                    "names g",
                    "close f",
                    "read g 5",
                ],
            ),
            (
                "by being replaced",
                &[
                    "write f hello",
                    "write g x",
                    "settle",
                    "writer f",
                    "mv g f",
                    "overwrite f J",
                    "read f 5",
                    "cat f",
                ],
            ),
            (
                "and made again",
                &[
                    "write f hello",
                    "settle",
                    "writer f",
                    "rm f",
                    "write f x",
                    "overwrite f J",
                    "read f 5",
                    "cat f",
                    "settle",
                    "cat f",
                ],
            ),
            (
                "and something else is removed",
                &[
                    "write f hello",
                    "write g x",
                    "settle",
                    "writer f",
                    "rm f",
                    "rm g",
                    "overwrite f J",
                    "read f 5",
                ],
            ),
            (
                "and written after it is applied",
                &[
                    "write f hello",
                    "settle",
                    "writer f",
                    "rm f",
                    "overwrite f J",
                    "settle",
                    "overwrite f C",
                    "read f 5",
                    "ls .",
                ],
            ),
            (
                "as a directory",
                &[
                    "mkdir d",
                    "reader d",
                    "rmdir d",
                    "stamp d 5000",
                    "stamped d",
                ],
            ),
            (
                "as a directory below",
                &[
                    "mkdir d",
                    "settle",
                    "reader d",
                    "rmdir d",
                    "stamp d 5000",
                    "stamped d",
                ],
            ),
        ],
    );
}

/// A directory below that can only be read, or a link to one, is removed by what
/// is staged once it is applied.
#[cfg(windows)]
#[test]
fn staged_removes_only_read() {
    check_locking(
        true,
        &[
            (
                "a directory",
                &[
                    "mkdir d",
                    "readonly d",
                    "settle",
                    "rmdir d",
                    "settle",
                    "ls .",
                ],
            ),
            (
                "a directory with everything in it",
                &[
                    "mkdir d/e",
                    "write d/f",
                    "readonly d/f",
                    "readonly d/e",
                    "readonly d",
                    "settle",
                    "rmall d",
                    "settle",
                    "ls .",
                ],
            ),
            (
                "a link to a directory",
                &[
                    "mkdir d",
                    "symlink d l",
                    "readonly l",
                    "settle",
                    "rmdir l",
                    "settle",
                    "ls .",
                ],
            ),
        ],
    );
}

#[test]
fn exchanging() {
    check(&[
        (
            "a file and a directory",
            &[
                "write f x",
                "mkdir d",
                "swap f d",
                "lstat f",
                "lstat d",
                "cat d",
            ],
        ),
        (
            "with what is not there",
            &["write f", "swap f missing", "swap missing f"],
        ),
        ("with itself", &["write f", "swap f f"]),
        (
            "a directory and something in it",
            &["mkdir d/e", "swap d d/e", "swap d/e d", "ls d"],
        ),
    ]);
}

#[test]
fn names() {
    let long = |n: usize| "n".repeat(n);
    let names = [255, 256].map(long);
    let [fits, too_long] = [&names[0], &names[1]];
    let lines = [
        format!("write {fits}"),
        format!("write {too_long}"),
        format!("mkdir {too_long}"),
        format!("stat {too_long}"),
        format!("stat {too_long}/f"),
        String::from("ls ."),
    ];
    let lines = lines.iter().map(String::as_str).collect::<Vec<_>>();

    check(&[
        ("as long as they can be", &lines),
        ("with a backslash", &["write a\\b x", "cat a\\b", "ls ."]),
        (
            "ending with dots",
            &["write a. x", "cat a", "write b.. y", "cat b", "ls ."],
        ),
        (
            "ending with dots in a directory",
            &["mkdir d.", "write d./f", "ls d", "ls ."],
        ),
        (
            "ending with dots on the way",
            &[
                "mkdir d",
                "write d./f x",
                "cat d/f",
                "mkdir d../e",
                "mkdir e..",
                "write e../f y",
                "cat e../f",
                "cat e./f",
                "ls .",
            ],
        ),
        // A colon says which stream of a file is meant on Windows, which is
        // not kept in memory.
        ("with a control character", &["write a\u{1}b x", "ls ."]),
        ("with wildcards", &["write a* x", "write a? y", "ls ."]),
        (
            "with what can't be in them on Windows",
            &["write a<b", "write a>b", "write a|b", "write a\"b", "ls ."],
        ),
        (
            "of devices",
            &[
                "write NUL x",
                "cat NUL",
                "mkdir CON",
                "write aux.txt y",
                "write com1",
                "ls .",
            ],
        ),
        (
            "of devices in another case",
            &["write nul x", "write Con", "ls ."],
        ),
    ]);
}

#[test]
fn current_directory_names() {
    check(&[(
        "going up from the top",
        &[
            "mkdir d",
            "stat ../../../../../../../../../..",
            "canon d/../..",
        ],
    )]);
}

/// What is made absolute is what std makes of it, on what is real as well as
/// on what is in memory with the same current directory. None of it is there.
#[test]
fn making_absolute() {
    const PATHS: &[&str] = &[
        "",
        ".",
        "./",
        "..",
        "../",
        "a",
        "a/",
        "./a",
        "././a",
        "a/.",
        "a/./",
        "a/./b",
        "a//b//",
        "a/..",
        "a/../",
        "a/../b",
        "a/../../b/",
        "../../a",
        ".a/b..",
        "a./b",
        "a b/c",
        "/",
        "/.",
        "/..",
        "/a",
        "/a/",
        "/a/../../b",
        "/a//./b/.",
        "//a/b",
        "//a/b/",
        "//a/b/c/../d",
    ];

    #[cfg(unix)]
    const NATIVE: &[&str] = &[
        "...", "//", "///", "///a", "//.", "//..", "//a", "//a//", "a\\b", "a. ", "C:a", "\\\\?\\a",
    ];

    // `C:` is the drive that the current directory is on, where the one of any
    // other is up to what started this.
    #[cfg(windows)]
    const NATIVE: &[&str] = &[
        "C:",
        "C:.",
        "C:a",
        r"C:a\..\b\",
        r"C:..\..\..\..\..\..\..\..\..\a",
        r"C:\",
        r"C:\..",
        r"c:\a\..\b",
        "C:/a/b/",
        r"C:\a. ",
        r"C:\a. \b",
        r"C:\a\ ",
        r"C:\a\...",
        r"C:\a\.b",
        r"\\?\C:\a\..\b/.",
        r"\\?\a",
        r"\\.\C:\a\..\b",
        r"\\.\pipe\a",
        r"\\a\b\c",
        "NUL",
    ];

    let current = std::env::current_dir().unwrap();
    let memory = Memory::new_platform();

    // Only the drive that is there to begin with is.
    #[cfg(windows)]
    memory
        .add_root(current.ancestors().last().unwrap())
        .unwrap();

    memory.create_dir_all(&current).unwrap();
    memory.set_current_dir(&current).unwrap();

    let subjects: [(&str, Filesystem); 4] = [
        ("real", Real::new().into()),
        ("memory", memory.clone().into()),
        ("staged on real", Staged::new(Real::new()).into()),
        ("staged on memory", Staged::new(memory).into()),
    ];

    let mut failures = Vec::new();

    for path in PATHS.iter().chain(NATIVE) {
        #[cfg(windows)]
        let path = &path.replace("C:", &current.to_str().unwrap()[..2]);

        let expected = std::path::absolute(path).map_err(|error| error.kind());
        // Which is what differs where it differs, and paths are equal without.
        let expected = expected.map(PathBuf::into_os_string);

        for (name, fs) in &subjects {
            let got = fs.absolute(path).map_err(|error| error.kind());
            let got = got.map(PathBuf::into_os_string);

            if got != expected {
                failures.push(format!(
                    "`{path}`: std did `{expected:?}`, {name} did `{got:?}`"
                ));
            }
        }
    }

    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// Directories are made along with those that lead to them like they are
/// with [`std::fs::create_dir_all`].
#[test]
fn making_directories() {
    const SCRIPTS: &[(&str, &[&str])] = &[
        ("nested", &["mkdir d/e/f", "ls d", "ls d/e"]),
        (
            "again",
            &["mkdir d", "mkdir d", "mkdir d/e", "mkdir d", "ls d"],
        ),
        (
            "with separators after them",
            &["mkdir d/", "mkdir e/f/", "mkdir g//h//", "ls .", "ls e"],
        ),
        ("with doubled separators", &["mkdir d//e", "ls d"]),
        (
            "with dots",
            &[
                "mkdir .",
                "mkdir ..",
                "mkdir d/./e",
                "mkdir f/g/..",
                "mkdir h/.",
                "mkdir i/missing/../j",
                "ls .",
                "ls d",
                "ls f",
                "ls i",
            ],
        ),
        (
            "where a file is",
            &["write f", "mkdir f", "mkdir f/", "mkdir f/g", "ls ."],
        ),
        (
            "through a link to a directory",
            &[
                "mkdir d",
                "symlink d l",
                "mkdir l",
                "mkdir l/",
                "mkdir l/e/f",
                "ls .",
                "ls d/e",
            ],
        ),
        (
            "through a link to a file",
            &["write f", "symlink f l", "mkdir l", "mkdir l/", "mkdir l/e"],
        ),
        (
            "through a dangling link",
            &["symlink missing l", "mkdir l", "mkdir l/e", "ls ."],
        ),
        (
            "through a dangling link with a separator after it",
            &["symlink missing l", "mkdir l/", "ls ."],
        ),
        (
            "through a dangling link in a directory with a separator after it",
            &[
                "mkdir d",
                "symlink ../missing d/l",
                "mkdir d/l/",
                "ls .",
                "ls d",
            ],
        ),
        (
            "through dangling links with a separator after them",
            &["symlink missing l", "symlink l m", "mkdir m/", "ls ."],
        ),
        (
            "through links that lead to each other",
            &["symlink a b", "symlink b a", "mkdir a", "mkdir a/e", "ls ."],
        ),
    ];

    like_std(SCRIPTS);
    check(SCRIPTS);
}

/// The empty path, and the root, which every script is below, are made like
/// they are with [`std::fs::create_dir_all`].
#[test]
fn making_no_directories() {
    let fs = Filesystem::from(Real::new());
    let kind = |result: io::Result<()>| result.map_err(|e| e.kind());

    for path in ["", "/"] {
        assert_eq!(
            kind(fs.create_dir_all(path)),
            kind(std::fs::create_dir_all(path)),
            "{path:?}"
        );
    }
}

/// Directories are removed along with what is in them like they are with
/// [`std::fs::remove_dir_all`].
#[test]
fn removing_everything() {
    const SCRIPTS: &[(&str, &[&str])] = &[
        (
            "nested",
            &["mkdir d/e/f", "write d/e/g", "write d/h", "rmall d", "ls ."],
        ),
        ("empty", &["mkdir d", "rmall d", "ls ."]),
        ("a file", &["write f", "rmall f", "ls ."]),
        ("what is not there", &["rmall missing", "rmall missing/f"]),
        (
            "with links in them",
            &[
                "mkdir d",
                "mkdir e/f",
                "write g",
                "symlink ../e d/dir",
                "symlink ../g d/file",
                "symlink missing d/dangling",
                "rmall d",
                "ls .",
                "ls e",
            ],
        ),
        (
            "a link to a directory",
            &["mkdir d/e", "symlink d l", "rmall l", "ls .", "ls d"],
        ),
        (
            "a link to a file",
            &["write f", "symlink f l", "rmall l", "ls ."],
        ),
        ("a dangling link", &["symlink missing l", "rmall l", "ls ."]),
        (
            "with separators after them",
            &["mkdir d/e", "mkdir f", "rmall d/", "rmall f//", "ls ."],
        ),
        (
            "a link to a directory with a separator after it",
            &["mkdir d/e", "symlink d l", "rmall l/", "ls .", "ls d"],
        ),
        (
            "with dots",
            &[
                "mkdir d/e/f",
                "rmall d/e/.",
                "ls d/e",
                "rmall d/e/..",
                "ls .",
            ],
        ),
    ];

    like_std(SCRIPTS);
    check(SCRIPTS);
}
