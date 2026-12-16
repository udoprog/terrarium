use super::*;

#[test]
fn waits_for_lock() {
    let fs = MemoryFs::new();
    let path = Path::new("/lock");
    let lock = fs.lock(path).unwrap();

    std::thread::scope(|scope| {
        let other = scope.spawn(|| drop(fs.lock(path).unwrap()));
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!other.is_finished());
        drop(lock);
    });
}

#[test]
fn basic() {
    let fs = MemoryFs::new();
    fs.put("/a", b"a").unwrap();
    fs.basic(true);

    let error = fs.hard_link(Path::new("/a"), Path::new("/b")).unwrap_err();
    assert_eq!(error.kind(), Unsupported);
    fs.copy(Path::new("/a"), Path::new("/b")).unwrap();
    assert_eq!(fs.list("/"), [Path::new("/a"), Path::new("/b")]);

    let error = fs.exchange(Path::new("/a"), Path::new("/b")).unwrap_err();
    assert_eq!(error.kind(), Unsupported);
}

#[test]
fn fails() {
    let fs = MemoryFs::new();
    fs.put("/a", b"a").unwrap();
    _ = fs.fail(1, 1);
    fs.rename(Path::new("/a"), Path::new("/b")).unwrap();

    let error = fs.remove_file(Path::new("/b")).unwrap_err();
    assert_eq!(error.kind(), StorageFull);
    assert_eq!(fs.list("/"), [Path::new("/b")]);

    fs.remove_file(Path::new("/b")).unwrap();
}

#[test]
fn clock_moves_forward() {
    let fs = MemoryFs::new();
    fs.put("/a", b"a").unwrap();
    fs.put("/b", b"b").unwrap();

    let a = fs.metadata(Path::new("/a")).unwrap().changed;
    let b = fs.metadata(Path::new("/b")).unwrap().changed;
    assert!(b > a);
}

#[test]
fn case_sensitivity_is_configurable() {
    let fs = MemoryFs::new();
    fs.case_sensitive(false);
    fs.put("/File", b"hello").unwrap();

    assert_eq!(
        (&fs as &dyn Filesystem).read(Path::new("/file")).unwrap(),
        b"hello"
    );
    assert_eq!(
        fs.create(Path::new("/FILE"), false).err().unwrap().kind(),
        AlreadyExists
    );
    assert_eq!(fs.list("/"), [Path::new("/File")]);

    fs.case_sensitive(true);
    fs.put("/file", b"different").unwrap();
    assert_eq!(
        (&fs as &dyn Filesystem).read(Path::new("/File")).unwrap(),
        b"hello"
    );
    assert_eq!(
        (&fs as &dyn Filesystem).read(Path::new("/file")).unwrap(),
        b"different"
    );
}

#[test]
fn current_dir_resolves_relative_paths() {
    let fs = MemoryFs::new();
    fs.create_dir_all(Path::new("/work")).unwrap();
    fs.set_current_dir(Path::new("/work")).unwrap();
    fs.put("file", b"hello").unwrap();

    assert_eq!(fs.current_dir().unwrap(), Path::new("/work"));
    assert_eq!(
        (&fs as &dyn Filesystem).read(Path::new("file")).unwrap(),
        b"hello"
    );
    assert_eq!(fs.metadata(Path::new("/work/file")).unwrap().size, 5);
    assert_eq!(
        fs.set_current_dir(Path::new("file")).unwrap_err().kind(),
        std::io::ErrorKind::NotADirectory
    );
}

/// Only `C` is there to begin with, and other drives have to be added.
#[test]
fn supports_multiple_drives() {
    let fs = MemoryFs::new();
    let read = |path: &Path| (&fs as &dyn Filesystem).read(path);

    assert_eq!(
        fs.select_drive(b'D').unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        fs.add_drive(b'1').unwrap_err().kind(),
        ErrorKind::InvalidInput
    );

    fs.put("/file", b"c").unwrap();
    fs.add_drive(b'd').unwrap();
    fs.select_drive(b'D').unwrap();
    assert!(read(Path::new("/file")).is_err());
    fs.put("/file", b"d").unwrap();
    let d = fs.current_dir().unwrap();
    fs.select_drive(b'c').unwrap();
    let c = fs.current_dir().unwrap();
    assert_eq!(read(Path::new("/file")).unwrap(), b"c");

    // Where paths can't have a prefix, nothing else can be named.
    if c == d {
        let error = fs.add_root(r"\\server\share\").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        return;
    }

    // Where they can, they go by it whichever one is selected, and going to a
    // directory on another one selects that.
    assert_eq!(read(&d.join("file")).unwrap(), b"d");
    assert_eq!(read(&c.join("file")).unwrap(), b"c");
    assert_eq!(read(Path::new(r"\\?\d:\file")).unwrap(), b"d");
    assert_eq!(read(Path::new(r"\\.\D:\file")).unwrap(), b"d");

    (&fs as &dyn Filesystem)
        .create_dir_all(&d.join("dir"))
        .unwrap();
    fs.set_current_dir(&d.join("dir")).unwrap();
    assert_eq!(read(Path::new("/file")).unwrap(), b"d");
}

/// Every prefix that a path can have names something, which has to be added
/// before it can be used.
#[test]
fn supports_every_prefix() {
    let fs = MemoryFs::new();
    let read = |path: &str| (&fs as &dyn Filesystem).read(Path::new(path));

    // Where paths can't have a prefix, these are just names.
    if fs.add_root(r"\\server\share\").is_err() {
        return;
    }

    assert!(read(r"\\.\Volume{1}\file").is_err());
    fs.add_root(r"\\?\Volume{1}").unwrap();

    fs.put(r"\\server\share\file", b"share").unwrap();
    fs.put(r"\\.\Volume{1}\file", b"volume").unwrap();

    for path in [r"\\server\share\file", r"\\?\UNC\SERVER\Share\file"] {
        assert_eq!(read(path).unwrap(), b"share");
    }

    for path in [r"\\.\Volume{1}\file", r"\\?\volume{1}\file"] {
        assert_eq!(read(path).unwrap(), b"volume");
    }

    // A directory on one of them is like one on any other.
    let dir = Path::new(r"\\server\share\dir");
    (&fs as &dyn Filesystem).create_dir_all(dir).unwrap();
    fs.set_current_dir(dir).unwrap();
    assert_eq!(read("/file").unwrap(), b"share");
    assert_eq!(
        fs.canonicalize(Path::new("..")).unwrap(),
        Path::new(r"\\server\share\")
    );
}

/// Which prefixes name the same thing, which goes for every platform even if
/// only some of them have paths with prefixes.
#[test]
fn prefixes_name_volumes() {
    use crate::memory::Volume;
    use std::ffi::OsStr;
    use std::path::Prefix;

    let os = OsStr::new;
    let volume = |prefix| Volume::from_prefix(prefix).unwrap();

    let groups = [
        (
            r"C:\",
            [
                Prefix::Disk(b'C'),
                Prefix::VerbatimDisk(b'c'),
                Prefix::DeviceNS(os("c:")),
                Prefix::Verbatim(os("C:")),
            ],
        ),
        (
            r"\\server\share\",
            [
                Prefix::UNC(os("server"), os("share")),
                Prefix::VerbatimUNC(os("SERVER"), os("share")),
                Prefix::UNC(os("Server"), os("SHARE")),
                Prefix::VerbatimUNC(os("server"), os("Share")),
            ],
        ),
        (
            r"\\.\Volume{1}\",
            [
                Prefix::DeviceNS(os("Volume{1}")),
                Prefix::Verbatim(os("volume{1}")),
                Prefix::DeviceNS(os("VOLUME{1}")),
                Prefix::Verbatim(os("Volume{1}")),
            ],
        ),
    ];

    for (n, (spelled, prefixes)) in groups.iter().enumerate() {
        let first = volume(prefixes[0]);
        assert_eq!(first.spelled(), Path::new(spelled));

        for (m, (_, others)) in groups.iter().enumerate() {
            for other in others {
                assert_eq!(first.is(&volume(*other)), n == m, "{prefixes:?} {other:?}");
            }
        }
    }

    for bad in [Prefix::Disk(b'1'), Prefix::DeviceNS(os("1:"))] {
        let error = Volume::from_prefix(bad).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
}
