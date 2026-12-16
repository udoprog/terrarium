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
    assert_eq!(fs.list("/"), [native("/a"), native("/b")]);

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
    assert_eq!(fs.list("/"), [native("/b")]);

    fs.remove_file(Path::new("/b")).unwrap();
}

#[test]
fn resizing_fails() {
    let fs = MemoryFs::new();
    let mut file = fs.create(Path::new("/a")).unwrap();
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
    assert_eq!(fs.metadata(Path::new("/a")).unwrap().size, 1);
}

#[cfg(unix)]
#[test]
fn resizing_drops_capabilities() {
    let fs = MemoryFs::new();
    let path = Path::new("/a");
    let file = fs.create(path).unwrap();
    fs.set_capabilities(path, &["cap_net_raw"]).unwrap();
    file.set_len(0).unwrap();
    assert_eq!(fs.capabilities(path).unwrap(), crate::Capabilities::NONE);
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
        fs.create(Path::new("/FILE")).err().unwrap().kind(),
        AlreadyExists
    );
    assert_eq!(fs.list("/"), [native("/File")]);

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

    assert_eq!(fs.current_dir().unwrap(), native("/work"));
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

/// The one that behaves like on Unix, which is tested on every platform.
mod unix {
    use std::io::{ErrorKind::*, Read};

    use alloc::vec::Vec;

    use crate::memory::unix::UnixMemory;

    fn read(fs: &UnixMemory, path: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        fs.open(path)?.read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn names_are_bytes() {
        let fs = UnixMemory::default();
        fs.put(b"/\\xff\\n", b"odd").unwrap();
        fs.put(br"/a\b", b"backslash").unwrap();

        assert_eq!(read(&fs, b"/\\xff\\n").unwrap(), b"odd");
        assert_eq!(read(&fs, br"/a\b").unwrap(), b"backslash");
        assert_eq!(read(&fs, b"/a").unwrap_err().kind(), NotFound);
        assert_eq!(fs.list(b"/"), [b"/\\xff\\n".to_vec(), br"/a\b".to_vec()]);
    }

    #[test]
    fn goes_up_from_where_links_lead() {
        let fs = UnixMemory::default();
        fs.put(b"/dir/sub/file", b"in dir").unwrap();
        fs.put(b"/file", b"at root").unwrap();
        fs.symlink(b"dir/sub", b"/link").unwrap();

        assert_eq!(read(&fs, b"/link/../sub/file").unwrap(), b"in dir");
        assert_eq!(read(&fs, b"/link/../../file").unwrap(), b"at root");
        assert_eq!(fs.canonicalize(b"/link/..").unwrap(), b"/dir");
        // Through a file is not a directory.
        assert_eq!(
            read(&fs, b"/file/../file").unwrap_err().kind(),
            NotADirectory
        );
    }

    #[test]
    fn is_case_sensitive_to_begin_with() {
        let fs = UnixMemory::default();
        fs.put(b"/File", b"a").unwrap();
        assert_eq!(read(&fs, b"/file").unwrap_err().kind(), NotFound);

        fs.case_sensitive(false);
        assert_eq!(read(&fs, b"/file").unwrap(), b"a");
        // Renaming to another case changes what it is called.
        fs.rename(b"/file", b"/FILE").unwrap();
        assert_eq!(fs.list(b"/"), [b"/FILE".to_vec()]);
    }

    #[test]
    fn removes_like_unix() {
        let fs = UnixMemory::default();
        fs.create_dir_all(b"/dir").unwrap();
        fs.symlink(b"dir", b"/link").unwrap();

        assert_eq!(fs.remove_file(b"/dir").unwrap_err().kind(), IsADirectory);
        assert_eq!(fs.remove_dir(b"/link").unwrap_err().kind(), NotADirectory);
        assert_eq!(fs.open(b"/dir").err().unwrap().kind(), IsADirectory);
        fs.remove_file(b"/link").unwrap();
        fs.exchange(b"/dir", b"/dir").unwrap();
    }
}

/// The one that behaves like on Windows, which is tested on every platform.
mod windows {
    use std::io::{ErrorKind::*, Read};

    use alloc::string::String;
    use alloc::vec::Vec;

    use crate::memory::windows::WindowsMemory;

    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    fn text(units: &[u16]) -> String {
        String::from_utf16_lossy(units)
    }

    fn read(fs: &WindowsMemory, path: &str) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        fs.open(&w(path))?.read_to_end(&mut out)?;
        Ok(out)
    }

    fn put(fs: &WindowsMemory, path: &str, data: &[u8]) {
        fs.put(&w(path), data).unwrap();
    }

    fn current(fs: &WindowsMemory) -> String {
        text(&fs.current_dir())
    }

    /// Only `C` is there to begin with, and each drive has a current
    /// directory, which is where a path with only a drive is from.
    #[test]
    fn drives() {
        let fs = WindowsMemory::default();
        assert_eq!(current(&fs), r"C:\");
        let error = fs.set_current_dir(&w(r"D:\")).unwrap_err();
        assert_eq!(error.kind(), NotFound);

        fs.add_drive(b'd').unwrap();
        put(&fs, r"C:\dir\file", b"c");
        put(&fs, r"d:\dir\file", b"d");

        // From the root of the drive that the current directory is on.
        assert_eq!(read(&fs, r"\dir\file").unwrap(), b"c");
        fs.set_current_dir(&w(r"C:\dir")).unwrap();
        fs.set_current_dir(&w(r"D:\")).unwrap();
        assert_eq!(current(&fs), r"D:\");
        assert_eq!(read(&fs, r"\dir\file").unwrap(), b"d");
        assert_eq!(read(&fs, r"dir\file").unwrap(), b"d");

        // The current directory of C is still there.
        assert_eq!(read(&fs, "C:file").unwrap(), b"c");
        assert_eq!(read(&fs, r"C:..\dir\file").unwrap(), b"c");
        assert_eq!(read(&fs, r"D:dir\file").unwrap(), b"d");
    }

    /// Volumes that are written in more than one way are the same.
    #[test]
    fn volumes() {
        let fs = WindowsMemory::default();
        put(&fs, r"C:\file", b"c");

        for path in [r"c:\file", r"\\?\C:\file", r"\\.\c:\file", "//?/C:/file"] {
            assert_eq!(read(&fs, path).unwrap(), b"c", "{path}");
        }

        let error = fs.put(&w(r"\\server\share\file"), b"").unwrap_err();
        assert_eq!(error.kind(), NotFound);

        fs.add_root(&w(r"\\server\share\")).unwrap();
        fs.add_root(&w(r"\\?\Volume{1}\")).unwrap();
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
        let canonical = fs.canonicalize(&w("..")).unwrap();
        assert_eq!(text(&canonical), r"\\?\UNC\server\share\");
    }

    /// Paths are made whole before anything looks at them.
    #[test]
    fn paths_are_made_whole() {
        let fs = WindowsMemory::default();
        put(&fs, r"C:\dir\sub\file", b"in sub");
        put(&fs, r"C:\file", b"at root");
        fs.symlink(&w(r"dir\sub"), &w(r"C:\link")).unwrap();

        // Going up takes away the link, rather than going up from where it
        // leads.
        assert_eq!(read(&fs, r"C:\link\..\file").unwrap(), b"at root");
        assert_eq!(read(&fs, r"C:\file\..\file").unwrap(), b"at root");
        assert_eq!(read(&fs, r"C:\link\file").unwrap(), b"in sub");
        assert_eq!(read(&fs, r"C:\file. ").unwrap(), b"at root");
        assert_eq!(read(&fs, r"\\?\C:\file.").unwrap_err().kind(), NotFound);

        // What a relative link leads to is made whole with where it is.
        fs.symlink(&w(r"..\..\file"), &w(r"C:\dir\sub\up")).unwrap();
        assert_eq!(read(&fs, r"C:\link\up").unwrap(), b"at root");
        // Where only a backslash separates names.
        fs.symlink(&w("dir/sub/file"), &w(r"C:\slash")).unwrap();
        assert_eq!(read(&fs, r"C:\slash").unwrap_err().kind(), NotFound);

        let canonical = fs.canonicalize(&w(r"c:\LINK\file")).unwrap();
        assert_eq!(text(&canonical), r"\\?\C:\dir\sub\file");
    }

    /// Links that are not relative are made whole when they are made, which
    /// is what they read as.
    #[test]
    fn links_are_made_whole() {
        let fs = WindowsMemory::default();
        fs.create_dir_all(&w(r"C:\dir")).unwrap();
        fs.set_current_dir(&w(r"C:\dir")).unwrap();

        fs.symlink(&w(r"\\?\C:\dir"), &w("verbatim")).unwrap();
        fs.symlink(&w(r"\x\..\y"), &w("rooted")).unwrap();
        fs.symlink(&w(r"a\..\b"), &w("relative")).unwrap();

        let link = |path: &str| text(&fs.read_link(&w(path)).unwrap());
        assert_eq!(link("verbatim"), r"C:\dir");
        assert_eq!(link("rooted"), r"C:\y");
        assert_eq!(link("relative"), r"a\..\b");
        assert_eq!(fs.symlink_metadata(&w("relative")).unwrap().size, 0);
    }

    /// A link is to a file or to a directory by what it leads to when it is
    /// made, and is removed like what it is to.
    #[test]
    fn links_are_to_files_or_directories() {
        let fs = WindowsMemory::default();
        put(&fs, r"C:\file", b"");
        fs.create_dir_all(&w(r"C:\dir")).unwrap();
        fs.symlink(&w("dir"), &w(r"C:\to_dir")).unwrap();
        fs.symlink(&w("file"), &w(r"C:\to_file")).unwrap();

        let error = |result: std::io::Result<()>| result.unwrap_err().kind();
        assert_eq!(error(fs.remove_file(&w(r"C:\to_dir"))), PermissionDenied);
        assert_eq!(error(fs.remove_dir(&w(r"C:\to_file"))), NotADirectory);
        assert_eq!(error(fs.remove_dir_all(&w(r"C:\to_file"))), NotADirectory);
        assert_eq!(error(fs.remove_file(&w(r"C:\dir"))), PermissionDenied);
        assert_eq!(
            read(&fs, r"C:\to_dir").unwrap_err().kind(),
            PermissionDenied
        );

        // Nothing replaces a directory, or a link to one.
        assert_eq!(
            error(fs.rename(&w(r"C:\file"), &w(r"C:\to_dir"))),
            PermissionDenied
        );
        fs.rename(&w(r"C:\file"), &w(r"C:\to_file")).unwrap();

        fs.remove_dir_all(&w(r"C:\to_dir")).unwrap();
        fs.create_dir_all(&w(r"C:\dir\inside")).unwrap();
        fs.symlink(&w("dir"), &w(r"C:\to_dir")).unwrap();
        fs.remove_dir(&w(r"C:\to_dir")).unwrap();
        assert!(fs.metadata(&w(r"C:\dir\inside")).is_ok());
    }

    /// Going through a file is like going through what is not there.
    #[test]
    fn files_are_not_on_the_way() {
        let fs = WindowsMemory::default();
        put(&fs, r"C:\file", b"");

        assert_eq!(read(&fs, r"C:\file\x").unwrap_err().kind(), NotFound);
        let error = fs.create(&w(r"C:\file\x")).err().unwrap();
        assert_eq!(error.kind(), NotFound);
        let error = fs.create_dir_all(&w(r"C:\file\x")).unwrap_err();
        assert_eq!(error.kind(), AlreadyExists);
        let error = fs.read_dir(&w(r"C:\file")).unwrap_err();
        assert_eq!(error.kind(), NotADirectory);
        let error = fs.exchange(&w(r"C:\file"), &w(r"C:\file")).unwrap_err();
        assert_eq!(error.kind(), Unsupported);
    }

    #[test]
    fn is_not_case_sensitive_to_begin_with() {
        let fs = WindowsMemory::default();
        put(&fs, r"C:\File", b"a");
        assert_eq!(read(&fs, r"C:\FILE").unwrap(), b"a");

        fs.rename(&w(r"C:\file"), &w(r"C:\FILE")).unwrap();
        let listed = fs.list(&w(r"C:\"));
        assert_eq!(
            listed.iter().map(|path| text(path)).collect::<Vec<_>>(),
            [r"C:\FILE"]
        );

        fs.case_sensitive(true);
        assert_eq!(read(&fs, r"C:\file").unwrap_err().kind(), NotFound);
    }
}
