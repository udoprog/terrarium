use std::io::{ErrorKind, Read};

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::unix::{self, Cgroup, MemoryEvents, MemoryLimit, MemoryStat, Path, SysFs};

fn names(fs: &unix::Filesystem, path: &[u8]) -> Vec<Vec<u8>> {
    fs.read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_vec())
        .collect()
}

fn read_text(fs: &unix::Filesystem, path: &[u8]) -> String {
    let mut out = String::new();
    fs.open(path).unwrap().read_to_string(&mut out).unwrap();
    out
}

#[test]
fn empty_sysfs_omits_unconfigured_trees() {
    let mem = unix::Memory::new();
    let _sysfs = mem.add_sysfs(b"/sys").unwrap();
    let fs = unix::Filesystem::from(mem);

    assert!(fs.is_dir(b"/sys"));
    assert!(names(&fs, b"/sys").is_empty());

    for missing in [
        &b"/sys/devices"[..],
        b"/sys/devices/system/cpu/online",
        b"/sys/fs",
        b"/sys/fs/cgroup",
    ] {
        assert_eq!(
            fs.metadata(missing).unwrap_err().kind(),
            ErrorKind::NotFound
        );
    }
}

#[test]
fn cpu_topology_range_formatting_and_removal() {
    let mem = unix::Memory::new();
    let sysfs = mem.add_sysfs(b"/sys").unwrap();
    let fs = unix::Filesystem::from(mem);

    sysfs.set_online_cpus(&[0, 1, 2, 3]).unwrap();
    sysfs.set_possible_cpus(&[5, 0, 2, 3, 2]).unwrap();
    sysfs.set_present_cpus(&[7]).unwrap();

    assert_eq!(names(&fs, b"/sys"), vec![b"devices".to_vec()]);
    assert_eq!(names(&fs, b"/sys/devices"), vec![b"system".to_vec()]);
    assert_eq!(names(&fs, b"/sys/devices/system"), vec![b"cpu".to_vec()]);
    assert_eq!(
        names(&fs, b"/sys/devices/system/cpu"),
        vec![
            b"online".to_vec(),
            b"possible".to_vec(),
            b"present".to_vec()
        ]
    );
    assert_eq!(read_text(&fs, b"/sys/devices/system/cpu/online"), "0-3\n");
    assert_eq!(
        read_text(&fs, b"/sys/devices/system/cpu/possible"),
        "0,2-3,5\n"
    );
    assert_eq!(read_text(&fs, b"/sys/devices/system/cpu/present"), "7\n");

    sysfs.clear_online_cpus().unwrap();
    sysfs.clear_possible_cpus().unwrap();
    sysfs.clear_present_cpus().unwrap();
    assert_eq!(
        fs.metadata(b"/sys/devices").unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn cgroup_hierarchy_and_dynamic_edits() {
    let mem = unix::Memory::new();
    let sysfs = mem.add_sysfs(b"/sys").unwrap();
    let fs = unix::Filesystem::from(mem);

    sysfs
        .set_cgroup(
            b"/user.slice/user@1000.service/app.slice",
            Cgroup::default()
                .with_controllers(["cpu", "memory", "pids"])
                .with_processes(&[100, 101])
                .with_memory_current(1000)
                .with_memory_max(MemoryLimit::bytes(900))
                .with_memory_stat(
                    MemoryStat::new()
                        .with_anonymous(500)
                        .with_file(450)
                        .with_shared(150)
                        .with_entry("slab", 128),
                )
                .with_memory_events(
                    MemoryEvents::new()
                        .with_high(1)
                        .with_max(9)
                        .with_oom(2)
                        .with_oom_kill(5)
                        .with_oom_group_kill(2),
                )
                .with_memory_events_local(MemoryEvents::new().with_max(9).with_oom(1)),
        )
        .unwrap();
    assert_eq!(
        sysfs
            .set_cgroup(b"../escape", Cgroup::default())
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );

    // Intermediate ancestor directories are synthesized automatically.
    assert!(fs.is_dir(b"/sys/fs"));
    assert!(fs.is_dir(b"/sys/fs/cgroup"));
    assert!(fs.is_dir(b"/sys/fs/cgroup/user.slice"));
    assert!(fs.is_dir(b"/sys/fs/cgroup/user.slice/user@1000.service"));
    assert_eq!(names(&fs, b"/sys/fs/cgroup"), vec![b"user.slice".to_vec()]);

    let base = b"/sys/fs/cgroup/user.slice/user@1000.service/app.slice";
    assert_eq!(
        read_text(
            &fs,
            b"/sys/fs/cgroup/user.slice/user@1000.service/app.slice/cgroup.controllers"
        ),
        "cpu memory pids\n"
    );
    assert_eq!(
        read_text(
            &fs,
            b"/sys/fs/cgroup/user.slice/user@1000.service/app.slice/cgroup.procs"
        ),
        "100\n101\n"
    );
    assert_eq!(
        read_text(
            &fs,
            b"/sys/fs/cgroup/user.slice/user@1000.service/app.slice/memory.current"
        ),
        "1000\n"
    );
    assert_eq!(
        read_text(
            &fs,
            b"/sys/fs/cgroup/user.slice/user@1000.service/app.slice/memory.max"
        ),
        "900\n"
    );
    assert_eq!(
        read_text(
            &fs,
            b"/sys/fs/cgroup/user.slice/user@1000.service/app.slice/memory.stat"
        ),
        "anon 500\nfile 450\nshmem 150\nslab 128\n"
    );
    assert_eq!(
        read_text(
            &fs,
            b"/sys/fs/cgroup/user.slice/user@1000.service/app.slice/memory.events"
        ),
        "low 0\nhigh 1\nmax 9\noom 2\noom_kill 5\noom_group_kill 2\n"
    );
    assert_eq!(
        read_text(
            &fs,
            b"/sys/fs/cgroup/user.slice/user@1000.service/app.slice/memory.events.local"
        ),
        "low 0\nhigh 0\nmax 9\noom 1\noom_kill 0\noom_group_kill 0\n"
    );
    assert!(fs.is_dir(base));

    // Root cgroup works via empty path.
    sysfs
        .set_cgroup(
            b"",
            Cgroup::default().with_controllers(["cpu", "io", "memory", "pids"]),
        )
        .unwrap();
    assert_eq!(
        read_text(&fs, b"/sys/fs/cgroup/cgroup.controllers"),
        "cpu io memory pids\n"
    );

    // Dynamic edit is reflected immediately.
    assert!(
        sysfs
            .edit_cgroup(b"user.slice/user@1000.service/app.slice", |cg| {
                cg.set_memory_max(MemoryLimit::MAX);
                cg.set_memory_current(2048);
            })
            .unwrap()
    );
    assert_eq!(
        read_text(
            &fs,
            b"/sys/fs/cgroup/user.slice/user@1000.service/app.slice/memory.max"
        ),
        "max\n"
    );
    assert_eq!(
        read_text(
            &fs,
            b"/sys/fs/cgroup/user.slice/user@1000.service/app.slice/memory.current"
        ),
        "2048\n"
    );

    sysfs
        .remove_cgroup(b"user.slice/user@1000.service/app.slice")
        .unwrap();
    assert_eq!(
        fs.metadata(b"/sys/fs/cgroup/user.slice")
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn custom_mountpoint_raw_escape_hatch_and_errors() {
    let mem = unix::Memory::new();
    mem.put(b"/host", b"data").unwrap();
    let sysfs = mem.add_sysfs(b"/alt/sys").unwrap();
    let procfs = mem.add_procfs(b"/alt/proc").unwrap();
    let fs = unix::Filesystem::from(mem.clone());

    sysfs
        .set_raw(
            b"kernel/mm/transparent_hugepage/enabled",
            b"[madvise]\n".to_vec(),
        )
        .unwrap();
    assert_eq!(
        read_text(&fs, b"/alt/sys/kernel/mm/transparent_hugepage/enabled"),
        "[madvise]\n"
    );
    assert_eq!(
        fs.canonicalize(b"/alt/sys/kernel/mm/../mm/transparent_hugepage/enabled")
            .unwrap(),
        Path::new("/alt/sys/kernel/mm/transparent_hugepage/enabled")
    );

    // ProcFs and SysFs get distinct device IDs.
    procfs.set_raw(b"version", b"Linux\n".to_vec()).unwrap();
    assert_ne!(
        fs.metadata(b"/alt/sys").unwrap().dev(),
        fs.metadata(b"/alt/proc").unwrap().dev()
    );
    assert_eq!(
        fs.rename(
            b"/alt/sys/kernel/mm/transparent_hugepage/enabled",
            b"/host2"
        )
        .unwrap_err()
        .kind(),
        ErrorKind::CrossesDevices
    );
    assert_eq!(
        fs.remove_dir(b"/alt/sys").unwrap_err().kind(),
        ErrorKind::ResourceBusy
    );
    assert_eq!(
        mem.put(b"/alt/sys/new", b"nope").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );

    sysfs
        .remove_raw(b"kernel/mm/transparent_hugepage/enabled")
        .unwrap();
    assert_eq!(
        fs.metadata(b"/alt/sys/kernel").unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[cfg(feature = "staged")]
#[test]
fn staged_reads_through_sysfs_and_rejects_apply() {
    let base = unix::Memory::new();
    let sysfs = base.add_sysfs(b"/sys").unwrap();
    sysfs.set_online_cpus(&[0, 1]).unwrap();

    let staged = unix::Staged::new(base.clone());
    let fs = unix::Filesystem::from(staged.clone());
    assert_eq!(read_text(&fs, b"/sys/devices/system/cpu/online"), "0-1\n");

    sysfs.set_online_cpus(&[0, 1, 2, 3]).unwrap();
    assert_eq!(read_text(&fs, b"/sys/devices/system/cpu/online"), "0-3\n");

    fs.create_dir_with(b"/sys/bogus", &unix::DirBuilder::new())
        .unwrap();
    assert!(staged.apply().is_err());
    assert_eq!(
        base.metadata(b"/sys/bogus").unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[cfg(unix)]
#[test]
fn platform_memory_forwards_add_sysfs() {
    let fs = crate::Memory::new();
    let sysfs = fs.add_sysfs("/sys").unwrap();
    sysfs.set_online_cpus(&[0, 2, 3]).unwrap();
    assert_eq!(
        fs.read_to_string("/sys/devices/system/cpu/online").unwrap(),
        "0,2-3\n"
    );
}

#[test]
fn raw_files_and_structured_entries_agree_however_they_are_looked_at() {
    let mem = unix::Memory::new();
    let sysfs = mem.add_sysfs(b"/sys").unwrap();
    sysfs.set_online_cpus(&[0]).unwrap();
    sysfs.set_present_cpus(&[0]).unwrap();
    sysfs
        .set_cgroup(b"a", Cgroup::new().with_memory_current(1))
        .unwrap();
    sysfs
        .set_cgroup(b"a/b", Cgroup::new().with_memory_current(1))
        .unwrap();
    // A cgroup that is called the same as a file of the one that it is in.
    sysfs
        .set_cgroup(b"a/memory.current", Cgroup::new())
        .unwrap();

    // Below a structured file, and in the place of a file and a directory.
    sysfs
        .set_raw(b"devices/system/cpu/online/sub", b"hidden".to_vec())
        .unwrap();
    sysfs
        .set_raw(b"devices/system/cpu/present", b"raw\n".to_vec())
        .unwrap();
    sysfs.set_raw(b"fs/cgroup/a/b", b"raw\n".to_vec()).unwrap();
    // In a structured directory.
    sysfs
        .set_raw(b"devices/system/node/online", b"raw\n".to_vec())
        .unwrap();
    let fs = unix::Filesystem::from(mem);

    let found = super::procfs::walk(&fs, b"/sys");
    let found: Vec<(&str, char)> = found
        .iter()
        .map(|(path, kind)| (core::str::from_utf8(path).unwrap(), *kind))
        .collect();

    assert_eq!(
        found,
        [
            ("/sys/devices", 'd'),
            ("/sys/devices/system", 'd'),
            ("/sys/devices/system/cpu", 'd'),
            ("/sys/devices/system/cpu/online", 'f'),
            ("/sys/devices/system/cpu/present", 'f'),
            ("/sys/devices/system/node", 'd'),
            ("/sys/devices/system/node/online", 'f'),
            ("/sys/fs", 'd'),
            ("/sys/fs/cgroup", 'd'),
            ("/sys/fs/cgroup/a", 'd'),
            ("/sys/fs/cgroup/a/b", 'f'),
            ("/sys/fs/cgroup/a/memory.current", 'd'),
        ]
    );

    assert_eq!(read_text(&fs, b"/sys/devices/system/cpu/online"), "0\n");
    assert_eq!(read_text(&fs, b"/sys/devices/system/cpu/present"), "raw\n");
    assert_eq!(
        fs.open(b"/sys/fs/cgroup/a/b/memory.current")
            .unwrap_err()
            .kind(),
        ErrorKind::NotADirectory
    );
}

#[test]
fn times_only_move_when_what_is_there_changes() {
    let mem = unix::Memory::new();
    let sysfs = mem.add_sysfs(b"/sys").unwrap();
    sysfs.set_online_cpus(&[0]).unwrap();
    sysfs
        .set_cgroup(b"a", Cgroup::new().with_memory_current(1))
        .unwrap();

    let online = b"/sys/devices/system/cpu/online";
    let current = b"/sys/fs/cgroup/a/memory.current";
    let modified = |path: &[u8]| mem.metadata(path).unwrap().modified();
    let (first_online, first_current) = (modified(online), modified(current));
    assert_eq!(modified(online), first_online);

    sysfs
        .clone()
        .edit_cgroup(b"a", |cgroup| {
            cgroup.set_memory_current(2);
        })
        .unwrap();
    assert_eq!(modified(online), first_online);
    let second_current = modified(current);
    assert!(second_current > first_current);

    sysfs
        .set_raw(b"fs/cgroup/a/memory.current", b"2\n".to_vec())
        .unwrap();
    assert_eq!(modified(current), second_current);
    sysfs
        .set_raw(b"fs/cgroup/a/memory.current", b"3\n".to_vec())
        .unwrap();
    assert!(modified(current) > second_current);
}

#[cfg(feature = "staged")]
#[test]
fn staged_copy_only_conflicts_if_the_virtual_file_has_changed() {
    for change in [false, true] {
        let base = unix::Memory::new();
        let sysfs = base.add_sysfs(b"/sys").unwrap();
        sysfs.set_online_cpus(&[0]).unwrap();

        let staged = unix::Staged::new(base.clone());
        staged
            .copy(b"/sys/devices/system/cpu/online", b"/copy")
            .unwrap();
        sysfs.set_possible_cpus(&[0, 1]).unwrap();

        if change {
            sysfs.set_online_cpus(&[0, 1]).unwrap();
        }

        assert_eq!(staged.apply().is_err(), change);
        assert_eq!(base.exists(b"/copy"), !change);
    }
}

#[test]
fn memory_stat_has_one_counter_for_each_name() {
    let mem = unix::Memory::new();
    let sysfs = mem.add_sysfs(b"/sys").unwrap();
    let fs = unix::Filesystem::from(mem);

    let stat = MemoryStat::new()
        .with_entry("active_anon", 5)
        .with_entry("shmem", 1)
        .with_shared(2)
        .with_anonymous(3)
        .with_entry("anon", 4);
    sysfs
        .set_cgroup(b"app", Cgroup::new().with_memory_stat(stat))
        .unwrap();

    assert_eq!(
        read_text(&fs, b"/sys/fs/cgroup/app/memory.stat"),
        "anon 4\nshmem 2\nactive_anon 5\n"
    );
}

#[test]
fn names_differ_by_case_and_what_is_there_is_found_first() {
    let mem = unix::Memory::new();
    let sysfs = mem.add_sysfs(b"/sys").unwrap();
    sysfs.set_online_cpus(&[0]).unwrap();
    sysfs.set_cgroup(b"App", Cgroup::new()).unwrap();
    mem.case_sensitive(false);
    mem.set_current_dir(b"/SYS/fs/cgroup/App").unwrap();
    assert_eq!(mem.current_dir(), Path::new("/sys/fs/cgroup/App"));
    assert_eq!(mem.file_name(b"../App").unwrap(), b"App");

    for (path, expected) in [
        (&b"/sys/fs/cgroup/App"[..], ErrorKind::AlreadyExists),
        (b"/sys/fs/cgroup/app", ErrorKind::PermissionDenied),
        (b"/sys/devices/system/cpu/online", ErrorKind::AlreadyExists),
        (
            b"/sys/devices/system/cpu/Online",
            ErrorKind::PermissionDenied,
        ),
    ] {
        assert_eq!(
            mem.create_dir_with(path, &unix::DirBuilder::new())
                .unwrap_err()
                .kind(),
            expected
        );
        assert_eq!(mem.create_new(path).unwrap_err().kind(), expected);
    }

    let file = mem.open(b"/sys/devices/system/cpu/online").unwrap();
    let error = file
        .raw_set_permissions(unix::Permissions::from_mode(0o666).into())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
}

#[test]
fn cgroups_can_be_as_deep_as_paths_can_be() {
    let mem = unix::Memory::new();
    let sysfs = mem.add_sysfs(b"/sys").unwrap();
    let path = b"a/".repeat(2047);
    sysfs
        .set_cgroup(&path[..], Cgroup::new().with_memory_current(1))
        .unwrap();

    let current = [&b"/sys/fs/cgroup/"[..], &path, b"memory.current"].concat();
    assert!(mem.metadata(&current[..]).unwrap().is_file());
    assert!(
        sysfs
            .edit_cgroup(&path[..], |cgroup| {
                cgroup.clear_memory_current();
            })
            .unwrap()
    );
    assert!(!mem.exists(&current[..]));
    sysfs.remove_cgroup(&path[..]).unwrap();
    assert!(!mem.exists(b"/sys/fs"));
}

/// Whatever has been changed on the way there, and in whichever order, what is
/// in a mount is what it would be if it had been configured like that at once.
#[test]
fn changes_lead_to_the_same_as_starting_over() {
    // Which are also what a file of a cgroup and what is above them are called.
    const NAMES: [&str; 4] = ["a", "b", "memory.current", "memory.max"];

    let everything = |mem: unix::Memory| {
        let fs = unix::Filesystem::from(mem);
        let found = super::procfs::walk(&fs, b"/sys").into_iter();

        found
            .map(|(path, kind)| {
                let text = (kind == 'f').then(|| read_text(&fs, &path));
                (path, kind, text)
            })
            .collect::<Vec<_>>()
    };

    for seed in 0..8_u64 {
        let mut state = seed;
        let mut random = |below: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % below
        };

        let mem = unix::Memory::new();
        let sysfs = mem.add_sysfs(b"/sys").unwrap();
        let mut cgroups = BTreeMap::new();
        let mut raw = BTreeMap::new();

        for step in 0..60 {
            let path = (0..random(4))
                .map(|_| NAMES[usize::try_from(random(4)).unwrap()])
                .collect::<Vec<_>>()
                .join("/");

            match random(5) {
                0 | 1 => {
                    let mut cgroup = Cgroup::new().with_memory_current(step);

                    if random(2) == 0 {
                        cgroup.set_memory_max(MemoryLimit::MAX);
                    }

                    sysfs.set_cgroup(path.as_bytes(), cgroup.clone()).unwrap();
                    cgroups.insert(path, cgroup);
                }
                2 => {
                    sysfs.remove_cgroup(path.as_bytes()).unwrap();
                    cgroups.remove(&path);
                }
                3 => {
                    let path = format!("fs/cgroup/{path}");
                    let path = path.trim_end_matches('/').to_string();
                    let data = format!("raw {step}\n").into_bytes();
                    sysfs.set_raw(path.as_bytes(), data.clone()).unwrap();
                    raw.insert(path, data);
                }
                _ => {
                    let path = format!("fs/cgroup/{path}");
                    let path = path.trim_end_matches('/').to_string();
                    sysfs.remove_raw(path.as_bytes()).unwrap();
                    raw.remove(&path);
                }
            }

            let fresh = unix::Memory::new();
            let other = fresh.add_sysfs(b"/sys").unwrap();

            for (path, cgroup) in cgroups.iter().rev() {
                other.set_cgroup(path.as_bytes(), cgroup.clone()).unwrap();
            }

            for (path, data) in raw.iter().rev() {
                other.set_raw(path.as_bytes(), data.clone()).unwrap();
            }

            assert_eq!(
                everything(mem.clone()),
                everything(fresh),
                "{seed} {step}: {cgroups:?} {raw:?}"
            );
        }
    }
}

#[test]
fn changing_a_cgroup_leaves_those_around_it_alone() {
    let mem = unix::Memory::new();
    let sysfs = mem.add_sysfs(b"/sys").unwrap();

    for path in [&b"a"[..], b"a/b", b"a/b/c", b"d"] {
        sysfs
            .set_cgroup(path, Cgroup::new().with_memory_current(1))
            .unwrap();
    }

    let paths = [
        &b"/sys/fs/cgroup"[..],
        b"/sys/fs/cgroup/a",
        b"/sys/fs/cgroup/a/memory.current",
        b"/sys/fs/cgroup/a/b/c",
        b"/sys/fs/cgroup/a/b/c/memory.current",
        b"/sys/fs/cgroup/d/memory.current",
    ];
    let known = || {
        paths.map(|path| {
            let metadata = mem.metadata(path).unwrap();
            (metadata.ino(), metadata.modified())
        })
    };

    let before = known();
    sysfs
        .set_cgroup(b"a/b", Cgroup::new().with_memory_max(MemoryLimit::MAX))
        .unwrap();
    assert!(!mem.exists(b"/sys/fs/cgroup/a/b/memory.current"));
    assert!(mem.exists(b"/sys/fs/cgroup/a/b/memory.max"));
    assert_eq!(known(), before);

    // It is still there for what is below it.
    sysfs.remove_cgroup(b"a/b").unwrap();
    assert!(!mem.exists(b"/sys/fs/cgroup/a/b/memory.max"));
    assert_eq!(known(), before);
}

#[test]
fn a_change_that_fails_changes_nothing() {
    type Change = fn(&SysFs) -> std::io::Result<()>;

    let changes: [(&str, Change); 11] = [
        ("cgroup", |s| {
            s.set_cgroup(b"a/b/c", Cgroup::new().with_memory_current(1))
        }),
        ("between", |s| {
            s.set_cgroup(b"a/b", Cgroup::new().with_memory_max(MemoryLimit::MAX))
        }),
        ("edit", |s| {
            s.edit_cgroup(b"a/b/c", |cgroup| {
                cgroup
                    .set_memory_current(2)
                    .set_memory_max(MemoryLimit::MAX);
            })
            .map(drop)
        }),
        ("over a file", |s| {
            s.set_cgroup(b"a/b/memory.max", Cgroup::new())
        }),
        ("no longer", |s| {
            s.remove_cgroup(b"a/b/memory.max").map(drop)
        }),
        ("raw", |s| s.set_raw(b"fs/cgroup/a/b", b"raw".to_vec())),
        ("raw no more", |s| s.remove_raw(b"fs/cgroup/a/b").map(drop)),
        ("remove between", |s| s.remove_cgroup(b"a/b").map(drop)),
        ("remove", |s| s.remove_cgroup(b"a/b/c").map(drop)),
        ("cpus", |s| s.set_online_cpus(&[0, 1])),
        ("no cpus", SysFs::clear_online_cpus),
    ];

    let mem = unix::Memory::new();
    let sysfs = mem.add_sysfs(b"/sys").unwrap();
    let fs = unix::Filesystem::from(mem);

    for (name, change) in changes {
        std::println!("{name}");

        let look = || {
            let mut out = super::procfs::everything(&fs, b"/sys");
            out.push(format!("{sysfs:?}"));
            out
        };

        super::procfs::fail_everywhere(sysfs.mount(), look, || change(&sysfs));
    }

    assert!(names(&fs, b"/sys").is_empty());
}
