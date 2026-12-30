//! What only [`unix::Real`] does, since it calls the C library itself.

use std::io::ErrorKind::*;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;

use alloc::vec::Vec;

use crate::Kind;
use crate::unix::{self};

/// A directory to work in, and the bytes of its path.
fn root() -> (tempfile::TempDir, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().as_os_str().as_bytes().to_vec();
    (dir, path)
}

fn join(base: &[u8], name: &[u8]) -> Vec<u8> {
    let mut path = base.to_vec();
    path.push(b'/');
    path.extend_from_slice(name);
    path
}

/// What the last name of a path is called, which where case is ignored is how
/// it is stored there, whatever case it is looked up by.
#[test]
fn file_names() {
    let (_dir, root) = root();
    let fs = unix::Real::new();
    let (file, link) = (join(&root, b"ReadMe.txt"), join(&root, b"Link"));
    fs.create_new(&file).unwrap();
    fs.symlink(b"nowhere", &link).unwrap();

    assert_eq!(fs.file_name(&file).unwrap(), b"ReadMe.txt");
    assert_eq!(fs.file_name(&link).unwrap(), b"Link");
    let missing = fs.file_name(join(&root, b"missing")).unwrap_err();
    assert_eq!(missing.kind(), NotFound);
    assert_eq!(fs.file_name(b"/").unwrap_err().kind(), InvalidInput);
    let up = fs.file_name(join(&root, b"..")).unwrap_err();
    assert_eq!(up.kind(), InvalidInput);

    let other = join(&root, b"README.TXT");

    if fs.symlink_metadata(&other).is_ok() {
        assert_eq!(fs.file_name(&other).unwrap(), b"ReadMe.txt");
    }
}

#[test]
fn long_paths() {
    let (_dir, root) = root();
    let fs = unix::Real::new();

    // Longer than what is ended on the stack, which is put on the heap.
    let mut path = root.clone();

    for _ in 0..12 {
        path = join(&path, &[b'a'; 60]);
    }

    assert!(path.len() > 512);
    fs.create_dir_all(&path).unwrap();
    assert!(fs.metadata(&path).unwrap().is_dir());

    let file = join(&path, b"file");
    fs.create_new(&file).unwrap().write_all(b"hello").unwrap();

    let mut data = Vec::new();
    fs.open(&file).unwrap().read_to_end(&mut data).unwrap();
    assert_eq!(data, b"hello");

    let names = fs
        .read_dir(&path)
        .unwrap()
        .map(|entry| entry.and_then(crate::unix::read_dir::parts))
        .collect::<std::io::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(names, [(b"file"[..].into(), Kind::File)]);

    let first = join(&root, &[b'a'; 60]);
    fs.remove_dir_all(&first).unwrap();
    assert_eq!(fs.symlink_metadata(&first).unwrap_err().kind(), NotFound);
}

#[test]
fn nul_in_path() {
    let (_dir, root) = root();
    let fs = unix::Real::new();

    let short = join(&root, b"a\0b");
    assert_eq!(fs.metadata(&short).unwrap_err().kind(), InvalidInput);

    let mut long = join(&root, &[b'a'; 600]);
    long.push(0);
    assert_eq!(fs.metadata(&long).unwrap_err().kind(), InvalidInput);

    let file = join(&root, b"file");
    fs.create_new(&file).unwrap();
    assert_eq!(fs.rename(&file, &short).unwrap_err().kind(), InvalidInput);
    assert!(fs.metadata(&file).unwrap().is_file());
}

#[test]
fn create_dir_all() {
    let (_dir, root) = root();
    let fs = unix::Real::new();

    for path in [&b"a//b/"[..], b"a/b/c/", b"d/../e", b"f///"] {
        fs.create_dir_all(join(&root, path)).unwrap();
    }

    for path in [&b"a/b/c"[..], b"d", b"e", b"f"] {
        assert!(fs.metadata(join(&root, path)).unwrap().is_dir());
    }

    // Like std, which takes what leads to `g/.` to be what leads to `g`.
    let dot = fs.create_dir_all(join(&root, b"g/."));
    assert_eq!(dot.unwrap_err().kind(), NotFound);

    // A file is not a directory which is already there.
    let file = join(&root, b"file");
    fs.create_new(&file).unwrap();
    assert!(fs.create_dir_all(&file).is_err());
    assert!(fs.create_dir_all(join(&file, b"dir")).is_err());

    assert!(fs.create_dir_all(b"").is_ok());
    assert!(fs.create_dir_all(b"/").is_ok());
}

#[test]
fn read_link_grows() {
    let (_dir, root) = root();
    let fs = unix::Real::new();

    // Exactly as long as what is first read into, and longer.
    for len in [255, 256, 257, 1000] {
        let target = alloc::vec![b'x'; len];
        let link = join(&root, alloc::format!("link{len}").as_bytes());
        fs.symlink(&target, &link).unwrap();
        assert_eq!(fs.read_link(&link).unwrap().as_bytes(), target);
        assert!(fs.symlink_metadata(&link).unwrap().is_symlink());
    }
}

#[test]
fn canonicalize_and_current_dir() {
    let (_dir, root) = root();
    let fs = unix::Real::new();

    let real = fs.canonicalize(&root).unwrap().into_vec();
    fs.create_dir_all(join(&real, b"a/b")).unwrap();
    fs.symlink(b"a/b", join(&real, b"link")).unwrap();

    assert_eq!(
        fs.canonicalize(join(&root, b"link/../b/."))
            .unwrap()
            .into_vec(),
        join(&real, b"a/b")
    );

    assert_eq!(
        fs.canonicalize(join(&root, b"missing")).unwrap_err().kind(),
        NotFound
    );

    let current = fs.current_dir().unwrap().into_vec();
    assert_eq!(
        current,
        std::env::current_dir().unwrap().as_os_str().as_bytes()
    );
}

#[test]
fn read_dir_kinds() {
    let (_dir, root) = root();
    let fs = unix::Real::new();

    fs.create_dir_all(join(&root, b"dir")).unwrap();
    fs.create_new(join(&root, b"file")).unwrap();
    fs.symlink(b"dir", join(&root, b"link")).unwrap();

    let mut names = fs
        .read_dir(&root)
        .unwrap()
        .map(|entry| entry.and_then(crate::unix::read_dir::parts))
        .collect::<std::io::Result<Vec<_>>>()
        .unwrap();
    names.sort_by(|a, b| a.0.cmp(&b.0));

    assert_eq!(
        names,
        [
            (b"dir"[..].into(), Kind::Dir),
            (b"file"[..].into(), Kind::File),
            (b"link"[..].into(), Kind::Symlink),
        ]
    );

    assert_eq!(
        fs.read_dir(join(&root, b"file")).unwrap_err().kind(),
        NotADirectory
    );
    assert_eq!(
        fs.read_dir(join(&root, b"missing")).unwrap_err().kind(),
        NotFound
    );
}

#[test]
fn read_dir_streams_and_ends() {
    let (_dir, root) = root();
    let fs = unix::Real::new();

    for n in 0..100_u8 {
        fs.create_new(join(&root, &[b'a', n / 10 + b'0', n % 10 + b'0']))
            .unwrap();
    }

    let mut entries = fs.read_dir(&root).unwrap();
    let mut names = entries
        .by_ref()
        .map(|entry| entry.map(|entry| entry.file_name().to_vec()))
        .collect::<std::io::Result<Vec<_>>>()
        .unwrap();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 100);

    // The stream is closed once it has ended, so nothing made after that is
    // read.
    fs.create_new(join(&root, b"late")).unwrap();
    assert!(entries.next().is_none());
}

#[test]
fn remove_dir_all_does_not_follow_links() {
    let (_dir, root) = root();
    let fs = unix::Real::new();

    let outside = join(&root, b"outside");
    fs.create_dir_all(&outside).unwrap();
    fs.create_new(join(&outside, b"keep")).unwrap();

    let tree = join(&root, b"tree");
    fs.create_dir_all(join(&tree, b"a/b/c")).unwrap();
    fs.create_new(join(&tree, b"a/b/file")).unwrap();
    fs.symlink(&outside, join(&tree, b"a/link")).unwrap();
    fs.symlink(b"missing", join(&tree, b"dangling")).unwrap();

    // A link to a directory is removed, and not what is in it.
    let link = join(&root, b"link");
    fs.symlink(&outside, &link).unwrap();
    fs.remove_dir_all(&link).unwrap();
    assert_eq!(fs.symlink_metadata(&link).unwrap_err().kind(), NotFound);

    fs.remove_dir_all(&tree).unwrap();
    assert_eq!(fs.symlink_metadata(&tree).unwrap_err().kind(), NotFound);
    assert!(fs.metadata(join(&outside, b"keep")).unwrap().is_file());

    let file = join(&outside, b"keep");
    assert_eq!(fs.remove_dir_all(&file).unwrap_err().kind(), NotADirectory);
    assert_eq!(fs.remove_dir_all(&tree).unwrap_err().kind(), NotFound);
}

/// The umask of this process, which can only be read without also setting it
/// in some places.
#[cfg(target_os = "linux")]
fn umask() -> u32 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let umask = status
        .lines()
        .find_map(|l| l.strip_prefix("Umask:"))
        .unwrap();
    u32::from_str_radix(umask.trim(), 8).unwrap()
}

#[test]
#[cfg(target_os = "linux")]
fn created_modes_are_less_the_umask() {
    use crate::unix::OpenOptions;

    let (_dir, root) = root();
    let fs = unix::Real::new();

    let paths = [b"a", b"b", b"c", b"d"].map(|name| join(&root, name));
    let [create, open_with, create_new, executable] = &paths;

    fs.create_new(create).unwrap();
    fs.open_with(open_with, OpenOptions::new().write(true).create(true))
        .unwrap();
    fs.open_with(create_new, OpenOptions::new().write(true).create_new(true))
        .unwrap();
    fs.create_new(executable).unwrap();
    fs.set_permissions(executable, unix::Permissions::from_mode(0o755))
        .unwrap();

    let umask = umask();

    for path in [create, open_with, create_new] {
        assert_eq!(
            fs.metadata(path).unwrap().permissions().mode(),
            0o666 & !umask
        );
    }

    assert_eq!(fs.metadata(executable).unwrap().permissions().mode(), 0o755);
}

/// Applying what is staged creates files with no more than the permission bits
/// that were shown, less the umask, and then gives those that were given
/// permission bits what they were given, whatever the umask is.
#[test]
#[cfg(all(target_os = "linux", feature = "staged"))]
fn staged_modes_are_not_widened() {
    use crate::unix;

    let (_dir, root) = root();
    let base = unix::Real::new();
    let replaced = join(&root, b"replaced");
    let executable = join(&root, b"executable");
    base.create_new(&replaced).unwrap();
    base.set_permissions(&replaced, unix::Permissions::from_mode(0o644))
        .unwrap();

    let staged = unix::Staged::new(base);
    staged.remove_file(&replaced).unwrap();
    staged.create_new(&replaced).unwrap();
    staged.create_new(&executable).unwrap();
    staged
        .set_permissions(&executable, unix::Permissions::from_mode(0o755))
        .unwrap();
    staged.apply().unwrap();

    let umask = umask();
    assert_eq!(
        base.metadata(&replaced).unwrap().permissions().mode(),
        0o644 & !umask
    );
    assert_eq!(
        base.metadata(&executable).unwrap().permissions().mode(),
        0o755
    );
}

/// What std says about a file is what is said about it here, which has what kind
/// of thing it is in the bits, and what is set is what std has.
#[test]
fn permissions_like_std() {
    use std::fs::Permissions as StdPermissions;
    use std::os::unix::fs::MetadataExt;

    let (_dir, root) = root();
    let fs = unix::Real::new();
    let (file, dir, link) = (
        join(&root, b"file"),
        join(&root, b"dir"),
        join(&root, b"link"),
    );

    fs.create_new(&file).unwrap();
    fs.create_dir_all(&dir).unwrap();
    fs.symlink(b"file", &link).unwrap();

    let std_path = |path: &[u8]| std::path::PathBuf::from(std::ffi::OsStr::from_bytes(path));

    for path in [&file, &dir, &link] {
        let ours = fs.symlink_metadata(path).unwrap();
        let std = std::fs::symlink_metadata(std_path(path)).unwrap();
        assert_eq!(ours.mode(), std.mode());
        assert_eq!(ours.permissions().mode(), std.mode() & 0o7777);
        assert_eq!(ours.permissions().readonly(), std.permissions().readonly());
    }

    for (path, mode) in [(&file, 0o440), (&dir, 0o1750), (&file, 0o4755)] {
        // What kind of thing it is said to be is not among what is set.
        let permissions = unix::Permissions::from_mode(0o100_000 | mode);
        fs.set_permissions(path, permissions).unwrap();
        let std = std::fs::metadata(std_path(path)).unwrap();
        assert_eq!(std.mode() & 0o7777, mode);
        assert_eq!(fs.metadata(path).unwrap().permissions(), permissions);
    }

    // A link is followed, as it is by std.
    fs.set_permissions(&link, unix::Permissions::from_mode(0o600))
        .unwrap();
    assert_eq!(fs.metadata(&file).unwrap().permissions().mode(), 0o600);

    let mut permissions = StdPermissions::from_mode(0o644);
    let mut ours = unix::Permissions::from_mode(0o644);

    for readonly in [true, false] {
        permissions.set_readonly(readonly);
        ours.set_readonly(readonly);
        assert_eq!(ours.mode(), permissions.mode() & 0o7777);
    }
}

#[test]
fn copy() {
    let (_dir, root) = root();
    let fs = unix::Real::new();

    let from = join(&root, b"from");
    fs.create_new(&from)
        .unwrap()
        .write_all(&[7; 100_000])
        .unwrap();
    fs.set_permissions(&from, unix::Permissions::from_mode(0o755))
        .unwrap();

    let to = join(&root, b"to");
    fs.copy(&from, &to).unwrap();

    let mut data = Vec::new();
    fs.open(&to).unwrap().read_to_end(&mut data).unwrap();
    assert_eq!(data, [7; 100_000]);
    assert!(fs.metadata(&to).unwrap().executable());

    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(&to));
    let from_path = std::path::Path::new(std::ffi::OsStr::from_bytes(&from));
    assert_eq!(
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
        std::fs::metadata(from_path).unwrap().permissions().mode() & 0o777,
    );

    // Not over what is there, and not through a link to where nothing is.
    assert_eq!(fs.copy(&from, &to).unwrap_err().kind(), AlreadyExists);

    let dangling = join(&root, b"dangling");
    fs.symlink(b"nowhere", &dangling).unwrap();
    assert_eq!(fs.copy(&from, &dangling).unwrap_err().kind(), AlreadyExists);
    assert_eq!(
        fs.metadata(join(&root, b"nowhere")).unwrap_err().kind(),
        NotFound
    );

    let dir = join(&root, b"dir");
    fs.create_dir_all(&dir).unwrap();
    let other = join(&root, b"other");
    assert_eq!(fs.copy(&dir, &other).unwrap_err().kind(), IsADirectory);
    assert_eq!(fs.metadata(&other).unwrap_err().kind(), NotFound);
}

#[test]
fn exchange() {
    let (_dir, root) = root();
    let fs = unix::Real::new();

    let a = join(&root, b"a");
    let b = join(&root, b"b");
    fs.create_dir_all(&a).unwrap();
    fs.create_new(&b).unwrap();

    match fs.exchange(&a, &b) {
        Ok(()) => {
            assert!(fs.metadata(&a).unwrap().is_file());
            assert!(fs.metadata(&b).unwrap().is_dir());
        }
        Err(e) => assert_eq!(e.kind(), Unsupported),
    }
}

/// How many names and blocks something has is what std says, whichever way it is
/// looked at.
#[test]
fn names_and_blocks() {
    use std::os::unix::fs::MetadataExt;

    let (dir, root) = root();
    let fs = unix::Real::new();
    let path = join(&root, b"file");
    let mut file = fs.create_new(&path).unwrap();
    file.write_all(&[1; 10_000]).unwrap();
    // Where it is on the disk can be decided first when it is written there.
    file.sync_all().unwrap();
    fs.hard_link(&path, join(&root, b"hard")).unwrap();
    fs.symlink(b"file", join(&root, b"link")).unwrap();

    for name in ["file", "hard", "link", ""] {
        let expected = std::fs::symlink_metadata(dir.path().join(name)).unwrap();
        let found = fs.symlink_metadata(join(&root, name.as_bytes())).unwrap();
        assert_eq!(found.nlink(), expected.nlink(), "{name}");
        assert_eq!(found.blocks(), expected.blocks(), "{name}");
    }

    let expected = std::fs::metadata(dir.path().join("file")).unwrap();
    let found = crate::file::stat(&file).unwrap();
    assert_eq!(found.nlink, Some(2));
    assert_eq!(found.blocks, Some(expected.blocks()));
    assert!(expected.blocks() > 0);
}

#[test]
fn locks() {
    let (_dir, root) = root();
    let fs = unix::Real::new();
    let path = join(&root, b"lock");

    let lock = fs.lock(&path).unwrap();
    assert!(fs.try_lock(&path).unwrap().is_none());
    drop(lock);

    let lock = fs.try_lock(&path).unwrap();
    assert!(lock.is_some());
    assert!(fs.try_lock(&path).unwrap().is_none());
}

/// Both kinds are what `flock` takes on the file itself, so they are kept out by
/// what others hold that way and keep it out, and the file can be written by its
/// path in the meantime.
#[test]
fn locks_like_flock() {
    use std::fs::TryLockError;

    let (dir, root) = root();
    let fs = unix::Real::new();
    let path = join(&root, b"lock");
    let shared = fs.lock_shared(&path).unwrap();
    let other = std::fs::File::open(dir.path().join("lock")).unwrap();

    other.try_lock_shared().unwrap();
    assert!(fs.try_lock(&path).unwrap().is_none());
    assert!(fs.try_lock_shared(&path).unwrap().is_some());
    std::fs::write(dir.path().join("lock"), b"shared").unwrap();
    assert_eq!(std::fs::read(dir.path().join("lock")).unwrap(), b"shared");

    other.unlock().unwrap();
    assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
    drop(shared);

    // What starts a process has the lock open in it for a moment.
    other.lock().unwrap();
    assert!(fs.try_lock(&path).unwrap().is_none());
    assert!(fs.try_lock_shared(&path).unwrap().is_none());
    other.unlock().unwrap();

    let _alone = fs.lock(&path).unwrap();
    assert!(matches!(
        other.try_lock_shared(),
        Err(TryLockError::WouldBlock)
    ));
    std::fs::write(dir.path().join("lock"), b"alone").unwrap();
    assert_eq!(std::fs::read(dir.path().join("lock")).unwrap(), b"alone");
}

/// What only Unix has is told apart as a directory is read, both where paths
/// are bytes and where they are paths.
#[test]
fn special_file_types() {
    use std::os::unix::net::UnixListener;
    use std::path::Path;

    use crate::Real;
    use crate::unix::FileTypeExt;

    let (dir, root) = root();
    let fs = unix::Real::new();

    let fifo = std::ffi::CString::new(join(&root, b"fifo")).unwrap();
    // SAFETY: The path is ended.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let _listener = UnixListener::bind(dir.path().join("socket")).unwrap();
    fs.create_new(join(&root, b"file")).unwrap();

    let mut types = fs
        .read_dir(&root)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name().to_vec(), entry.file_type().unwrap())
        })
        .collect::<Vec<_>>();
    types.sort_by(|a, b| a.0.cmp(&b.0));

    let [(_, fifo), (_, file), (_, socket)] = &types[..] else {
        panic!("{types:?}");
    };

    assert!(file.is_file() && !file.is_fifo() && !file.is_socket());
    assert!(fifo.is_fifo() && !fifo.is_file() && !fifo.is_socket());
    assert!(socket.is_socket() && !socket.is_file() && !socket.is_fifo());
    assert!(![file, fifo, socket].iter().any(|t| t.is_block_device()));

    // Metadata says the same, also of what is staged on top.
    let staged = unix::Staged::new(fs);
    let staged = unix::Filesystem::from(staged);

    for (name, file_type) in &types {
        let path = join(&root, name);
        assert_eq!(fs.metadata(&path).unwrap().file_type(), *file_type);
        assert_eq!(staged.metadata(&path).unwrap().file_type(), *file_type);
    }

    for entry in staged.read_dir(&root).unwrap() {
        let entry = entry.unwrap();
        let looked = entry.metadata().unwrap().file_type();
        assert_eq!(entry.file_type().unwrap(), looked);
    }

    // The same is said through what is native, by what std has.
    let file_type = |name: &str| {
        Real::new()
            .read_dir(dir.path())
            .unwrap()
            .map(Result::unwrap)
            .find(|entry| entry.file_name() == name)
            .unwrap()
            .file_type()
            .unwrap()
    };

    assert!(file_type("fifo").is_fifo());
    assert!(file_type("socket").is_socket());
    assert!(!file_type("file").is_char_device());

    let null = Real::new()
        .read_dir(Path::new("/dev"))
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.file_name() == "null")
        .unwrap();
    assert!(null.file_type().unwrap().is_char_device());
}

#[test]
fn room() {
    let (_dir, root) = root();
    let fs = unix::Real::new();
    let (file, link) = (join(&root, b"file"), join(&root, b"link"));
    fs.create_new(&file).unwrap();
    fs.symlink(b"missing", &link).unwrap();

    let of_dir = fs.statvfs(&root).unwrap();
    assert!(of_dir.fragment_size() > 0);
    assert!(of_dir.blocks_free() <= of_dir.blocks());

    let of_file = fs.statvfs(&file).unwrap();
    assert_eq!(of_file.fragment_size(), of_dir.fragment_size());

    assert_eq!(
        fs.statvfs(join(&root, b"missing")).unwrap_err().kind(),
        NotFound
    );
    // Which is followed.
    assert_eq!(fs.statvfs(&link).unwrap_err().kind(), NotFound);
}

#[test]
#[cfg(target_os = "linux")]
fn types_of_filesystems() {
    let (_dir, root) = root();
    let fs = unix::Real::new();
    let (file, link) = (join(&root, b"file"), join(&root, b"link"));
    fs.create_new(&file).unwrap();
    fs.symlink(b"/proc", &link).unwrap();

    let of_dir = fs.statfs(&root).unwrap();
    assert_eq!(fs.statfs(&file).unwrap(), of_dir);
    // Every one of them fits, unless it was taken to be negative.
    assert!(u32::try_from(of_dir.fs_type()).is_ok());
    assert_eq!(fs.statfs(&link).unwrap().fs_type(), 0x9fa0);

    let missing = fs.statfs(join(&root, b"missing")).unwrap_err();
    assert_eq!(missing.kind(), NotFound);
}

/// Whether there is a quota is up to where this runs, but looking for one says
/// the same about anything on the same filesystem, without waiting for what
/// writes to a FIFO.
#[test]
#[cfg(target_os = "linux")]
fn quotas() {
    let (_dir, root) = root();
    let fs = unix::Real::new();
    let (file, fifo) = (join(&root, b"file"), join(&root, b"fifo"));
    fs.create_new(&file).unwrap();
    let path = std::ffi::CString::new(fifo.clone()).unwrap();
    // SAFETY: The path is a C string.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);

    // SAFETY: There is nothing that it needs.
    let uid = unsafe { libc::getuid() };
    let limits = |path: &[u8]| {
        fs.user_quota(path, uid)
            .map(|quota| (quota.hard_limit(), quota.soft_limit()))
            .map_err(|error| error.raw_os_error().unwrap())
    };

    assert_eq!(limits(&file), limits(&root));
    assert_eq!(limits(&fifo), limits(&root));

    let missing = fs.user_quota(join(&root, b"missing"), uid).unwrap_err();
    assert_eq!(missing.kind(), NotFound);
}

#[test]
#[cfg(not(target_os = "linux"))]
fn only_on_linux() {
    let fs = unix::Real::new();
    assert_eq!(fs.statfs(b"/").unwrap_err().kind(), Unsupported);
    assert_eq!(fs.user_quota(b"/", 0).unwrap_err().kind(), Unsupported);
}
