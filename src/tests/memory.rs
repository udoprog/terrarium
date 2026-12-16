use std::io::ErrorKind::AlreadyExists;
use std::path::Path;

use super::{Filesystem, MemoryFs};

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
