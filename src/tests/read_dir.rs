//! Reading a directory reads what is in it as it goes, rather than what was in
//! it when it was opened.

use std::io;

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::{Kind, UnixFilesystem, UnixMemory, UnixStaged, WindowsFilesystem};
use crate::{WindowsMemory, WindowsStaged};

fn unix(path: &str) -> Vec<u8> {
    path.as_bytes().to_vec()
}

fn windows(path: &str) -> Vec<u16> {
    let path = alloc::format!("C:{}", path.replace('/', "\\"));
    path.encode_utf16().collect()
}

macro_rules! check {
    ($fs:expr, $units:ident) => {{
        let fs = $fs;
        let name = |name: &str| {
            $units(name)
                .into_iter()
                .skip($units("").len())
                .collect::<Vec<_>>()
        };

        fs.create_dir_all(&$units("/dir/sub")).unwrap();
        // Which might be in the layer below already.
        for path in ["/dir/a", "/dir/b", "/dir/c"] {
            if fs.symlink_metadata(&$units(path)).is_err() {
                fs.create(&$units(path)).unwrap();
            }
        }

        let mut entries = fs.read_dir(&$units("/dir")).unwrap();
        let first = entries.next().unwrap().unwrap();
        assert_eq!(first.file_name(), name("a"));
        assert_eq!(first.path(), $units("/dir/a"));
        assert!(first.file_type().unwrap().is_file());
        assert_eq!(first.metadata().unwrap().kind(), Kind::File);

        // What is removed before it is reached is not read, and what is
        // added after where it is up to is.
        fs.remove_file(&$units("/dir/b")).unwrap();
        fs.create(&$units("/dir/d")).unwrap();

        let rest = entries
            .by_ref()
            .map(|entry| {
                entry.map(|entry| {
                    let (name, kind) = entry.into_parts();
                    (name.into_vec(), kind)
                })
            })
            .collect::<io::Result<Vec<_>>>()
            .unwrap();

        assert_eq!(
            rest,
            [
                (name("c"), Kind::File),
                (name("d"), Kind::File),
                (name("sub"), Kind::Dir),
            ]
        );

        assert!(entries.next().is_none());

        // A directory that is removed has nothing more in it, and once it
        // has ended, it stays that way when something is made there again.
        let mut entries = fs.read_dir(&$units("/dir")).unwrap();
        entries.next().unwrap().unwrap();
        fs.remove_dir_all(&$units("/dir")).unwrap();
        assert!(entries.next().is_none());
        fs.create_dir_all(&$units("/dir")).unwrap();
        fs.create(&$units("/dir/e")).unwrap();
        assert!(entries.next().is_none());

        assert_eq!(
            fs.read_dir(&$units("/dir/e")).unwrap_err().kind(),
            io::ErrorKind::NotADirectory
        );
        assert_eq!(
            fs.read_dir(&$units("/missing")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }};
}

#[test]
fn unix_memory_reads_as_it_goes() {
    check!(UnixMemory::new(), unix);
}

#[test]
fn windows_memory_reads_as_it_goes() {
    check!(WindowsMemory::new(), windows);
}

#[test]
fn unix_staged_reads_as_it_goes() {
    // What is below is listed when the directory is opened, and is changed
    // in the staged layer while it is read.
    let base = UnixMemory::new();
    base.create_dir_all(b"/dir/sub").unwrap();
    base.put(b"/dir/a", b"").unwrap();
    base.put(b"/dir/b", b"").unwrap();
    check!(UnixStaged::new(Arc::new(base)), unix);
}

#[test]
fn windows_staged_reads_as_it_goes() {
    let base = WindowsMemory::new();
    base.create_dir_all(&windows("/dir/sub")).unwrap();
    base.put(&windows("/dir/a"), b"").unwrap();
    base.put(&windows("/dir/b"), b"").unwrap();
    check!(WindowsStaged::new(Arc::new(base)), windows);
}

#[test]
fn staged_stacks_read_as_they_go() {
    let base = UnixMemory::new();
    base.create_dir_all(b"/dir").unwrap();
    base.put(b"/dir/a", b"").unwrap();
    let middle: Arc<dyn UnixFilesystem> = Arc::new(UnixStaged::new(Arc::new(base)));
    middle.create(b"/dir/b").unwrap();
    check!(UnixStaged::new(middle), unix);
}

#[test]
fn dropping_part_way_releases_nothing_shared() {
    let fs: Arc<dyn WindowsFilesystem> = Arc::new(WindowsMemory::new());
    fs.create_dir_all(&windows("/dir")).unwrap();
    fs.create(&windows("/dir/a")).unwrap();
    fs.create(&windows("/dir/b")).unwrap();

    let mut entries = fs.read_dir(&windows("/dir")).unwrap();
    entries.next().unwrap().unwrap();
    drop(entries);

    // Both can be read at once, and neither holds the filesystem.
    let one = fs.read_dir(&windows("/dir")).unwrap();
    let two = fs.read_dir(&windows("/dir")).unwrap();
    fs.remove_file(&windows("/dir/a")).unwrap();
    assert_eq!(one.count(), 1);
    assert_eq!(two.count(), 1);
}

/// Links on Windows are to a directory or a file by how they were made, which
/// is what is read, also where they are in the layer below what is staged.
#[test]
fn windows_links_are_to_directories_or_files() {
    let check = |fs: &dyn WindowsFilesystem| {
        let mut types = fs
            .read_dir(&windows("/"))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name().to_vec(), entry.file_type().unwrap())
            })
            .collect::<Vec<_>>();
        types.sort_by(|a, b| a.0.cmp(&b.0));

        let names = types
            .iter()
            .map(|(name, _)| alloc::string::String::from_utf16(name).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, ["dir", "file", "to_dir", "to_file"]);

        let [(_, dir), (_, file), (_, to_dir), (_, to_file)] = &types[..] else {
            unreachable!();
        };

        assert!(dir.is_dir() && !dir.is_symlink_dir());
        assert!(file.is_file() && !file.is_symlink_file());
        assert!(to_dir.is_symlink() && to_dir.is_symlink_dir() && !to_dir.is_symlink_file());
        assert!(!to_dir.is_dir());
        assert!(to_file.is_symlink() && to_file.is_symlink_file() && !to_file.is_symlink_dir());
    };

    let base = WindowsMemory::new();
    base.create_dir_all(&windows("/dir")).unwrap();
    base.put(&windows("/file"), b"").unwrap();
    base.symlink(&windows("/dir"), &windows("/to_dir")).unwrap();
    base.symlink(&windows("/file"), &windows("/to_file"))
        .unwrap();
    check(&base);

    // Where they are below what is staged.
    let staged = WindowsStaged::new(Arc::new(base));
    check(&staged);

    // Where they are made in what is staged.
    let staged = WindowsStaged::new(Arc::new(WindowsMemory::new()));
    staged.create_dir_all(&windows("/dir")).unwrap();
    staged.create(&windows("/file")).unwrap();
    staged
        .symlink(&windows("/dir"), &windows("/to_dir"))
        .unwrap();
    staged
        .symlink(&windows("/file"), &windows("/to_file"))
        .unwrap();
    check(&staged);
}

/// A drive on its own is the current directory on it, and what is read there
/// is written after the drive with nothing between them, like std does.
#[test]
fn windows_drives_are_their_current_directories() {
    let base = WindowsMemory::new();
    base.create_dir_all(&windows("/dir")).unwrap();
    base.put(&windows("/dir/inner"), b"").unwrap();
    base.put(&windows("/top"), b"").unwrap();
    base.set_current_dir(&windows("/dir")).unwrap();

    let read = |fs: &dyn WindowsFilesystem| {
        fs.read_dir(&windows(""))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>()
    };

    let staged = WindowsStaged::new(Arc::new(base.clone()));
    assert_eq!(read(&base), [windows("inner")]);
    assert_eq!(read(&staged), [windows("inner")]);
}
