//! What only [`windows::Real`] does, which is compared with what std does.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::process::Command;
use std::ptr;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

use crate::windows;
use crate::windows::filesystem::Dispatch;

fn units(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().collect()
}

/// The name and path of each entry in a directory.
type Entries = Vec<(OsString, OsString)>;

/// The names and paths in a directory, by what is read with `windows::Real`
/// and with std.
fn both(path: &Path) -> (Entries, Entries) {
    let mut ours = windows::Real::new()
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

/// Set where a test is run again by [`in_dir`].
const IN_DIR: &str = "TERRARIUM_TEST_IN_DIR";

/// Run one of the tests here again with `dir` as the current directory, in a
/// process of its own, since every other test has the one of this process.
fn in_dir(dir: &Path, test: &str) {
    let (_, module) = module_path!().split_once("::").unwrap();

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::{test}")])
        .env(IN_DIR, "1")
        .current_dir(dir)
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
}

/// Whether this is a test that [`in_dir`] runs.
fn is_in_dir() -> bool {
    std::env::var_os(IN_DIR).is_some()
}

/// Make a directory a junction to another, which only takes a path that is
/// whole.
fn junction(target: &Path, path: &Path) {
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;

    std::fs::create_dir(path).unwrap();
    let dir = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .unwrap();

    let target = r"\??\"
        .encode_utf16()
        .chain(units(target))
        .collect::<Vec<_>>();
    let len = u16::try_from(target.len() * 2).unwrap();

    // Where the name that is followed is and how long it is, and the same for
    // the one that is shown, which is empty. Both are ended.
    let mut data = Vec::new();
    data.extend(IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    data.extend(
        [len + 12, 0, 0, len, len + 2, 0]
            .map(u16::to_le_bytes)
            .concat(),
    );
    data.extend(
        target
            .iter()
            .chain(&[0, 0])
            .flat_map(|unit| unit.to_le_bytes()),
    );

    let mut written = 0;

    // SAFETY: The handle is open, and what is read has the size given.
    let set = unsafe {
        DeviceIoControl(
            dir.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            data.as_ptr().cast(),
            u32::try_from(data.len()).unwrap(),
            ptr::null_mut(),
            0,
            &raw mut written,
            ptr::null_mut(),
        )
    };

    assert_ne!(set, 0, "{}", io::Error::last_os_error());
}

/// Links to directories are removed rather than what they lead to, also where
/// it is the path that is given, while a file is not removed.
#[test]
fn remove_dir_all_does_not_follow_links() {
    let fs = windows::Real::new();
    let dir = tempfile::tempdir().unwrap();
    let kept = dir.path().join("kept");
    let file = kept.join("file");
    std::fs::create_dir(&kept).unwrap();
    std::fs::write(&file, b"").unwrap();

    let tree = dir.path().join("tree");
    std::fs::create_dir_all(tree.join(r"sub\empty")).unwrap();
    std::fs::write(tree.join(r"sub\file"), b"").unwrap();
    junction(&kept, &tree.join("junction"));
    fs.symlink(units(&kept), units(&tree.join("link"))).unwrap();
    fs.symlink(units(&file), units(&tree.join(r"sub\link")))
        .unwrap();
    assert!(tree.join(r"junction\file").exists());

    let mut readonly = std::fs::metadata(tree.join(r"sub\file"))
        .unwrap()
        .permissions();
    readonly.set_readonly(true);
    std::fs::set_permissions(tree.join(r"sub\file"), readonly).unwrap();

    fs.remove_dir_all(units(&tree)).unwrap();
    assert!(tree.symlink_metadata().is_err());
    assert!(file.exists());

    let link = dir.path().join("link");
    junction(&kept, &link);
    fs.remove_dir_all(units(&link)).unwrap();
    assert!(link.symlink_metadata().is_err());
    fs.symlink(units(&kept), units(&link)).unwrap();
    fs.remove_dir_all(units(&link)).unwrap();
    assert!(link.symlink_metadata().is_err());

    let error = fs.remove_dir_all(units(&file)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotADirectory);
    assert!(file.exists());

    let error = fs.remove_dir_all(units(&link)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}

/// A drive on its own is the current directory on it, so that is what is
/// emptied, and not the root of the drive. It can't be removed itself, since
/// it is what the process is in.
#[test]
fn remove_dir_all_of_a_drive() {
    if !is_in_dir() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir_all(work.join("sub")).unwrap();
        std::fs::write(work.join(r"sub\terrarium"), b"").unwrap();
        std::fs::write(work.join("terrarium"), b"").unwrap();
        std::fs::write(dir.path().join("terrarium"), b"").unwrap();

        in_dir(&work, "remove_dir_all_of_a_drive");
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
        assert!(dir.path().join("terrarium").exists());
        return;
    }

    let current = std::env::current_dir().unwrap();
    let drive = match units(&current).as_slice() {
        [letter, colon, ..] if *colon == u16::from(b':') => [*letter, *colon],
        _ => return,
    };

    // Nothing is removed unless it is certain that it is from here.
    let whole = Path::new(&OsString::from_wide(&drive))
        .canonicalize()
        .unwrap();
    assert_eq!(whole, current.canonicalize().unwrap());
    assert!(whole.ends_with("work"));

    windows::Real::new().remove_dir_all(drive).unwrap_err();
}

/// A path that is short but relative is long once it is made whole, if the
/// current directory is long enough.
#[test]
fn relative_paths_that_are_long_once_whole() {
    if !is_in_dir() {
        let dir = tempfile::tempdir().unwrap();
        // Which a current directory can still be.
        let len = 200usize.checked_sub(units(dir.path()).len() + 1).unwrap();
        let work = dir.path().join("w".repeat(len));
        std::fs::create_dir(&work).unwrap();
        assert_eq!(units(&work).len(), 200);

        in_dir(&work, "relative_paths_that_are_long_once_whole");
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
        return;
    }

    let fs = windows::Real::new();
    let current = std::env::current_dir().unwrap();
    let drive = units(&current)[..2].to_vec();
    let name = "n".repeat(100);

    // From the current directory, and from that of its drive.
    for start in [Vec::new(), drive] {
        let at = |rest: &str| {
            let mut path = start.clone();
            path.extend(name.encode_utf16().chain(rest.encode_utf16()));
            path
        };

        let there = |rest: &str| current.join(format!("{name}{rest}")).exists();

        fs.create_dir_with(at(""), &windows::DirBuilder::new())
            .unwrap();
        assert!(there(""));
        fs.create_dir_all(at(r"\sub\sub")).unwrap();
        assert!(there(r"\sub\sub"));

        let mut file = fs.create_new(at(r"\file")).unwrap();
        file.write_all(b"hello").unwrap();
        drop(file);
        assert!(there(r"\file"));

        let mut data = Vec::new();
        fs.open(at(r"\file"))
            .unwrap()
            .read_to_end(&mut data)
            .unwrap();
        assert_eq!(data, b"hello");
        assert_eq!(fs.metadata(at(r"\file")).unwrap().len(), 5);
        assert_eq!(
            fs.file_name(at(r"\file")).unwrap(),
            units(Path::new("file"))
        );

        let mut names = fs
            .read_dir(at(""))
            .unwrap()
            .map(|entry| OsString::from_wide(entry.unwrap().file_name()))
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["file", "sub"]);

        fs.copy(at(r"\file"), at(r"\copy")).unwrap();
        fs.rename(at(r"\copy"), at(r"\moved")).unwrap();
        assert!(there(r"\moved") && !there(r"\copy"));
        fs.symlink(units(Path::new("sub")), at(r"\link")).unwrap();
        assert!(fs.is_symlink_dir(at(r"\link")).unwrap());

        fs.remove_file(at(r"\file")).unwrap();
        assert!(!there(r"\file"));
        fs.remove_dir(at(r"\sub\sub")).unwrap();
        assert!(!there(r"\sub\sub"));
        fs.remove_dir_all(at("")).unwrap();
        assert!(!there(""));
    }
}

/// A path that starts with `\\?\` is taken as it is, but going up in what a
/// link there leads to still goes up.
#[test]
fn links_at_canonical_paths_have_the_type_of_what_they_lead_to() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    assert!(units(&root).starts_with(&units(Path::new(r"\\?\"))));

    std::fs::create_dir_all(root.join(r"dir\sub")).unwrap();
    std::fs::create_dir(root.join("links")).unwrap();
    std::fs::write(root.join("file"), b"hello").unwrap();

    let fs = windows::Real::new();

    for (n, (target, is_dir)) in [
        (r"..\dir", true),
        (r"..\dir\sub", true),
        ("..", true),
        (r"..\file", false),
        (r"..\missing", false),
    ]
    .into_iter()
    .enumerate()
    {
        let link = root.join("links").join(format!("link{n}"));
        fs.symlink(units(Path::new(target)), units(&link)).unwrap();
        assert_eq!(fs.is_symlink_dir(units(&link)).unwrap(), is_dir, "{target}");

        if is_dir {
            assert!(std::fs::read_dir(&link).is_ok(), "{target}");
        }
    }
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

/// The current directory of each drive is what std takes it to be, which is the
/// root of one that has none, or is not there.
#[test]
fn current_directories_of_drives() {
    for drive in b'A'..=b'Z' {
        let current = Dispatch::current_dir_of(&windows::Real::new(), drive).unwrap();
        let std = std::path::absolute(format!("{}:", char::from(drive))).unwrap();
        assert_eq!(current.as_wide(), units(&std));
    }
}

#[test]
fn read_dir_of_nothing_is_not_found() {
    let ours = windows::Real::new().read_dir([]).unwrap_err();
    let std = std::fs::read_dir("").unwrap_err();
    assert_eq!(ours.kind(), std.kind());
    assert_eq!(ours.raw_os_error(), std.raw_os_error());
}

/// What is in memory fails with the very error that Windows has for reading or
/// writing what is locked, which has no kind to compare.
#[test]
fn locked_errors_in_memory() {
    let locked = Some(33);

    for (shared, expected) in [(false, [locked; 4]), (true, [None, locked, locked, None])] {
        let dir = tempfile::tempdir().unwrap();
        let real = locked_errors(&windows::Real::new().into(), &units(dir.path()), shared);

        let fs = windows::Memory::new_ntfs();
        let root = units(Path::new(r"C:\dir"));
        fs.create_dir_all(&root).unwrap();
        let memory = locked_errors(&fs.into(), &root, shared);

        assert_eq!(memory, real);
        assert_eq!(real, expected);
    }
}

/// What reading, writing, appending to and copying a file fail with, if they do,
/// while a lock on it is held, which can be `shared`.
fn locked_errors(fs: &windows::Filesystem, root: &[u16], shared: bool) -> [Option<i32>; 4] {
    let path = |name: &str| {
        let mut path = root.to_vec();
        path.push(u16::from(b'\\'));
        path.extend(name.encode_utf16());
        path
    };

    let raw = |result: io::Result<usize>| result.err().map(|e| e.raw_os_error().unwrap());
    let write = windows::OpenOptions::new().write(true).clone();
    let append = windows::OpenOptions::new().append(true).clone();

    let mut file = fs.create_new(path("file")).unwrap();
    file.write_all(b"hello").unwrap();
    drop(file);

    let _lock = match shared {
        true => fs.lock_shared(path("file")).unwrap(),
        false => fs.lock(path("file")).unwrap(),
    };
    let mut writer = fs.open_with(path("file"), &write).unwrap();
    let mut appender = fs.open_with(path("file"), &append).unwrap();

    [
        raw(fs.open(path("file")).unwrap().read(&mut [0; 5])),
        raw(writer.write(b"x")),
        raw(appender.write(b"x")),
        raw(fs.copy(path("file"), path("copy")).map(|()| 0)),
    ]
}

/// A file with other names is written to where it is, for which one that can
/// only be read is made one that can be written to, but only for as long as it
/// takes. One that something else keeps from being written to is left as it was.
#[test]
fn staged_writes_to_linked() {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_READONLY: u32 = 1;
    const FILE_SHARE_READ: u32 = 1;

    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::write(&a, b"hello").unwrap();
    std::fs::hard_link(&a, &b).unwrap();
    let id = windows::Real::new().metadata(units(&a)).unwrap().id();

    let staged = windows::Staged::new(windows::Real::new());
    let append = |data: &[u8]| {
        let options = windows::OpenOptions::new().append(true).clone();
        let mut file = staged.open_with(units(&a), &options).unwrap();
        file.write_all(data).unwrap();
    };

    append(b"!");
    staged.apply().unwrap();
    assert_eq!(std::fs::read(&b).unwrap(), b"hello!");

    let mut permissions = std::fs::metadata(&a).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&a, permissions).unwrap();
    let attributes = std::fs::metadata(&a).unwrap().file_attributes();
    assert_ne!(attributes & FILE_ATTRIBUTE_READONLY, 0);

    append(b"?");
    staged.apply().unwrap();
    assert_eq!(std::fs::read(&b).unwrap(), b"hello!?");
    assert_eq!(std::fs::metadata(&b).unwrap().file_attributes(), attributes);
    assert_eq!(windows::Real::new().metadata(units(&b)).unwrap().id(), id);

    // Which only lets others read it for as long as it is open.
    let open = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&b)
        .unwrap();
    append(b".");
    let error = staged.apply().unwrap_err();
    assert_eq!(error.operation.name(), "write");
    assert!(matches!(error.reason, crate::Reason::Failed(..)));
    drop(open);
    assert_eq!(std::fs::read(&a).unwrap(), b"hello!?");
    assert_eq!(std::fs::metadata(&a).unwrap().file_attributes(), attributes);

    // So that it can be removed.
    let mut permissions = std::fs::metadata(&a).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false, reason = "it is on Windows")]
    permissions.set_readonly(false);
    std::fs::set_permissions(&a, permissions).unwrap();
}

/// What is read from a directory has the attributes that std says that it has,
/// also where it is staged on, and with the types for this platform.
fn attributes_like_std(dir: &Path) {
    use std::os::windows::fs::MetadataExt as _;

    use crate::windows::{DirEntryExt as _, MetadataExt as _};

    for fs in [
        crate::Filesystem::from(crate::Real::new()),
        crate::Staged::new(crate::Real::new()).into(),
    ] {
        for entry in fs.read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let expected = std::fs::symlink_metadata(entry.path()).unwrap();
            let expected = expected.file_attributes();
            assert_eq!(entry.file_attributes().unwrap(), expected);
            assert_eq!(entry.metadata().unwrap().file_attributes(), expected);
        }
    }
}

/// Whether something can only be read is what std says that it is, also for a
/// directory and a link, which is not followed, and no other attribute is lost.
#[test]
fn permissions_like_std() {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, SetFileAttributesW,
    };

    let dir = tempfile::tempdir().unwrap();
    let (file, sub, link) = (
        dir.path().join("file"),
        dir.path().join("dir"),
        dir.path().join("link"),
    );
    std::fs::write(&file, "hello").unwrap();
    std::fs::create_dir(&sub).unwrap();
    windows::Real::new()
        .symlink(units(&file), units(&link))
        .unwrap();

    let attributes = |path: &Path| std::fs::symlink_metadata(path).unwrap().file_attributes();
    let ours = |path: &Path| {
        let metadata = windows::Real::new().symlink_metadata(units(path)).unwrap();
        assert_eq!(metadata.file_attributes(), attributes(path));
        metadata.permissions()
    };

    for path in [&file, &sub, &link] {
        let mut ended = units(path);
        ended.push(0);
        // SAFETY: The path is ended.
        assert_ne!(
            unsafe { SetFileAttributesW(ended.as_ptr(), FILE_ATTRIBUTE_HIDDEN) },
            0
        );
        let before = attributes(path);
        assert_ne!(before & FILE_ATTRIBUTE_HIDDEN, 0);

        let mut permissions = ours(path);
        assert!(!permissions.readonly());
        permissions.set_readonly(true);
        windows::Real::new()
            .set_permissions(units(path), permissions)
            .unwrap();
        assert_eq!(attributes(path), before | FILE_ATTRIBUTE_READONLY);
        assert!(ours(path).readonly());
        attributes_like_std(dir.path());

        permissions.set_readonly(false);
        windows::Real::new()
            .set_permissions(units(path), permissions)
            .unwrap();
        assert_eq!(attributes(path), before);
    }

    // What has no other attribute is left with none.
    let other = dir.path().join("other");
    std::fs::write(&other, "").unwrap();
    let mut permissions = std::fs::metadata(&other).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&other, permissions).unwrap();
    let mut permissions = ours(&other);
    assert!(permissions.readonly());
    permissions.set_readonly(false);
    windows::Real::new()
        .set_permissions(units(&other), permissions)
        .unwrap();
    assert!(!std::fs::metadata(&other).unwrap().permissions().readonly());
}

/// Replace a file that can only be read by what is staged, which has another
/// name if it is `linked`, and give whether it still can only be read.
fn staged_replaces_only_read(moved: bool, linked: bool) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (a, c) = (root.join("a"), root.join("c"));

    let set = |path: &Path, only_read| {
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_readonly(only_read);
        std::fs::set_permissions(path, permissions).unwrap();
    };

    let is_only_read = |path: &Path| std::fs::metadata(path).unwrap().permissions().readonly();

    let before = |_: &windows::Filesystem, _: &windows::Path| {
        if linked {
            std::fs::hard_link(&a, &c).unwrap();
        }

        set(&a, true);
    };

    let root = root.to_str().unwrap();
    let only_read = super::windows_open::replaces(windows::Real::new(), root, moved, before);
    assert_eq!(is_only_read(&a), only_read);

    if linked {
        let expected = if moved { "hello" } else { "hello!" };
        assert_eq!(std::fs::read_to_string(&c).unwrap(), expected);
        assert!(is_only_read(&c));
        set(&c, false);
    }

    // So that it can be removed.
    set(&a, false);
    only_read
}

/// A file that can only be read still can only be read once it is written to.
#[test]
fn staged_writes_to_only_read() {
    assert!(staged_replaces_only_read(false, false));
    assert!(staged_replaces_only_read(false, true));
}

/// What is moved over a file that can only be read is still what it was, and so
/// is another name of that file.
#[test]
fn staged_moves_over_only_read() {
    assert!(!staged_replaces_only_read(true, false));
    assert!(!staged_replaces_only_read(true, true));
}

/// A file that can only be read is not replaced while it is open, like any
/// other file.
#[test]
fn staged_leaves_open_only_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (a, b) = (root.join("a"), root.join("b"));
    std::fs::write(&a, "hello").unwrap();
    std::fs::write(&b, "other").unwrap();

    let set = |path: &Path, only_read| {
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_readonly(only_read);
        std::fs::set_permissions(path, permissions).unwrap();
    };

    set(&a, true);

    let staged = windows::Staged::new(windows::Real::new());
    staged.rename(units(&b), units(&a)).unwrap();

    let open = std::fs::File::open(&a).unwrap();
    let error = staged.apply().unwrap_err();
    assert!(matches!(error.reason, crate::Reason::Failed(..)));
    drop(open);

    assert_eq!(std::fs::read(&a).unwrap(), b"hello");
    assert_eq!(std::fs::read(&b).unwrap(), b"other");

    // So that it can be removed.
    set(&a, false);
}
