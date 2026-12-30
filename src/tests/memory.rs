use super::*;
use core::num::NonZero;

#[test]
fn waits_for_lock() {
    let fs = Memory::new();
    let path = Path::new("/lock");
    let lock = fs.lock(path).unwrap();

    std::thread::scope(|scope| {
        let other = scope.spawn(|| drop(fs.lock(path).unwrap()));
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!other.is_finished());
        drop(lock);
    });
}

/// Which can't be compared with the real one, since that has one for every
/// test.
#[test]
fn the_current_directory_is_renamed() {
    let fs = crate::unix::Memory::new();
    fs.create_dir_all(b"/a/b/c").unwrap();
    fs.create_dir_all(b"/other").unwrap();
    fs.put(b"/a/b/c/file", b"hello").unwrap();
    fs.set_current_dir(b"/a/b/c").unwrap();

    let check = |at: &str| {
        assert_eq!(fs.current_dir(), crate::unix::Path::new(at));
        assert_eq!(fs.metadata(b"file").unwrap().len(), 5);
    };

    fs.rename(b"/a/b/c", b"/a/b/d").unwrap();
    check("/a/b/d");
    fs.rename(b"../../../a", b"../../../e").unwrap();
    check("/e/b/d");
    fs.rename(b"/other", b"/another").unwrap();
    check("/e/b/d");
    fs.exchange(b"/e/b", b"/another").unwrap();
    check("/another/d");
    fs.case_sensitive(false);
    fs.rename(b"/another", b"/Another").unwrap();
    check("/Another/d");
}

#[test]
fn basic() {
    let fs = Memory::new();
    fs.put("/a", b"a").unwrap();
    fs.basic(true);

    let error = fs.hard_link(Path::new("/a"), Path::new("/b")).unwrap_err();
    assert_eq!(error.kind(), Unsupported);
    fs.copy(Path::new("/a"), Path::new("/b")).unwrap();
    assert_eq!(walked(fs.clone(), "/"), [native("/a"), native("/b")]);

    let error = fs.exchange(Path::new("/a"), Path::new("/b")).unwrap_err();
    assert_eq!(error.kind(), Unsupported);
}

/// With paths, on whichever platform this is.
#[test]
fn between_filesystems() {
    let fs = Memory::new();
    fs.put("/file", b"hello").unwrap();
    fs.add_filesystem("/mnt").unwrap();

    let error = fs.rename("/file", "/mnt/file").unwrap_err();
    assert_eq!(error.kind(), CrossesDevices);
    let error = fs.hard_link("/file", "/mnt/file").unwrap_err();
    assert_eq!(error.kind(), CrossesDevices);
    assert_eq!(fs.remove_dir("/mnt").unwrap_err().kind(), ResourceBusy);
    assert_eq!(walked(fs.clone(), "/"), [native("/file")]);
    assert!(fs.metadata("/mnt").unwrap().is_dir());
}

/// What is about to be done is given with paths, and can be refused.
#[test]
fn before_change() {
    let fs = Memory::new();
    fs.put("/file", b"hello").unwrap();

    fs.before_change(|fs, change| match change.name() {
        "rename" => {
            assert_eq!(change.source(), Some(Path::new("/file")));
            fs.remove_file(change.source().unwrap())
        }
        "hard_link" => Err(PermissionDenied.into()),
        _ => Ok(()),
    });

    let error = fs.hard_link("/file", "/link").unwrap_err();
    assert_eq!(error.kind(), PermissionDenied);
    let error = fs.rename("/file", "/to").unwrap_err();
    assert_eq!(error.kind(), NotFound);
}

#[test]
fn fails() {
    let fs = Memory::new();
    fs.put("/a", b"a").unwrap();
    _ = fs.fail(1, 1);
    fs.rename(Path::new("/a"), Path::new("/b")).unwrap();

    let error = fs.remove_file(Path::new("/b")).unwrap_err();
    assert_eq!(error.kind(), StorageFull);
    assert_eq!(walked(fs.clone(), "/"), [native("/b")]);

    fs.remove_file(Path::new("/b")).unwrap();
}

#[test]
fn resizing_fails() {
    let fs = Memory::new();
    let mut file = fs.create_new(Path::new("/a")).unwrap();
    file.write_all(b"a").unwrap();

    _ = fs.fail(0, 1);
    assert_eq!(file.set_len(0).unwrap_err().kind(), StorageFull);
    // Which there is nothing to do for.
    _ = fs.fail(0, 1);
    file.sync_all().unwrap();
    _ = fs.fail(0, 0);

    // Far more than there is memory for.
    let error = file.set_len(1 << 62).unwrap_err();
    assert_eq!(error.kind(), OutOfMemory);
    assert_eq!(fs.metadata(Path::new("/a")).unwrap().len(), 1);
}

#[test]
fn resizing_drops_capabilities() {
    let fs = crate::unix::Memory::new();
    let path = b"/a";
    let file = fs.create_new(path).unwrap();
    let raw = crate::Capabilities::named("cap_net_raw").unwrap();
    fs.set_capabilities(path, raw).unwrap();
    assert_eq!(fs.capabilities(path).unwrap(), raw);
    file.set_len(0).unwrap();
    assert_eq!(fs.capabilities(path).unwrap(), crate::Capabilities::NONE);
}

/// The one for the platform refers to the same filesystem, whichever of them it
/// is made from, along with what it has been told to do.
#[test]
fn turns_into_that_of_the_platform() {
    use crate::native::NativeMemory;

    let fs = Memory::new();
    fs.put("/file", b"hello").unwrap();
    _ = fs.fail(0, 1);

    let inner = NativeMemory::from(fs.clone());
    let back = Memory::from(inner.clone());
    let error = back.remove_file("/file").unwrap_err();
    assert_eq!(error.kind(), StorageFull);
    assert!(fs.fail(0, 0));

    inner.basic(true);
    let error = fs.hard_link("/file", "/link").unwrap_err();
    assert_eq!(error.kind(), Unsupported);

    back.write("/file", b"there").unwrap();
    assert_eq!(fs.read("/file").unwrap(), b"there");
}

/// Which is how something that only Unix has is given to what has paths.
#[cfg(unix)]
#[test]
fn set_capabilities_with_paths() {
    use crate::unix::FilesystemExt;

    let raw = crate::Capabilities::named("cap_net_raw").unwrap();
    let fs = Memory::new();
    fs.put("/program", b"binary").unwrap();
    let inner = crate::unix::Memory::from(fs.clone());
    inner.set_capabilities(b"/program", raw).unwrap();
    inner.set_owner(b"/program", 1000, 100).unwrap();
    assert_eq!(fs.capabilities("/program").unwrap(), raw);

    let metadata = fs.metadata("/program").unwrap();
    assert_eq!((metadata.uid(), metadata.gid()), (1000, 100));
}

#[test]
fn clock_moves_forward() {
    let fs = Memory::new();
    fs.put("/a", b"a").unwrap();
    fs.put("/b", b"b").unwrap();

    let a = super::changed(&fs.metadata(Path::new("/a")).unwrap());
    let b = super::changed(&fs.metadata(Path::new("/b")).unwrap());
    assert!(b > a);
}

#[test]
fn directory_times_move_with_entries() {
    let fs = Memory::new();
    let modified = |path: &str| fs.metadata(Path::new(path)).unwrap().modified().unwrap();
    fs.create_dir_all(Path::new("/a")).unwrap();
    fs.create_dir_all(Path::new("/b")).unwrap();

    let made = modified("/a");
    fs.put("/a/file", b"file").unwrap();
    let added = modified("/a");
    assert!(added > made);

    // Writing to what is in it is not a change to it.
    fs.put("/a/file", b"other").unwrap();
    assert_eq!(modified("/a"), added);

    let into = modified("/b");
    fs.rename(Path::new("/a/file"), Path::new("/b/file"))
        .unwrap();
    assert!(modified("/a") > added);
    assert!(modified("/b") > into);

    let before = modified("/b");
    fs.remove_file(Path::new("/b/file")).unwrap();
    assert!(modified("/b") > before);
    assert_eq!(
        super::changed(&fs.metadata(Path::new("/b")).unwrap()),
        modified("/b")
    );
}

#[test]
fn case_sensitivity_is_configurable() {
    let fs = Memory::new();
    fs.case_sensitive(false);
    fs.put("/File", b"hello").unwrap();

    assert_eq!(fs.read(Path::new("/file")).unwrap(), b"hello");
    assert_eq!(
        fs.create_new(Path::new("/FILE")).err().unwrap().kind(),
        AlreadyExists
    );
    assert_eq!(walked(fs.clone(), "/"), [native("/File")]);

    fs.case_sensitive(true);
    fs.put("/file", b"different").unwrap();
    assert_eq!(fs.read(Path::new("/File")).unwrap(), b"hello");
    assert_eq!(fs.read(Path::new("/file")).unwrap(), b"different");
}

#[test]
fn current_dir_resolves_relative_paths() {
    let fs = Memory::new();
    fs.create_dir_all(Path::new("/work")).unwrap();
    fs.set_current_dir(Path::new("/work")).unwrap();
    fs.put("file", b"hello").unwrap();

    assert_eq!(fs.current_dir().unwrap(), native("/work"));
    assert_eq!(fs.read(Path::new("file")).unwrap(), b"hello");
    assert_eq!(fs.metadata(Path::new("/work/file")).unwrap().len(), 5);
    assert_eq!(
        fs.set_current_dir(Path::new("file")).unwrap_err().kind(),
        std::io::ErrorKind::NotADirectory
    );
}

/// The one that behaves like on Unix, which is tested on every platform.
mod unix {
    use std::io::{ErrorKind::*, Read, Write};
    use std::sync::Mutex;

    use alloc::string::ToString;
    use alloc::sync::Arc;
    use alloc::vec::Vec;

    use crate::tests::unix_walked;
    use crate::unix;
    use crate::unix::OpenOptions;
    use crate::windows;

    fn read(fs: &unix::Memory, path: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        fs.open(path)?.read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn names_are_bytes() {
        let fs = unix::Memory::default();
        fs.put(b"/\\xff\\n", b"odd").unwrap();
        fs.put(br"/a\b", b"backslash").unwrap();

        assert_eq!(read(&fs, b"/\\xff\\n").unwrap(), b"odd");
        assert_eq!(read(&fs, br"/a\b").unwrap(), b"backslash");
        assert_eq!(read(&fs, b"/a").unwrap_err().kind(), NotFound);
        assert_eq!(
            unix_walked(fs.clone(), b"/"),
            [unix::Path::new(b"/\\xff\\n"), unix::Path::new(br"/a\b")]
        );
    }

    #[test]
    fn goes_up_from_where_links_lead() {
        let fs = unix::Memory::default();
        fs.put(b"/dir/sub/file", b"in dir").unwrap();
        fs.put(b"/file", b"at root").unwrap();
        fs.symlink(b"dir/sub", b"/link").unwrap();

        assert_eq!(read(&fs, b"/link/../sub/file").unwrap(), b"in dir");
        assert_eq!(read(&fs, b"/link/../../file").unwrap(), b"at root");
        assert_eq!(fs.canonicalize(b"/link/..").unwrap().as_bytes(), b"/dir");
        // Through a file is not a directory.
        assert_eq!(
            read(&fs, b"/file/../file").unwrap_err().kind(),
            NotADirectory
        );
    }

    /// What is made absolute is only what the path says, so nothing has to be
    /// there, and links that are stay.
    #[test]
    fn paths_are_made_absolute() {
        let fs = unix::Memory::default();
        fs.create_dir_all(b"/dir/sub").unwrap();
        fs.symlink(b"sub", b"/dir/link").unwrap();
        fs.set_current_dir(b"/dir").unwrap();

        let staged = unix::Staged::new(fs.clone());
        let erased = unix::Filesystem::from(fs.clone());

        for (path, expected) in [
            (&b"link"[..], &b"/dir/link"[..]),
            (b"link/../file", b"/dir/link/../file"),
            (b"./a//./b/.", b"/dir/a/b"),
            (b"a//", b"/dir/a/"),
            (b".", b"/dir"),
            (b"./", b"/dir/"),
            (b"..", b"/dir/.."),
            (b"\xff\\\0", b"/dir/\xff\\\0"),
            (b"/", b"/"),
            (b"/.", b"/"),
            (b"/../a", b"/../a"),
            (b"//", b"//"),
            (b"//.//a/", b"//a/"),
            (b"///a", b"/a"),
        ] {
            let absolute = fs.absolute(path).unwrap();
            assert_eq!(absolute.as_bytes(), expected, "{path:?}");
            assert_eq!(staged.absolute(path).unwrap(), absolute);
            assert_eq!(erased.absolute(path).unwrap(), absolute);
        }

        fs.set_current_dir(b"/").unwrap();
        assert_eq!(fs.absolute(b"a").unwrap().as_bytes(), b"/a");
        assert_eq!(fs.absolute(b"./").unwrap().as_bytes(), b"/");
        assert_eq!(fs.absolute(b"").unwrap_err().kind(), InvalidInput);
        assert_eq!(staged.absolute(b"").unwrap_err().kind(), InvalidInput);
    }

    /// A file is put where a link leads if nothing is there, but not where a
    /// link says that a directory is.
    #[test]
    fn puts_through_links() {
        let fs = unix::Memory::default();
        fs.create_dir_all(b"/other").unwrap();
        fs.create_dir_all(b"/dir").unwrap();
        fs.symlink(b"../other/file", b"/dir/up").unwrap();
        fs.symlink(b"dir/up", b"/link").unwrap();
        fs.symlink(b"missing/file", b"/nowhere").unwrap();
        fs.symlink(b"new/", b"/slash").unwrap();

        fs.put(b"/link", b"one").unwrap();
        assert_eq!(read(&fs, b"/other/file").unwrap(), b"one");
        fs.put(b"/link", b"two").unwrap();
        assert_eq!(read(&fs, b"/other/file").unwrap(), b"two");

        for link in [&b"/link"[..], b"/dir/up"] {
            assert!(fs.symlink_metadata(link).unwrap().is_symlink());
        }

        let kind = |path: &[u8]| fs.put(path, b"x").unwrap_err().kind();
        assert_eq!(kind(b"/nowhere"), NotFound);
        assert_eq!(kind(b"/slash"), IsADirectory);
        assert_eq!(kind(b"/new/"), IsADirectory);
        assert_eq!(fs.metadata(b"/new").unwrap_err().kind(), NotFound);
    }

    #[test]
    fn is_case_sensitive_to_begin_with() {
        let fs = unix::Memory::default();
        fs.put(b"/File", b"a").unwrap();
        assert_eq!(read(&fs, b"/file").unwrap_err().kind(), NotFound);

        fs.case_sensitive(false);
        assert_eq!(read(&fs, b"/file").unwrap(), b"a");
        // Renaming to another case changes what it is called.
        fs.rename(b"/file", b"/FILE").unwrap();
        assert_eq!(unix_walked(fs.clone(), b"/"), [unix::Path::new(b"/FILE")]);
    }

    #[test]
    fn removes_like_unix() {
        let fs = unix::Memory::default();
        fs.create_dir_all(b"/dir").unwrap();
        fs.symlink(b"dir", b"/link").unwrap();

        assert_eq!(fs.remove_file(b"/dir").unwrap_err().kind(), IsADirectory);
        assert_eq!(fs.remove_dir(b"/link").unwrap_err().kind(), NotADirectory);
        let mut dir = fs.open(b"/dir").unwrap();
        assert_eq!(dir.read(&mut [0; 1]).unwrap_err().kind(), IsADirectory);
        fs.remove_file(b"/link").unwrap();
        fs.exchange(b"/dir", b"/dir").unwrap();
    }

    /// A directory is opened and read like a file is when they are told to
    /// fail, and syncing it is not a change.
    #[test]
    fn directories_fail() {
        let fs = unix::Memory::default();
        fs.create_dir_all(b"/dir").unwrap();

        _ = fs.fail_reads(0, 1, PermissionDenied);
        assert_eq!(fs.open(b"/dir").err().unwrap().kind(), PermissionDenied);
        let mut dir = fs.open(b"/dir").unwrap();
        _ = fs.fail_reads(0, 1, InvalidData);
        assert_eq!(dir.read(&mut [0; 1]).unwrap_err().kind(), InvalidData);
        assert_eq!(dir.read(&mut [0; 1]).unwrap_err().kind(), IsADirectory);

        _ = fs.fail(0, 1);
        dir.sync_all().unwrap();
        assert!(!fs.fail(0, 0));
    }

    /// Opening and reading fail once told to, reading from a file which is
    /// already open as well, while metadata can still be looked at.
    #[test]
    fn reads_fail() {
        let fs = unix::Memory::default();
        fs.put(b"/dir/file", b"hello").unwrap();
        fs.symlink(b"file", b"/dir/link").unwrap();

        assert!(!fs.fail_reads(0, 2, PermissionDenied));
        assert_eq!(
            fs.open(b"/dir/file").err().unwrap().kind(),
            PermissionDenied
        );
        let writing = OpenOptions::new().write(true).clone();
        let error = fs.open_with(b"/dir/file", &writing).err().unwrap();
        assert_eq!(error.kind(), PermissionDenied);
        fs.metadata(b"/dir/file").unwrap();
        assert_eq!(read(&fs, b"/dir/file").unwrap(), b"hello");
        assert!(fs.fail_reads(0, 0, PermissionDenied));
        assert!(!fs.fail_reads(0, 0, PermissionDenied));

        // Those that are made before count, but metadata does not.
        let mut file = fs.open(b"/dir/file").unwrap();
        _ = fs.fail_reads(2, 1, InvalidData);
        fs.metadata(b"/dir/file").unwrap();
        fs.read_dir(b"/dir").unwrap();
        fs.read_link(b"/dir/link").unwrap();
        assert_eq!(file.read(&mut [0; 5]).unwrap_err().kind(), InvalidData);
        let mut data = [0; 5];
        assert_eq!(file.read(&mut data).unwrap(), 5);
        assert_eq!(&data, b"hello");

        _ = fs.fail_reads(0, 2, InvalidData);
        assert_eq!(fs.read_dir(b"/dir").unwrap_err().kind(), InvalidData);
        assert_eq!(fs.read_link(b"/dir/link").unwrap_err().kind(), InvalidData);
        assert!(fs.fail_reads(0, 0, InvalidData));

        // Reading from a file that is open to write to it as well, which
        // writes to it do not count for, until it is turned off.
        let both = OpenOptions::new().read(true).write(true).clone();
        let mut file = fs.open_with(b"/dir/file", &both).unwrap();
        _ = fs.fail_reads(0, 3, InvalidData);
        file.write_all(b"J").unwrap();
        assert_eq!(file.read(&mut [0; 4]).unwrap_err().kind(), InvalidData);
        assert!(fs.fail_reads(0, 0, InvalidData));
        assert_eq!(file.read(&mut data).unwrap(), 4);
        assert_eq!(&data[..4], b"ello");
        assert_eq!(read(&fs, b"/dir/file").unwrap(), b"Jello");

        // Reading from somewhere in particular counts as well.
        _ = fs.fail_reads(0, 1, InvalidData);
        let error = file.read_at(&mut data, 1).unwrap_err();
        assert_eq!(error.kind(), InvalidData);
        assert_eq!(file.read_at(&mut data, 1).unwrap(), 4);
        assert_eq!(&data[..4], b"ello");

        // Changes fail on their own.
        _ = fs.fail_reads(0, 1, InvalidData);
        fs.create_dir_all(b"/other").unwrap();
        assert!(!fs.fail(0, 0));
        assert!(!fs.fail_reads(0, 0, InvalidData));
    }

    /// Move a file, by copying and removing it if it is to another filesystem.
    fn move_file(fs: &unix::Memory, from: &[u8], to: &[u8]) -> std::io::Result<()> {
        match fs.rename(from, to) {
            Err(e) if e.kind() == CrossesDevices => {
                fs.copy(from, to)?;
                fs.remove_file(from)
            }
            result => result,
        }
    }

    #[test]
    fn moves_between_filesystems() {
        let fs = unix::Memory::new();
        fs.put(b"/file", b"hello").unwrap();
        fs.add_filesystem(b"/mnt/usb").unwrap();

        // Which it already is.
        fs.add_filesystem(b"/mnt/usb").unwrap();
        fs.add_filesystem(b"/").unwrap();

        move_file(&fs, b"/file", b"/mnt/usb/file").unwrap();
        assert_eq!(read(&fs, b"/mnt/usb/file").unwrap(), b"hello");
        assert_eq!(fs.metadata(b"/file").unwrap_err().kind(), NotFound);

        // Within one it is only given another name.
        let id = fs.metadata(b"/mnt/usb/file").unwrap().id();
        fs.create_dir_all(b"/mnt/usb/dir").unwrap();
        move_file(&fs, b"/mnt/usb/file", b"/mnt/usb/dir/file").unwrap();
        assert_eq!(fs.metadata(b"/mnt/usb/dir/file").unwrap().id(), id);
    }

    /// Like moving something to the trash, which is not to copy it.
    #[test]
    fn refuses_between_filesystems() {
        let fs = unix::Memory::new();
        fs.put(b"/home/.trash/old", b"old").unwrap();
        fs.add_filesystem(b"/mnt").unwrap();
        fs.put(b"/mnt/file", b"hello").unwrap();
        fs.put(b"/mnt/dir/file", b"hello").unwrap();
        fs.symlink(b"/mnt/dir", b"/link").unwrap();
        fs.symlink(b"/home/.trash", b"/mnt/trash").unwrap();

        let before = unix_walked(fs.clone(), b"/");
        let kind = |result: std::io::Result<()>| result.unwrap_err().kind();

        for (from, to) in [
            (&b"/mnt/file"[..], &b"/home/.trash/file"[..]),
            (b"/mnt/dir", b"/home/.trash/dir"),
            (b"/link/file", b"/home/.trash/file"),
            (b"/mnt/file", b"/mnt/trash/file"),
            (b"/mnt/file", b"/home/.trash/old"),
            (b"/home/.trash/old", b"/mnt/old"),
        ] {
            assert_eq!(kind(fs.rename(from, to)), CrossesDevices);
        }

        let error = fs.hard_link(b"/mnt/file", b"/link/file").unwrap_err();
        assert_eq!(error.kind(), AlreadyExists);
        assert_eq!(
            kind(fs.hard_link(b"/link/file", b"/home/file")),
            CrossesDevices
        );
        assert_eq!(
            kind(fs.exchange(b"/mnt/file", b"/home/.trash/old")),
            CrossesDevices
        );
        assert_eq!(unix_walked(fs.clone(), b"/"), before);

        // A link is where it is, not where it leads.
        fs.rename(b"/link", b"/home/.trash/link").unwrap();
        fs.hard_link(b"/mnt/dir/file", b"/mnt/linked").unwrap();
        fs.exchange(b"/mnt/dir", b"/mnt/file").unwrap();
    }

    #[test]
    fn other_filesystems_are_busy() {
        let fs = unix::Memory::new();
        fs.add_filesystem(b"/mnt").unwrap();
        fs.create_dir_all(b"/dir").unwrap();
        fs.create_dir_all(b"/around").unwrap();
        fs.add_filesystem(b"/around/other").unwrap();

        let kind = |result: std::io::Result<()>| result.unwrap_err().kind();

        assert_eq!(kind(fs.rename(b"/mnt", b"/moved")), ResourceBusy);
        assert_eq!(kind(fs.rename(b"/dir", b"/mnt")), ResourceBusy);
        assert_eq!(kind(fs.exchange(b"/dir", b"/mnt")), ResourceBusy);
        assert_eq!(kind(fs.remove_dir(b"/mnt")), ResourceBusy);
        fs.put(b"/mnt/file", b"").unwrap();
        assert_eq!(kind(fs.remove_dir(b"/mnt")), ResourceBusy);

        // What it is in can be moved.
        fs.rename(b"/around", b"/moved").unwrap();
        assert_eq!(kind(fs.remove_dir(b"/moved/other")), ResourceBusy);

        fs.put(b"/file", b"").unwrap();
        assert_eq!(kind(fs.add_filesystem(b"/file")), NotADirectory);
        fs.put(b"/full/file", b"").unwrap();
        assert_eq!(kind(fs.add_filesystem(b"/full")), DirectoryNotEmpty);
    }

    #[test]
    fn other_filesystems_are_other_devices() {
        let fs = unix::Memory::new();
        fs.add_filesystem(b"/a").unwrap();
        fs.add_filesystem(b"/b").unwrap();

        let mut devices = Vec::new();

        for dir in [&b"/"[..], b"/a/", b"/b/"] {
            let path = |name: &[u8]| [dir, name].concat();
            fs.put(path(b"file"), b"hello").unwrap();
            fs.create_dir_all(path(b"dir")).unwrap();
            fs.symlink(b"file", path(b"link")).unwrap();
            fs.copy(path(b"file"), path(b"copy")).unwrap();

            let dev = fs.metadata(dir).unwrap().dev();

            for name in [&b"file"[..], b"dir", b"link", b"copy"] {
                let metadata = fs.symlink_metadata(path(name)).unwrap();
                assert_eq!(metadata.dev(), dev);
            }

            devices.push(dev);
        }

        devices.sort_unstable();
        devices.dedup();
        assert_eq!(devices.len(), 3);
        assert_ne!(
            fs.metadata(b"/a/file").unwrap().id(),
            fs.metadata(b"/b/file").unwrap().id()
        );
    }

    /// Falling back to a copy where hard links are refused, which only they
    /// are.
    #[test]
    fn copies_what_can_not_be_linked() {
        const EPERM: i32 = 1;

        let fs = unix::Memory::new();
        fs.put(b"/file", b"hello").unwrap();

        fs.before_change(|_, change| match change.name() {
            "hard_link" => Err(std::io::Error::from_raw_os_error(EPERM)),
            _ => Ok(()),
        });

        let error = fs.hard_link(b"/file", b"/link").unwrap_err();
        assert_eq!(error.raw_os_error(), Some(EPERM));
        fs.copy(b"/file", b"/link").unwrap();
        assert_eq!(read(&fs, b"/link").unwrap(), b"hello");
        assert_eq!(fs.metadata(b"/file").unwrap().nlink(), 1);
    }

    /// Someone else takes a name right before it is linked to, which is not
    /// replaced.
    #[test]
    fn names_are_taken_before_linking() {
        let fs = unix::Memory::new();
        fs.put(b"/file", b"hello").unwrap();

        fs.before_change(|fs, change| match change.name() {
            "hard_link" if change.path().as_bytes() == b"/link" => fs.put(b"/link", b"taken"),
            _ => Ok(()),
        });

        let error = fs.hard_link(b"/file", b"/link").unwrap_err();
        assert_eq!(error.kind(), AlreadyExists);
        fs.hard_link(b"/file", b"/link.1").unwrap();
        assert_eq!(read(&fs, b"/link").unwrap(), b"taken");
        assert_eq!(read(&fs, b"/link.1").unwrap(), b"hello");
    }

    /// Every change is told of with the paths that it was given, other than
    /// those that are made to fail and those that are made while told.
    #[test]
    fn tells_before_each_change() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let fs = unix::Memory::new();
        fs.put(b"/file", b"hello").unwrap();

        fs.before_change({
            let seen = seen.clone();

            move |fs, change| {
                seen.lock().unwrap().push(change.to_string());
                fs.put(b"/meanwhile", b"")
            }
        });

        fs.put(b"/file", b"hello").unwrap();
        fs.put(b"new", b"hello").unwrap();
        let mut private = fs
            .open_with(
                b"/private",
                OpenOptions::new().write(true).create_new(true).mode(0o600),
            )
            .unwrap();
        fs.rename(b"/private", b"/renamed").unwrap();
        private.write_all(b"hello").unwrap();
        private
            .raw_set_permissions(unix::Permissions::from_mode(0o640).into())
            .unwrap();
        // Which only has whether it can be written to, and keeps the rest.
        private
            .raw_set_permissions(windows::Permissions::from_readonly(true).into())
            .unwrap();
        fs.create_dir_with(b"/dir", unix::DirBuilder::new().mode(0o700))
            .unwrap();
        fs.set_permissions(b"/file", unix::Permissions::from_mode(0o600))
            .unwrap();
        fs.symlink(b"file", b"/link").unwrap();
        fs.hard_link(b"/file", b"/hard").unwrap();
        fs.copy(b"/file", b"/copy").unwrap();
        fs.exchange(b"/copy", b"/dir").unwrap();
        _ = fs.fail(0, 1);
        assert!(fs.remove_file(b"/hard").is_err());
        fs.remove_file(b"/hard").unwrap();
        fs.remove_dir(b"/copy").unwrap();
        assert!(fs.remove_dir(b"/copy").is_err());

        assert_eq!(
            *seen.lock().unwrap(),
            [
                "writing to /file",
                "creating new",
                "creating /private with mode 600",
                "moving /private to /renamed",
                "writing to /private",
                "setting the mode of /private to 640",
                "setting the mode of /private to 440",
                "creating /dir with mode 700",
                "setting the mode of /file to 600",
                "linking /link to file",
                "linking /hard to /file",
                "copying /file to /copy",
                "exchanging /copy and /dir",
                "removing /hard",
                "removing /copy",
                "removing /copy",
            ]
        );
    }

    /// One that panics or replaces itself leaves the filesystem working.
    #[test]
    fn telling_before_a_change_panics() {
        let fs = unix::Memory::new();

        fs.before_change(|fs, _| {
            fs.before_change(|_, _| Err(InvalidData.into()));
            panic!("on purpose");
        });

        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fs.put(b"/file", b"hello")));
        assert!(result.is_err());
        assert_eq!(fs.put(b"/file", b"").unwrap_err().kind(), InvalidData);
        fs.before_change(|_, _| Ok(()));
        fs.put(b"/file", b"hello").unwrap();
    }
}

/// The one that behaves like on Windows, which is tested on every platform.
mod windows {
    use std::io::{ErrorKind::*, Read, Write};
    use std::sync::Mutex;

    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::sync::Arc;
    use alloc::vec::Vec;

    use crate::tests::windows_walked;
    use crate::windows;
    use crate::windows::OpenOptions;

    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    fn text(units: &[u16]) -> String {
        String::from_utf16_lossy(units)
    }

    fn read(fs: &windows::Memory, path: &str) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        fs.open(w(path))?.read_to_end(&mut out)?;
        Ok(out)
    }

    fn put(fs: &windows::Memory, path: &str, data: &[u8]) {
        fs.put(w(path), data).unwrap();
    }

    fn current(fs: &windows::Memory) -> String {
        text(fs.current_dir().as_wide())
    }

    /// Names are what NTFS allows, from paths that are made whole like Win32
    /// does, while paths that start with `\\?\` are taken as they are.
    #[test]
    fn names_like_ntfs() {
        let fs = windows::Memory::default();
        let kind = |path: &str| fs.create_new(w(path)).map(drop).unwrap_err().kind();

        // One dot at the end of a name on the way is left out, and all dots
        // and spaces at the end of the last.
        fs.create_dir_all(w(r"C:\dir.")).unwrap();
        put(&fs, r"C:\dir.\file. . ", b"a");
        assert_eq!(read(&fs, r"C:\dir\file").unwrap(), b"a");
        assert_eq!(
            windows_walked(fs.clone(), w(r"C:\")),
            [windows::PathBuf::from(w(r"C:\dir\file"))]
        );
        // More than one stays.
        fs.create_dir_all(w(r"C:\two..")).unwrap();
        put(&fs, r"C:\two..\file", b"b");
        assert_eq!(read(&fs, r"C:\two..\file").unwrap(), b"b");
        assert_eq!(read(&fs, r"C:\two.\file").unwrap_err().kind(), NotFound);
        assert_eq!(read(&fs, r"\\?\C:\dir.\file").unwrap_err().kind(), NotFound);

        for name in ["a<b", "a>b", "a|b", "a\"b", "a?b", "a*", "a\u{1}b"] {
            assert_eq!(kind(&format!(r"C:\{name}")), InvalidFilename, "{name:?}");
        }

        // What separates names elsewhere is a name with a slash in it.
        assert_eq!(kind(r"\\?\C:\a/b"), InvalidFilename);
        // Which a link can lead to.
        fs.symlink(w("dir/file"), w(r"C:\slash")).unwrap();
        assert_eq!(read(&fs, r"C:\slash").unwrap_err().kind(), InvalidFilename);

        // A colon names a stream of a file, which is not kept.
        assert_eq!(kind(r"C:\a:b"), Unsupported);
        assert_eq!(kind(r"C:\dir\file:b"), Unsupported);

        // A name is at most 255 units long, however long a path is.
        let long = "n".repeat(255);
        fs.create_new(w(&format!(r"C:\{long}"))).unwrap();
        assert_eq!(kind(&format!(r"C:\{long}n")), InvalidFilename);
        let deep = format!(r"C:\dir\{long}\{long}\{long}");
        fs.create_dir_all(w(&deep)).unwrap();
        assert_eq!(kind(&format!(r"C:\{long}n\f")), InvalidFilename);
    }

    /// Only `C` is there to begin with, and each drive has a current
    /// directory, which is where a path with only a drive is from.
    #[test]
    fn drives() {
        let fs = windows::Memory::default();
        assert_eq!(current(&fs), r"C:\");
        let error = fs.set_current_dir(w(r"D:\")).unwrap_err();
        assert_eq!(error.kind(), NotFound);

        fs.add_drive(b'd').unwrap();
        put(&fs, r"C:\dir\file", b"c");
        put(&fs, r"d:\dir\file", b"d");

        // From the root of the drive that the current directory is on.
        assert_eq!(read(&fs, r"\dir\file").unwrap(), b"c");
        fs.set_current_dir(w(r"C:\dir")).unwrap();
        fs.set_current_dir(w(r"D:\")).unwrap();
        assert_eq!(current(&fs), r"D:\");
        assert_eq!(read(&fs, r"\dir\file").unwrap(), b"d");
        assert_eq!(read(&fs, r"dir\file").unwrap(), b"d");

        // The current directory of C is still there.
        assert_eq!(read(&fs, "C:file").unwrap(), b"c");
        assert_eq!(read(&fs, r"C:..\dir\file").unwrap(), b"c");
        assert_eq!(read(&fs, r"D:dir\file").unwrap(), b"d");
    }

    /// A drive on its own is the current directory on it, so what is removed
    /// is what is in there, and not what has the same name in the root.
    #[test]
    fn remove_dir_all_of_a_drive() {
        for rules in [windows::Memory::new, windows::Memory::new_ntfs] {
            let make = || {
                let fs = rules();
                fs.add_drive(b'D').unwrap();
                put(&fs, r"C:\work\file", b"");
                put(&fs, r"C:\work\sub\file", b"");
                put(&fs, r"C:\file", b"");
                put(&fs, r"C:\sub\file", b"");
                fs.set_current_dir(w(r"C:\work")).unwrap();
                fs.set_current_dir(w(r"D:\")).unwrap();
                fs
            };

            let check = |fs: windows::Filesystem| {
                fs.remove_dir_all(w("C:")).unwrap();
                let gone = fs.metadata(w(r"C:\work")).unwrap_err();
                assert_eq!(gone.kind(), NotFound);
                fs.metadata(w(r"C:\file")).unwrap();
                fs.metadata(w(r"C:\sub\file")).unwrap();
            };

            check(make().into());

            let base = make();
            // Which is where the current directory of `C` is seen.
            base.set_current_dir(w(r"C:\work")).unwrap();
            let staged = windows::Staged::new(base.clone());
            check(staged.clone().into());
            assert!(base.metadata(w(r"C:\work\sub\file")).is_ok());
        }
    }

    /// Volumes that are written in more than one way are the same.
    #[test]
    fn volumes() {
        let fs = windows::Memory::default();
        put(&fs, r"C:\file", b"c");

        for path in [r"c:\file", r"\\?\C:\file", r"\\.\c:\file", "//?/C:/file"] {
            assert_eq!(read(&fs, path).unwrap(), b"c", "{path}");
        }

        let error = fs.put(w(r"\\server\share\file"), b"").unwrap_err();
        assert_eq!(error.kind(), NotFound);

        fs.add_root(w(r"\\server\share\")).unwrap();
        fs.add_root(w(r"\\?\Volume{1}\")).unwrap();
        put(&fs, r"\\server\share\file", b"share");
        put(&fs, r"\\.\Volume{1}\file", b"volume");

        for path in [r"\\SERVER\share\file", r"\\?\UNC\server\Share\file"] {
            assert_eq!(read(&fs, path).unwrap(), b"share", "{path}");
        }

        for path in [r"\\.\volume{1}\file", r"\\?\Volume{1}\file"] {
            assert_eq!(read(&fs, path).unwrap(), b"volume", "{path}");
        }

        let dir = w(r"\\server\share\dir");
        fs.create_dir_all(&dir).unwrap();
        fs.set_current_dir(&dir).unwrap();
        assert_eq!(read(&fs, r"\file").unwrap(), b"share");
        let canonical = fs.canonicalize(w("..")).unwrap();
        assert_eq!(text(canonical.as_wide()), r"\\?\UNC\server\share\");
    }

    /// Paths are made whole before anything looks at them.
    #[test]
    fn paths_are_made_whole() {
        let fs = windows::Memory::default();
        put(&fs, r"C:\dir\sub\file", b"in sub");
        put(&fs, r"C:\file", b"at root");
        fs.symlink(w(r"dir\sub"), w(r"C:\link")).unwrap();

        // Going up takes away the link, rather than going up from where it
        // leads.
        assert_eq!(read(&fs, r"C:\link\..\file").unwrap(), b"at root");
        assert_eq!(read(&fs, r"C:\file\..\file").unwrap(), b"at root");
        assert_eq!(read(&fs, r"C:\link\file").unwrap(), b"in sub");
        assert_eq!(read(&fs, r"C:\file. ").unwrap(), b"at root");
        assert_eq!(read(&fs, r"\\?\C:\file.").unwrap_err().kind(), NotFound);

        // What a relative link leads to is made whole with where it is.
        fs.symlink(w(r"..\..\file"), w(r"C:\dir\sub\up")).unwrap();
        assert_eq!(read(&fs, r"C:\link\up").unwrap(), b"at root");
        // Where only a backslash separates names, so that it is one name
        // with characters in it that no name can have.
        fs.symlink(w("dir/sub/file"), w(r"C:\slash")).unwrap();
        assert_eq!(read(&fs, r"C:\slash").unwrap_err().kind(), InvalidFilename);

        let canonical = fs.canonicalize(w(r"c:\LINK\file")).unwrap();
        assert_eq!(text(canonical.as_wide()), r"\\?\C:\dir\sub\file");
    }

    /// What is made absolute is only what the path says, so nothing has to be
    /// there, and links that are stay.
    #[test]
    fn paths_are_made_absolute() {
        let fs = windows::Memory::default();
        fs.add_root(w(r"D:\")).unwrap();
        fs.create_dir_all(w(r"D:\other")).unwrap();
        fs.set_current_dir(w(r"D:\other")).unwrap();
        fs.create_dir_all(w(r"C:\dir\sub")).unwrap();
        fs.symlink(w("sub"), w(r"C:\dir\link")).unwrap();
        fs.set_current_dir(w(r"C:\dir")).unwrap();

        // A name like any other, unless it is the null device.
        let absolute = fs.absolute(w("nul")).unwrap();
        assert_eq!(text(absolute.as_wide()), r"C:\dir\nul");
        fs.nul_device(true);

        let staged = windows::Staged::new(fs.clone());
        let erased = windows::Filesystem::from(fs.clone());

        for (path, expected) in [
            ("link", r"C:\dir\link"),
            (r"link\", r"C:\dir\link\"),
            (r"link\..\file", r"C:\dir\file"),
            (r"..\..\a/b", r"C:\a\b"),
            (".", r"C:\dir"),
            (r".\", r"C:\dir\"),
            (r"\a\", r"C:\a\"),
            (r"\", r"C:\"),
            ("C:", r"C:\dir"),
            ("c:file", r"C:\dir\file"),
            ("D:", r"D:\other"),
            (r"D:file\", r"D:\other\file\"),
            (r"D:..\..\file", r"D:\file"),
            ("E:file", r"E:\file"),
            (r"c:\a\.\b\..\C. ", r"c:\a\C"),
            (r"C:\a\ ", r"C:\a\"),
            (r"C:\a.\b", r"C:\a\b"),
            (r"C:\..", r"C:\"),
            ("//server/share", r"\\server\share"),
            (r"\\server\share\", r"\\server\share\"),
            (r"\\server\share\a\..\..\b", r"\\server\share\b"),
            (r"\\.\pipe\name", r"\\.\pipe\name"),
            (r"\\?\C:\a\..\b/. ", r"\\?\C:\a\..\b/. "),
            ("nul", r"\\.\nul"),
        ] {
            let path = &w(path);
            let absolute = fs.absolute(path).unwrap();
            assert_eq!(text(absolute.as_wide()), expected, "{}", text(path));
            assert_eq!(staged.absolute(path).unwrap(), absolute);
            assert_eq!(erased.absolute(path).unwrap(), absolute);
        }

        for path in ["", "a\0", "\\\\?\\C:\\a\0"] {
            let path = &w(path);
            assert_eq!(fs.absolute(path).unwrap_err().kind(), InvalidInput);
            assert_eq!(staged.absolute(path).unwrap_err().kind(), InvalidInput);
        }
    }

    /// Links that are not relative are made whole when they are made, which
    /// is what they read as.
    #[test]
    fn links_are_made_whole() {
        let fs = windows::Memory::default();
        fs.create_dir_all(w(r"C:\dir")).unwrap();
        fs.set_current_dir(w(r"C:\dir")).unwrap();

        fs.symlink(w(r"\\?\C:\dir"), w("verbatim")).unwrap();
        fs.symlink(w(r"\x\..\y"), w("rooted")).unwrap();
        fs.symlink(w(r"a\..\b"), w("relative")).unwrap();

        let link = |path: &str| text(fs.read_link(w(path)).unwrap().as_wide());
        assert_eq!(link("verbatim"), r"C:\dir");
        assert_eq!(link("rooted"), r"C:\y");
        assert_eq!(link("relative"), r"a\..\b");
        assert_eq!(fs.symlink_metadata(w("relative")).unwrap().len(), 0);
    }

    /// A link is to a file or to a directory by what it leads to when it is
    /// made, and is removed like what it is to.
    #[test]
    fn links_are_to_files_or_directories() {
        let fs = windows::Memory::default();
        put(&fs, r"C:\file", b"");
        fs.create_dir_all(w(r"C:\dir")).unwrap();
        fs.symlink(w("dir"), w(r"C:\to_dir")).unwrap();
        fs.symlink(w("file"), w(r"C:\to_file")).unwrap();

        let error = |result: std::io::Result<()>| result.unwrap_err().kind();
        assert_eq!(error(fs.remove_file(w(r"C:\to_dir"))), PermissionDenied);
        assert_eq!(error(fs.remove_dir(w(r"C:\to_file"))), NotADirectory);
        assert_eq!(error(fs.remove_dir_all(w(r"C:\to_file"))), NotADirectory);
        assert_eq!(error(fs.remove_file(w(r"C:\dir"))), PermissionDenied);
        assert_eq!(
            read(&fs, r"C:\to_dir").unwrap_err().kind(),
            PermissionDenied
        );

        // Nothing replaces a directory, or a link to one.
        assert_eq!(
            error(fs.rename(w(r"C:\file"), w(r"C:\to_dir"))),
            PermissionDenied
        );
        fs.rename(w(r"C:\file"), w(r"C:\to_file")).unwrap();

        fs.remove_dir_all(w(r"C:\to_dir")).unwrap();
        fs.create_dir_all(w(r"C:\dir\inside")).unwrap();
        fs.symlink(w("dir"), w(r"C:\to_dir")).unwrap();
        fs.remove_dir(w(r"C:\to_dir")).unwrap();
        assert!(fs.metadata(w(r"C:\dir\inside")).is_ok());
    }

    /// Going through a file is like going through what is not there.
    #[test]
    fn files_are_not_on_the_way() {
        let fs = windows::Memory::default();
        put(&fs, r"C:\file", b"");

        assert_eq!(read(&fs, r"C:\file\x").unwrap_err().kind(), NotFound);
        let error = fs.create_new(w(r"C:\file\x")).err().unwrap();
        assert_eq!(error.kind(), NotFound);
        let error = fs.create_dir_all(w(r"C:\file\x")).unwrap_err();
        assert_eq!(error.kind(), AlreadyExists);
        let error = fs.read_dir(w(r"C:\file")).unwrap_err();
        assert_eq!(error.kind(), NotADirectory);
        let error = fs.exchange(w(r"C:\file"), w(r"C:\file")).unwrap_err();
        assert_eq!(error.kind(), Unsupported);
    }

    #[test]
    fn is_not_case_sensitive_to_begin_with() {
        let fs = windows::Memory::default();
        put(&fs, r"C:\File", b"a");
        assert_eq!(read(&fs, r"C:\FILE").unwrap(), b"a");

        fs.rename(w(r"C:\file"), w(r"C:\FILE")).unwrap();
        let listed = windows_walked(fs.clone(), w(r"C:\"));
        assert_eq!(
            listed
                .iter()
                .map(|path| text(path.as_wide()))
                .collect::<Vec<_>>(),
            [r"C:\FILE"]
        );

        fs.case_sensitive(true);
        assert_eq!(read(&fs, r"C:\file").unwrap_err().kind(), NotFound);
    }

    /// Opening and reading fail once told to, reading from a file which is
    /// already open as well, while metadata can still be looked at.
    #[test]
    fn reads_fail() {
        let fs = windows::Memory::default();
        put(&fs, r"C:\dir\file", b"hello");
        fs.symlink(w(r"C:\dir\file"), w(r"C:\dir\link")).unwrap();

        assert!(!fs.fail_reads(0, 2, PermissionDenied));
        assert_eq!(
            fs.open(w(r"C:\dir\file")).err().unwrap().kind(),
            PermissionDenied
        );
        let writing = OpenOptions::new().write(true).clone();
        let error = fs.open_with(w(r"C:\dir\file"), &writing).err().unwrap();
        assert_eq!(error.kind(), PermissionDenied);
        fs.metadata(w(r"C:\dir\file")).unwrap();
        assert_eq!(read(&fs, r"C:\dir\file").unwrap(), b"hello");
        assert!(fs.fail_reads(0, 0, PermissionDenied));
        assert!(!fs.fail_reads(0, 0, PermissionDenied));

        // Those that are made before count, but metadata does not.
        let mut file = fs.open(w(r"C:\dir\file")).unwrap();
        _ = fs.fail_reads(2, 1, InvalidData);
        fs.metadata(w(r"C:\dir\file")).unwrap();
        fs.read_dir(w(r"C:\dir")).unwrap();
        fs.read_link(w(r"C:\dir\link")).unwrap();
        assert_eq!(file.read(&mut [0; 5]).unwrap_err().kind(), InvalidData);
        let mut data = [0; 5];
        assert_eq!(file.read(&mut data).unwrap(), 5);
        assert_eq!(&data, b"hello");

        _ = fs.fail_reads(0, 2, InvalidData);
        assert_eq!(fs.read_dir(w(r"C:\dir")).unwrap_err().kind(), InvalidData);
        assert_eq!(
            fs.read_link(w(r"C:\dir\link")).unwrap_err().kind(),
            InvalidData
        );
        assert!(fs.fail_reads(0, 0, InvalidData));

        // Reading from a file that is open to write to it as well, which
        // writes to it do not count for, until it is turned off.
        let both = OpenOptions::new().read(true).write(true).clone();
        let mut file = fs.open_with(w(r"C:\dir\file"), &both).unwrap();
        _ = fs.fail_reads(0, 3, InvalidData);
        file.write_all(b"J").unwrap();
        assert_eq!(file.read(&mut [0; 4]).unwrap_err().kind(), InvalidData);
        assert!(fs.fail_reads(0, 0, InvalidData));
        assert_eq!(file.read(&mut data).unwrap(), 4);
        assert_eq!(&data[..4], b"ello");
        assert_eq!(read(&fs, r"C:\dir\file").unwrap(), b"Jello");

        // Changes fail on their own.
        _ = fs.fail_reads(0, 1, InvalidData);
        fs.create_dir_all(w(r"C:\other")).unwrap();
        assert!(!fs.fail(0, 0));
        assert!(!fs.fail_reads(0, 0, InvalidData));
    }

    /// A path that ends with a separator has to lead to a directory, or a
    /// link to one, and nothing else can be made at one.
    #[test]
    fn trailing_separators() {
        let fs = windows::Memory::new_ntfs();
        put(&fs, r"C:\file", b"x");
        fs.create_dir_all(w(r"C:\dir")).unwrap();
        fs.symlink(w("file"), w(r"C:\to_file")).unwrap();
        fs.symlink(w("dir"), w(r"C:\to_dir")).unwrap();
        fs.symlink(w("missing"), w(r"C:\dangling")).unwrap();

        for path in [r"C:\file\", r"C:\file/", r"C:\to_file\", r"C:\dangling\"] {
            let kind = |result: std::io::Result<()>| result.unwrap_err().kind();
            assert_eq!(kind(fs.metadata(w(path)).map(drop)), NotADirectory);
            assert_eq!(kind(fs.symlink_metadata(w(path)).map(drop)), NotADirectory);
            assert_eq!(kind(fs.open(w(path)).map(drop)), NotADirectory);
            assert_eq!(kind(fs.create_new(w(path)).map(drop)), NotADirectory);
            assert_eq!(kind(fs.remove_file(w(path))), NotADirectory);
            assert_eq!(kind(fs.rename(w(path), w(r"C:\moved"))), NotADirectory);
            assert_eq!(kind(fs.hard_link(w(path), w(r"C:\linked"))), NotADirectory);
        }

        // Nothing but a directory can be made where nothing is either, but a
        // hard link can be.
        let kind = |result: std::io::Result<()>| result.unwrap_err().kind();
        assert_eq!(kind(fs.create_new(w(r"C:\new\")).map(drop)), NotADirectory);
        assert_eq!(kind(fs.symlink(w("file"), w(r"C:\new\"))), NotADirectory);
        assert_eq!(kind(fs.copy(w(r"C:\file"), w(r"C:\new\"))), NotADirectory);
        assert_eq!(kind(fs.copy(w(r"C:\file\"), w(r"C:\new"))), NotADirectory);
        fs.hard_link(w(r"C:\file"), w(r"C:\hard\")).unwrap();
        fs.create_dir_all(w(r"C:\made\")).unwrap();

        // What is a directory is as it was.
        assert!(fs.metadata(w(r"C:\dir\")).unwrap().is_dir());
        assert!(fs.metadata(w(r"C:\to_dir\")).unwrap().is_dir());
        assert_eq!(
            kind(fs.create_new(w(r"C:\dir\")).map(drop)),
            PermissionDenied
        );

        // Unless the separator is ignored.
        fs.strict_trailing_separators(false);
        assert_eq!(fs.metadata(w(r"C:\file\")).unwrap().len(), 1);
        fs.create_new(w(r"C:\new\")).unwrap();
        fs.rename(w(r"C:\new\"), w(r"C:\renamed")).unwrap();
        assert_eq!(
            windows_walked(fs.clone(), w(r"C:\")),
            [
                w(r"C:\dangling"),
                w(r"C:\file"),
                w(r"C:\hard"),
                w(r"C:\renamed")
            ]
            .into_iter()
            .chain([w(r"C:\to_dir"), w(r"C:\to_file")])
            .map(windows::PathBuf::from)
            .collect::<Vec<_>>()
        );
    }

    /// A file is put where a link leads if nothing is there, but not where a
    /// path or a link says that a directory is.
    #[test]
    fn puts_through_links() {
        let fs = windows::Memory::new_ntfs();
        fs.create_dir_all(w(r"C:\dir")).unwrap();
        fs.create_dir_all(w(r"C:\other")).unwrap();
        fs.symlink(w(r"..\other\file"), w(r"C:\dir\up")).unwrap();
        fs.symlink(w(r"dir\up"), w(r"C:\link")).unwrap();
        fs.symlink(w(r"missing\file"), w(r"C:\nowhere")).unwrap();
        fs.symlink_dir(w("new"), w(r"C:\to_dir")).unwrap();

        put(&fs, r"C:\link", b"one");
        assert_eq!(read(&fs, r"C:\other\file").unwrap(), b"one");
        put(&fs, r"C:\link", b"two");
        assert_eq!(read(&fs, r"C:\other\file").unwrap(), b"two");

        for link in [r"C:\link", r"C:\dir\up"] {
            assert!(fs.symlink_metadata(w(link)).unwrap().is_symlink());
        }

        let kind = |path: &str| fs.put(w(path), b"x").unwrap_err().kind();
        assert_eq!(kind(r"C:\nowhere"), NotFound);
        assert_eq!(kind(r"C:\to_dir"), AlreadyExists);
        assert_eq!(kind(r"C:\new\"), NotADirectory);
        assert_eq!(fs.metadata(w(r"C:\new")).unwrap_err().kind(), NotFound);
    }

    /// What is open is in the way of what replaces it or moves what it is in,
    /// unless it is set not to be.
    #[test]
    fn open_files() {
        for fs in [windows::Memory::new(), windows::Memory::new_ntfs()] {
            fs.create_dir_all(w(r"C:\dir\sub")).unwrap();
            put(&fs, r"C:\dir\sub\file", b"x");
            put(&fs, r"C:\a", b"a");
            put(&fs, r"C:\b", b"b");
            let rename = |from: &str, to: &str| fs.rename(w(from), w(to)).map_err(|e| e.kind());
            let write = OpenOptions::new().write(true).clone();

            let reader = fs.open(w(r"C:\a")).unwrap();
            let writer = fs.open_with(w(r"C:\a"), &write).unwrap();
            assert_eq!(rename(r"C:\b", r"C:\a"), Err(PermissionDenied));
            drop(reader);
            assert_eq!(rename(r"C:\b", r"C:\a"), Err(PermissionDenied));

            // It can be moved itself, and is in the way where it is then.
            assert_eq!(rename(r"C:\a", r"C:\c"), Ok(()));
            assert_eq!(rename(r"C:\b", r"C:\c"), Err(PermissionDenied));
            drop(writer);
            assert_eq!(rename(r"C:\b", r"C:\c"), Ok(()));

            let made = fs.create_new(w(r"C:\a")).unwrap();
            assert_eq!(rename(r"C:\c", r"C:\a"), Err(PermissionDenied));
            drop(made);

            let inside = fs.open(w(r"C:\dir\sub\file")).unwrap();
            assert_eq!(rename(r"C:\dir", r"C:\to"), Err(PermissionDenied));
            assert_eq!(rename(r"C:\dir", r"C:\DIR"), Err(PermissionDenied));
            drop(inside);

            let mut entries = fs.read_dir(w(r"C:\dir\sub")).unwrap();
            assert_eq!(rename(r"C:\dir", r"C:\to"), Err(PermissionDenied));
            assert_eq!(rename(r"C:\dir\sub", r"C:\dir\other"), Ok(()));
            // It is closed once there is nothing more to read.
            assert_eq!(entries.by_ref().count(), 1);
            assert_eq!(rename(r"C:\dir", r"C:\to"), Ok(()));

            // Only the name that it was opened by is in the way, which can be
            // through a link.
            put(&fs, r"C:\one", b"x");
            put(&fs, r"C:\new", b"n");
            fs.create_dir_all(w(r"C:\in")).unwrap();
            fs.hard_link(w(r"C:\one"), w(r"C:\two")).unwrap();
            fs.hard_link(w(r"C:\one"), w(r"C:\in\three")).unwrap();
            fs.symlink(w("one"), w(r"C:\link")).unwrap();
            let open = fs.lock(w(r"C:\LINK")).unwrap();
            assert_eq!(rename(r"C:\in", r"C:\out"), Ok(()));
            assert_eq!(rename(r"C:\new", r"C:\two"), Ok(()));
            assert_eq!(rename(r"C:\two", r"C:\one"), Err(PermissionDenied));

            // Nor is it once something else has the name.
            fs.remove_file(w(r"C:\one")).unwrap();
            put(&fs, r"C:\one", b"y");
            assert_eq!(rename(r"C:\two", r"C:\one"), Ok(()));
            drop(open);

            fs.strict_open_files(false);
            let _a = fs.open(w(r"C:\a")).unwrap();
            let _file = fs.open(w(r"C:\to\other\file")).unwrap();
            assert_eq!(rename(r"C:\c", r"C:\a"), Ok(()));
            assert_eq!(rename(r"C:\to", r"C:\dir"), Ok(()));
        }
    }

    /// What a file that is locked fails with when it is read or written, also
    /// once it has no name.
    #[test]
    fn locked_errors() {
        for (fs, raw, kind) in [
            (windows::Memory::new(), None, Some(ResourceBusy)),
            (windows::Memory::new_ntfs(), Some(33), None),
        ] {
            let check = |error: std::io::Error| {
                assert_eq!(error.raw_os_error(), raw);

                if let Some(kind) = kind {
                    assert_eq!(error.kind(), kind);
                }
            };

            put(&fs, r"C:\file", b"x");
            let mut open = fs.open(w(r"C:\file")).unwrap();
            let lock = fs.lock(w(r"C:\file")).unwrap();

            check(read(&fs, r"C:\file").unwrap_err());
            check(fs.put(w(r"C:\file"), b"y").unwrap_err());
            check(fs.copy(w(r"C:\file"), w(r"C:\copy")).unwrap_err());

            // There is nothing to read to copy one that is empty.
            put(&fs, r"C:\empty", b"");
            let empty = fs.lock(w(r"C:\empty")).unwrap();
            fs.copy(w(r"C:\empty"), w(r"C:\copy")).unwrap();
            fs.remove_file(w(r"C:\copy")).unwrap();
            drop(empty);

            // It is not replaced either, since what has it locked has it open.
            put(&fs, r"C:\other", b"y");
            let error = fs.rename(w(r"C:\other"), w(r"C:\file")).unwrap_err();
            assert_eq!(error.kind(), PermissionDenied);
            assert_eq!(fs.metadata(w(r"C:\other")).unwrap().len(), 1);
            assert_eq!(open.read(&mut []).unwrap(), 0);

            fs.remove_file(w(r"C:\file")).unwrap();
            check(open.read(&mut [0]).unwrap_err());
            drop(lock);
            assert_eq!(open.read(&mut [0]).unwrap(), 1);

            // Which goes for writing it alone while the lock is shared.
            let one = fs.lock_shared(w(r"C:\other")).unwrap();
            let two = fs.lock_shared(w(r"C:\other")).unwrap();
            assert_eq!(read(&fs, r"C:\other").unwrap(), b"y");
            fs.copy(w(r"C:\other"), w(r"C:\copy")).unwrap();
            check(fs.put(w(r"C:\other"), b"z").unwrap_err());
            drop(one);
            check(fs.put(w(r"C:\other"), b"z").unwrap_err());
            let error = fs.rename(w(r"C:\copy"), w(r"C:\other")).unwrap_err();
            assert_eq!(error.kind(), PermissionDenied);
            drop(two);
            fs.put(w(r"C:\other"), b"z").unwrap();
        }
    }

    /// Where Windows gives another error than the one that says most.
    #[test]
    fn native_errors() {
        let fs = windows::Memory::new_ntfs();
        let long = "n".repeat(256);
        put(&fs, r"C:\file", b"x");
        fs.create_dir_all(w(r"C:\dir")).unwrap();

        let error = fs.read_link(w(r"C:\file")).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(4390));
        let error = fs.read_link(w(r"C:\dir")).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(4390));
        assert_eq!(fs.read_link(w(r"C:\missing")).unwrap_err().kind(), NotFound);

        let kind = |result: std::io::Result<()>| result.unwrap_err().kind();
        let rename = |to: &str| kind(fs.rename(w(r"C:\file"), w(to)));
        assert_eq!(rename(r"C:\file\into"), InvalidInput);
        assert_eq!(rename(r"C:\missing\into"), NotFound);
        assert_eq!(
            kind(fs.rename(w(r"C:\missing"), w(r"C:\file\into"))),
            NotFound
        );

        // A link made at a directory written with a separator after it.
        let symlink = |path: &str| kind(fs.symlink(w("file"), w(path)));
        assert_eq!(symlink(r"C:\dir\"), PermissionDenied);
        assert_eq!(symlink(r"C:\dir"), AlreadyExists);

        // A name that is too long is not one when it is the last, and is not
        // found on the way.
        let stat = |path: &str| kind(fs.metadata(w(path)).map(drop));
        assert_eq!(stat(&format!(r"C:\{long}")), InvalidFilename);
        assert_eq!(stat(&format!(r"C:\{long}\f")), NotFound);
        assert_eq!(stat(&format!(r"C:\dir\{long}\f")), NotFound);
        assert_eq!(
            kind(fs.create_dir_all(w(&format!(r"C:\{long}\f")))),
            InvalidFilename
        );

        fs.native_errors(false);
        let error = fs.read_link(w(r"C:\file")).unwrap_err();
        assert_eq!(error.kind(), InvalidInput);
        assert_eq!(rename(r"C:\file\into"), NotFound);
        assert_eq!(stat(&format!(r"C:\{long}\f")), InvalidFilename);
        assert_eq!(symlink(r"C:\dir\"), AlreadyExists);
    }

    /// Directories on the way to one that is made are each made as the last
    /// name of a path, like `std::fs::create_dir_all` makes them, which loses
    /// dots and spaces at the end, and are then not found on the way, where
    /// they keep them.
    #[test]
    fn trimmed_parents() {
        for fs in [windows::Memory::new(), windows::Memory::new_ntfs()] {
            let kind = |path: &str| fs.create_dir_all(w(path)).unwrap_err().kind();

            fs.create_dir_all(w(r"C:\d")).unwrap();
            assert_eq!(kind(r"C:\d..\e"), NotFound);
            assert_eq!(kind(r"C:\made..\e"), NotFound);
            assert_eq!(kind(r"C:\space \e"), NotFound);
            assert_eq!(kind(r"C:\...\e"), NotFound);
            assert!(windows_walked(fs.clone(), w(r"C:\")).is_empty());
            assert!(fs.metadata(w(r"C:\made")).unwrap().is_dir());
            assert!(fs.metadata(w(r"C:\space")).unwrap().is_dir());

            // One dot on the way is left out anyway.
            fs.create_dir_all(w(r"C:\one.\e")).unwrap();
            assert!(fs.metadata(w(r"C:\one\e")).unwrap().is_dir());

            // What is in the way is still in the way.
            put(&fs, r"C:\file", b"x");
            assert_eq!(kind(r"C:\file..\e"), AlreadyExists);

            // Taken as it is after `\\?\`.
            fs.create_dir_all(w(r"\\?\C:\d..\e")).unwrap();
            assert!(fs.metadata(w(r"C:\d..\e")).unwrap().is_dir());
        }
    }

    /// `NUL` is the null device in any directory, in any case.
    #[test]
    fn nul_device() {
        let fs = windows::Memory::new_ntfs();
        fs.create_dir_all(w(r"C:\dir")).unwrap();

        for path in [
            r"C:\NUL",
            r"C:\dir\nul",
            r"C:\missing\Nul",
            r"C:\dir\NUL. ",
            "nul",
            r"\\.\NUL",
            r"\\?\NUL",
        ] {
            fs.create_new(w(path)).unwrap().write_all(b"gone").unwrap();
            let options = OpenOptions::new().append(true).clone();
            fs.open_with(w(path), &options)
                .unwrap()
                .write_all(b"gone")
                .unwrap();
            assert_eq!(read(&fs, path).unwrap(), b"", "{path}");
        }

        assert!(windows_walked(fs.clone(), w(r"C:\")).is_empty());

        // Not after `\\?\`, or before a separator.
        fs.create_new(w(r"\\?\C:\dir\NUL"))
            .unwrap()
            .write_all(b"kept")
            .unwrap();
        assert_eq!(read(&fs, r"\\?\C:\dir\NUL").unwrap(), b"kept");
        assert_eq!(fs.metadata(w(r"C:\NUL\")).unwrap_err().kind(), NotFound);

        fs.nul_device(false);
        fs.create_new(w(r"C:\NUL"))
            .unwrap()
            .write_all(b"kept")
            .unwrap();
        assert_eq!(read(&fs, r"C:\nul").unwrap(), b"kept");
        assert_eq!(
            windows_walked(fs.clone(), w(r"C:\")),
            [
                windows::PathBuf::from(w(r"C:\NUL")),
                windows::PathBuf::from(w(r"C:\dir\NUL"))
            ]
        );
    }

    /// Move a file, by copying and removing it if it is to another filesystem.
    fn move_file(fs: &windows::Memory, from: &str, to: &str) -> std::io::Result<()> {
        match fs.rename(w(from), w(to)) {
            Err(e) if e.kind() == CrossesDevices => {
                fs.copy(w(from), w(to))?;
                fs.remove_file(w(from))
            }
            result => result,
        }
    }

    /// Which another drive is as well.
    #[test]
    fn moves_between_filesystems() {
        let fs = windows::Memory::new();
        fs.add_drive(b'D').unwrap();
        fs.add_filesystem(w(r"C:\mnt\usb")).unwrap();

        // Which it already is.
        fs.add_filesystem(w(r"C:\mnt\usb")).unwrap();
        fs.add_filesystem(w(r"D:\")).unwrap();

        for to in [r"D:\file", r"C:\mnt\usb\file"] {
            put(&fs, r"C:\file", b"hello");
            move_file(&fs, r"C:\file", to).unwrap();
            assert_eq!(read(&fs, to).unwrap(), b"hello");
            let error = fs.metadata(w(r"C:\file")).unwrap_err();
            assert_eq!(error.kind(), NotFound);
        }

        // Within one it is only given another name.
        let id = fs.metadata(w(r"D:\file")).unwrap().id();
        assert_ne!(fs.metadata(w(r"C:\mnt\usb\file")).unwrap().id(), id);
        fs.create_dir_all(w(r"D:\dir")).unwrap();
        move_file(&fs, r"D:\file", r"D:\dir\file").unwrap();
        assert_eq!(fs.metadata(w(r"D:\dir\file")).unwrap().id(), id);
    }

    /// Like moving something to the trash, which is not to copy it.
    #[test]
    fn refuses_between_filesystems() {
        let fs = windows::Memory::new();
        fs.add_drive(b'D').unwrap();
        fs.add_filesystem(w(r"C:\mnt")).unwrap();
        put(&fs, r"C:\trash\old", b"old");
        put(&fs, r"C:\mnt\dir\file", b"hello");
        put(&fs, r"D:\dir\file", b"hello");
        fs.symlink(w(r"D:\dir"), w(r"C:\link")).unwrap();

        let before = windows_walked(fs.clone(), w(r"C:\"));

        for (from, to) in [
            (r"C:\mnt\dir\file", r"C:\trash\file"),
            (r"C:\mnt\dir", r"C:\trash\dir"),
            (r"C:\mnt\dir\file", r"D:\file"),
            (r"D:\dir\file", r"C:\trash\old"),
            (r"C:\link\file", r"C:\trash\file"),
        ] {
            let error = fs.rename(w(from), w(to)).unwrap_err();
            assert_eq!(error.kind(), CrossesDevices, "{from} to {to}");
        }

        for (original, path) in [
            (r"C:\mnt\dir\file", r"C:\trash\file"),
            (r"C:\link\file", r"C:\trash\file"),
            (r"C:\trash\old", r"D:\old"),
        ] {
            let error = fs.hard_link(w(original), w(path)).unwrap_err();
            assert_eq!(error.kind(), CrossesDevices, "{original} to {path}");
        }

        assert_eq!(windows_walked(fs.clone(), w(r"C:\")), before);
        assert_eq!(read(&fs, r"D:\dir\file").unwrap(), b"hello");

        fs.hard_link(w(r"D:\dir\file"), w(r"C:\link\linked"))
            .unwrap();
    }

    #[test]
    fn other_filesystems_are_busy() {
        let fs = windows::Memory::new();
        fs.add_filesystem(w(r"C:\mnt")).unwrap();
        put(&fs, r"C:\full\file", b"");

        let kind = |result: std::io::Result<()>| result.unwrap_err().kind();

        let moved = fs.rename(w(r"C:\mnt"), w(r"C:\moved"));
        assert_eq!(kind(moved), ResourceBusy);
        assert_eq!(kind(fs.remove_dir(w(r"C:\mnt"))), ResourceBusy);

        let added = fs.add_filesystem(w(r"C:\full\file"));
        assert_eq!(kind(added), NotADirectory);
        let added = fs.add_filesystem(w(r"C:\full"));
        assert_eq!(kind(added), DirectoryNotEmpty);
    }

    /// Falling back to a copy where hard links are refused, which only they
    /// are.
    #[test]
    fn copies_what_can_not_be_linked() {
        const ERROR_INVALID_FUNCTION: i32 = 1;

        let fs = windows::Memory::new();
        put(&fs, r"C:\file", b"hello");

        fs.before_change(|_, change| match change.name() {
            "hard_link" => Err(std::io::Error::from_raw_os_error(ERROR_INVALID_FUNCTION)),
            _ => Ok(()),
        });

        let link = w(r"C:\link");
        let error = fs.hard_link(w(r"C:\file"), &link).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(ERROR_INVALID_FUNCTION));
        fs.copy(w(r"C:\file"), &link).unwrap();
        assert_eq!(read(&fs, r"C:\link").unwrap(), b"hello");
    }

    /// Someone else takes a name right before it is linked to, which is not
    /// replaced.
    #[test]
    fn names_are_taken_before_linking() {
        let fs = windows::Memory::new();
        put(&fs, r"C:\file", b"hello");

        fs.before_change(|fs, change| match change.name() {
            "hard_link" if text(change.path().as_wide()) == r"C:\link" => {
                fs.put(change.path(), b"taken")
            }
            _ => Ok(()),
        });

        let error = fs.hard_link(w(r"C:\file"), w(r"C:\link")).unwrap_err();
        assert_eq!(error.kind(), AlreadyExists);
        fs.hard_link(w(r"C:\file"), w(r"C:\link1")).unwrap();
        assert_eq!(read(&fs, r"C:\link").unwrap(), b"taken");
        assert_eq!(read(&fs, r"C:\link1").unwrap(), b"hello");
    }

    /// Every change is told of with the paths that it was given, other than
    /// those that are made to fail and those that are made while told.
    #[test]
    fn tells_before_each_change() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let fs = windows::Memory::new();
        put(&fs, r"C:\file", b"hello");

        fs.before_change({
            let seen = seen.clone();

            move |fs, change| {
                seen.lock().unwrap().push(change.to_string());
                fs.put(w(r"C:\meanwhile"), b"")
            }
        });

        put(&fs, r"c:/file", b"hello");
        let mut file = fs.create_new(w("new")).unwrap();
        file.write_all(b"hello").unwrap();

        for only_read in [true, false] {
            file.raw_set_permissions(windows::Permissions::from_readonly(only_read).into())
                .unwrap();
        }

        fs.create_dir_all(w(r"C:\dir")).unwrap();

        let mut permissions = fs.metadata(w(r"C:\file")).unwrap().permissions();
        permissions.set_readonly(true);
        fs.set_permissions(w(r"C:\file"), permissions).unwrap();

        fs.rename(w("new"), w("renamed")).unwrap();
        _ = fs.fail(0, 1);
        assert!(fs.remove_file(w("renamed")).is_err());
        fs.remove_file(w("renamed")).unwrap();
        fs.remove_dir(w(r"C:\dir")).unwrap();

        assert_eq!(
            *seen.lock().unwrap(),
            [
                "writing to c:/file",
                "creating new",
                "writing to new",
                "making new read-only",
                "making new writable",
                r"creating C:\dir",
                r"making C:\file read-only",
                "moving new to renamed",
                "removing renamed",
                r"removing C:\dir",
            ]
        );
    }
}

/// Setting the permissions of an open file is a change like any other, which can
/// fail and which other things can be done before, whatever it is open for.
#[test]
fn open_permissions_are_a_change() {
    use crate::{unix, windows};

    let mode = |fs: &unix::Memory, path: &[u8]| fs.metadata(path).unwrap().permissions().mode();
    let private = unix::Permissions::from_mode(0o600).into();

    for write in [false, true] {
        let fs = unix::Memory::new();
        fs.put(b"/file", b"hello").unwrap();
        let options = unix::OpenOptions::new().read(true).write(write).clone();
        let file = fs.open_with(b"/file", &options).unwrap();

        _ = fs.fail(0, 1);
        file.raw_set_permissions(private).unwrap_err();
        assert!(fs.fail(0, 0));
        assert_eq!(mode(&fs, b"/file"), 0o644);

        // Something takes the name of the file right before it is set.
        fs.later(0, |fs| {
            fs.rename(b"/file", b"/moved").unwrap();
            fs.put(b"/file", b"other").unwrap();
        });
        file.raw_set_permissions(private).unwrap();
        assert_eq!(mode(&fs, b"/moved"), 0o600);
        assert_eq!(mode(&fs, b"/file"), 0o644);
    }

    let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
    let fs = windows::Memory::new();
    let file = fs.create_new(w(r"C:\file")).unwrap();
    let readonly = || fs.metadata(w(r"C:\file")).unwrap().permissions().readonly();
    let permissions = windows::Permissions::from_readonly(true).into();
    _ = fs.fail(0, 1);
    file.raw_set_permissions(permissions).unwrap_err();
    assert!(fs.fail(0, 0));
    assert!(!readonly());
    file.raw_set_permissions(permissions).unwrap();
    assert!(readonly());
}

/// What is hidden is so by every name that it has, wherever it is moved, and a
/// copy of it is as well.
#[test]
fn what_is_hidden_on_windows() {
    use crate::windows;

    const READONLY: u32 = 0x1;
    const HIDDEN: u32 = 0x2;
    const DIRECTORY: u32 = 0x10;
    const NORMAL: u32 = 0x80;
    const REPARSE_POINT: u32 = 0x400;

    let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
    let fs = windows::Memory::new();
    fs.create_dir_all(w(r"C:\dir")).unwrap();
    fs.put(w(r"C:\file"), b"hello").unwrap();
    fs.symlink_dir(w("dir"), w(r"C:\to_dir")).unwrap();
    fs.symlink_file(w("file"), w(r"C:\to_file")).unwrap();

    let check = |expected: &[(&str, u32)]| {
        let entries = fs
            .read_dir(w(r"C:\"))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let attributes = entry.metadata().unwrap().file_attributes();
                (entry.into_file_name().into_vec(), attributes)
            })
            .collect::<Vec<_>>();

        let expected = expected
            .iter()
            .map(|(name, attributes)| (w(name), *attributes));
        assert_eq!(entries, expected.collect::<Vec<_>>());
    };

    check(&[
        ("dir", DIRECTORY),
        ("file", NORMAL),
        ("to_dir", REPARSE_POINT | DIRECTORY),
        ("to_file", REPARSE_POINT),
    ]);

    for path in [r"C:\dir", r"C:\file", r"C:\to_dir"] {
        fs.set_hidden(w(path), true).unwrap();
    }

    let readonly = windows::Permissions::from_readonly(true);
    fs.set_permissions(w(r"C:\file"), readonly).unwrap();
    fs.hard_link(w(r"C:\file"), w(r"C:\linked")).unwrap();
    fs.copy(w(r"C:\file"), w(r"C:\copy")).unwrap();
    fs.rename(w(r"C:\file"), w(r"C:\moved")).unwrap();
    fs.rename(w(r"C:\dir"), w(r"C:\sub")).unwrap();

    check(&[
        ("copy", READONLY | HIDDEN),
        ("linked", READONLY | HIDDEN),
        ("moved", READONLY | HIDDEN),
        ("sub", DIRECTORY | HIDDEN),
        ("to_dir", REPARSE_POINT | DIRECTORY | HIDDEN),
        ("to_file", REPARSE_POINT),
    ]);

    let writable = windows::Permissions::from_readonly(false);
    fs.set_permissions(w(r"C:\linked"), writable).unwrap();
    fs.set_hidden(w(r"C:\linked"), false).unwrap();
    fs.set_hidden(w(r"C:\sub"), false).unwrap();

    check(&[
        ("copy", READONLY | HIDDEN),
        ("linked", NORMAL),
        ("moved", NORMAL),
        ("sub", DIRECTORY),
        ("to_dir", REPARSE_POINT | DIRECTORY | HIDDEN),
        ("to_file", REPARSE_POINT),
    ]);

    let error = fs.set_hidden(w(r"C:\missing"), true).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
}

/// Times far from the Unix epoch are kept as they are, as is all that the
/// platform can tell apart.
#[test]
fn modified_times_far_away() {
    use std::time::{Duration, UNIX_EPOCH};

    let fs = Memory::new();
    fs.put("/file", b"hello").unwrap();
    let year = Duration::from_secs(366 * 24 * 60 * 60);

    for time in [
        UNIX_EPOCH + year * 5_000,
        UNIX_EPOCH - year * 350,
        UNIX_EPOCH - Duration::new(1_000_000_000, 500),
    ] {
        let times = FileTimes::new().set_modified(time);
        fs.set_times(Path::new("/file"), times).unwrap();
        let found = fs.metadata(Path::new("/file")).unwrap().modified().unwrap();
        assert_eq!(found, time);
        assert_eq!(std::time::SystemTime::from(found), time);
    }
}

/// What Windows can't keep is refused wherever this runs, and what it can't
/// tell apart is left out.
#[test]
fn modified_times_on_windows() {
    use crate::time::{Time, Times};
    use std::time::Duration;

    let set = |modified| {
        let times = Times {
            modified: Some(modified),
            created: None,
        };
        times.for_windows().map(|times| times.modified.unwrap())
    };

    let first = Time::from_secs(-11_644_473_600);
    let last = crate::windows::SystemTime::from_filetime(u64::MAX).to_unix();
    let step = Duration::from_nanos(100);

    for time in [first + step, Time::UNIX_EPOCH, last] {
        assert_eq!(set(time).unwrap(), time);
        assert_eq!(set(time + Duration::from_nanos(99)).unwrap(), time);
    }

    for time in [first - step, first, last + step] {
        assert_eq!(set(time).unwrap_err().kind(), ErrorKind::InvalidInput);
    }
}

/// Changes get times that can be told apart on Windows as well, even from a
/// clock that has given one on Unix in between.
#[test]
fn clocks_on_windows() {
    use std::time::Duration;

    let clock = Clock::manual();
    clock.advance(Duration::from_nanos(150)).unwrap();
    let a = clock.now_on_windows().to_unix();
    let b = clock.now();
    let c = clock.now_on_windows().to_unix();
    let d = clock.now_on_windows().to_unix();
    assert_eq!(
        [a, b, c, d].map(|time| time.subsec_nanos()),
        [100, 101, 200, 300]
    );

    let frozen = Clock::frozen();
    frozen.advance(Duration::from_nanos(150)).unwrap();
    assert_eq!(frozen.now_on_windows().to_unix().subsec_nanos(), 100);
    assert_eq!(frozen.now().subsec_nanos(), 150);
}

/// A file written through a handle gets its time from the clock that the
/// filesystem has when it is written to, even one that it was given while the
/// file was open.
#[test]
fn clocks_reach_open_files() {
    use std::time::{Duration, UNIX_EPOCH};

    let fs = Memory::new();
    let path = Path::new("/file");
    let mut file = fs.create_new(path).unwrap();

    let clock = Clock::frozen();
    clock.set(UNIX_EPOCH + Duration::from_secs(5)).unwrap();
    fs.set_clock(clock.clone());
    file.write_all(b"hello").unwrap();
    let modified = || fs.metadata(path).unwrap().modified().unwrap();
    assert_eq!(modified(), UNIX_EPOCH + Duration::from_secs(5));

    clock.advance(Duration::from_secs(1)).unwrap();
    file.write_all(b" there").unwrap();
    file.set_len(3).unwrap();
    assert_eq!(modified(), UNIX_EPOCH + Duration::from_secs(6));
}

/// A manual clock gives every change its own time, and moves only by as much
/// as it is told to otherwise.
#[test]
fn manual_clocks_tick() {
    use std::time::{Duration, UNIX_EPOCH};

    let step = Duration::from_nanos(if cfg!(windows) { 100 } else { 1 });
    let clock = Clock::manual();
    let fs = Memory::new();
    fs.set_clock(clock.clone());
    let modified = |path: &str| fs.metadata(Path::new(path)).unwrap().modified().unwrap();

    fs.create_dir_all(Path::new("/dir")).unwrap();
    assert_eq!(modified("/dir"), UNIX_EPOCH);
    fs.put("/dir/a", b"a").unwrap();
    assert_eq!(modified("/dir/a"), UNIX_EPOCH + step * 2);
    assert_eq!(modified("/dir"), UNIX_EPOCH + step * 3);
    assert_eq!(clock.time(), modified("/dir"));

    clock.advance(Duration::from_secs(1)).unwrap();
    fs.put("/dir/a", b"b").unwrap();
    let later = modified("/dir") + Duration::from_secs(1);
    assert_eq!(modified("/dir/a"), later);

    // It can be set back, which nothing else does.
    clock.set(UNIX_EPOCH).unwrap();
    fs.put("/dir/a", b"c").unwrap();
    assert_eq!(modified("/dir/a"), UNIX_EPOCH);
}

/// One clock can be shared, and one of the system can't be moved by hand.
#[test]
fn clocks_are_shared() {
    use std::time::{Duration, UNIX_EPOCH};

    let clock = Clock::frozen();
    let (a, b) = (Memory::new(), Memory::new());
    a.set_clock(clock.clone());
    b.set_clock(clock.clone());
    clock.advance(Duration::from_secs(1)).unwrap();
    a.put("/a", b"a").unwrap();
    b.put("/b", b"b").unwrap();

    let time = UNIX_EPOCH + Duration::from_secs(1);
    assert_eq!(
        a.metadata(Path::new("/a")).unwrap().modified().unwrap(),
        time
    );
    assert_eq!(
        b.metadata(Path::new("/b")).unwrap().modified().unwrap(),
        time
    );
    assert_eq!(b.clock().time(), time);

    let system = Memory::new().clock();
    let error = system.advance(Duration::from_secs(1)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    let error = system.set(UNIX_EPOCH).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}

/// When something was created stays as it is whatever is done to it, and is
/// kept by what is staged on top of it.
#[test]
fn created_times() {
    use std::time::{Duration, UNIX_EPOCH};

    let clock = Clock::frozen();
    let fs = Memory::new();
    fs.set_clock(clock.clone());
    fn created(fs: &(impl Clone + Into<crate::Filesystem>), path: &str) -> crate::SystemTime {
        let fs: crate::Filesystem = fs.clone().into();
        fs.symlink_metadata(Path::new(path))
            .unwrap()
            .created()
            .unwrap()
    }

    fs.create_dir_all(Path::new("/dir")).unwrap();
    fs.put("/dir/file", b"hello").unwrap();
    fs.symlink(Path::new("file"), Path::new("/dir/link"))
        .unwrap();

    clock.advance(Duration::from_secs(1)).unwrap();
    fs.put("/dir/file", b"there").unwrap();
    fs.rename(Path::new("/dir/file"), Path::new("/dir/moved"))
        .unwrap();
    fs.put("/dir/other", b"other").unwrap();

    for path in ["/dir", "/dir/moved", "/dir/link"] {
        assert_eq!(created(&fs, path), UNIX_EPOCH, "{path}");
    }

    let later = UNIX_EPOCH + Duration::from_secs(1);
    assert_eq!(created(&fs, "/dir/other"), later);
    assert_eq!(
        fs.metadata(Path::new("/dir/moved"))
            .unwrap()
            .modified()
            .unwrap(),
        later
    );

    let staged = crate::Staged::new(fs.clone());
    clock.advance(Duration::from_secs(1)).unwrap();
    let options = OpenOptions::new().write(true).truncate(true).clone();
    let mut file = staged.open_with(Path::new("/dir/moved"), &options).unwrap();
    file.write_all(b"staged").unwrap();
    staged.create_new(Path::new("/dir/new")).unwrap();
    assert_eq!(created(&staged, "/dir/moved"), UNIX_EPOCH);
    assert_eq!(created(&staged, "/dir/new"), later + Duration::from_secs(1));
}

/// How many names something has follows from what is done to it, and how many
/// blocks it takes from how long it is.
#[test]
fn names_and_blocks() {
    let fs = crate::unix::Memory::new();
    let look = |path: &[u8]| {
        let metadata = fs.symlink_metadata(path).unwrap();
        (metadata.nlink(), metadata.blocks())
    };

    fs.create_dir_all(b"/dir/deeper").unwrap();
    assert_eq!(look(b"/"), (1, 0));
    assert_eq!(look(b"/dir"), (1, 0));

    for (len, blocks) in [(0, 0), (1, 1), (512, 1), (513, 2), (1024, 2)] {
        fs.put(b"/file", &[0; 1024][..len]).unwrap();
        assert_eq!(look(b"/file"), (1, blocks), "{len}");
    }

    let mut open = fs.create_new(b"/open").unwrap();
    fs.hard_link(b"/open", b"/dir/hard").unwrap();
    open.write_all(&[0; 513]).unwrap();
    assert_eq!(look(b"/dir/hard"), (2, 2));
    fs.exchange(b"/open", b"/file").unwrap();
    assert_eq!(look(b"/open"), (1, 2));
    assert_eq!(look(b"/file"), (2, 2));
    fs.remove_dir_all(b"/dir").unwrap();
    assert_eq!(look(b"/file"), (1, 2));

    // What is open is still there once it has no name.
    fs.rename(b"/open", b"/file").unwrap();
    assert_eq!(look(b"/file"), (1, 2));
    open.set_len(1).unwrap();
    let metadata = crate::file::stat(&open).unwrap();
    assert_eq!((metadata.nlink, metadata.blocks), (Some(0), Some(1)));

    fs.symlink(b"file", b"/link").unwrap();
    assert_eq!(look(b"/link"), (1, 1));
    fs.hard_link(b"/link", b"/other").unwrap();
    assert_eq!(look(b"/link"), (2, 1));
    fs.remove_file(b"/link").unwrap();
    assert_eq!(look(b"/other"), (1, 1));

    // Neither is the other name taken for another when it differs by case.
    fs.case_sensitive(false);
    fs.hard_link(b"/file", b"/two").unwrap();
    fs.rename(b"/FILE", b"/File").unwrap();
    assert_eq!(look(b"/two"), (2, 2));
    fs.rename(b"/file", b"/TWO").unwrap();
    assert_eq!(look(b"/two"), (2, 2));
}

/// Something can be given to another user, which goes with it whatever it is
/// called and whatever is written to it, but not with a copy of it.
#[test]
fn set_owner() {
    let fs = crate::unix::Memory::new();
    let owner = |path: &[u8]| {
        let metadata = fs.symlink_metadata(path).unwrap();
        (metadata.uid(), metadata.gid())
    };

    fs.put(b"/file", b"hello").unwrap();
    fs.create_dir_all(b"/dir").unwrap();
    fs.symlink(b"/file", b"/link").unwrap();
    let made = owner(b"/file");
    let other = (made.0 + 1, made.1 + 2);
    assert_eq!(owner(b"/dir"), made);

    let before = fs.metadata(b"/dir").unwrap();
    fs.set_owner(b"/dir", other.0, other.1).unwrap();
    let after = fs.metadata(b"/dir").unwrap();
    assert_eq!(owner(b"/dir"), other);
    assert_eq!(after.modified(), before.modified());
    assert!(after.changed() > before.changed());

    // Which is not denied anything, nor passed on to what is in it.
    fs.put(b"/dir/inside", b"hello").unwrap();
    assert_eq!(owner(b"/dir/inside"), made);

    // What a link leads to is given away, and not the link.
    fs.set_owner(b"/link", other.0, other.1).unwrap();
    assert_eq!(owner(b"/file"), other);
    assert_eq!(owner(b"/link"), made);

    fs.put(b"/file", b"there").unwrap();
    fs.hard_link(b"/file", b"/hard").unwrap();
    fs.copy(b"/file", b"/copy").unwrap();
    fs.rename(b"/file", b"/moved").unwrap();
    assert_eq!(owner(b"/hard"), other);
    assert_eq!(owner(b"/moved"), other);
    assert_eq!(owner(b"/copy"), made);

    let error = fs.set_owner(b"/missing", 1, 1).unwrap_err();
    assert_eq!(error.kind(), NotFound);
}

mod room {
    use std::io::Write;

    use super::*;
    use crate::unix::{self, DiskQuota, QuotaConfig};

    const BLOCK: u64 = 4096;

    /// How many blocks are in use on the filesystem that a path is on.
    fn used(fs: &unix::Memory, path: &[u8]) -> u64 {
        let stat = fs.statvfs(path).unwrap();
        assert_eq!(stat.fragment_size(), BLOCK);
        stat.blocks() - stat.blocks_free()
    }

    #[test]
    fn follows_what_is_in_files() {
        let fs = unix::Memory::new();
        let stat = fs.statvfs(b"/").unwrap();
        assert_eq!(stat.blocks() * stat.fragment_size(), 1 << 40);
        assert_eq!(
            (stat.blocks_free(), stat.blocks_available()),
            (stat.blocks(), stat.blocks())
        );

        fs.create_dir_all(b"/dir").unwrap();
        fs.symlink(b"dir", b"/link").unwrap();
        fs.put(b"/empty", b"").unwrap();
        assert_eq!(used(&fs, b"/"), 0);

        fs.put(b"/dir/file", b"hello").unwrap();
        assert_eq!(used(&fs, b"/"), 1);
        assert_eq!(used(&fs, b"/dir/file"), 1);
        assert_eq!(used(&fs, b"/link"), 1);

        fs.put(b"/dir/file", &[0; 4096]).unwrap();
        assert_eq!(used(&fs, b"/"), 1);
        fs.put(b"/dir/file", &[0; 4097]).unwrap();
        assert_eq!(used(&fs, b"/"), 2);

        fs.copy(b"/dir/file", b"/copy").unwrap();
        assert_eq!(used(&fs, b"/"), 4);

        let options = unix::OpenOptions::new().write(true).clone();
        fs.open_with(b"/copy", &options)
            .unwrap()
            .set_len(1)
            .unwrap();
        assert_eq!(used(&fs, b"/"), 3);

        fs.remove_dir_all(b"/dir").unwrap();
        fs.rename(b"/empty", b"/copy").unwrap();
        assert_eq!(used(&fs, b"/"), 0);
    }

    #[test]
    fn hard_links_are_counted_once() {
        let fs = unix::Memory::new();
        fs.put(b"/file", b"hello").unwrap();
        fs.hard_link(b"/file", b"/other").unwrap();
        assert_eq!(used(&fs, b"/"), 1);
        fs.remove_file(b"/file").unwrap();
        assert_eq!(used(&fs, b"/"), 1);
        fs.remove_file(b"/other").unwrap();
        assert_eq!(used(&fs, b"/"), 0);
    }

    #[test]
    fn removed_files_are_counted_while_open() {
        let fs = unix::Memory::new();
        let mut file = fs.create_new(b"/file").unwrap();
        file.write_all(b"hello").unwrap();
        fs.remove_file(b"/file").unwrap();
        assert_eq!(used(&fs, b"/"), 1);
        file.write_all(&[0; 4096]).unwrap();
        assert_eq!(used(&fs, b"/"), 2);
        drop(file);
        assert_eq!(used(&fs, b"/"), 0);
    }

    #[test]
    fn capacity_and_reserved() {
        let fs = unix::Memory::new();
        let room = || {
            let stat = fs.statvfs(b"/").unwrap();
            (stat.blocks(), stat.blocks_free(), stat.blocks_available())
        };

        // Only whole blocks can be used.
        fs.set_capacity(b"/", 10 * BLOCK + 1).unwrap();
        assert_eq!(room(), (10, 10, 10));
        fs.set_reserved(b"/", 2 * BLOCK + 1).unwrap();
        assert_eq!(room(), (10, 10, 7));
        fs.put(b"/file", &[0; 8 * 4096]).unwrap();
        assert_eq!(room(), (10, 2, 0));

        // There can be more in it than there is room for.
        fs.set_capacity(b"/file", BLOCK).unwrap();
        assert_eq!(room(), (1, 0, 0));
    }

    #[test]
    fn filesystems_have_their_own() {
        const EXT4_SUPER_MAGIC: u64 = 0xef53;
        const TMPFS_MAGIC: u64 = 0x0102_1994;

        let fs = unix::Memory::new();
        fs.add_filesystem(b"/mnt").unwrap();
        fs.symlink(b"/mnt", b"/link").unwrap();
        fs.put(b"/mnt/dir/file", b"hello").unwrap();

        fs.set_capacity(b"/link/dir/file", 10 * BLOCK).unwrap();
        fs.set_fs_type(b"/", EXT4_SUPER_MAGIC).unwrap();
        fs.set_user_quota(b"/mnt", 1, QuotaConfig::new()).unwrap();

        assert_eq!(used(&fs, b"/"), 0);

        for path in [&b"/mnt"[..], b"/link", b"/mnt/dir", b"/mnt/dir/file"] {
            assert_eq!(used(&fs, path), 1);
            assert_eq!(fs.statvfs(path).unwrap().blocks(), 10);
            assert_eq!(fs.statfs(path).unwrap().fs_type(), TMPFS_MAGIC);
            assert_eq!(fs.user_quota(path, 1).unwrap().used(), 0);
        }

        assert_eq!(fs.statvfs(b"/").unwrap().blocks() * BLOCK, 1 << 40);
        assert_eq!(fs.statfs(b"/").unwrap().fs_type(), EXT4_SUPER_MAGIC);
        no_quota(fs.user_quota(b"/", 1));
    }

    fn no_quota(result: std::io::Result<DiskQuota>) {
        let error = result.unwrap_err();
        #[cfg(unix)]
        assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
        assert_ne!(error.kind(), NotFound);
    }

    #[test]
    fn quotas() {
        const GIB: u64 = 1 << 30;

        let fs = unix::Memory::new();
        fs.put(b"/file", b"hello").unwrap();
        fs.hard_link(b"/file", b"/other").unwrap();
        fs.set_owner(b"/file", 1000, 1000).unwrap();
        fs.put(b"/theirs", b"hello").unwrap();
        fs.set_owner(b"/theirs", 1001, 1000).unwrap();
        no_quota(fs.user_quota(b"/", 1000));

        let quota = QuotaConfig::new()
            .with_hard_limit(NonZero::new(24 * GIB))
            .with_soft_limit(NonZero::new(1025))
            .with_used_elsewhere(20 * GIB);
        fs.set_user_quota(b"/", 1000, quota).unwrap();

        let quota = fs.user_quota(b"/file", 1000).unwrap();
        assert_eq!(quota.hard_limit(), NonZero::new(24 * GIB));
        assert_eq!(quota.soft_limit(), NonZero::new(2048));
        assert_eq!(quota.used(), 20 * GIB + BLOCK);
        no_quota(fs.user_quota(b"/", 1001));

        fs.put(b"/file", &[0; 4097]).unwrap();
        let quota = fs.user_quota(b"/", 1000).unwrap();
        assert_eq!(quota.used(), 20 * GIB + 2 * BLOCK);

        fs.set_user_quota(b"/", 1000, QuotaConfig::new()).unwrap();
        let quota = fs.user_quota(b"/", 1000).unwrap();
        assert_eq!((quota.hard_limit(), quota.soft_limit()), (None, None));
        assert_eq!(quota.used(), 2 * BLOCK);

        fs.clear_user_quota(b"/", 1000).unwrap();
        fs.clear_user_quota(b"/", 1000).unwrap();
        no_quota(fs.user_quota(b"/", 1000));
    }

    #[test]
    fn virtual_mounts() {
        let fs = unix::Memory::new();
        let procfs = fs.add_procfs(b"/proc").unwrap();
        procfs
            .set_memory_info(unix::MemoryInfo::new(2048, 1024))
            .unwrap();
        let sysfs = fs.add_sysfs(b"/sys").unwrap();
        sysfs.set_online_cpus(&[0]).unwrap();

        for (path, magic) in [
            (&b"/proc"[..], 0x9fa0),
            (b"/proc/meminfo", 0x9fa0),
            (b"/sys", 0x6265_6572),
            (b"/sys/devices/system/cpu/online", 0x6265_6572),
        ] {
            let stat = fs.statvfs(path).unwrap();
            assert_eq!(
                (stat.blocks(), stat.blocks_free(), stat.blocks_available()),
                (0, 0, 0)
            );
            assert_eq!(fs.statfs(path).unwrap().fs_type(), magic);
            assert_eq!(fs.user_quota(path, 0).unwrap_err().kind(), Unsupported);

            let denied = |result: std::io::Result<()>| {
                assert_eq!(result.unwrap_err().kind(), PermissionDenied);
            };

            denied(fs.set_capacity(path, 1));
            denied(fs.set_reserved(path, 1));
            denied(fs.set_fs_type(path, 1));
            denied(fs.set_user_quota(path, 0, QuotaConfig::new()));
            denied(fs.clear_user_quota(path, 0));
        }

        assert_eq!(fs.statvfs(b"/proc/none").unwrap_err().kind(), NotFound);
        assert_eq!(fs.statfs(b"/sys/none").unwrap_err().kind(), NotFound);
    }

    #[test]
    fn fails_like_metadata() {
        let fs = unix::Memory::new();
        fs.put(b"/file", b"hello").unwrap();
        fs.symlink(b"missing", b"/dangling").unwrap();
        fs.symlink(b"loop", b"/loop").unwrap();

        for path in [
            &b""[..],
            b"/missing",
            b"/dangling",
            b"/file/",
            b"/file/inside",
            b"/loop",
        ] {
            let expected = fs.metadata(path).unwrap_err().to_string();
            let same = |error: std::io::Error| assert_eq!(error.to_string(), expected);
            same(fs.statvfs(path).unwrap_err());
            same(fs.statfs(path).unwrap_err());
            same(fs.user_quota(path, 0).unwrap_err());
            same(fs.set_capacity(path, 0).unwrap_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn with_paths() {
        use crate::unix::FilesystemExt;

        let fs = Memory::new();
        fs.put("/file", b"hello").unwrap();
        let inner = unix::Memory::from(fs.clone());
        inner.set_capacity(b"/", 10 * BLOCK).unwrap();
        inner.set_user_quota(b"/", 1, QuotaConfig::new()).unwrap();
        assert_eq!(fs.statvfs("/file").unwrap().blocks_free(), 9);

        #[cfg(target_os = "linux")]
        {
            use crate::linux::FilesystemExt;
            assert_eq!(fs.statfs("/file").unwrap().fs_type(), 0x0102_1994);
            assert_eq!(fs.user_quota("/file", 1).unwrap().used(), 0);
        }
    }
}
