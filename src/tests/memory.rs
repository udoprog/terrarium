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

#[cfg(windows)]
#[test]
fn supports_multiple_drives() {
    let fs = MemoryFs::new();
    fs.add_drive(b'D').unwrap();
    fs.put(r"C:\file", b"c").unwrap();
    fs.put(r"D:\file", b"d").unwrap();

    assert_eq!(
        (&fs as &dyn Filesystem)
            .read(Path::new(r"C:\file"))
            .unwrap(),
        b"c"
    );
    assert_eq!(
        (&fs as &dyn Filesystem)
            .read(Path::new(r"D:\file"))
            .unwrap(),
        b"d"
    );
}
