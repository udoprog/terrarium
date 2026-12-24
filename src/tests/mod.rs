//! Run against every implementation, to make sure that they behave the same.

use std::io::ErrorKind::{self, *};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::{Clock, FileTimes, Filesystem, Kind, Lock, Memory, OpenOptions, Real, unix, windows};

mod conformance;
mod erased;
mod macos;
mod memory;
mod path;
mod paths;
mod read_dir;
mod staged;
#[cfg(unix)]
mod unix_real;
mod vtable;
#[cfg(all(feature = "memory", feature = "staged"))]
mod windows_open;
#[cfg(windows)]
mod windows_real;

#[cfg(unix)]
use crate::unix::MetadataExt;

/// What the tests are run on: a filesystem that is given paths, or one that
/// behaves like on one platform, which is given paths through [`paths`].
trait Subject: Clone {
    /// Whether it behaves like on Windows rather than on Unix.
    const WINDOWS: bool;

    /// The same filesystem, given paths.
    fn paths(&self) -> Filesystem;

    /// The same filesystem, if it behaves like on Unix, for what only that
    /// has.
    fn unix(&self) -> Option<unix::Filesystem>;
}

impl Subject for Filesystem {
    const WINDOWS: bool = cfg!(windows);

    fn paths(&self) -> Filesystem {
        self.clone()
    }

    fn unix(&self) -> Option<unix::Filesystem> {
        #[cfg(unix)]
        return Some(self.clone().into());
        #[cfg(not(unix))]
        return None;
    }
}

impl Subject for unix::Filesystem {
    const WINDOWS: bool = false;

    fn paths(&self) -> Filesystem {
        paths::Unix {
            inner: self.clone(),
        }
        .into()
    }

    fn unix(&self) -> Option<unix::Filesystem> {
        Some(self.clone())
    }
}

impl Subject for windows::Filesystem {
    const WINDOWS: bool = true;

    fn paths(&self) -> Filesystem {
        paths::Windows {
            inner: self.clone(),
        }
        .into()
    }

    fn unix(&self) -> Option<unix::Filesystem> {
        None
    }
}

struct Env<'a> {
    fs: Filesystem,
    root: &'a Path,
    /// Whether the filesystem behaves like on Windows rather than on Unix.
    windows: bool,
    /// The same filesystem, if it behaves like on Unix.
    unix: Option<unix::Filesystem>,
}

impl<'a> Env<'a> {
    /// The one for `subject`.
    fn of<S: Subject>(subject: &S, root: &'a Path) -> Self {
        Self {
            fs: subject.paths(),
            root,
            windows: S::WINDOWS,
            unix: subject.unix(),
        }
    }

    /// The filesystem that behaves like on Unix, including when it is being
    /// tested on Windows.
    fn unix(&self) -> Option<&unix::Filesystem> {
        self.unix.as_ref()
    }

    fn executables(&self) -> bool {
        !self.windows
    }

    fn executable(&self, path: &str) -> bool {
        self.unix().is_some_and(|fs| {
            fs.metadata(paths::unix(&self.path(path)).unwrap())
                .unwrap()
                .executable()
        })
    }

    fn set_mode(&self, path: &Path, mode: u32) -> std::io::Result<()> {
        let permissions = unix::Permissions::from_mode(mode);
        self.unix()
            .unwrap()
            .set_permissions(&paths::unix(path)?, permissions)
    }

    /// Create a file which can be executed if [`Self::executables`].
    fn executable_file(&self, path: &str) -> crate::File {
        let file = self.fs.create_new(self.path(path)).unwrap();

        if self.executables() {
            self.set_mode(&self.path(path), 0o755).unwrap();
        }

        file
    }

    /// Whether names that differ only by case are the same, as on Windows and
    /// macOS.
    fn ignores_case(&self) -> bool {
        let probe = self.path("CaseProbe");
        drop(self.fs.create_new(&probe).unwrap());
        let ignores = self.fs.symlink_metadata(self.path("caseprobe")).is_ok();
        self.fs.remove_file(&probe).unwrap();
        ignores
    }

    /// What is expected on Unix, or on Windows.
    fn either<T>(&self, unix: T, windows: T) -> T {
        if self.windows { windows } else { unix }
    }

    /// The canonical path of something, which is not the path that leads to
    /// it on Windows.
    fn real(&self, path: &str) -> PathBuf {
        let mut real = self.fs.canonicalize(self.root).unwrap();
        real.extend(path.split('/'));
        real
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    fn write(&self, path: &str, data: &str) {
        let data = data.as_bytes();
        let mut file = self.fs.create_new(self.path(path)).unwrap();
        file.write_all(data).unwrap();
        file.flush().unwrap();
    }

    fn read(&self, path: &str) -> Result<String, ErrorKind> {
        let result = self.fs.read_to_string(self.path(path));
        result.map_err(|e| e.kind())
    }

    fn kind(&self, path: &str) -> Result<Kind, ErrorKind> {
        let result = self.fs.symlink_metadata(self.path(path));
        result.map(kind).map_err(|e| e.kind())
    }

    fn symlink(&self, target: &str, path: &str) {
        self.fs
            .symlink(link_target(target), self.path(path))
            .unwrap();
    }

    fn mkdir(&self, path: &str) -> Result<(), ErrorKind> {
        let result = self.fs.create_dir_all(self.path(path));
        result.map_err(|e| e.kind())
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), ErrorKind> {
        let result = self.fs.rename(self.path(from), self.path(to));
        result.map_err(|e| e.kind())
    }

    fn list(&self, path: &str) -> Result<Vec<String>, ErrorKind> {
        let path = self.path(path);
        let entries = self.fs.read_dir(&path).map_err(|e| e.kind())?;

        let mut out = entries
            .map(|entry| {
                let entry = entry.map_err(|e| e.kind())?;
                Ok(entry
                    .path()
                    .strip_prefix(&path)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned())
            })
            .collect::<Result<Vec<_>, ErrorKind>>()?;

        out.sort();
        Ok(out)
    }
}

macro_rules! tests {
    ($($name:ident),* $(,)?) => {
        tests!(@ real_tests, real, plain, $($name),*);
        tests!(@ memory_tests, memory, plain, $($name),*);
        tests!(@ staged_real_tests, real, staged::staged::<crate::Staged>, $($name),*);
        tests!(@ staged_memory_tests, memory, staged::staged::<crate::Staged>, $($name),*);
        tests!(@ stepwise_real_tests, real, staged::stepwise::<crate::Staged>, $($name),*);
        tests!(@ stepwise_memory_tests, memory, staged::stepwise::<crate::Staged>, $($name),*);
        tests!(@ unix_tests, unix_memory, plain, $($name),*);
        tests!(@ unix_staged_tests, unix_memory, staged::staged::<unix::Staged>, $($name),*);
        tests!(@ unix_stepwise_tests, unix_memory, staged::stepwise::<unix::Staged>, $($name),*);
        tests!(@ windows_tests, windows_memory, plain, $($name),*);
        tests!(@ windows_staged_tests, windows_memory, staged::staged::<windows::Staged>, $($name),*);
        tests!(@ windows_stepwise_tests, windows_memory, staged::stepwise::<windows::Staged>, $($name),*);
    };
    (@ $module:ident, $base:ident, $run:path, $($name:ident),*) => {
        mod $module {
            use super::*;

            $(
                #[test]
                fn $name() {
                    $base(|fs, root| $run(fs, root, super::$name));
                }
            )*
        }
    };
}

fn real(f: impl FnOnce(Filesystem, &Path)) {
    let dir = tempfile::tempdir().unwrap();
    let mut root = dir.path().to_path_buf();

    // What is staged is where it really is, so the root is not reached
    // through a link, like the temporary directory under `/var` on macOS.
    // Windows writes it differently once it has been canonicalized.
    if !cfg!(windows) {
        root = root.canonicalize().unwrap();
    }

    let fs: Filesystem = Real::new().into();
    f(fs.clone(), &root);
    drop(fs);

    if let Err(error) = dir.close() {
        panic!("failed to clean up {}: {error}", root.display())
    }
}

/// The filesystem in memory that behaves like on Unix, on any platform.
fn unix_memory(f: impl FnOnce(unix::Filesystem, &Path)) {
    in_memory(unix::Memory::new().into(), f);
}

/// The filesystem in memory that behaves like on Windows, on any platform.
fn windows_memory(f: impl FnOnce(windows::Filesystem, &Path)) {
    in_memory(windows::Memory::new().into(), f);
}

fn in_memory<S: Subject>(fs: S, f: impl FnOnce(S, &Path)) {
    let paths = fs.paths();
    let root = paths.current_dir().unwrap().join("tmp");
    paths.create_dir_all(&root).unwrap();
    f(fs, &root);
}

fn memory(f: impl FnOnce(Filesystem, &Path)) {
    let fs = Memory::new();

    let root = fs.current_dir().unwrap().join("tmp");
    fs.create_dir_all(&root).unwrap();
    f(fs.into(), &root);
}

/// What a symbolic link leads to, written with what separates names on this
/// platform if it is relative, since Windows does not look for any other.
fn link_target(target: &str) -> PathBuf {
    match Path::new(target).has_root() {
        true => PathBuf::from(target),
        false => target.split('/').filter(|name| !name.is_empty()).collect(),
    }
}

/// Where a path written from the root the Unix way, like `/a/b`, is in a
/// [`Memory`], which is on drive C where paths have prefixes. Anything else is
/// left as it is.
fn native(path: &str) -> PathBuf {
    let Some(rest) = path.strip_prefix('/') else {
        return PathBuf::from(path);
    };

    let mut out = Memory::new().current_dir().unwrap();
    out.extend(rest.split('/').filter(|part| !part.is_empty()));
    out
}

/// Where everything but directories is in a directory and what is in it,
/// through the [`ReadDir`] of a filesystem, in the order that reading each
/// directory gives them. Links are not followed.
///
/// [`ReadDir`]: crate::ReadDir
fn walked_from(fs: impl Into<Filesystem>, dir: impl AsRef<Path>) -> Vec<PathBuf> {
    fn walk(fs: &Filesystem, dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs.read_dir(dir).unwrap() {
            let entry = entry.unwrap();

            if entry.file_type().unwrap().is_dir() {
                walk(fs, &entry.path(), out);
            } else {
                out.push(entry.path());
            }
        }
    }

    let mut out = Vec::new();
    walk(&fs.into(), dir.as_ref(), &mut out);
    out
}

/// Like [`walked_from`], for a filesystem that behaves like on Unix.
fn unix_walked(fs: impl Into<unix::Filesystem>, dir: impl AsRef<unix::Path>) -> Vec<unix::PathBuf> {
    fn walk(fs: &unix::Filesystem, dir: &unix::Path, out: &mut Vec<unix::PathBuf>) {
        for entry in fs.read_dir(dir).unwrap() {
            let entry = entry.unwrap();

            if entry.file_type().unwrap().is_dir() {
                walk(fs, &entry.path(), out);
            } else {
                out.push(entry.path());
            }
        }
    }

    let mut out = Vec::new();
    walk(&fs.into(), dir.as_ref(), &mut out);
    out
}

/// Like [`walked_from`], for a filesystem that behaves like on Windows.
fn windows_walked(
    fs: impl Into<windows::Filesystem>,
    dir: impl AsRef<windows::Path>,
) -> Vec<windows::PathBuf> {
    fn walk(fs: &windows::Filesystem, dir: &windows::Path, out: &mut Vec<windows::PathBuf>) {
        for entry in fs.read_dir(dir).unwrap() {
            let entry = entry.unwrap();

            if entry.file_type().unwrap().is_dir() {
                walk(fs, &entry.path(), out);
            } else {
                out.push(entry.path());
            }
        }
    }

    let mut out = Vec::new();
    walk(&fs.into(), dir.as_ref(), &mut out);
    out
}

/// What [`walked_from`] finds where a path written from the root the Unix way
/// is in a [`Memory`], see [`native`].
fn walked(fs: impl Into<Filesystem>, dir: &str) -> Vec<PathBuf> {
    walked_from(fs, native(dir))
}

/// The same as [`native`] for every path in lines of text, which is what starts
/// with a `/`.
fn natives<const N: usize>(lines: [&str; N]) -> [String; N] {
    lines.map(|line| {
        let words = line.split(' ').map(|word| match word.starts_with('/') {
            true => native(word).display().to_string(),
            false => word.to_owned(),
        });

        words.collect::<Vec<_>>().join(" ")
    })
}

fn plain<S: Subject>(subject: S, root: &Path, test: fn(&Env)) {
    test(&Env::of(&subject, root));
}

tests!(
    files,
    metadata_follows_links,
    asking_what_is_there,
    entries,
    changes,
    identity,
    inode_numbers,
    counting_names,
    owners,
    copying,
    copying_open_files,
    directories,
    building_directories,
    links,
    renaming,
    renaming_by_case,
    directory_times,
    created_times,
    setting_times,
    setting_open_permissions,
    kinds_of_errors,
    setting_link_times,
    exchanging,
    removing,
    removing_links,
    locking,
    sharing_locks,
    waiting_for_locks,
    syncing,
    opening_directories,
    resizing,
    resizing_what_is_read,
    open_metadata,
    appending,
    reading_and_writing,
    opening_to_create,
    creating_through_links,
    opening_with_invalid_options,
    writing_whole_files,
    modes,
    shared_reads,
    reading_at,
    reading_at_what_is_written,
    reading_from_threads
);

// Locks are not staged, so they do not see links or directories that are.
tests!(@ real_lock_tests, real, plain, locking_through_links, locking_directories, locking_contents, sharing_locks_through_links, sharing_contents);
tests!(@ memory_lock_tests, memory, plain, locking_through_links, locking_directories, locking_contents, sharing_locks_through_links, sharing_contents);
tests!(@ unix_lock_tests, unix_memory, plain, locking_through_links, locking_directories, locking_contents, sharing_locks_through_links, sharing_contents);
tests!(@ windows_lock_tests, windows_memory, plain, locking_through_links, locking_directories, locking_contents, sharing_locks_through_links, sharing_contents);

/// What is read from a directory says what it is like std does, and can look
/// itself up after what read it is gone.
fn entries(env: &Env<'_>) {
    env.mkdir("dir").unwrap();
    env.write("dir/file", "hello");
    env.mkdir("dir/sub").unwrap();
    env.symlink("sub", "dir/link");

    let dir = env.path("dir");
    let mut entries = env
        .fs
        .read_dir(&dir)
        .unwrap()
        .collect::<std::io::Result<Vec<_>>>()
        .unwrap();
    entries.sort_by_key(crate::DirEntry::file_name);

    let names = entries
        .iter()
        .map(crate::DirEntry::file_name)
        .collect::<Vec<_>>();
    assert_eq!(names, ["file", "link", "sub"]);

    for entry in &entries {
        assert_eq!(entry.path(), dir.join(entry.file_name()));
    }

    let [file, link, sub] = &entries[..] else {
        panic!("{entries:?}");
    };

    let types = [file, link, sub].map(|entry| {
        let file_type = entry.file_type().unwrap();
        (
            file_type.is_file(),
            file_type.is_dir(),
            file_type.is_symlink(),
        )
    });
    assert_eq!(
        types,
        [
            (true, false, false),
            (false, false, true),
            (false, true, false)
        ]
    );

    // Links are not followed.
    assert_eq!(file.metadata().unwrap().len(), 5);
    assert!(link.metadata().unwrap().is_symlink());
    assert!(sub.metadata().unwrap().is_dir());

    // What is removed after it is read can't be looked up.
    env.fs.remove_file(env.path("dir/file")).unwrap();
    assert_eq!(file.metadata().unwrap_err().kind(), NotFound);
}

fn metadata_follows_links(env: &Env<'_>) {
    env.write("file", "hello");
    env.symlink("file", "link");
    env.symlink("missing", "dangling");

    assert!(env.fs.metadata(env.path("link")).unwrap().is_file());
    assert!(
        env.fs
            .symlink_metadata(env.path("link"))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(
        env.fs.metadata(env.path("dangling")).unwrap_err().kind(),
        NotFound
    );
    assert!(
        env.fs
            .symlink_metadata(env.path("dangling"))
            .unwrap()
            .is_symlink()
    );
}

fn asking_what_is_there(env: &Env<'_>) {
    env.write("file", "hello");
    env.mkdir("dir").unwrap();
    env.symlink("file", "to-file");
    env.symlink("dir", "to-dir");
    env.symlink("missing", "dangling");
    env.symlink("loop", "loop");

    // Whether it is a file, a directory and a link, and whether it exists.
    let ask = |path: &str| {
        let path = env.path(path);
        let asked = (
            env.fs.is_file(&path),
            env.fs.is_dir(&path),
            env.fs.is_symlink(&path),
            env.fs.exists(&path),
        );

        if let Some(fs) = env.unix() {
            let path = paths::unix(&path).unwrap();
            let unix = (
                fs.is_file(&path),
                fs.is_dir(&path),
                fs.is_symlink(&path),
                fs.exists(&path),
            );
            assert_eq!(unix, asked);
        }

        asked
    };
    let try_exists = |path: &str| {
        let result = env.fs.try_exists(env.path(path));
        result.map_err(|e| e.kind())
    };

    assert_eq!(ask("file"), (true, false, false, true));
    assert_eq!(ask("dir"), (false, true, false, true));
    assert_eq!(ask("to-file"), (true, false, true, true));
    assert_eq!(ask("to-dir"), (false, true, true, true));
    assert_eq!(ask("dangling"), (false, false, true, false));
    assert_eq!(ask("loop"), (false, false, true, false));
    assert_eq!(ask("missing"), (false, false, false, false));
    assert_eq!(ask("file/under"), (false, false, false, false));

    assert_eq!(try_exists("file"), Ok(true));
    assert_eq!(try_exists("to-dir"), Ok(true));
    assert_eq!(try_exists("dangling"), Ok(false));
    assert_eq!(try_exists("missing"), Ok(false));
    assert!(try_exists("loop").is_err());
    // Going through a file is like going through what is not there on
    // Windows.
    assert_eq!(
        try_exists("file/under"),
        env.either(Err(NotADirectory), Ok(false))
    );

    // What is removed and replaced is seen as it is now.
    env.fs.remove_file(env.path("file")).unwrap();
    assert_eq!(ask("file"), (false, false, false, false));
    assert_eq!(ask("to-file"), (false, false, true, false));
    env.mkdir("file").unwrap();
    assert_eq!(ask("file"), (false, true, false, true));
}

fn files(env: &Env) {
    assert_eq!(env.read("a"), Err(NotFound));
    env.write("a", "hello");
    assert_eq!(env.read("a").as_deref(), Ok("hello"));
    // Going through a file is like going through what is not there on
    // Windows.
    let through = env.either(NotADirectory, NotFound);
    assert_eq!(env.read("a/b"), Err(through));
    assert_eq!(env.kind("a/b"), Err(through));

    let path = env.path("a");
    let error = env.fs.create_new(&path).err().unwrap();
    assert_eq!(error.kind(), AlreadyExists);

    let error = env.fs.create_new(env.path("x/y")).err().unwrap();
    assert_eq!(error.kind(), NotFound);

    let metadata = env.fs.metadata(&path).unwrap();
    assert_eq!(metadata.len(), 5);
    assert!(!env.executable("a"));

    let mut file = env.executable_file("b");
    file.write_all(b"one").unwrap();
    file.write_all(b"two").unwrap();
    file.flush().unwrap();

    let metadata = env.fs.metadata(env.path("b")).unwrap();
    assert_eq!(metadata.len(), 6);
    assert_eq!(env.executable("b"), env.executables());

    let mut file = env.fs.open(env.path("b")).unwrap();
    let mut text = String::new();
    file.seek(std::io::SeekFrom::End(-3)).unwrap();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "two");
}

/// What something is, with everything that only Unix has.
fn kind(metadata: crate::Metadata) -> Kind {
    crate::metadata::Stat::from(metadata.into_native()).kind
}

/// When anything about something was last changed, which only Unix says
/// through paths, like std.
fn changed(metadata: &crate::Metadata) -> std::time::SystemTime {
    let stat = crate::metadata::Stat::from(metadata.into_native());
    crate::time::to_std(stat.changed).unwrap()
}

/// The time that is this many nanoseconds after the Unix epoch.
fn at(nanos: i64) -> crate::SystemTime {
    let since = std::time::Duration::from_nanos(nanos.unsigned_abs());

    if nanos < 0 {
        crate::SystemTime::UNIX_EPOCH - since
    } else {
        crate::SystemTime::UNIX_EPOCH + since
    }
}

/// How many nanoseconds after the Unix epoch something was.
fn nanos(time: crate::SystemTime) -> i128 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_nanos().cast_signed(),
        Err(before) => -before.duration().as_nanos().cast_signed(),
    }
}

fn changes(env: &Env) {
    let changed = |path: &str| changed(&env.fs.metadata(env.path(path)).unwrap());
    let wait = || std::thread::sleep(std::time::Duration::from_millis(50));

    env.write("a", "one");
    let first = changed("a");
    assert!(first > UNIX_EPOCH);
    wait();

    // Neither reading it, nor doing something to what it is in.
    env.read("a").unwrap();
    env.mkdir("dir").unwrap();
    assert_eq!(changed("a"), first);

    env.fs.remove_file(env.path("a")).unwrap();
    env.write("a", "two");
    let second = changed("a");
    assert!(second > first);
    wait();

    let mut file = env.fs.create_new(env.path("dir/b")).unwrap();
    let created = changed("dir/b");
    assert!(created > second);
    wait();
    file.write_all(b"b").unwrap();
    file.flush().unwrap();
    // Which Windows does not rename while something in it is open.
    drop(file);
    let written = changed("dir/b");
    assert!(written > created);
    wait();

    env.rename("dir", "other").unwrap();
    assert_eq!(changed("other/b"), written);

    // It is the same file by any name.
    env.fs
        .hard_link(env.path("other/b"), env.path("c"))
        .unwrap();
    assert!(changed("c") > written);
    assert_eq!(changed("c"), changed("other/b"));
}

/// What tells if a file only got or lost a name, or if somebody wrote to it.
fn identity(env: &Env) {
    let look = |path: &str| env.fs.metadata(env.path(path)).unwrap();
    let wait = || std::thread::sleep(std::time::Duration::from_millis(50));

    let mut file = env.fs.create_new(env.path("a")).unwrap();
    file.write_all(b"one").unwrap();
    file.flush().unwrap();
    env.write("other", "one");
    let first = look("a");
    assert_eq!(changed(&first), first.modified().unwrap());
    assert_ne!(first.id(), look("other").id());
    wait();

    env.fs.hard_link(env.path("a"), env.path("b")).unwrap();
    let linked = look("a");
    assert_eq!(linked, look("b"));
    assert_eq!(
        (linked.id(), linked.modified().unwrap()),
        (first.id(), first.modified().unwrap())
    );
    assert!(changed(&linked) > linked.modified().unwrap());
    wait();

    // Writing to it by either name is writing to both.
    file.write_all(b"two").unwrap();
    file.flush().unwrap();
    assert_eq!(env.read("b").as_deref(), Ok("onetwo"));
    let written = look("b");
    assert_eq!((written.id(), written.len()), (first.id(), 6));
    assert_eq!(changed(&written), written.modified().unwrap());
    assert!(written.modified().unwrap() > changed(&linked));
    // Which Windows can't replace while it is open. Once it is closed, what
    // is staged can be applied, which makes it the file below.
    let open = (!env.windows).then_some(file);
    let written = look("b");
    wait();

    // Replacing one of them leaves the other as it was, other than that it has
    // one name less.
    env.rename("other", "a").unwrap();
    assert_ne!(look("a").id(), written.id());
    let left = look("b");
    assert_eq!(
        (left.id(), left.modified().unwrap()),
        (written.id(), written.modified().unwrap())
    );
    assert!(changed(&left) > changed(&written));
    assert_eq!(env.read("b").as_deref(), Ok("onetwo"));
    wait();

    // So does removing it, and it is the same file wherever it is.
    env.fs.hard_link(env.path("b"), env.path("c")).unwrap();
    let before = look("b");
    wait();
    env.fs.remove_file(env.path("b")).unwrap();
    env.mkdir("dir").unwrap();
    env.rename("c", "dir/c").unwrap();
    let after = look("dir/c");
    assert_eq!(
        (after.id(), after.modified().unwrap()),
        (written.id(), written.modified().unwrap())
    );
    assert!(changed(&after) > changed(&before));

    // Along with everything else, as well.
    env.fs.hard_link(env.path("dir/c"), env.path("d")).unwrap();
    let before = look("d");
    wait();
    env.fs.remove_dir_all(env.path("dir")).unwrap();
    let after = look("d");
    assert_eq!(
        (after.id(), after.modified().unwrap()),
        (written.id(), written.modified().unwrap())
    );
    assert!(changed(&after) > changed(&before));
    drop(open);
}

/// What is made belongs to who makes it, whichever way it is made.
fn owners(env: &Env) {
    let Some(unix) = env.unix() else {
        return;
    };

    #[cfg(unix)]
    // SAFETY: Neither takes anything, and they can't fail.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    #[cfg(not(unix))]
    let (uid, gid) = (0, 0);

    env.write("file", "hello");
    env.mkdir("dir/deeper").unwrap();
    env.symlink("file", "link");
    env.symlink("missing", "dangling");
    env.fs.copy(env.path("file"), env.path("copy")).unwrap();
    env.fs
        .hard_link(env.path("file"), env.path("hard"))
        .unwrap();
    env.write("replaced", "one");
    env.rename("replaced", "copy").unwrap();
    env.fs.remove_dir(env.path("dir/deeper")).unwrap();
    env.mkdir("dir/deeper").unwrap();

    for name in [
        "file",
        "dir",
        "dir/deeper",
        "link",
        "dangling",
        "copy",
        "hard",
    ] {
        let path = env.path(name);
        let metadata = unix.symlink_metadata(paths::unix(&path).unwrap()).unwrap();
        assert_eq!(metadata.uid(), uid, "{name}");

        // Elsewhere, a real filesystem can give what is made the group of the
        // directory that it is in.
        if cfg!(target_os = "linux") {
            assert_eq!(metadata.gid(), gid, "{name}");
        }

        #[cfg(unix)]
        {
            let native = env.fs.symlink_metadata(&path).unwrap();
            assert_eq!(
                (native.uid(), native.gid()),
                (metadata.uid(), metadata.gid())
            );
        }
    }
}

/// Hard links have the same device and inode number, and other files another
/// inode number, whichever way they are looked at.
fn inode_numbers(env: &Env) {
    let Some(unix) = env.unix() else {
        return;
    };

    let look = |path: &str| {
        let metadata = unix.metadata(paths::unix(&env.path(path)).unwrap());
        let metadata = metadata.unwrap();
        (metadata.dev(), metadata.ino())
    };

    env.write("a", "one");
    env.write("other", "two");
    env.fs.hard_link(env.path("a"), env.path("b")).unwrap();
    let (dev, ino) = look("a");
    assert_eq!(look("b"), (dev, ino));
    assert_ne!(look("other").1, ino);

    #[cfg(unix)]
    {
        let native = env.fs.metadata(env.path("b")).unwrap();
        assert_eq!((native.dev(), native.ino()), (dev, ino));
    }

    // Under its other name, once the first is gone.
    env.fs.remove_file(env.path("a")).unwrap();
    assert_eq!(look("b"), (dev, ino));
}

/// A file says how many names it has, by any of them and through what has it open,
/// also once it has none.
fn counting_names(env: &Env) {
    let Some(unix) = env.unix() else {
        return;
    };

    let look = |path: &str| {
        let path = env.path(path);
        let nlink = unix.metadata(paths::unix(&path).unwrap()).unwrap().nlink();
        #[cfg(unix)]
        assert_eq!(env.fs.metadata(&path).unwrap().nlink(), nlink);
        nlink
    };

    let link = |from: &str, to: &str| env.fs.hard_link(env.path(from), env.path(to)).unwrap();

    env.mkdir("dir").unwrap();
    env.write("a", "one");
    env.write("other", "two");
    assert_eq!(look("a"), 1);
    link("a", "b");
    link("b", "dir/c");
    assert_eq!(["a", "b", "dir/c"].map(look), [3; 3]);
    assert_eq!(look("other"), 1);

    env.fs.copy(env.path("a"), env.path("copy")).unwrap();
    assert_eq!(["a", "copy"].map(look), [3, 1]);

    // Which it keeps when it is moved, but not when it is replaced.
    env.rename("b", "dir/b").unwrap();
    assert_eq!(["a", "dir/b", "dir/c"].map(look), [3; 3]);
    env.rename("a", "dir/b").unwrap();
    assert_eq!(["a", "dir/b", "dir/c"].map(look), [3; 3]);
    env.rename("other", "a").unwrap();
    assert_eq!(["a", "dir/b", "dir/c"].map(look), [1, 2, 2]);

    let open = env.fs.open(env.path("dir/c")).unwrap();
    env.fs.remove_file(env.path("dir/b")).unwrap();
    assert_eq!(look("dir/c"), 1);
    #[cfg(unix)]
    assert_eq!(open.metadata().unwrap().nlink(), 1);
    env.fs.remove_dir_all(env.path("dir")).unwrap();
    #[cfg(unix)]
    assert_eq!(open.metadata().unwrap().nlink(), 0);
    drop(open);
}

fn copying(env: &Env) {
    let copy = |from: &str, to: &str| {
        let result = env.fs.copy(env.path(from), env.path(to));
        result.map_err(|e| e.kind())
    };

    env.mkdir("dir").unwrap();
    env.write("a", "one");
    drop(env.executable_file("run"));
    env.symlink("a", "link");
    env.symlink("missing", "dangling");

    copy("a", "dir/a").unwrap();
    copy("run", "dir/run").unwrap();
    copy("link", "dir/link").unwrap();
    assert_eq!(env.read("dir/a").as_deref(), Ok("one"));
    assert_eq!(env.kind("dir/link"), Ok(Kind::File));
    let look = |path: &str| env.fs.metadata(env.path(path)).unwrap();
    assert_eq!(env.executable("dir/run"), env.executables());
    assert!(!env.executable("dir/a"));
    assert_ne!(look("a").id(), look("dir/a").id());

    // They have nothing to do with each other.
    env.fs.remove_file(env.path("a")).unwrap();
    env.write("a", "two");
    assert_eq!(env.read("dir/a").as_deref(), Ok("one"));

    for to in ["dir", "dir/a", "link", "dangling"] {
        assert_eq!(copy("a", to), Err(AlreadyExists), "{to}");
    }

    assert_eq!(copy("dir", "new"), Err(IsADirectory));
    assert_eq!(copy("nope", "new"), Err(NotFound));
    assert_eq!(copy("a", "nope/new"), Err(NotFound));
    assert_eq!(env.kind("new"), Err(NotFound));
}

/// What is left of one open file is copied to where another is, which moves
/// both, and which is between any two filesystems.
fn copying_open_files(env: &Env) {
    let other = Filesystem::from(Memory::new());
    other.create_dir_all("/").unwrap();
    let (dir, real) = (tempfile::tempdir().unwrap(), Filesystem::from(Real::new()));
    let there = dir.path().join("other");
    let both = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .clone();

    // More than what is copied at once.
    let long = "0123456789".repeat(5_000);
    env.write("from", &long);

    let check = |from: &mut crate::File, to: &mut crate::File| {
        to.write_all(b"<replaced>").unwrap();
        to.seek(SeekFrom::Start(1)).unwrap();
        from.seek(SeekFrom::Start(3)).unwrap();
        let count = long.len() as u64 - 3;
        assert_eq!(from.copy_to(to).unwrap(), count);
        assert_eq!(from.stream_position().unwrap(), count + 3);
        assert_eq!(to.stream_position().unwrap(), count + 1);

        // There is nothing left.
        assert_eq!(from.copy_to(to).unwrap(), 0);

        to.write_all(b">").unwrap();
        to.seek(SeekFrom::Start(0)).unwrap();
        let mut data = String::new();
        to.read_to_string(&mut data).unwrap();
        assert!(data == format!("<{}>", &long[3..]));
    };

    let open = |path: &str| env.fs.open_with(env.path(path), &both).unwrap();
    check(&mut env.fs.open(env.path("from")).unwrap(), &mut open("to"));

    for (fs, path) in [(&other, Path::new("/other")), (&real, &there)] {
        let mut to = fs.open_with(path, &both).unwrap();
        check(&mut env.fs.open(env.path("from")).unwrap(), &mut to);
        drop(to);

        fs.write(path, &long).unwrap();
        check(&mut fs.open(path).unwrap(), &mut open("back"));
    }

    // What can't be read from or written to says so, like with std.
    let read = env.fs.open(env.path("from")).unwrap();
    let write = env.fs.create_new(env.path("written")).unwrap();
    read.copy_to(&read).unwrap_err();
    write.copy_to(&write).unwrap_err();
    assert_eq!(env.read("written").as_deref(), Ok(""));
}

fn directories(env: &Env) {
    env.mkdir("a/b/c").unwrap();
    env.mkdir("a/b/c").unwrap();
    env.write("a/file", "");
    // Sorts between a directory and what is in it.
    env.write("a/b.txt", "");

    assert_eq!(env.kind("a/b"), Ok(Kind::Dir));
    assert_eq!(env.list("a").unwrap(), ["b", "b.txt", "file"]);
    assert_eq!(env.list("a/file"), Err(NotADirectory));
    assert_eq!(env.list("x"), Err(NotFound));
    assert_eq!(
        env.read("a"),
        Err(env.either(IsADirectory, PermissionDenied))
    );

    // Windows only says that the file is there.
    let through = env.either(NotADirectory, AlreadyExists);
    assert_eq!(env.mkdir("a/file"), Err(AlreadyExists));
    assert_eq!(env.mkdir("a/file/b"), Err(through));

    // Neither creates what a link leads to.
    env.symlink("missing", "dangling");
    env.symlink("a", "link");
    assert_eq!(env.mkdir("dangling"), Err(AlreadyExists));
    assert_eq!(env.mkdir("dangling/b"), Err(AlreadyExists));
    assert_eq!(env.kind("missing"), Err(NotFound));
    env.mkdir("link").unwrap();
    env.mkdir("link/new").unwrap();
    assert_eq!(env.kind("a/new"), Ok(Kind::Dir));
    // The same as for what the link leads to.
    assert_eq!(env.mkdir("link/file"), Err(AlreadyExists));
    assert_eq!(env.mkdir("link/file/b"), Err(through));
}

/// A directory is created by itself unless the builder is recursive, and is
/// given permission bits as it is created on Unix.
fn building_directories(env: &Env) {
    let create = |path: &str, builder: &crate::DirBuilder| {
        let result = env.fs.create_dir_with(env.path(path), builder);
        result.map_err(|e| e.kind())
    };

    let one = crate::DirBuilder::new();
    let all = crate::DirBuilder::new().recursive(true).clone();

    create("dir", &one).unwrap();
    assert_eq!(env.kind("dir"), Ok(Kind::Dir));
    assert_eq!(create("dir", &one), Err(AlreadyExists));
    assert_eq!(create("missing/dir", &one), Err(NotFound));
    assert_eq!(env.kind("missing"), Err(NotFound));
    create("dir", &all).unwrap();
    create("a/b/c", &all).unwrap();
    assert_eq!(env.kind("a/b/c"), Ok(Kind::Dir));

    env.write("file", "");
    assert_eq!(create("file", &one), Err(AlreadyExists));
    assert_eq!(create("file", &all), Err(AlreadyExists));

    // What a link leads to is not created, and what is through one is.
    env.symlink("missing", "dangling");
    env.symlink("dir", "link");
    assert_eq!(create("dangling", &one), Err(AlreadyExists));
    assert_eq!(env.kind("missing"), Err(NotFound));
    create("link/inside", &one).unwrap();
    assert_eq!(env.kind("dir/inside"), Ok(Kind::Dir));

    let Some(fs) = env.unix() else {
        return;
    };

    let path = |path: &str| paths::unix(&env.path(path)).unwrap();
    let mode = |name: &str| fs.metadata(path(name)).unwrap().permissions().mode();

    // Every directory that is created gets them, less the umask, which leaves
    // those of the owner, and those that are there keep their own.
    let private = unix::DirBuilder::new().mode(0o700).clone();
    fs.create_dir_with(path("private"), &private).unwrap();
    assert_eq!(mode("private"), 0o700);
    let deeper = private.clone().recursive(true).clone();
    fs.create_dir_with(path("a/deeper/still"), &deeper).unwrap();
    assert_eq!(mode("a/deeper"), 0o700);
    assert_eq!(mode("a/deeper/still"), 0o700);
    assert_eq!(mode("a"), mode("dir"));
}

fn links(env: &Env) {
    env.mkdir("dir/sub").unwrap();
    env.write("dir/file", "hello");
    env.symlink("dir/file", "link");
    env.symlink("dir/sub", "sub");
    env.symlink("missing", "dangling");
    env.symlink("loop", "loop");

    assert_eq!(env.kind("link"), Ok(Kind::Symlink));
    assert_eq!(env.read("link").as_deref(), Ok("hello"));
    assert_eq!(env.read("dangling"), Err(NotFound));
    // The kind of this one can't be named in stable Rust.
    assert!(!matches!(env.read("loop"), Ok(..) | Err(NotFound)));

    let canonical = |path: &str| {
        let result = env.fs.canonicalize(env.path(path));
        result.map_err(|e| e.kind())
    };

    let error = env.fs.canonicalize(env.path("dangling")).unwrap_err();
    assert_eq!(error.kind(), NotFound);

    if env.windows {
        // Which takes away the name before, whatever it is.
        assert_eq!(env.read("sub/../file"), Err(NotFound));
        assert_eq!(env.read("sub/../dir/file").as_deref(), Ok("hello"));
        assert_eq!(canonical("sub/../link"), Ok(env.real("dir/file")));
        assert_eq!(canonical("link/../dir"), Ok(env.real("dir")));
        assert_eq!(canonical("dir/file/../file"), Ok(env.real("dir/file")));
    } else {
        // The parent of what the link leads to, rather than of the link.
        assert_eq!(env.read("sub/../file").as_deref(), Ok("hello"));
        assert_eq!(canonical("sub/../../link"), Ok(env.real("dir/file")));
        assert_eq!(canonical("link/../dir"), Err(NotADirectory));
        assert_eq!(canonical("dir/file/../file"), Err(NotADirectory));
    }

    let target = env.fs.read_link(env.path("link")).unwrap();
    assert_eq!(target, Path::new("dir/file"));
    // Which Windows does not say in a way that can be named.
    let error = env.fs.read_link(env.path("dir")).unwrap_err();
    assert!(env.windows || error.kind() == InvalidInput);

    // Neither writes through a link, nor replaces it.
    for path in ["link", "dangling"] {
        let error = env.fs.create_new(env.path(path)).err().unwrap();
        assert_eq!(error.kind(), AlreadyExists);
    }

    env.write("sub/new", "new");
    assert_eq!(env.read("dir/sub/new").as_deref(), Ok("new"));
    assert_eq!(env.list("sub").unwrap(), ["new"]);
    env.mkdir("sub/a/b").unwrap();
    assert_eq!(env.kind("dir/sub/a/b"), Ok(Kind::Dir));

    let (from, to) = (env.path("dir/file"), env.path("hard"));
    env.fs.hard_link(&from, &to).unwrap();
    env.fs.remove_file(&from).unwrap();
    assert_eq!(env.read("hard").as_deref(), Ok("hello"));
    assert_eq!(env.kind("hard"), Ok(Kind::File));
}

/// A directory's time moves as its entries do, which is only checked not to go
/// backward, since a real filesystem's clock can be too coarse to see it move.
fn directory_times(env: &Env) {
    let times = |path: &str| {
        let metadata = env.fs.symlink_metadata(env.path(path)).unwrap();
        (metadata.modified().unwrap(), changed(&metadata))
    };

    env.mkdir("a").unwrap();
    env.mkdir("b").unwrap();
    let made = times("a");
    assert!(made.0 > UNIX_EPOCH && made.1 > UNIX_EPOCH, "{made:?}");

    env.write("a/file", "file");
    let added = times("a");
    assert!(added >= made, "{added:?} < {made:?}");

    let before = times("b");
    env.rename("a/file", "b/file").unwrap();
    let moved = times("a");
    assert!(moved >= added, "{moved:?} < {added:?}");
    let into = times("b");
    assert!(into >= before, "{into:?} < {before:?}");

    env.fs.remove_file(env.path("b/file")).unwrap();
    let removed = times("b");
    assert!(removed >= into, "{removed:?} < {into:?}");

    env.symlink("a", "link");
    let link = times("link");
    assert!(link.0 > UNIX_EPOCH && link.1 > UNIX_EPOCH, "{link:?}");
}

/// When something was created is not kept by every filesystem, but where
/// it is, it does not move when the file is written to again, and is never
/// after the file was first modified.
fn created_times(env: &Env) {
    let look = |path: &str| env.fs.metadata(env.path(path)).unwrap();

    env.write("a", "one");
    let first = look("a");

    let Ok(created) = first.created() else {
        let error = first.created().unwrap_err();
        assert_eq!(error.kind(), Unsupported);
        return;
    };

    assert!(created <= first.modified().unwrap());
    std::thread::sleep(std::time::Duration::from_millis(50));
    let append = OpenOptions::new().append(true).clone();
    let mut file = env.fs.open_with(env.path("a"), &append).unwrap();
    file.write_all(b"two").unwrap();
    file.flush().unwrap();
    // While it is open, since applying what is staged replaces it.
    assert_eq!(look("a").created().unwrap(), created);
    assert!(look("a").modified().unwrap() > created);
    drop(file);

    env.mkdir("dir").unwrap();
    assert!(look("dir").created().is_ok());
}

/// The kinds of errors that the documentation of [`Filesystem`] promises.
fn kinds_of_errors(env: &Env) {
    #[track_caller]
    fn fails<T>(result: std::io::Result<T>, expected: ErrorKind) {
        assert_eq!(result.map(drop).unwrap_err().kind(), expected);
    }

    let fs = &env.fs;
    env.write("file", "one");
    env.mkdir("dir").unwrap();
    env.write("dir/file", "two");
    let (file, dir) = (&env.path("file"), &env.path("dir"));
    let (missing, inside) = (&env.path("missing"), &env.path("missing/file"));

    fails(fs.set_current_dir(missing), NotFound);
    // What is staged leaves this to what is below it, which has no file.
    let error = fs.set_current_dir(file).unwrap_err();
    assert!(matches!(error.kind(), NotADirectory | NotFound));
    fails(fs.metadata(missing), NotFound);
    fails(fs.symlink_metadata(missing), NotFound);
    fails(fs.read_link(missing), NotFound);
    fails(fs.canonicalize(missing), NotFound);
    fails(fs.read_dir(missing), NotFound);
    fails(fs.read_dir(file), NotADirectory);
    fails(fs.create_dir_all(file), AlreadyExists);
    fails(fs.open(missing), NotFound);
    fails(fs.create_new(file), AlreadyExists);
    fails(
        fs.create_new(dir),
        env.either(AlreadyExists, PermissionDenied),
    );
    fails(fs.create_new(inside), NotFound);
    fails(fs.hard_link(missing, inside), NotFound);
    fails(fs.hard_link(file, dir), AlreadyExists);
    fails(fs.copy(missing, inside), NotFound);
    fails(fs.copy(file, dir), AlreadyExists);
    fails(fs.rename(missing, inside), NotFound);
    fails(fs.remove_file(missing), NotFound);
    fails(fs.remove_dir(missing), NotFound);
    fails(fs.remove_dir(file), NotADirectory);
    fails(fs.remove_dir(dir), DirectoryNotEmpty);
    fails(fs.remove_dir_all(missing), NotFound);
    fails(fs.try_lock(inside), NotFound);
    fails(fs.lock(inside), NotFound);
    fails(fs.try_lock_shared(inside), NotFound);
    fails(fs.lock_shared(inside), NotFound);
    fails(fs.read(missing), NotFound);
    fails(fs.read_to_string(missing), NotFound);
    fails(fs.write(inside, "one"), NotFound);

    fs.write(env.path("bytes"), b"\xff").unwrap();
    fails(fs.read_to_string(env.path("bytes")), InvalidData);

    if !env.windows {
        fails(fs.read_link(file), InvalidInput);
        fails(fs.symlink("target", file), AlreadyExists);
        env.mkdir("empty").unwrap();
        fails(fs.rename(env.path("empty"), dir), DirectoryNotEmpty);
        fs.rename(dir, env.path("empty")).unwrap();
    }
}

/// Times can be set through a path or a file, and those that are not set are
/// left as they are.
fn setting_times(env: &Env) {
    use std::time::Duration;

    let look = |path: &str| env.fs.metadata(env.path(path)).unwrap();
    let modified = |path: &str| look(path).modified().unwrap();
    let set = |path: &str, times: FileTimes| env.fs.set_times(env.path(path), times);

    let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    env.write("a", "one");
    set("a", FileTimes::new().set_modified(time)).unwrap();
    assert_eq!(modified("a"), time);
    set("a", FileTimes::new()).unwrap();
    assert_eq!(modified("a"), time);

    let error = set("missing", FileTimes::new().set_modified(time)).unwrap_err();
    assert_eq!(error.kind(), NotFound);

    let later = time + Duration::from_secs(1);
    let write = OpenOptions::new().write(true).clone();
    let file = env.fs.open_with(env.path("a"), &write).unwrap();
    file.set_modified(later).unwrap();
    assert_eq!(file.metadata().unwrap().modified().unwrap(), later);
    drop(file);
    assert_eq!(modified("a"), later);

    // Which only Unix lets be done through what is only open to read.
    let file = env.fs.open(env.path("a")).unwrap();
    let result = file.set_modified(time);

    if env.windows {
        assert_eq!(result.unwrap_err().kind(), PermissionDenied);
    } else {
        result.unwrap();
        drop(file);
        assert_eq!(modified("a"), time);
    }

    env.mkdir("dir").unwrap();
    set("dir", FileTimes::new().set_modified(time)).unwrap();
    assert_eq!(modified("dir"), time);

    let created = time - Duration::from_secs(1);

    for path in ["a", "dir"] {
        let before = look(path);

        // Paths can only ask for it on some platforms, and what is below them
        // can on all of them.
        #[cfg(unix)]
        let times =
            unix::FileTimes::new().set_created(unix::SystemTime::from_std(created).unwrap());
        #[cfg(windows)]
        let times =
            windows::FileTimes::new().set_created(windows::SystemTime::from_std(created).unwrap());
        let native = crate::native::NativeFilesystem::from(env.fs.clone());

        match native.set_times(&*crate::native::path(&env.path(path)), times) {
            Ok(()) => {
                assert_eq!(look(path).created().unwrap(), created, "{path}");
                assert_eq!(modified(path), before.modified().unwrap(), "{path}");
            }
            Err(error) => {
                assert_eq!(error.kind(), Unsupported, "{path}");
                assert_eq!(look(path).created().ok(), before.created().ok(), "{path}");
            }
        }
    }
}

/// Whether a file can only be read can be set through the file, on every host
/// platform, and stays with it.
fn setting_open_permissions(env: &Env) {
    let look = |path: &str| env.fs.metadata(env.path(path)).unwrap().permissions();
    let set = |file: &crate::File, path: &str, readonly: bool| {
        let mut permissions = look(path);
        permissions.set_readonly(readonly);
        file.set_permissions(permissions)
    };

    env.write("a", "one");
    env.write("b", "two");
    let write = OpenOptions::new().write(true).clone();
    let mut file = env.fs.open_with(env.path("a"), &write).unwrap();
    set(&file, "a", true).unwrap();
    assert!(look("a").readonly());
    assert!(!look("b").readonly());

    // What is open already can still be written to.
    file.write_all(b"ONE").unwrap();
    drop(file);
    assert!(look("a").readonly());
    assert_eq!(env.read("a").as_deref(), Ok("ONE"));

    // Which only Unix lets be done through what is only open to read.
    let file = env.fs.open(env.path("a")).unwrap();
    let result = set(&file, "a", false);

    if env.windows {
        assert_eq!(result.unwrap_err().kind(), PermissionDenied);
        assert!(look("a").readonly());
    } else {
        result.unwrap();
        assert!(!look("a").readonly());
    }
}

/// The times of a symbolic link can be set rather than those of what it leads
/// to, even if that is nothing.
fn setting_link_times(env: &Env) {
    use std::time::Duration;

    let modified = |path: &str| env.fs.metadata(env.path(path)).unwrap().modified().unwrap();
    let link_modified = |path: &str| {
        env.fs
            .symlink_metadata(env.path(path))
            .unwrap()
            .modified()
            .unwrap()
    };

    let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let times = FileTimes::new().set_modified(time);
    env.write("a", "one");
    env.symlink("a", "link");
    env.symlink("missing", "dangling");
    let before = modified("a");

    env.fs.set_times_nofollow(env.path("link"), times).unwrap();
    assert_eq!(link_modified("link"), time);
    assert_eq!(modified("a"), before);

    env.fs
        .set_times_nofollow(env.path("dangling"), times)
        .unwrap();
    assert_eq!(link_modified("dangling"), time);

    let error = env.fs.set_times(env.path("dangling"), times).unwrap_err();
    assert_eq!(error.kind(), NotFound);

    let later = time + Duration::from_secs(1);
    let times = FileTimes::new().set_modified(later);
    env.fs.set_times(env.path("link"), times).unwrap();
    assert_eq!(modified("a"), later);
    assert_eq!(link_modified("link"), time);

    env.fs.set_times_nofollow(env.path("a"), times).unwrap();
    assert_eq!(modified("a"), later);
}

fn renaming(env: &Env) {
    env.mkdir("a/b").unwrap();
    env.write("a/b/c", "c");
    env.write("a.txt", "txt");

    env.rename("a", "x").unwrap();
    assert_eq!(env.read("x/b/c").as_deref(), Ok("c"));
    assert_eq!(env.kind("a"), Err(NotFound));
    assert_eq!(env.read("a.txt").as_deref(), Ok("txt"));

    // Replaces files and links to them.
    env.symlink("a.txt", "link");
    env.write("new", "new");
    env.rename("new", "link").unwrap();
    assert_eq!(env.kind("link"), Ok(Kind::File));
    env.rename("link", "a.txt").unwrap();
    assert_eq!(env.read("a.txt").as_deref(), Ok("new"));

    // Not directories with something in them, or on Windows any directory.
    env.mkdir("y/z").unwrap();
    let error = |unix| env.either(unix, PermissionDenied);
    assert_eq!(env.rename("x", "y"), Err(error(DirectoryNotEmpty)));
    assert_eq!(env.rename("a.txt", "y"), Err(error(IsADirectory)));
    assert_eq!(env.rename("x", "x/b/x"), Err(error(InvalidInput)));
    assert_eq!(env.rename("nope", "y"), Err(NotFound));
    assert_eq!(env.rename("a.txt", "nope/a"), Err(NotFound));

    if env.windows {
        assert_eq!(env.rename("x", "y/z"), Err(PermissionDenied));
        env.fs.remove_dir(env.path("y/z")).unwrap();
    } else {
        assert_eq!(env.rename("x", "a.txt"), Err(NotADirectory));
    }

    env.rename("x", "y/z").unwrap();
    assert_eq!(env.read("y/z/b/c").as_deref(), Ok("c"));

    // Nothing happens on Unix if both are names of the same file, which
    // Windows replaces like any other.
    env.fs
        .hard_link(env.path("a.txt"), env.path("b.txt"))
        .unwrap();
    env.rename("a.txt", "b.txt").unwrap();
    let left = env.either(Ok(String::from("new")), Err(NotFound));
    assert_eq!(env.read("a.txt"), left);
    assert_eq!(env.read("b.txt").as_deref(), Ok("new"));
}

/// Names that differ only by case are the same on Windows and macOS, where
/// something that is renamed to one of them is given that name, however the
/// name that it had is written.
fn renaming_by_case(env: &Env) {
    if !env.ignores_case() {
        return;
    }

    let cases: [&[(&str, &str)]; 3] = [
        &[("README.txt", "ReadMe.txt")],
        &[("readme.txt", "ReadMe.txt")],
        &[("README.txt", "other.txt"), ("other.txt", "ReadMe.txt")],
    ];

    for (n, renames) in cases.into_iter().enumerate() {
        let path = |name: &str| format!("{n}/{name}");
        env.mkdir(&n.to_string()).unwrap();
        env.write(&path("README.txt"), "readme");

        for (from, to) in renames {
            env.rename(&path(from), &path(to)).unwrap();
        }

        assert_eq!(
            env.list(&n.to_string()),
            Ok(Vec::from([String::from("ReadMe.txt")]))
        );
        assert_eq!(env.read(&path("README.TXT")).as_deref(), Ok("readme"));
    }

    env.mkdir("dir/sub").unwrap();
    env.write("dir/sub/file", "file");
    env.rename("dir", "Dir").unwrap();
    env.rename("Dir/sub", "dir/SUB").unwrap();
    assert!(env.list("").unwrap().contains(&String::from("Dir")));
    assert_eq!(env.list("Dir"), Ok(Vec::from([String::from("SUB")])));
    assert_eq!(env.read("dir/sub/file").as_deref(), Ok("file"));
}

fn exchanging(env: &Env) {
    let id = |path: &str| env.fs.symlink_metadata(env.path(path)).unwrap().id();
    let exchange = |a: &str, b: &str| {
        let result = env.fs.exchange(env.path(a), env.path(b));
        result.map_err(|e| e.kind())
    };

    env.mkdir("a/b").unwrap();
    env.write("a/b/c", "c");
    env.write("a.txt", "txt");
    env.mkdir("x/y").unwrap();
    env.write("x/y/d", "d");
    env.symlink("a", "link");
    let before = ["a", "x/y", "link"].map(id);

    // Windows has no way to do this at once.
    match exchange("a", "x/y") {
        Err(Unsupported) if env.windows => return,
        result => result.unwrap(),
    }

    assert_eq!(env.read("a/d").as_deref(), Ok("d"));
    assert_eq!(env.read("x/y/b/c").as_deref(), Ok("c"));
    assert_eq!(env.kind("a/b"), Err(NotFound));
    assert_eq!(env.read("a.txt").as_deref(), Ok("txt"));
    assert_eq!(["x/y", "a", "link"].map(id), before);

    // They do not have to be the same kind of thing, and links are not followed.
    exchange("link", "x/y").unwrap();
    assert_eq!(env.kind("x/y"), Ok(Kind::Symlink));
    assert_eq!(env.read("link/b/c").as_deref(), Ok("c"));
    assert_eq!(["link", "a", "x/y"].map(id), before);

    assert_eq!(exchange("a", "nope"), Err(NotFound));
    assert_eq!(exchange("nope", "a"), Err(NotFound));
    assert_eq!(env.read("a/d").as_deref(), Ok("d"));
}

fn removing(env: &Env) {
    env.mkdir("a/b").unwrap();
    env.write("a/b/c", "c");
    env.write("a.txt", "");
    env.symlink("a", "link");

    let dir = env.path("a");
    let error = env.fs.remove_dir(&dir).unwrap_err();
    assert_eq!(error.kind(), DirectoryNotEmpty);
    let error = env.fs.remove_dir(env.path("a.txt")).unwrap_err();
    assert_eq!(error.kind(), NotADirectory);
    let error = env.fs.remove_file(env.path("x")).unwrap_err();
    assert_eq!(error.kind(), NotFound);
    let error = env.fs.remove_dir_all(env.path("x")).unwrap_err();
    assert_eq!(error.kind(), NotFound);

    // Which error this is depends on the system.
    assert!(env.fs.remove_file(&dir).is_err());

    // Not what it leads to, which on Windows is done like for a directory.
    if env.windows {
        let error = env.fs.remove_file(env.path("link")).unwrap_err();
        assert_eq!(error.kind(), PermissionDenied);
        env.fs.remove_dir(env.path("link")).unwrap();
    } else {
        env.fs.remove_file(env.path("link")).unwrap();
    }

    assert_eq!(env.read("a/b/c").as_deref(), Ok("c"));

    env.fs.remove_dir_all(&dir).unwrap();
    assert_eq!(env.list("").unwrap(), ["a.txt"]);
}

/// Like those that Wine has in its prefixes, which lead to the entire system.
fn removing_links(env: &Env) {
    let root = env.root.to_str().unwrap().to_owned();

    env.mkdir("outside/dir").unwrap();
    env.write("outside/dir/file", "kept");
    env.mkdir("prefix/dosdevices").unwrap();
    env.mkdir("prefix/drive_c/users").unwrap();
    env.write("prefix/drive_c/file", "");
    env.symlink("../drive_c", "prefix/dosdevices/c");
    env.symlink(&root, "prefix/dosdevices/z");
    env.symlink("/", "prefix/dosdevices/y");
    env.symlink("../../../outside/dir", "prefix/drive_c/users/Documents");
    env.symlink(
        &format!("{root}/outside/dir/file"),
        "prefix/drive_c/users/file",
    );
    env.symlink("missing", "prefix/drive_c/users/dangling");
    env.symlink("loop", "prefix/drive_c/users/loop");

    env.fs.remove_dir_all(env.path("prefix")).unwrap();
    assert_eq!(env.list("").unwrap(), ["outside"]);
    assert_eq!(env.read("outside/dir/file").as_deref(), Ok("kept"));

    // Nor is it followed if it is the directory itself, which on Windows is
    // only what a link to a directory is removed like.
    env.symlink("outside", "link");
    env.fs.remove_dir_all(env.path("link")).unwrap();
    assert_eq!(env.list("").unwrap(), ["outside"]);

    env.symlink("missing", "link");
    let result = env.fs.remove_dir_all(env.path("link"));
    assert_eq!(
        result.map_err(|e| e.kind()),
        env.either(Ok(()), Err(NotADirectory))
    );

    if env.windows {
        env.fs.remove_file(env.path("link")).unwrap();
    }

    assert_eq!(env.list("").unwrap(), ["outside"]);

    env.symlink("outside", "link");
    let result = env.fs.remove_file(env.path("link"));
    assert_eq!(
        result.map_err(|e| e.kind()),
        env.either(Ok(()), Err(PermissionDenied))
    );

    if env.windows {
        env.fs.remove_dir(env.path("link")).unwrap();
    }

    assert_eq!(env.read("outside/dir/file").as_deref(), Ok("kept"));
}

fn locking(env: &Env) {
    let path = env.path("lock");
    let lock = env.fs.try_lock(&path).unwrap();
    assert!(lock.is_some());
    assert!(env.fs.try_lock(&path).unwrap().is_none());

    drop(lock);
    let lock = env.fs.lock(&path).unwrap();
    assert!(env.fs.try_lock(&path).unwrap().is_none());
    drop(lock);
    eventually(|| env.fs.try_lock(&path));
}

/// Take a lock that nothing holds any more. Tests that start a process have
/// every file open in it for a moment, which includes what is locked if they do
/// so while it is.
fn eventually(take: impl Fn() -> std::io::Result<Option<Lock>>) -> Lock {
    let taken = (0..500).find_map(|_| {
        std::thread::sleep(std::time::Duration::from_millis(1));
        take().unwrap()
    });
    taken.unwrap()
}

/// Any number share a lock, also through clones, and none of them do while
/// something has it alone.
fn sharing_locks(env: &Env) {
    let path = env.path("lock");
    let other = env.fs.clone();

    let one = env.fs.try_lock_shared(&path).unwrap();
    assert!(one.is_some());
    assert_eq!(env.fs.metadata(&path).unwrap().len(), 0);
    let two = other.lock_shared(&path).unwrap();
    let three = other.try_lock_shared(&path).unwrap();
    assert!(three.is_some());
    assert!(env.fs.try_lock(&path).unwrap().is_none());
    assert!(other.try_lock(&path).unwrap().is_none());

    // For as long as any of them do.
    drop(one);
    assert!(other.try_lock(&path).unwrap().is_none());
    drop(three);
    assert!(env.fs.try_lock(&path).unwrap().is_none());
    let four = env.fs.try_lock_shared(&path).unwrap();
    assert!(four.is_some());
    drop(two);
    assert!(env.fs.try_lock(&path).unwrap().is_none());
    drop(four);

    let alone = eventually(|| env.fs.try_lock(&path));
    assert!(env.fs.try_lock_shared(&path).unwrap().is_none());
    assert!(other.try_lock_shared(&path).unwrap().is_none());
    drop(alone);
    drop(eventually(|| other.try_lock_shared(&path)));
}

/// What waits for a lock goes on once the last of what is in the way is gone,
/// and everything that waits to share it does.
fn waiting_for_locks(env: &Env) {
    let path = env.path("lock");
    let wait = || std::thread::sleep(std::time::Duration::from_millis(20));

    let one = env.fs.lock_shared(&path).unwrap();
    let two = env.fs.lock_shared(&path).unwrap();

    std::thread::scope(|scope| {
        let alone = scope.spawn(|| drop(env.fs.lock(&path).unwrap()));
        wait();
        assert!(!alone.is_finished());
        drop(one);
        wait();
        assert!(!alone.is_finished());
        drop(two);
    });

    let alone = env.fs.lock(&path).unwrap();
    // None of them lets go until all of them have it.
    let all = std::sync::Barrier::new(3);

    std::thread::scope(|scope| {
        let share = || {
            let lock = env.fs.lock_shared(&path).unwrap();
            all.wait();
            drop(lock);
        };

        let shared = [(); 3].map(|()| scope.spawn(share));
        wait();
        assert!(shared.iter().all(|shared| !shared.is_finished()));
        drop(alone);
    });
}

/// A link to where nothing is leads to where the file that is locked is made.
fn locking_through_links(env: &Env) {
    let lock = |path: &str| env.fs.try_lock(env.path(path)).map_err(|e| e.kind());

    env.mkdir("dir").unwrap();
    env.mkdir("other").unwrap();
    env.symlink("a", "link");
    env.symlink("../other/b", "dir/up");
    env.symlink("dir/up", "second");
    env.symlink("missing/c", "nowhere");

    let held = lock("link").unwrap();
    assert!(held.is_some());
    assert_eq!(env.kind("link"), Ok(Kind::Symlink));
    assert_eq!(env.kind("a"), Ok(Kind::File));
    assert!(lock("a").unwrap().is_none());
    assert!(lock("link").unwrap().is_none());
    // Windows doesn't let anything else read what is locked.
    drop(held);
    assert_eq!(env.read("a").as_deref(), Ok(""));

    // Through every link, from where each of them is.
    let held = env.fs.lock(env.path("second")).unwrap();
    assert_eq!(env.kind("second"), Ok(Kind::Symlink));
    assert_eq!(env.kind("dir/up"), Ok(Kind::Symlink));
    assert_eq!(env.kind("other/b"), Ok(Kind::File));
    assert!(lock("other/b").unwrap().is_none());
    drop(held);

    assert_eq!(lock("nowhere").err(), Some(NotFound));
    assert_eq!(env.kind("missing"), Err(NotFound));
}

/// On Windows nothing reads or writes what is in a file while it is locked, by
/// any of its names or through what had it open before.
fn locking_contents(env: &Env) {
    env.write("a", "hello");
    env.fs.hard_link(env.path("a"), env.path("b")).unwrap();

    let options = OpenOptions::new().read(true).write(true).clone();
    let mut reader = env.fs.open(env.path("a")).unwrap();
    let mut writer = env.fs.open_with(env.path("a"), &options).unwrap();
    let mut buf = [0; 5];

    let held = env.fs.lock(env.path("a")).unwrap();
    assert_eq!(env.read("a").is_err(), env.windows);
    assert_eq!(env.read("b").is_err(), env.windows);
    assert_eq!(reader.read(&mut buf).is_err(), env.windows);
    assert_eq!(writer.read(&mut buf).is_err(), env.windows);
    writer.seek(SeekFrom::Start(0)).unwrap();
    assert_eq!(writer.write(b"HELLO").is_err(), env.windows);
    let copied = env.fs.copy(env.path("a"), env.path("c"));
    assert_eq!(copied.is_err(), env.windows);

    // What is known about it is not what is in it.
    let metadata = env.fs.metadata(env.path("a")).unwrap();
    assert_eq!(metadata.len(), 5);
    drop(held);

    let expected = env.either("HELLO", "hello");
    assert_eq!(env.read("a").as_deref(), Ok(expected));
    assert_eq!(env.kind("c"), env.either(Ok(Kind::File), Err(NotFound)));
    writer.seek(SeekFrom::Start(0)).unwrap();
    writer.write_all(b"after").unwrap();
    assert_eq!(env.read("b").as_deref(), Ok("after"));
}

/// A lock is shared by what a file is, whichever of its names or links to it is
/// used, and what is not there is made where a link leads.
fn sharing_locks_through_links(env: &Env) {
    env.symlink("a", "link");
    let one = env.fs.lock_shared(env.path("link")).unwrap();
    assert_eq!(env.kind("link"), Ok(Kind::Symlink));
    assert_eq!(env.kind("a"), Ok(Kind::File));
    env.fs.hard_link(env.path("a"), env.path("b")).unwrap();

    let two = env.fs.try_lock_shared(env.path("b")).unwrap();
    assert!(two.is_some());
    drop(one);

    for name in ["a", "b", "link"] {
        assert!(env.fs.try_lock(env.path(name)).unwrap().is_none(), "{name}");
    }

    drop(two);
    let _alone = eventually(|| env.fs.try_lock(env.path("a")));

    for name in ["a", "b", "link"] {
        let shared = env.fs.try_lock_shared(env.path(name)).unwrap();
        assert!(shared.is_none(), "{name}");
    }
}

/// On Windows nothing writes what is in a file while a lock on it is shared, but
/// everything can read it. On Unix it can be written as well.
fn sharing_contents(env: &Env) {
    env.write("a", "hello");
    env.fs.hard_link(env.path("a"), env.path("b")).unwrap();

    let options = OpenOptions::new().read(true).write(true).clone();
    let append = OpenOptions::new().append(true).clone();
    let mut writer = env.fs.open_with(env.path("a"), &options).unwrap();
    let mut buf = [0; 5];

    let one = env.fs.lock_shared(env.path("a")).unwrap();
    let two = env.fs.lock_shared(env.path("b")).unwrap();
    assert_eq!(env.read("a").as_deref(), Ok("hello"));
    assert_eq!(env.read("b").as_deref(), Ok("hello"));
    writer.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"hello");
    env.fs.copy(env.path("a"), env.path("c")).unwrap();
    assert_eq!(env.read("c").as_deref(), Ok("hello"));

    // Also once only one of them is left.
    for held in [Some(one), None] {
        writer.seek(SeekFrom::Start(0)).unwrap();
        assert_eq!(writer.write(b"HELLO").is_err(), env.windows);
        let mut appender = env.fs.open_with(env.path("b"), &append).unwrap();
        assert_eq!(appender.write(b"!").is_err(), env.windows);
        drop(held);
    }

    assert_eq!(env.read("a").as_deref(), Ok(env.either("HELLO!!", "hello")));
    drop(two);
    writer.seek(SeekFrom::Start(0)).unwrap();
    writer.write_all(b"after").unwrap();
    let expected = env.either("after!!", "after");
    assert_eq!(env.read("b").as_deref(), Ok(expected));
}

/// A directory is not something that is locked, whatever leads to it.
fn locking_directories(env: &Env) {
    env.mkdir("dir").unwrap();
    env.symlink("dir", "link");
    let expected = env.either(IsADirectory, PermissionDenied);

    for path in ["dir", "link"] {
        let error = env.fs.try_lock(env.path(path)).err().unwrap();
        assert_eq!(error.kind(), expected, "{path}");
        let error = env.fs.lock(env.path(path)).err().unwrap();
        assert_eq!(error.kind(), expected, "{path}");
        let error = env.fs.try_lock_shared(env.path(path)).err().unwrap();
        assert_eq!(error.kind(), expected, "{path}");
        let error = env.fs.lock_shared(env.path(path)).err().unwrap();
        assert_eq!(error.kind(), expected, "{path}");
    }

    assert_eq!(env.kind("dir"), Ok(Kind::Dir));
}

fn syncing(env: &Env) {
    let mut file = env.fs.create_new(env.path("a")).unwrap();
    file.write_all(b"one").unwrap();
    file.sync_data().unwrap();
    file.write_all(b"two").unwrap();
    file.sync_all().unwrap();
    drop(file);
    assert_eq!(env.read("a").as_deref(), Ok("onetwo"));

    // Windows only does this for what can be written to.
    let file = env.fs.open(env.path("a")).unwrap();
    let expected = env.either(Ok(()), Err(PermissionDenied));
    assert_eq!(file.sync_all().map_err(|e| e.kind()), expected);
    assert_eq!(file.sync_data().map_err(|e| e.kind()), expected);
}

fn opening_directories(env: &Env) {
    env.mkdir("dir").unwrap();
    env.symlink("dir", "link");
    let open = |path: &str| env.fs.open(env.path(path));

    // Windows needs a flag to open a directory, which std does not give.
    if env.windows {
        assert_eq!(open("dir").err().unwrap().kind(), PermissionDenied);
        assert_eq!(open("link").err().unwrap().kind(), PermissionDenied);
        return;
    }

    // Which is how what is in it is made durable.
    env.write("dir/new", "hello");
    assert_eq!(env.rename("dir/new", "dir/file"), Ok(()));
    let mut dir = open("dir").unwrap();
    dir.sync_all().unwrap();
    dir.sync_data().unwrap();
    assert_eq!(dir.read(&mut [0; 1]).unwrap_err().kind(), IsADirectory);
    let metadata = dir.metadata().unwrap();
    assert!(metadata.is_dir());
    assert_eq!(metadata, env.fs.metadata(env.path("dir")).unwrap());
    drop(dir);

    let mut link = open("link").unwrap();
    link.sync_all().unwrap();
    assert_eq!(link.read(&mut [0; 1]).unwrap_err().kind(), IsADirectory);
    drop(link);

    let options = [
        OpenOptions::new().write(true).clone(),
        OpenOptions::new().append(true).clone(),
        OpenOptions::new().write(true).create(true).clone(),
        OpenOptions::new().write(true).truncate(true).clone(),
        OpenOptions::new().read(true).write(true).clone(),
    ];

    for options in &options {
        let error = env.fs.open_with(env.path("dir"), options).err().unwrap();
        assert_eq!(error.kind(), IsADirectory, "{options:?}");
    }

    let read = OpenOptions::new().read(true).clone();
    drop(env.fs.open_with(env.path("dir"), &read).unwrap());
    let create_new = OpenOptions::new().write(true).create_new(true).clone();
    let error = env
        .fs
        .open_with(env.path("dir"), &create_new)
        .err()
        .unwrap();
    assert_eq!(error.kind(), AlreadyExists);
}

fn resizing(env: &Env) {
    let look = || env.fs.metadata(env.path("a")).unwrap();

    let mut file = env.fs.create_new(env.path("a")).unwrap();
    file.write_all(b"hello").unwrap();
    file.set_len(2).unwrap();
    assert_eq!(env.read("a").as_deref(), Ok("he"));
    file.set_len(4).unwrap();
    assert_eq!(env.read("a").as_deref(), Ok("he\0\0"));

    // Where the next write happens stays where it was, past the end or not.
    file.write_all(b"!").unwrap();
    assert_eq!(env.read("a").as_deref(), Ok("he\0\0\0!"));
    file.set_len(0).unwrap();
    file.write_all(b"").unwrap();
    assert_eq!(look().len(), 0);
    file.write_all(b"?").unwrap();
    assert_eq!(env.read("a").as_deref(), Ok("\0\0\0\0\0\0?"));
    file.set_len(20).unwrap();
    file.write_all(b"in").unwrap();
    assert_eq!(
        env.read("a").as_deref(),
        Ok("\0\0\0\0\0\0?in\0\0\0\0\0\0\0\0\0\0\0")
    );

    let error = file.set_len(u64::MAX).unwrap_err();
    assert_eq!(error.kind(), InvalidInput);
    assert_eq!(look().len(), 20);
    drop(file);

    let before = look().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    let file = env.fs.create_new(env.path("b")).unwrap();
    file.set_len(3).unwrap();
    drop(file);
    assert_eq!(env.read("b").as_deref(), Ok("\0\0\0"));
    assert!(env.fs.metadata(env.path("b")).unwrap().modified().unwrap() > before);
}

fn resizing_what_is_read(env: &Env) {
    env.write("a", "hello");
    let file = env.fs.open(env.path("a")).unwrap();
    let denied = env.either(InvalidInput, PermissionDenied);

    for size in [0, 5, 10] {
        assert_eq!(file.set_len(size).map_err(|e| e.kind()), Err(denied));
    }

    assert_eq!(env.read("a").as_deref(), Ok("hello"));
}

/// What is known about a file that is open, which is what is known about its
/// path, and which does not move where the next read or write happens.
fn open_metadata(env: &Env) {
    use std::io::SeekFrom;

    let look = |path: &str| env.fs.metadata(env.path(path)).unwrap();
    // As this platform says it, like `look` does.
    let known = |file: &crate::File| {
        let stat = crate::file::stat(file).unwrap();
        crate::Metadata::from(paths::native_stat(stat))
    };

    let mut file = env.fs.create_new(env.path("a")).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 0);
    file.write_all(b"hello").unwrap();
    file.seek(SeekFrom::Start(1)).unwrap();
    let metadata = file.metadata().unwrap();
    assert!(metadata.is_file());
    assert_eq!(metadata.len(), 5);
    assert_eq!(known(&file), look("a"));
    assert_eq!(file.stream_position().unwrap(), 1);

    file.set_len(3).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 3);
    assert_eq!(known(&file), look("a"));
    assert_eq!(file.stream_position().unwrap(), 1);

    // What is written through something else is seen at once, by what is
    // only open for reading too.
    let read = env.fs.open(env.path("a")).unwrap();
    assert_eq!(known(&read), look("a"));
    let append = OpenOptions::new().append(true).clone();
    let mut other = env.fs.open_with(env.path("a"), &append).unwrap();
    other.write_all(b"!!").unwrap();
    drop(other);
    assert_eq!(file.metadata().unwrap().len(), 5);
    assert_eq!(read.metadata().unwrap().len(), 5);
    assert_eq!(known(&file), look("a"));
    assert_eq!(known(&read), look("a"));
    assert_eq!(file.stream_position().unwrap(), 1);

    // Which Windows can't rename or remove while it is open.
    if env.windows {
        return;
    }

    let id = look("a").id();
    env.rename("a", "b").unwrap();
    assert_eq!(known(&file), look("b"));
    assert_eq!(known(&read), look("b"));

    env.fs.remove_file(env.path("b")).unwrap();

    for file in [&file, &read] {
        let metadata = file.metadata().unwrap();
        assert_eq!((metadata.id(), metadata.len()), (id, 5));
    }
}

fn appending(env: &Env) {
    let path = env.path("a");
    let append = OpenOptions::new().append(true).clone();
    env.write("a", "one");
    let before = env.fs.metadata(&path).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));

    // Opening it changes nothing by itself.
    drop(env.fs.open_with(&path, &append).unwrap());
    assert_eq!(env.fs.metadata(&path).unwrap().modified().unwrap(), before);

    for data in ["two", "three"] {
        let mut file = env.fs.open_with(&path, &append).unwrap();
        // Where it is written does not matter.
        file.seek(std::io::SeekFrom::Start(0)).unwrap();
        file.write_all(data.as_bytes()).unwrap();
    }

    assert_eq!(env.read("a").as_deref(), Ok("onetwothree"));
    assert!(env.fs.metadata(&path).unwrap().modified().unwrap() > before);

    // What is read is where it is, and what is written goes at the end.
    let read_append = OpenOptions::new().read(true).append(true).clone();
    let mut file = env.fs.open_with(&path, &read_append).unwrap();
    let mut start = [0; 3];
    file.read_exact(&mut start).unwrap();
    assert_eq!(&start, b"one");
    file.write_all(b"!").unwrap();
    file.rewind().unwrap();
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "onetwothree!");
    drop(file);

    // Only what is there unless it is created.
    let missing = env.path("b");
    let error = env.fs.open_with(&missing, &append).err().unwrap();
    assert_eq!(error.kind(), NotFound);
    let mut file = env
        .fs
        .open_with(&missing, append.clone().create(true))
        .unwrap();
    file.write_all(b"new").unwrap();
    drop(file);
    let mut file = env
        .fs
        .open_with(&missing, append.clone().create(true))
        .unwrap();
    file.write_all(b"er").unwrap();
    drop(file);
    assert_eq!(env.read("b").as_deref(), Ok("newer"));
}

fn reading_and_writing(env: &Env) {
    let path = env.path("a");
    let read_write = OpenOptions::new().read(true).write(true).clone();
    let read_all = |file: &mut crate::File| {
        let mut text = String::new();
        file.rewind().unwrap();
        file.read_to_string(&mut text).unwrap();
        text
    };

    env.write("a", "hello world");
    let mut file = env.fs.open_with(&path, &read_write).unwrap();
    file.seek(std::io::SeekFrom::Start(6)).unwrap();
    file.write_all(b"there").unwrap();
    assert_eq!(read_all(&mut file), "hello there");
    file.seek(std::io::SeekFrom::End(1)).unwrap();
    file.write_all(b"!").unwrap();
    assert_eq!(read_all(&mut file), "hello there\0!");
    file.set_len(5).unwrap();
    file.sync_all().unwrap();
    assert_eq!(read_all(&mut file), "hello");
    drop(file);

    // What is not written over stays, unless it is truncated.
    let write = OpenOptions::new().write(true).clone();
    let mut file = env.fs.open_with(&path, &write).unwrap();
    file.write_all(b"J").unwrap();
    drop(file);
    assert_eq!(env.read("a").as_deref(), Ok("Jello"));
    let mut file = env
        .fs
        .open_with(&path, write.clone().truncate(true))
        .unwrap();
    file.write_all(b"x").unwrap();
    drop(file);
    assert_eq!(env.read("a").as_deref(), Ok("x"));

    // What is written through one is read through another.
    let mut writer = env.fs.open_with(&path, &write).unwrap();
    let mut reader = env.fs.open_with(&path, &read_write).unwrap();
    writer.seek(std::io::SeekFrom::End(0)).unwrap();
    writer.write_all(b"yz").unwrap();
    assert_eq!(read_all(&mut reader), "xyz");
    drop((reader, writer));

    // What is created can be written anywhere as well.
    let mut file = env.fs.create_new(env.path("b")).unwrap();
    file.write_all(b"hello").unwrap();
    file.rewind().unwrap();
    file.write_all(b"J").unwrap();
    drop(file);
    assert_eq!(env.read("b").as_deref(), Ok("Jello"));
}

/// Reading, writing and seeking through shared references to a file, which
/// all move the one place where the next read or write happens.
fn shared_reads(env: &Env) {
    use std::io::SeekFrom;

    env.write("a", "hello world");
    let file = env.fs.open(env.path("a")).unwrap();
    let (mut first, mut second) = (&file, &file);
    let mut buf = [0; 5];
    first.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"hello");
    second.read_exact(&mut buf[..1]).unwrap();
    assert_eq!(&buf[..1], b" ");
    assert_eq!(first.stream_position().unwrap(), 6);

    assert_eq!(second.seek(SeekFrom::End(-2)).unwrap(), 9);
    let mut rest = String::new();
    first.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "ld");
    assert_eq!(second.stream_position().unwrap(), 11);
    first.rewind().unwrap();
    assert_eq!(second.stream_position().unwrap(), 0);
    drop(file);

    let read_write = OpenOptions::new().read(true).write(true).clone();
    let file = env.fs.open_with(env.path("a"), &read_write).unwrap();
    (&file).write_all(b"J").unwrap();
    (&file).flush().unwrap();
    (&file).read_exact(&mut buf[..4]).unwrap();
    assert_eq!(&buf[..4], b"ello");
    (&file).seek(SeekFrom::Current(1)).unwrap();
    (&file).write_all(b"W").unwrap();
    drop(file);
    assert_eq!(env.read("a").as_deref(), Ok("Jello World"));
}

/// Reading from somewhere in particular, which only moves where the next read
/// happens on Windows, to where it stopped.
fn reading_at(env: &Env) {
    use std::io::SeekFrom;

    env.write("a", "hello world");
    let path = env.path("a");
    let read_write = OpenOptions::new().read(true).write(true).clone();
    let files = [
        env.fs.open(&path).unwrap(),
        env.fs.open_with(&path, &read_write).unwrap(),
    ];

    for file in &files {
        let mut buf = [0; 5];
        (&*file).seek(SeekFrom::Start(1)).unwrap();
        assert_eq!(file.read_at(&mut buf, 6).unwrap(), 5);
        assert_eq!(&buf, b"world");
        assert_eq!((&*file).stream_position().unwrap(), env.either(1, 11));

        assert_eq!(file.read_at(&mut buf, 0).unwrap(), 5);
        assert_eq!(&buf, b"hello");
        assert_eq!(file.read_at(&mut buf, 9).unwrap(), 2);
        assert_eq!(&buf[..2], b"ld");
        assert_eq!((&*file).stream_position().unwrap(), env.either(1, 11));

        // Past the end there is nothing.
        assert_eq!(file.read_at(&mut buf, 11).unwrap(), 0);
        assert_eq!(file.read_at(&mut buf, 100).unwrap(), 0);
        assert_eq!(file.read_at(&mut [], 3).unwrap(), 0);

        // Reading goes on from where the file is.
        (&*file).seek(SeekFrom::Start(2)).unwrap();
        assert_eq!(file.read_at(&mut buf[..1], 4).unwrap(), 1);
        assert_eq!((&*file).read(&mut buf[..2]).unwrap(), 2);
        assert_eq!(&buf[..2], env.either(b"ll", b" w"));
    }

    // Which a file only open to write to can't do.
    let write = OpenOptions::new().write(true).clone();
    let file = env.fs.open_with(&path, &write).unwrap();
    let error = file.read_at(&mut [0; 1], 0).unwrap_err();

    // Unix has no kind for a file that is not open for reading.
    if env.windows {
        assert_eq!(error.kind(), PermissionDenied);
    }
}

/// What is written is read from anywhere, and what is not read yet is read
/// from below.
fn reading_at_what_is_written(env: &Env) {
    env.write("a", "hello");
    let read_write = OpenOptions::new().read(true).write(true).clone();
    let file = env.fs.open_with(env.path("a"), &read_write).unwrap();
    let mut buf = [0; 5];
    assert_eq!(file.read_at(&mut buf[..3], 2).unwrap(), 3);
    assert_eq!(&buf[..3], b"llo");

    (&file).rewind().unwrap();
    (&file).write_all(b"J").unwrap();
    assert_eq!(file.read_at(&mut buf, 0).unwrap(), 5);
    assert_eq!(&buf, b"Jello");
    file.set_len(2).unwrap();
    assert_eq!(file.read_at(&mut buf, 0).unwrap(), 2);
    assert_eq!(file.read_at(&mut buf, 2).unwrap(), 0);
}

/// Threads that share a file read each part of it once, since each read moves
/// where the next one happens in the same step.
fn reading_from_threads(env: &Env) {
    env.write("a", "0123456789abcdef");
    let file = Arc::new(env.fs.open(env.path("a")).unwrap());

    let threads = (0..2).map(|_| {
        let file = Arc::clone(&file);

        std::thread::spawn(move || {
            let mut read = Vec::new();
            let mut buf = [0; 1];

            while (&*file).read(&mut buf).unwrap() == 1 {
                read.extend_from_slice(&buf);
            }

            read
        })
    });

    let threads = threads.collect::<Vec<_>>();
    let mut read = Vec::new();

    for thread in threads {
        read.extend(thread.join().unwrap());
    }

    read.sort_unstable();
    assert_eq!(read, b"0123456789abcdef");
}

fn opening_to_create(env: &Env) {
    let create_new = OpenOptions::new().write(true).create_new(true).clone();
    env.write("a", "hello");
    env.mkdir("dir").unwrap();

    let error = env.fs.open_with(env.path("a"), &create_new).err().unwrap();
    assert_eq!(error.kind(), AlreadyExists);
    // Windows does not let a directory be opened to make a file where it is.
    let in_the_way = env.either(AlreadyExists, PermissionDenied);
    let error = env
        .fs
        .open_with(env.path("dir"), &create_new)
        .err()
        .unwrap();
    assert_eq!(error.kind(), in_the_way);
    let error = env.fs.create_new(env.path("dir")).err().unwrap();
    assert_eq!(error.kind(), in_the_way);
    assert_eq!(env.read("a").as_deref(), Ok("hello"));

    let mut file = env.fs.open_with(env.path("b"), &create_new).unwrap();
    file.write_all(b"new").unwrap();
    drop(file);
    assert_eq!(env.read("b").as_deref(), Ok("new"));

    // Which overrides truncating and appending.
    let options = create_new.clone().append(true).truncate(true).clone();
    let mut file = env.fs.open_with(env.path("c"), &options).unwrap();
    file.write_all(b"c").unwrap();
    drop(file);
    assert_eq!(env.read("c").as_deref(), Ok("c"));

    // Something that is there is opened as it is.
    let create = OpenOptions::new().write(true).create(true).clone();
    drop(env.fs.open_with(env.path("a"), &create).unwrap());
    assert_eq!(env.read("a").as_deref(), Ok("hello"));
    let truncate = create.clone().truncate(true).clone();
    drop(env.fs.open_with(env.path("a"), &truncate).unwrap());
    assert_eq!(env.read("a").as_deref(), Ok(""));

    let error = env.fs.open_with(env.path("x/y"), &create).err().unwrap();
    assert_eq!(error.kind(), NotFound);
    let error = env.fs.open_with(env.path("dir"), &create).err().unwrap();
    assert_eq!(error.kind(), env.either(IsADirectory, PermissionDenied));
}

/// A link to where nothing is leads to where a file is made, unless it has to
/// be a new one.
fn creating_through_links(env: &Env) {
    let create = OpenOptions::new().write(true).create(true).clone();
    let truncate = create.clone().truncate(true).clone();
    let create_new = OpenOptions::new().write(true).create_new(true).clone();
    let open = |path: &str, options: &OpenOptions| {
        let result = env.fs.open_with(env.path(path), options);
        result.map_err(|e| e.kind())
    };

    env.mkdir("dir").unwrap();
    env.mkdir("other").unwrap();
    env.symlink("a", "link");
    env.symlink("b", "first");
    env.symlink("first", "second");
    env.symlink("../other/c", "dir/up");
    env.symlink("dir/up", "third");
    env.symlink("missing/d", "nowhere");
    env.symlink("y", "x");
    env.symlink("x", "y");

    assert_eq!(open("link", &create_new).err(), Some(AlreadyExists));
    let error = env.fs.create_new(env.path("link")).err().unwrap();
    assert_eq!(error.kind(), AlreadyExists);
    assert_eq!(env.read("a"), Err(NotFound));

    let mut file = open("link", &create).unwrap();
    file.write_all(b"one").unwrap();
    drop(file);
    assert_eq!(env.kind("link"), Ok(Kind::Symlink));
    assert_eq!(env.kind("a"), Ok(Kind::File));
    assert_eq!(env.read("a").as_deref(), Ok("one"));
    assert!(!env.executable("a"));

    // Through every link, from where each of them is.
    let mut file = open("second", &truncate).unwrap();
    file.write_all(b"two").unwrap();
    drop(file);
    assert_eq!(env.kind("first"), Ok(Kind::Symlink));
    assert_eq!(env.kind("second"), Ok(Kind::Symlink));
    assert_eq!(env.read("b").as_deref(), Ok("two"));

    env.fs.write(env.path("third"), "three").unwrap();
    assert_eq!(env.kind("dir/up"), Ok(Kind::Symlink));
    assert_eq!(env.read("other/c").as_deref(), Ok("three"));

    assert_eq!(open("nowhere", &create).err(), Some(NotFound));
    assert_eq!(env.kind("missing"), Err(NotFound));
    let looping = env.fs.open(env.path("x")).err().unwrap().kind();
    assert_eq!(open("x", &create).err(), Some(looping));
}

fn writing_whole_files(env: &Env) {
    let write = |path: &str, contents: &str| {
        let result = env.fs.write(env.path(path), contents);
        result.map_err(|e| e.kind())
    };

    env.mkdir("dir").unwrap();
    env.symlink("a", "link");
    drop(env.executable_file("run"));

    write("a", "hello world").unwrap();
    assert_eq!(env.read("a").as_deref(), Ok("hello world"));

    // Nothing is left of what was there.
    write("a", "hello").unwrap();
    assert_eq!(env.read("a").as_deref(), Ok("hello"));
    write("a", "").unwrap();
    assert_eq!(env.read("a").as_deref(), Ok(""));

    write("link", "through").unwrap();
    assert_eq!(env.kind("link"), Ok(Kind::Symlink));
    assert_eq!(env.read("a").as_deref(), Ok("through"));

    write("run", "other").unwrap();
    assert_eq!(env.read("run").as_deref(), Ok("other"));
    assert_eq!(env.executable("run"), env.executables());

    assert_eq!(write("nope/a", "x"), Err(NotFound));
    let in_the_way = env.either(IsADirectory, PermissionDenied);
    assert_eq!(write("dir", "x"), Err(in_the_way));
}

fn opening_with_invalid_options(env: &Env) {
    env.write("a", "hello");
    let new = OpenOptions::new;

    let invalid = [
        new(),
        new().create(true).clone(),
        new().read(true).truncate(true).clone(),
        new().read(true).create(true).clone(),
        new().read(true).create_new(true).clone(),
        new().append(true).truncate(true).clone(),
        new()
            .write(true)
            .append(true)
            .truncate(true)
            .create(true)
            .clone(),
    ];

    for options in &invalid {
        for path in ["a", "b"] {
            let error = env.fs.open_with(env.path(path), options).err().unwrap();
            assert_eq!(error.kind(), InvalidInput, "{options:?} {path}");
        }
    }

    assert_eq!(env.read("a").as_deref(), Ok("hello"));
    assert_eq!(env.read("b"), Err(NotFound));

    // Reading alone is the same as opening.
    let mut file = env.fs.open_with(env.path("a"), new().read(true)).unwrap();
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "hello");

    // Clearing creation and write flags leaves an ordinary read-only open.
    let mut options = new();
    options
        .read(true)
        .write(true)
        .append(true)
        .truncate(true)
        .create(true)
        .create_new(true);
    let creating = options.clone();
    options
        .write(false)
        .append(false)
        .truncate(false)
        .create(false)
        .create_new(false);
    let mut file = env.fs.open_with(env.path("a"), &options).unwrap();
    text.clear();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "hello");
    assert_eq!(
        env.fs
            .open_with(env.path("b"), &options)
            .err()
            .unwrap()
            .kind(),
        NotFound
    );
    assert_eq!(
        env.fs
            .open_with(env.path("a"), &creating)
            .err()
            .unwrap()
            .kind(),
        AlreadyExists
    );
}

/// Permission bits of the Unix abstraction, on every host platform.
fn modes(env: &Env) {
    let Some(fs) = env.unix() else {
        return;
    };
    let path = |path: &str| paths::unix(&env.path(path)).unwrap();
    let look = |name: &str| fs.metadata(path(name)).unwrap();
    let mode = |path: &str| look(path).permissions().mode();
    let set = |path: &str, mode: u32| env.set_mode(&env.path(path), mode);

    env.write("file", "hello");
    set("file", 0o640).unwrap();
    assert_eq!(mode("file"), 0o640);
    assert!(!look("file").executable());
    set("file", 0o750).unwrap();
    assert_eq!(mode("file"), 0o750);
    assert!(look("file").executable());
    assert_eq!(env.read("file").as_deref(), Ok("hello"));

    drop(env.fs.create_new(env.path("secret")).unwrap());
    set("secret", 0o600).unwrap();
    assert_eq!(mode("secret"), 0o600);

    // Writing to a file keeps them, and opening to create gives what creating
    // does.
    let write = OpenOptions::new().write(true).truncate(true).clone();
    let mut file = env.fs.open_with(env.path("secret"), &write).unwrap();
    file.write_all(b"hidden").unwrap();
    drop(file);
    assert_eq!(mode("secret"), 0o600);
    assert_eq!(env.read("secret").as_deref(), Ok("hidden"));
    let create = OpenOptions::new().write(true).create(true).clone();
    drop(env.fs.open_with(env.path("opened"), &create).unwrap());
    drop(env.fs.create_new(env.path("created")).unwrap());
    assert_eq!(mode("opened"), mode("created"));
    drop(env.fs.create_new(env.path("program")).unwrap());
    set("program", 0o755).unwrap();
    assert!(look("program").executable());

    // A file can be created with no more than some permission bits, less the
    // umask, which leaves those of its owner. One that is there keeps its own.
    let mut private = unix::OpenOptions::new();
    private.write(true).create(true).mode(0o600);
    let mut file = fs.open_with(path("hidden"), &private).unwrap();
    file.write_all(b"hidden").unwrap();
    drop(file);
    assert_eq!(mode("hidden"), 0o600);
    assert_eq!(env.read("hidden").as_deref(), Ok("hidden"));
    drop(fs.open_with(path("file"), &private).unwrap());
    assert_eq!(mode("file"), 0o750);

    env.mkdir("dir").unwrap();
    set("dir", 0o700).unwrap();
    assert_eq!(mode("dir"), 0o700);
    env.write("dir/inside", "x");
    assert_eq!(env.read("dir/inside").as_deref(), Ok("x"));

    // What a link leads to is changed, and not the link.
    env.symlink("file", "link");
    set("link", 0o600).unwrap();
    assert_eq!(mode("file"), 0o600);
    assert_eq!(env.kind("link"), Ok(Kind::Symlink));
    env.symlink("missing", "dangling");
    assert_eq!(set("dangling", 0o600).unwrap_err().kind(), NotFound);
    assert_eq!(set("missing", 0o600).unwrap_err().kind(), NotFound);

    // Directories are made with what the filesystem gives them, and each is
    // given others on its own. Those that are there keep what they have.
    let create_dir_all = |path: &str| {
        let result = fs.create_dir_all(paths::unix(&env.path(path)).unwrap());
        result.map_err(|e| e.kind())
    };

    create_dir_all("private/deeper").unwrap();
    set("private", 0o700).unwrap();
    set("private/deeper", 0o700).unwrap();
    assert_eq!(mode("private"), 0o700);
    assert_eq!(mode("private/deeper"), 0o700);
    assert!(look("private/deeper").is_dir());
    create_dir_all("dir").unwrap();
    assert_eq!(mode("dir"), 0o700);
    assert_eq!(create_dir_all("file"), Err(AlreadyExists));

    // They go with the file, whatever it is called.
    env.fs
        .hard_link(env.path("file"), env.path("other"))
        .unwrap();
    set("other", 0o604).unwrap();
    assert_eq!(mode("file"), 0o604);
    env.rename("dir", "moved").unwrap();
    assert_eq!(mode("moved"), 0o700);
    env.fs.copy(env.path("file"), env.path("copy")).unwrap();
    assert_eq!(mode("copy"), 0o604);
    set("copy", 0o644).unwrap();
    assert_eq!(mode("file"), 0o604);
}
