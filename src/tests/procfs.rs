use core::net::{Ipv4Addr, Ipv6Addr};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::time::Duration;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::unix::memory::mount::MountPoint;
use crate::unix::{
    self, LoadAverage, LockAccess, LockKind, LockMode, MemoryInfo, MemoryPressure, Path, ProcFs,
    ProcLock, ProcStat, Process, Stall, Tcp6Entry, TcpEntry,
};
use crate::{Capabilities, Clock};

fn names(fs: &unix::Filesystem, path: &[u8]) -> Vec<Vec<u8>> {
    fs.read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_vec())
        .collect()
}

fn read_bytes(fs: &unix::Filesystem, path: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    fs.open(path).unwrap().read_to_end(&mut out).unwrap();
    out
}

fn read_text(fs: &unix::Filesystem, path: &[u8]) -> String {
    let mut out = String::new();
    fs.open(path).unwrap().read_to_string(&mut out).unwrap();
    out
}

#[test]
fn empty_procfs_omits_optional_files() {
    let mem = unix::Memory::new();
    let _procfs = mem.add_procfs(b"/proc").unwrap();
    let fs = unix::Filesystem::from(mem);

    assert!(fs.is_dir(b"/proc"));
    assert!(names(&fs, b"/proc").is_empty());

    for missing in [
        &b"/proc/self"[..],
        b"/proc/meminfo",
        b"/proc/loadavg",
        b"/proc/stat",
        b"/proc/locks",
        b"/proc/pressure",
        b"/proc/pressure/memory",
        b"/proc/net",
        b"/proc/net/tcp",
        b"/proc/net/tcp6",
        b"/proc/1",
    ] {
        assert_eq!(fs.open(missing).unwrap_err().kind(), ErrorKind::NotFound);
    }
}

#[test]
fn custom_mountpoint_and_canonicalize() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/chroot/alt/proc").unwrap();
    procfs
        .insert_process(
            42,
            Process::new()
                .with_parent_pid(1)
                .with_args(["/usr/bin/app"]),
        )
        .unwrap();
    procfs.set_current_pid(42).unwrap();
    let fs = unix::Filesystem::from(mem);

    assert_eq!(
        fs.canonicalize(b"/chroot/alt/proc/self/stat").unwrap(),
        Path::new("/chroot/alt/proc/42/stat")
    );
    assert_eq!(
        fs.read_link(b"/chroot/alt/proc/self").unwrap(),
        Path::new("42")
    );
    assert!(read_text(&fs, b"/chroot/alt/proc/self/stat").starts_with("42 (app) S 1 42 42 "));
}

#[test]
fn process_files_and_dynamic_updates() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs
        .insert_process(
            12,
            Process::new()
                .with_parent_pid(1)
                .with_args(["/bin/sh", "-c", "sleep 1"])
                .with_process_group(10)
                .with_session(10)
                .with_start_time(25_000)
                .with_current_dir(b"/work")
                .with_env("HOME", "/root")
                .with_env("LANG", "C")
                .with_cgroup("/user.slice/app.slice")
                .with_allowed_cpus(&[3, 0, 1, 2, 5, 1])
                .with_fd(1, b"/tmp/out")
                .with_fd(3, b"socket:[12345]"),
        )
        .unwrap();
    let fs = unix::Filesystem::from(mem);

    let stat = read_text(&fs, b"/proc/12/stat");
    assert!(stat.starts_with("12 (sh) S 1 10 10 "), "{stat}");
    let rest = &stat[stat.rfind(')').unwrap() + 2..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    assert_eq!(fields[0], "S");
    assert_eq!(fields[1], "1");
    assert_eq!(fields[2], "10");
    assert_eq!(fields[3], "10");
    assert_eq!(fields[19], "25000");

    let status = read_text(&fs, b"/proc/12/status");
    assert!(status.contains("Name:\tsh\n"), "{status}");
    assert!(status.contains("State:\tS\n"), "{status}");
    assert!(status.contains("Pid:\t12\n"), "{status}");
    assert!(status.contains("PPid:\t1\n"), "{status}");
    assert!(status.contains("Cpus_allowed_list:\t0-3,5\n"), "{status}");

    assert_eq!(
        read_bytes(&fs, b"/proc/12/cmdline"),
        b"/bin/sh\0-c\0sleep 1\0"
    );
    assert_eq!(
        read_bytes(&fs, b"/proc/12/environ"),
        b"HOME=/root\0LANG=C\0"
    );
    assert_eq!(
        read_text(&fs, b"/proc/12/cgroup"),
        "0::/user.slice/app.slice\n"
    );
    assert_eq!(fs.read_link(b"/proc/12/exe").unwrap(), Path::new("/bin/sh"));
    assert_eq!(fs.read_link(b"/proc/12/cwd").unwrap(), Path::new("/work"));
    assert_eq!(
        fs.read_link(b"/proc/12/fd/1").unwrap(),
        Path::new("/tmp/out")
    );
    assert_eq!(
        fs.read_link(b"/proc/12/fd/3").unwrap(),
        Path::new("socket:[12345]")
    );

    // Leading zeros do not alias numeric PIDs.
    assert_eq!(
        fs.metadata(b"/proc/012").unwrap_err().kind(),
        ErrorKind::NotFound
    );

    // Virtual file metadata reports len == 0 while full reads succeed.
    let meta = fs.metadata(b"/proc/12/stat").unwrap();
    assert!(meta.is_file());
    assert_eq!(meta.len(), 0);
    assert_eq!(meta.mode() & 0o777, 0o444);

    // Dynamic edits show up immediately.
    assert!(
        procfs
            .edit_process(12, |p| {
                p.set_state('Z');
                p.set_name("my (proc)");
            })
            .unwrap()
    );
    let stat = read_text(&fs, b"/proc/12/stat");
    assert!(stat.starts_with("12 (my (proc)) Z 1 10 10 "), "{stat}");

    assert!(procfs.set_fd(12, 4, b"pipe:[99]").unwrap());
    assert_eq!(
        fs.read_link(b"/proc/12/fd/4").unwrap(),
        Path::new("pipe:[99]")
    );
    procfs.remove_fd(12, 4).unwrap();
    assert_eq!(
        fs.read_link(b"/proc/12/fd/4").unwrap_err().kind(),
        ErrorKind::NotFound
    );

    procfs.remove_process(12).unwrap();
    assert_eq!(
        fs.open(b"/proc/12/stat").unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn process_builder_defaults_follow_each_pid_and_setters_clear_overrides() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    let process = Process::new().with_args(["/bin/first"]);
    procfs.insert_process(10, process.clone()).unwrap();
    procfs.insert_process(20, process).unwrap();
    let fs = unix::Filesystem::from(mem);

    assert!(read_text(&fs, b"/proc/10/stat").starts_with("10 (first) S 0 10 10 "));
    assert!(read_text(&fs, b"/proc/20/stat").starts_with("20 (first) S 0 20 20 "));
    assert_eq!(
        fs.read_link(b"/proc/10/exe").unwrap(),
        Path::new("/bin/first")
    );

    assert!(
        procfs
            .edit_process(10, |p| {
                p.set_process_group(7)
                    .set_session(8)
                    .set_name("custom")
                    .set_args(["/bin/second"]);
            })
            .unwrap()
    );
    assert!(read_text(&fs, b"/proc/10/stat").starts_with("10 (custom) S 0 7 8 "));
    assert_eq!(
        fs.read_link(b"/proc/10/exe").unwrap(),
        Path::new("/bin/second")
    );

    assert!(
        procfs
            .edit_process(10, |p| {
                p.clear_process_group()
                    .clear_session()
                    .clear_name()
                    .remove_exe();
            })
            .unwrap()
    );
    assert!(read_text(&fs, b"/proc/10/stat").starts_with("10 (second) S 0 10 10 "));
    assert_eq!(
        fs.read_link(b"/proc/10/exe").unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        fs.read_link(b"/proc/20/exe").unwrap(),
        Path::new("/bin/first")
    );
}

#[test]
fn the_current_process_is_made_when_it_is_edited() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    let fs = unix::Filesystem::from(mem);

    procfs
        .edit_current_process(|process| {
            process
                .set_parent_pid(77)
                .set_cgroup("/user.slice/user-1000.slice")
                .set_allowed_cpus(&[0, 2, 3, 5]);
        })
        .unwrap();

    assert_eq!(procfs.current_pid(), Some(1));
    assert_eq!(
        read_text(&fs, b"/proc/self/cgroup"),
        "0::/user.slice/user-1000.slice\n"
    );
    let status = read_text(&fs, b"/proc/self/status");
    assert!(status.contains("PPid:\t77\n"), "{status}");
    assert!(status.contains("Cpus_allowed_list:\t0,2-3,5\n"), "{status}");

    procfs
        .edit_current_process(|process| {
            process.clear_cgroup();
        })
        .unwrap();
    assert!(read_text(&fs, b"/proc/self/status").contains("PPid:\t77\n"));
    assert_eq!(
        fs.open(b"/proc/self/cgroup").unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn system_wide_files_formatting() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    let fs = unix::Filesystem::from(mem);

    procfs
        .set_memory_info(MemoryInfo::new(32 << 30, 24 << 30).with_swap(8 << 30, 7 << 30))
        .unwrap();
    let meminfo = read_text(&fs, b"/proc/meminfo");
    assert!(
        meminfo.contains("MemTotal:       33554432 kB\n"),
        "{meminfo}"
    );
    assert!(
        meminfo.contains("MemAvailable:   25165824 kB\n"),
        "{meminfo}"
    );
    assert!(
        meminfo.contains("SwapTotal:      8388608 kB\n"),
        "{meminfo}"
    );
    assert!(
        meminfo.contains("SwapFree:       7340032 kB\n"),
        "{meminfo}"
    );

    procfs
        .set_load_average(
            LoadAverage::new(0.5, 1.25, 2.0)
                .with_entities(2, 300)
                .with_last_pid(4321),
        )
        .unwrap();
    assert_eq!(
        read_text(&fs, b"/proc/loadavg"),
        "0.50 1.25 2.00 2/300 4321\n"
    );

    procfs
        .set_stat(ProcStat::new().with_boot_time(1_700_000_000))
        .unwrap();
    assert_eq!(
        read_text(&fs, b"/proc/stat"),
        "cpu  0 0 0 0 0 0 0 0 0 0\nbtime 1700000000\n"
    );

    procfs
        .set_memory_pressure(
            MemoryPressure::new(Stall::new(1.5, 0.75, 0.25).with_total(42_000))
                .with_full(Stall::new(0.1, 0.05, 0.0).with_total(1000)),
        )
        .unwrap();
    assert_eq!(
        read_text(&fs, b"/proc/pressure/memory"),
        "some avg10=1.50 avg60=0.75 avg300=0.25 total=42000\n\
         full avg10=0.10 avg60=0.05 avg300=0.00 total=1000\n"
    );

    procfs
        .set_tcp(vec![TcpEntry::listen(Ipv4Addr::LOCALHOST, 8160, 6_787_347)])
        .unwrap();
    let tcp = read_text(&fs, b"/proc/net/tcp");
    let mut tcp_lines = tcp.lines();
    assert!(tcp_lines.next().unwrap().contains("local_address"));
    let row: Vec<&str> = tcp_lines.next().unwrap().split_whitespace().collect();
    assert_eq!(row[3], "0A");
    assert_eq!(row[9], "6787347");
    let (addr_hex, port_hex) = row[1].rsplit_once(':').unwrap();
    assert_eq!(u16::from_str_radix(port_hex, 16).unwrap(), 8160);
    let word = u32::from_str_radix(addr_hex, 16).unwrap();
    assert_eq!(Ipv4Addr::from(word.to_ne_bytes()), Ipv4Addr::LOCALHOST);

    procfs
        .set_tcp6(vec![Tcp6Entry::listen(Ipv6Addr::LOCALHOST, 8160, 555)])
        .unwrap();
    let tcp6 = read_text(&fs, b"/proc/net/tcp6");
    let row6: Vec<&str> = tcp6.lines().nth(1).unwrap().split_whitespace().collect();
    assert_eq!(row6[3], "0A");
    assert_eq!(row6[9], "555");
    let (addr6_hex, port6_hex) = row6[1].rsplit_once(':').unwrap();
    assert_eq!(u16::from_str_radix(port6_hex, 16).unwrap(), 8160);
    let mut bytes = [0u8; 16];
    for i in 0..4 {
        let word = u32::from_str_radix(&addr6_hex[i * 8..(i + 1) * 8], 16).unwrap();
        bytes[i * 4..(i + 1) * 4].copy_from_slice(&word.to_ne_bytes());
    }
    assert_eq!(Ipv6Addr::from(bytes), Ipv6Addr::LOCALHOST);

    procfs
        .set_locks(vec![
            ProcLock::flock(LockAccess::WRITE, 42, 0x00, 0x39, 2_124_483),
            ProcLock::new(LockKind::POSIX, LockAccess::READ, 99, 7)
                .with_mode(LockMode::ADVISORY)
                .with_waiting(true)
                .with_device(0xfe, 0x01),
        ])
        .unwrap();
    assert_eq!(
        read_text(&fs, b"/proc/locks"),
        "1: FLOCK  ADVISORY  WRITE 42 00:39:2124483 0 EOF\n\
         2: -> POSIX  ADVISORY  READ 99 fe:01:7 0 EOF\n"
    );
}

#[test]
fn symlinks_and_parent_traversal_across_mount_boundary() {
    let mem = unix::Memory::new();
    mem.put(b"/work/file.txt", b"workspace").unwrap();
    mem.symlink(b"/proc", b"/link-to-proc").unwrap();

    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs
        .set_memory_info(MemoryInfo::new(4 << 30, 2 << 30))
        .unwrap();
    procfs
        .insert_process(
            12,
            Process::new()
                .with_parent_pid(1)
                .with_args(["worker"])
                .with_current_dir(b"/work")
                .with_fd(3, b"socket:[12345]")
                .with_fd(4, b"/work/file.txt"),
        )
        .unwrap();
    procfs.set_current_pid(12).unwrap();
    let fs = unix::Filesystem::from(mem);

    // Symlink in Upper into ProcFs.
    assert!(read_text(&fs, b"/link-to-proc/meminfo").contains("MemTotal:"));

    // Symlink in ProcFs out into Upper.
    assert_eq!(read_bytes(&fs, b"/proc/12/cwd/file.txt"), b"workspace");
    assert_eq!(read_bytes(&fs, b"/proc/self/cwd/file.txt"), b"workspace");
    assert_eq!(read_bytes(&fs, b"/proc/12/fd/4"), b"workspace");
    assert_eq!(
        fs.canonicalize(b"/proc/self/cwd/file.txt").unwrap(),
        Path::new("/work/file.txt")
    );

    // Non-filesystem symlink target (socket:[12345]).
    assert!(fs.symlink_metadata(b"/proc/12/fd/3").unwrap().is_symlink());
    assert_eq!(
        fs.read_link(b"/proc/12/fd/3").unwrap(),
        Path::new("socket:[12345]")
    );
    assert_eq!(
        fs.metadata(b"/proc/12/fd/3").unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        fs.open(b"/proc/12/fd/3").unwrap_err().kind(),
        ErrorKind::NotFound
    );

    // `..` inside mount and out of mount.
    assert!(read_text(&fs, b"/proc/12/../meminfo").contains("MemTotal:"));
    assert_eq!(
        read_bytes(&fs, b"/proc/12/../../work/file.txt"),
        b"workspace"
    );
    assert_eq!(fs.canonicalize(b"/proc/..").unwrap(), Path::new("/"));

    // Symlink loop across mount boundary is detected.
    fs.symlink(b"/proc/12/cwd", b"/loop").unwrap();
    procfs
        .edit_process(12, |p| {
            p.set_current_dir(b"/loop");
        })
        .unwrap();
    assert!(fs.metadata(b"/loop").is_err());
}

#[test]
fn read_dir_live_iteration_and_raw_escape_hatch() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs
        .insert_process(10, Process::new().with_parent_pid(1).with_args(["a"]))
        .unwrap();
    procfs
        .insert_process(30, Process::new().with_parent_pid(1).with_args(["c"]))
        .unwrap();
    procfs
        .set_raw(b"sys/kernel/pid_max", b"4194304\n".to_vec())
        .unwrap();
    assert_eq!(
        procfs
            .set_raw(b"../escape", b"nope".to_vec())
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    let fs = unix::Filesystem::from(mem);

    assert_eq!(read_text(&fs, b"/proc/sys/kernel/pid_max"), "4194304\n");

    let mut iter = fs.read_dir(b"/proc").unwrap();
    let first = iter.next().unwrap().unwrap();
    assert_eq!(first.file_name(), b"10");
    // Add process 20 mid-iteration; live iteration observes it in sorted order.
    procfs
        .insert_process(20, Process::new().with_parent_pid(1).with_args(["b"]))
        .unwrap();
    let rest: Vec<Vec<u8>> = iter.map(|e| e.unwrap().file_name().to_vec()).collect();
    assert_eq!(rest, vec![b"20".to_vec(), b"30".to_vec(), b"sys".to_vec()]);

    procfs.remove_raw(b"sys/kernel/pid_max").unwrap();
    assert_eq!(
        fs.metadata(b"/proc/sys").unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn read_only_errors_mount_lifecycle_and_copy() {
    let mem = unix::Memory::new();
    mem.put(b"/file", b"hello").unwrap();
    mem.put(b"/nonempty/item", b"x").unwrap();

    assert_eq!(
        mem.add_procfs(b"/").unwrap_err().kind(),
        ErrorKind::ResourceBusy
    );
    assert_eq!(
        mem.add_procfs(b"/file").unwrap_err().kind(),
        ErrorKind::NotADirectory
    );
    assert_eq!(
        mem.add_procfs(b"/nonempty").unwrap_err().kind(),
        ErrorKind::DirectoryNotEmpty
    );

    let procfs = mem.add_procfs(b"/proc").unwrap();
    assert_eq!(
        mem.add_procfs(b"/proc").unwrap_err().kind(),
        ErrorKind::ResourceBusy
    );
    assert_eq!(
        mem.add_procfs(b"/proc/sub").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );

    procfs
        .set_memory_info(MemoryInfo::new(1 << 30, 1 << 30))
        .unwrap();
    procfs
        .insert_process(5, Process::new().with_parent_pid(1).with_args(["init"]))
        .unwrap();
    let fs = unix::Filesystem::from(mem.clone());

    // Copying out of procfs works.
    fs.copy(b"/proc/meminfo", b"/meminfo.copy").unwrap();
    assert!(read_text(&fs, b"/meminfo.copy").contains("MemTotal:"));

    // Mountpoint itself is busy on rename/remove.
    assert_eq!(
        fs.remove_dir(b"/proc").unwrap_err().kind(),
        ErrorKind::ResourceBusy
    );
    assert_eq!(
        fs.rename(b"/proc", b"/proc2").unwrap_err().kind(),
        ErrorKind::ResourceBusy
    );

    // Cross-device errors across mount boundary.
    assert_eq!(
        fs.rename(b"/file", b"/proc/file").unwrap_err().kind(),
        ErrorKind::CrossesDevices
    );
    assert_eq!(
        fs.rename(b"/proc/meminfo", b"/file2").unwrap_err().kind(),
        ErrorKind::CrossesDevices
    );
    assert_eq!(
        fs.hard_link(b"/file", b"/proc/link").unwrap_err().kind(),
        ErrorKind::CrossesDevices
    );
    assert_eq!(
        fs.hard_link(b"/proc/meminfo", b"/link").unwrap_err().kind(),
        ErrorKind::CrossesDevices
    );
    assert_eq!(
        fs.exchange(b"/file", b"/proc/meminfo").unwrap_err().kind(),
        ErrorKind::CrossesDevices
    );

    // Read-only mutations inside mount fail with PermissionDenied.
    assert_eq!(
        mem.put(b"/proc/new", b"x").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        mem.put(b"/proc/meminfo", b"x").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    let mut write_opts = unix::OpenOptions::new();
    write_opts.write(true);
    assert_eq!(
        fs.open_with(b"/proc/meminfo", &write_opts)
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs.create_dir_with(b"/proc/newdir", &unix::DirBuilder::new())
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    fs.create_dir_all(b"/proc/5").unwrap();
    assert_eq!(
        fs.create_dir_all(b"/proc/5/new").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs.symlink(b"/file", b"/proc/link").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs.remove_file(b"/proc/meminfo").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs.remove_file(b"/proc/missing").unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        fs.remove_file(b"/proc/5").unwrap_err().kind(),
        ErrorKind::IsADirectory
    );
    assert_eq!(
        fs.remove_dir(b"/proc/5").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs.remove_dir(b"/proc/meminfo").unwrap_err().kind(),
        ErrorKind::NotADirectory
    );
    assert_eq!(
        fs.rename(b"/proc/meminfo", b"/proc/other")
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs.set_permissions(b"/proc/meminfo", unix::Permissions::from_mode(0o644))
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        mem.set_owner(b"/proc/meminfo", 0, 0).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        mem.set_capabilities(b"/proc/meminfo", Capabilities::NONE)
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs.try_lock(b"/proc/meminfo").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );

    // Distinct devices between root and procfs.
    assert_ne!(
        fs.metadata(b"/file").unwrap().dev(),
        fs.metadata(b"/proc/meminfo").unwrap().dev()
    );
    assert_eq!(
        fs.metadata(b"/proc").unwrap().dev(),
        fs.metadata(b"/proc/meminfo").unwrap().dev()
    );
}

#[test]
fn faults_clock_and_tracking_apply_to_procfs() {
    let clock = Clock::frozen();
    clock.advance(Duration::from_secs(100)).unwrap();
    let mem = unix::Memory::new();
    mem.set_clock(clock);
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs.set_stat(ProcStat::new().with_boot_time(50)).unwrap();
    let fs = unix::Filesystem::from(mem.clone());

    let meta = fs.metadata(b"/proc/stat").unwrap();
    assert_eq!(meta.modified(), unix::SystemTime::from_secs(100));
    assert!(mem.looked() >= 1);

    let _ = mem.fail_reads(0, 1, ErrorKind::Interrupted);
    assert_eq!(
        fs.open(b"/proc/stat").unwrap_err().kind(),
        ErrorKind::Interrupted
    );

    let _ = read_text(&fs, b"/proc/stat");
    assert_eq!(mem.opened(), [Path::new("/proc/stat")]);
}

#[cfg(feature = "staged")]
#[test]
fn staged_reads_through_procfs_and_rejects_apply() {
    let base = unix::Memory::new();
    let procfs = base.add_procfs(b"/proc").unwrap();
    procfs
        .insert_process(7, Process::new().with_parent_pid(1).with_args(["daemon"]))
        .unwrap();
    procfs.set_current_pid(7).unwrap();

    let staged = unix::Staged::new(base.clone());
    let fs = unix::Filesystem::from(staged.clone());
    assert!(read_text(&fs, b"/proc/self/stat").starts_with("7 (daemon) S 1 7 "));

    // Dynamic update on underlying ProcFs is visible through Staged.
    procfs
        .edit_process(7, |p| {
            p.set_state('Z');
        })
        .unwrap();
    assert!(read_text(&fs, b"/proc/7/stat").starts_with("7 (daemon) Z 1 7 "));

    // Attempting to apply a staged write inside /proc fails cleanly.
    fs.create_dir_with(b"/proc/bogus", &unix::DirBuilder::new())
        .unwrap();
    assert!(staged.apply().is_err());
    assert_eq!(
        base.metadata(b"/proc/bogus").unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[cfg(unix)]
#[test]
fn platform_memory_forwards_add_procfs() {
    let fs = crate::Memory::new();
    let procfs = fs.add_procfs("/proc").unwrap();
    procfs
        .set_stat(ProcStat::new().with_boot_time(1234))
        .unwrap();
    assert!(
        fs.read_to_string("/proc/stat")
            .unwrap()
            .contains("btime 1234")
    );
}

/// Check that everything below `dir` is the same thing by however it is looked
/// at, and return where all of it is.
pub(super) fn walk(fs: &unix::Filesystem, dir: &[u8]) -> Vec<(Vec<u8>, char)> {
    let mut out = Vec::new();

    for name in names(fs, dir) {
        let path = [dir, b"/", &name].concat();
        let entry = fs
            .read_dir(dir)
            .unwrap()
            .map(Result::unwrap)
            .find(|entry| entry.file_name() == name)
            .unwrap();
        let listed = entry.file_type().unwrap();
        let metadata = fs.symlink_metadata(&path[..]).unwrap();
        assert_eq!(listed, metadata.file_type(), "{path:?}");

        if listed.is_symlink() {
            assert!(fs.read_link(&path[..]).is_ok(), "{path:?}");
            out.push((path, 'l'));
            continue;
        }

        let mut file = fs.open(&path[..]).unwrap();
        let read = file.read_to_end(&mut Vec::new());

        if listed.is_dir() {
            assert_eq!(read.unwrap_err().kind(), ErrorKind::IsADirectory);
            let below = walk(fs, &path);
            out.push((path, 'd'));
            out.extend(below);
        } else {
            read.unwrap();
            assert_eq!(
                fs.read_dir(&path[..]).err().map(|e| e.kind()),
                Some(ErrorKind::NotADirectory)
            );
            out.push((path, 'f'));
        }
    }

    out
}

#[test]
fn raw_files_and_structured_entries_agree_however_they_are_looked_at() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs.set_memory_info(MemoryInfo::new(4096, 2048)).unwrap();
    procfs
        .set_load_average(LoadAverage::new(1.0, 1.0, 1.0))
        .unwrap();
    procfs
        .set_memory_pressure(MemoryPressure::default())
        .unwrap();
    procfs
        .insert_process(1, Process::new().with_args(["/bin/a"]))
        .unwrap();
    procfs
        .insert_process(2, Process::new().with_args(["/bin/b"]))
        .unwrap();
    procfs.set_current_pid(1).unwrap();

    // Below a structured file and a structured link.
    procfs.set_raw(b"meminfo/sub", b"hidden".to_vec()).unwrap();
    procfs.set_raw(b"self/sub", b"hidden".to_vec()).unwrap();
    // In the place of a structured file, link and directory.
    procfs.set_raw(b"loadavg", b"raw\n".to_vec()).unwrap();
    procfs.set_raw(b"1/exe", b"raw\n".to_vec()).unwrap();
    procfs.set_raw(b"2", b"raw\n".to_vec()).unwrap();
    // In a structured directory, and below another raw file.
    procfs.set_raw(b"pressure/cpu", b"raw\n".to_vec()).unwrap();
    procfs
        .set_raw(b"pressure/cpu/sub", b"hidden".to_vec())
        .unwrap();
    let fs = unix::Filesystem::from(mem);

    let found = walk(&fs, b"/proc");
    let found: Vec<(&str, char)> = found
        .iter()
        .map(|(path, kind)| (core::str::from_utf8(path).unwrap(), *kind))
        .collect();

    assert_eq!(
        found,
        [
            ("/proc/1", 'd'),
            ("/proc/1/cmdline", 'f'),
            ("/proc/1/environ", 'f'),
            ("/proc/1/exe", 'f'),
            ("/proc/1/fd", 'd'),
            ("/proc/1/stat", 'f'),
            ("/proc/1/status", 'f'),
            ("/proc/2", 'f'),
            ("/proc/loadavg", 'f'),
            ("/proc/meminfo", 'f'),
            ("/proc/pressure", 'd'),
            ("/proc/pressure/cpu", 'f'),
            ("/proc/pressure/memory", 'f'),
            ("/proc/self", 'l'),
        ]
    );

    assert!(read_text(&fs, b"/proc/meminfo").starts_with("MemTotal:"));

    for raw in [&b"/proc/loadavg"[..], b"/proc/1/exe", b"/proc/2"] {
        assert_eq!(read_text(&fs, raw), "raw\n");
    }

    for (path, kind) in [
        (&b"/proc/meminfo/sub"[..], ErrorKind::NotADirectory),
        (b"/proc/pressure/cpu/sub", ErrorKind::NotADirectory),
        (b"/proc/2/stat", ErrorKind::NotADirectory),
        (b"/proc/self/sub", ErrorKind::NotFound),
    ] {
        assert_eq!(fs.metadata(path).unwrap_err().kind(), kind);
        assert_eq!(fs.open(path).unwrap_err().kind(), kind);
    }

    procfs.remove_raw(b"2").unwrap();
    assert!(fs.is_file(b"/proc/2/stat"));
}

#[test]
fn a_directory_that_a_raw_file_replaces_has_nothing_left_in_it() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs.insert_process(1, Process::new()).unwrap();
    let fs = unix::Filesystem::from(mem);

    let mut entries = fs.read_dir(b"/proc/1").unwrap();
    fs.set_current_dir(b"/proc/1").unwrap();
    assert!(fs.is_file(b"stat"));

    procfs.set_raw(b"1", b"raw".to_vec()).unwrap();
    assert!(entries.next().is_none());
    assert!(fs.metadata(b"stat").is_err());
}

#[test]
fn names_with_any_byte_have_inodes_of_their_own() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs.set_raw(b"a/b", b"".to_vec()).unwrap();
    procfs.set_raw(b"a\xffb", b"".to_vec()).unwrap();

    assert_ne!(
        mem.metadata(b"/proc/a/b").unwrap().ino(),
        mem.metadata(b"/proc/a\xffb").unwrap().ino()
    );
}

#[test]
fn times_only_move_when_what_is_there_changes() {
    for clock in [Clock::manual(), Clock::frozen()] {
        let mem = unix::Memory::new();
        mem.set_clock(clock.clone());
        let procfs = mem.add_procfs(b"/proc").unwrap();
        procfs.set_memory_info(MemoryInfo::new(4096, 2048)).unwrap();
        procfs.insert_process(1, Process::new()).unwrap();
        let fs = unix::Filesystem::from(mem.clone());

        let paths = [&b"/proc"[..], b"/proc/meminfo", b"/proc/1", b"/proc/1/stat"];
        let modified = || paths.map(|path| fs.metadata(path).unwrap().modified());
        let open = paths.map(|path| mem.open(path).unwrap());
        let opened = || {
            open.each_ref()
                .map(|file| crate::file::stat(file).unwrap().modified())
        };

        let first = modified();
        clock.advance(Duration::from_secs(10)).unwrap();
        let time = clock.time();
        assert_eq!(modified(), first);
        assert_eq!(opened(), first);
        assert_eq!(clock.time(), time, "looking is not a change");

        // The same again is not a change, and neither is something else.
        procfs.set_memory_info(MemoryInfo::new(4096, 2048)).unwrap();
        procfs.clone().insert_process(2, Process::new()).unwrap();
        let second = modified();
        assert!(second[0] > first[0]);
        assert_eq!(second[1..], first[1..]);
        assert_eq!(opened(), second);

        // Through a clone, with a clock that does not move or has gone back.
        clock.set(std::time::UNIX_EPOCH).unwrap();
        procfs
            .clone()
            .set_memory_info(MemoryInfo::new(4096, 1024))
            .unwrap();
        let third = modified();
        assert!(third[1] > second[1]);
        assert_eq!(
            [third[0], third[2], third[3]],
            [second[0], second[2], second[3]]
        );
        assert_eq!(opened(), third);

        procfs
            .edit_process(1, |process| {
                process.set_state('Z');
            })
            .unwrap();
        let fourth = modified();
        assert!(fourth[3] > third[3]);
        assert_eq!(fourth[..3], third[..3]);

        // What was open is known as what it was once it is gone.
        procfs.remove_process(1).unwrap();
        procfs.clear_memory_info().unwrap();
        assert!(!fs.exists(b"/proc/meminfo"));
        assert!(open[1].metadata().is_ok());
        assert!(open[2].metadata().unwrap().is_dir());
    }
}

#[cfg(feature = "staged")]
#[test]
fn staged_copy_only_conflicts_if_the_virtual_file_has_changed() {
    for (clock, change) in [
        (Clock::manual(), false),
        (Clock::manual(), true),
        (Clock::frozen(), true),
    ] {
        let base = unix::Memory::new();
        base.set_clock(clock.clone());
        let procfs = base.add_procfs(b"/proc").unwrap();
        procfs.set_memory_info(MemoryInfo::new(4096, 2048)).unwrap();

        let staged = unix::Staged::new(base.clone());
        staged.copy(b"/proc/meminfo", b"/copy").unwrap();
        clock.advance(Duration::from_secs(10)).unwrap();
        // Which has nothing to do with what was copied.
        procfs.insert_process(1, Process::new()).unwrap();

        if change {
            procfs.set_memory_info(MemoryInfo::new(4096, 1024)).unwrap();
            let error = staged.apply().unwrap_err();
            assert!(
                matches!(&error.reason, crate::Reason::Changed(path) if path == Path::new("/proc/meminfo")),
                "{error}"
            );
            assert!(!base.exists(b"/copy"));
        } else {
            staged.apply().unwrap();
            let fs = unix::Filesystem::from(base);
            assert_eq!(read_text(&fs, b"/copy"), read_text(&fs, b"/proc/meminfo"));
        }
    }
}

#[test]
fn an_open_file_keeps_its_content_and_seeks_by_its_length() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs.set_raw(b"version", b"one\n".to_vec()).unwrap();

    let mut file = mem.open(b"/proc/version").unwrap();
    procfs.set_raw(b"version", b"other\n".to_vec()).unwrap();

    assert_eq!(file.metadata().unwrap().len(), 0);
    assert_eq!(file.seek(SeekFrom::End(-2)).unwrap(), 2);

    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "e\n");
}

#[cfg(feature = "staged")]
#[test]
fn staged_accepts_changes_in_a_mount_that_only_fail_when_applied() {
    let base = unix::Memory::new();
    let procfs = base.add_procfs(b"/proc").unwrap();
    procfs.set_raw(b"version", b"one\n".to_vec()).unwrap();

    for path in [&b"/proc/version"[..], b"/proc/new"] {
        let staged = unix::Staged::new(base.clone());
        let fs = unix::Filesystem::from(staged.clone());
        let mut options = unix::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        fs.open_with(b"/before", &options).unwrap();
        fs.open_with(path, &options).unwrap();
        let error = staged.apply().unwrap_err();
        assert!(matches!(error.reason, crate::Reason::Failed(..)), "{error}");
        assert!(base.exists(b"/before"));
        assert_eq!(read_text(&base.clone().into(), b"/proc/version"), "one\n");
    }
}

fn mounted() -> (unix::Memory, unix::ProcFs) {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/dir/proc").unwrap();
    procfs
        .set_memory_info(MemoryInfo::new(1 << 30, 1 << 30))
        .unwrap();
    procfs
        .insert_process(
            12,
            Process::new().with_args(["sh"]).with_current_dir(b"/work"),
        )
        .unwrap();
    procfs.set_current_pid(12).unwrap();
    mem.create_dir_all(b"/work").unwrap();
    (mem, procfs)
}

#[test]
fn current_dir_in_a_mount_follows_what_the_mount_is_in() {
    let (mem, procfs) = mounted();
    mem.create_dir_all(b"/other").unwrap();
    mem.set_current_dir(b"/dir/proc/12").unwrap();
    let fs = unix::Filesystem::from(mem);

    fs.rename(b"/dir", b"/moved").unwrap();
    assert_eq!(fs.current_dir().unwrap(), Path::new("/moved/proc/12"));
    assert!(read_text(&fs, b"stat").starts_with("12 (sh)"));
    assert!(read_text(&fs, b"../meminfo").contains("MemTotal:"));
    assert_eq!(
        fs.canonicalize(b"../../..").unwrap(),
        fs.canonicalize(b"/").unwrap()
    );

    fs.exchange(b"/moved", b"/other").unwrap();
    assert_eq!(fs.current_dir().unwrap(), Path::new("/other/proc/12"));
    assert!(read_text(&fs, b"stat").starts_with("12 (sh)"));

    procfs.remove_process(12).unwrap();
    assert_eq!(fs.open(b"stat").unwrap_err().kind(), ErrorKind::NotFound);
}

#[test]
fn open_handles_in_a_mount_are_read_only() {
    let (mem, _procfs) = mounted();
    let times = || unix::FileTimes::new().set_modified(unix::SystemTime::from_secs(1));

    for path in [
        &b"/dir/proc/meminfo"[..],
        b"/dir/proc/12/stat",
        b"/dir/proc/12",
        b"/dir/proc",
    ] {
        let file = mem.open(path).unwrap();
        let before = crate::file::stat(&file).unwrap();

        let error = file
            .raw_set_permissions(unix::Permissions::from_mode(0o777).into())
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        let error = file.raw_set_times(times().times()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        let error = mem.set_times(path, times()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);

        let after = crate::file::stat(&file).unwrap();
        assert_eq!(after.mode, before.mode);
        assert_eq!(after.modified, before.modified);
        let after = mem.metadata(path).unwrap();
        assert_eq!(Some(after.mode() & 0o7777), before.mode);
    }
}

#[test]
fn file_name_is_what_the_last_name_of_a_path_is() {
    let (mem, _procfs) = mounted();
    let name = |path: &[u8]| mem.file_name(path).map_err(|error| error.kind());

    for (path, expected) in [
        (&b"/dir/proc"[..], &b"proc"[..]),
        (b"/dir/proc/meminfo", b"meminfo"),
        (b"/dir/proc/12/", b"12"),
        (b"/dir/proc/12/../meminfo", b"meminfo"),
        (b"/dir/proc/self", b"self"),
        (b"/dir/proc/self/", b"self"),
        (b"/dir/proc/self/stat", b"stat"),
        (b"/dir/proc/12/cwd", b"cwd"),
        (b"/dir/proc/12/cwd/", b"cwd"),
        (b"/dir/proc/self/cwd/../work", b"work"),
    ] {
        assert_eq!(name(path).as_deref(), Ok(expected), "{path:?}");
    }

    for path in [
        &b"/dir/proc/12/."[..],
        b"/dir/proc/12/fd/..",
        b"/dir/proc/.",
    ] {
        assert_eq!(name(path), Err(ErrorKind::InvalidInput), "{path:?}");
    }

    for path in [&b"/dir/proc/13"[..], b"/dir/proc/012", b"/dir/proc/+12"] {
        assert_eq!(name(path), Err(ErrorKind::NotFound), "{path:?}");
    }
}

#[test]
fn names_in_a_mount_always_differ_by_case() {
    let (mem, procfs) = mounted();
    procfs.set_raw(b"Raw/a", b"lower".to_vec()).unwrap();
    procfs.set_raw(b"Raw/A", b"upper".to_vec()).unwrap();
    mem.case_sensitive(false);
    let fs = unix::Filesystem::from(mem.clone());

    assert!(read_text(&fs, b"/DIR/Proc/self/stat").starts_with("12 (sh)"));
    assert_eq!(
        fs.canonicalize(b"/DIR/PROC/self").unwrap(),
        Path::new("/dir/proc/12")
    );
    assert_eq!(fs.file_name(b"/DIR/PROC").unwrap(), b"proc");
    assert_eq!(
        fs.canonicalize(b"/dir/proc/12/CWD/../WORK")
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        fs.canonicalize(b"/dir/proc/12/cwd/../WORK").unwrap(),
        Path::new("/work")
    );
    assert_eq!(read_text(&fs, b"/dir/proc/Raw/a"), "lower");
    assert_eq!(read_text(&fs, b"/dir/proc/Raw/A"), "upper");
    assert_eq!(names(&fs, b"/dir/proc/Raw"), [b"A", b"a"]);

    for path in [
        &b"/dir/proc/MemoryInfo"[..],
        b"/dir/proc/Self",
        b"/dir/proc/raw",
    ] {
        assert_eq!(fs.metadata(path).unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(
            mem.create_new(path).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
    }

    mem.set_current_dir(b"/DIR/PROC/12").unwrap();
    assert_eq!(mem.current_dir(), Path::new("/dir/proc/12"));
}

#[test]
fn what_is_there_is_found_before_a_mount_is_read_only() {
    let (mem, procfs) = mounted();
    procfs
        .edit_process(12, |process| {
            process.set_current_dir(b"/gone");
        })
        .unwrap();
    mem.put(b"/file", b"hello").unwrap();

    // Links count as being there, even if they lead to nothing.
    for (path, there) in [
        (&b"/dir/proc"[..], true),
        (b"/dir/proc/12", true),
        (b"/dir/proc/meminfo", true),
        (b"/dir/proc/self", true),
        (b"/dir/proc/12/cwd", true),
        (b"/dir/proc/12/fd", true),
        (b"/dir/proc/13", false),
        (b"/dir/proc/12/missing", false),
    ] {
        let expected = if there {
            ErrorKind::AlreadyExists
        } else {
            ErrorKind::PermissionDenied
        };

        let mut options = unix::OpenOptions::new();
        options.write(true).create_new(true);

        for error in [
            mem.create_dir_with(path, &unix::DirBuilder::new())
                .unwrap_err(),
            mem.create_new(path).unwrap_err(),
            mem.open_with(path, &options).unwrap_err(),
            mem.symlink(b"/file", path).unwrap_err(),
            mem.copy(b"/file", path).unwrap_err(),
            mem.hard_link(b"/dir/proc/meminfo", path).unwrap_err(),
        ] {
            assert_eq!(error.kind(), expected, "{path:?}");
        }

        let error = mem.hard_link(b"/file", path).unwrap_err();
        let expected = if there {
            ErrorKind::AlreadyExists
        } else {
            ErrorKind::CrossesDevices
        };
        assert_eq!(error.kind(), expected, "{path:?}");
    }

    for path in [&b"/dir/proc/meminfo/new"[..], b"/dir/proc/13/new"] {
        let expected = mem.metadata(path).unwrap_err().kind();
        assert_ne!(expected, ErrorKind::PermissionDenied);
        assert_eq!(
            mem.create_dir_with(path, &unix::DirBuilder::new())
                .unwrap_err()
                .kind(),
            expected
        );
        assert_eq!(mem.create_new(path).unwrap_err().kind(), expected);
    }
}

#[test]
fn entries_stay_what_they_are_until_they_are_removed() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs
        .insert_process(1, Process::new().with_current_dir(b"/a"))
        .unwrap();
    let paths = [&b"/proc/1"[..], b"/proc/1/stat", b"/proc/1/cwd"];
    let inodes = || paths.map(|path| mem.symlink_metadata(path).unwrap().ino());

    let first = inodes();
    procfs
        .edit_process(1, |process| {
            process.set_state('Z').set_current_dir(b"/b");
        })
        .unwrap();
    procfs
        .insert_process(1, Process::new().with_current_dir(b"/c"))
        .unwrap();
    assert_eq!(inodes(), first);
    assert_eq!(mem.read_link(b"/proc/1/cwd").unwrap(), Path::new("/c"));

    procfs.remove_process(1).unwrap();
    procfs
        .insert_process(1, Process::new().with_current_dir(b"/c"))
        .unwrap();

    for (new, old) in inodes().into_iter().zip(first) {
        assert_ne!(new, old);
    }
}

#[test]
fn the_filesystem_can_be_used_while_a_process_is_edited() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs
        .insert_process(1, Process::new().with_name("old"))
        .unwrap();
    let fs = unix::Filesystem::from(mem);

    assert!(
        procfs
            .edit_process(1, |process| {
                process.set_name("new");
                assert!(read_text(&fs, b"/proc/1/stat").starts_with("1 (old) "));
            })
            .unwrap()
    );

    assert!(read_text(&fs, b"/proc/1/stat").starts_with("1 (new) "));
}

#[test]
fn a_copy_of_a_file_in_a_mount_is_an_ordinary_file() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs.set_raw(b"version", b"one\n".to_vec()).unwrap();
    mem.copy(b"/proc/version", b"/copy").unwrap();
    procfs.set_raw(b"version", b"other\n".to_vec()).unwrap();

    assert_eq!(mem.metadata(b"/copy").unwrap().len(), 4);
    assert_eq!(read_text(&mem.into(), b"/copy"), "one\n");
}

#[test]
fn raw_files_can_only_have_paths_that_linux_has() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();

    procfs.set_raw([b'a'; 255], b"".to_vec()).unwrap();
    procfs.set_raw(b"a/".repeat(2047), b"".to_vec()).unwrap();

    for path in [
        vec![b'a'; 256],
        b"a/".repeat(2048),
        b"".to_vec(),
        b"/".to_vec(),
        b"../a".to_vec(),
        b"a/./b".to_vec(),
        b"a\0".to_vec(),
    ] {
        for error in [
            procfs.set_raw(&path[..], b"".to_vec()).unwrap_err(),
            procfs.remove_raw(&path[..]).unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{path:?}");
        }
    }

    let deepest = [&b"/proc/"[..], &b"a/".repeat(2046), b"a"].concat();
    assert!(mem.metadata(&deepest[..]).unwrap().is_file());
    procfs.remove_raw(b"a/".repeat(2047)).unwrap();
    assert!(!mem.exists(b"/proc/a"));
}

#[test]
fn changing_a_process_says_whether_it_is_there() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs.insert_process(1, Process::new()).unwrap();

    for (pid, there) in [(1, true), (2, false)] {
        assert_eq!(procfs.edit_process(pid, |_| {}).unwrap(), there);
        assert_eq!(procfs.set_fd(pid, 0, b"/a").unwrap(), there);
        assert_eq!(procfs.remove_fd(pid, 0).unwrap(), there);
    }

    assert!(!mem.exists(b"/proc/2"));
}

#[test]
fn there_is_only_a_link_to_the_current_process_if_there_is_one() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    assert!(mem.read_link(b"/proc/self").is_err());

    procfs.insert_process(7, Process::new()).unwrap();
    procfs.set_current_pid(7).unwrap();
    assert_eq!(mem.read_link(b"/proc/self").unwrap(), Path::new("7"));

    procfs.clear_current_pid().unwrap();
    assert_eq!(procfs.current_pid(), None);
    assert_eq!(
        mem.symlink_metadata(b"/proc/self").unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert!(mem.exists(b"/proc/7/stat"));

    procfs.edit_current_process(|_| {}).unwrap();
    assert_eq!(procfs.current_pid(), Some(1));
}

#[test]
fn an_exe_is_set_or_the_first_argument_or_not_there() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs
        .insert_process(1, Process::new().with_args(["/bin/sh"]))
        .unwrap();
    let edit = |f: fn(&mut Process) -> &mut Process| {
        procfs
            .edit_process(1, |process| {
                f(process);
            })
            .unwrap();
        mem.read_link(b"/proc/1/exe").ok()
    };

    assert_eq!(
        edit(|process| process.set_exe(b"/a")),
        Some(Path::new("/a").to_path_buf())
    );
    assert_eq!(edit(Process::remove_exe), None);
    assert_eq!(
        edit(Process::clear_exe),
        Some(Path::new("/bin/sh").to_path_buf())
    );
}

#[test]
fn removing_something_says_whether_it_was_there() {
    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    procfs.insert_process(1, Process::new()).unwrap();
    procfs.set_raw(b"a/b", b"".to_vec()).unwrap();

    assert!(procfs.remove_process(1).unwrap());
    assert!(!procfs.remove_process(1).unwrap());
    // Which is only there because of what is in it.
    assert!(!procfs.remove_raw(b"a").unwrap());
    assert!(procfs.remove_raw(b"a/b").unwrap());
    assert!(!procfs.remove_raw(b"a/b").unwrap());
}

/// Everything that can be told about what is in a directory, and what is in the
/// files and links there if it can be read.
pub(super) fn everything(fs: &unix::Filesystem, dir: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut paths = walk(fs, dir);
    paths.push((dir.to_vec(), 'd'));

    for (path, kind) in paths {
        let metadata = fs.symlink_metadata(&path[..]).unwrap();
        let content = match kind {
            'f' => format!("{:?}", read_text(fs, &path)),
            'l' => format!("{:?}", fs.read_link(&path[..]).unwrap()),
            _ => String::new(),
        };
        out.push(format!("{:?} {metadata:?} {content}", Path::new(&path)));
    }

    out
}

/// Have a change fail at each of its steps in turn, after which everything has to
/// be what it was, until it works.
pub(super) fn fail_everywhere(
    mount: &MountPoint,
    look: impl Fn() -> Vec<String>,
    change: impl Fn() -> std::io::Result<()>,
) {
    let mut failed = 0;

    loop {
        let before = (look(), mount.count());
        mount.set_failing(Some(failed));
        let result = change();
        mount.set_failing(None);

        if result.is_ok() {
            break;
        }

        assert_eq!((look(), mount.count()), before, "after {failed} steps");
        failed += 1;
    }

    assert!(failed > 1, "it was not made to fail");
}

#[test]
fn a_change_that_fails_changes_nothing() {
    type Change = fn(&unix::ProcFs) -> std::io::Result<()>;

    let changes: [(&str, Change); 20] = [
        ("insert", |p| {
            p.insert_process(2, Process::new().with_fd(1, b"/a").with_args(["/b"]))
        }),
        ("replace", |p| {
            p.insert_process(
                1,
                Process::new().with_current_dir(b"/other").with_fd(3, b"/c"),
            )
        }),
        ("edit", |p| {
            p.edit_process(1, |process| {
                process.set_state('Z').set_exe(b"/new").remove_fd(0);
            })
            .map(drop)
        }),
        ("no current", ProcFs::clear_current_pid),
        ("current", |p| {
            p.edit_current_process(|process| {
                process.set_name("made");
            })
        }),
        ("current pid", |p| p.set_current_pid(5)),
        ("edit current", |p| {
            p.edit_current_process(|process| {
                process.set_name("made");
            })
        }),
        ("set fd", |p| p.set_fd(1, 7, b"/seven").map(drop)),
        ("remove fd", |p| p.remove_fd(1, 7).map(drop)),
        ("memory", |p| p.set_memory_info(MemoryInfo::new(1, 1))),
        ("memory again", |p| {
            p.set_memory_info(MemoryInfo::new(4096, 1))
        }),
        ("pressure", |p| {
            p.set_memory_pressure(MemoryPressure::default())
        }),
        ("tcp", |p| p.set_tcp(Vec::new())),
        ("no tcp", ProcFs::clear_tcp),
        ("raw", |p| p.set_raw(b"a/b/c", b"raw".to_vec())),
        ("raw again", |p| p.set_raw(b"a/b/c", b"other".to_vec())),
        ("raw over a directory", |p| p.set_raw(b"1", b"raw".to_vec())),
        ("raw no more", |p| p.remove_raw(b"1").map(drop)),
        ("raw gone", |p| p.remove_raw(b"a/b/c").map(drop)),
        ("remove", |p| p.remove_process(1).map(drop)),
    ];

    let mem = unix::Memory::new();
    let procfs = mem.add_procfs(b"/proc").unwrap();
    let process = Process::new().with_args(["/bin/sh"]).with_fd(0, b"/in");
    procfs.insert_process(1, process).unwrap();
    procfs.set_current_pid(1).unwrap();
    let fs = unix::Filesystem::from(mem.clone());

    // What is open and the current directory go along with it.
    let open = mem.open(b"/proc/1/stat").unwrap();
    let dir = mem.open(b"/proc/1").unwrap();
    mem.set_current_dir(b"/proc/1").unwrap();

    for (name, change) in changes {
        std::println!("{name}");

        let look = || {
            let mut out = everything(&fs, b"/proc");
            out.push(format!("{procfs:?}"));
            out.push(format!("{:?}", crate::file::stat(&open).unwrap()));
            out.push(format!("{:?}", crate::file::stat(&dir).unwrap()));
            out.push(format!("{:?}", mem.metadata(b"stat").ok()));
            out
        };

        fail_everywhere(procfs.mount(), look, || change(&procfs));
    }

    assert!(!mem.exists(b"/proc/1"));
}

#[test]
fn changes_lead_to_the_same_as_starting_over() {
    // What a raw file can be called, which has it be instead of, in or above
    // about everything else that there can be.
    const NAMES: [&str; 10] = [
        "1", "2", "self", "net", "tcp", "pressure", "memory", "stat", "fd", "0",
    ];

    let seen = |mem: &unix::Memory| {
        let fs = unix::Filesystem::from(mem.clone());
        let found = walk(&fs, b"/proc").into_iter();

        found
            .map(|(path, kind)| {
                let content = match kind {
                    'f' => read_bytes(&fs, &path),
                    'l' => fs.read_link(&path[..]).unwrap().as_bytes().to_vec(),
                    _ => Vec::new(),
                };
                (path, kind, content)
            })
            .collect::<Vec<_>>()
    };

    for seed in 0..8_u64 {
        let mut state = seed;
        let mut random = |below: u32| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            u32::try_from((state >> 33) % u64::from(below)).unwrap()
        };

        let mem = unix::Memory::new();
        let procfs = mem.add_procfs(b"/proc").unwrap();
        let mut current = None;
        let mut processes = BTreeMap::<u32, Process>::new();
        let mut raw = BTreeMap::new();
        let mut tcp = false;
        let mut pressure = false;

        for step in 0..60_u32 {
            let pid = 1 + random(3);
            let fd = random(2);
            let kind = random(11);
            let detail = random(4);
            let path = (0..=random(3))
                .map(|_| NAMES[usize::try_from(random(10)).unwrap()])
                .collect::<Vec<_>>()
                .join("/");

            let edit = |process: &mut Process| {
                match detail {
                    0 => process.set_args([format!("/bin/{step}")]),
                    1 => process.set_cgroup(format!("/{step}")),
                    2 => process.clear_cgroup().remove_exe(),
                    _ => process.set_state('Z').set_exe(b"/exe"),
                };
            };

            let change = || -> std::io::Result<()> {
                match kind {
                    0 => procfs.insert_process(pid, Process::new().with_fd(fd, b"/new")),
                    1 | 2 => procfs.edit_process(pid, edit).map(drop),
                    3 => procfs.remove_process(pid).map(drop),
                    4 => procfs
                        .set_fd(pid, fd, format!("/{step}").as_bytes())
                        .map(drop),
                    5 => procfs.remove_fd(pid, fd).map(drop),
                    6 if detail == 0 => procfs.clear_current_pid(),
                    6 => procfs.set_current_pid(pid),
                    7 => procfs.edit_current_process(edit),
                    8 if detail < 2 && tcp => procfs.clear_tcp(),
                    8 if detail < 2 => procfs.set_tcp(Vec::new()),
                    8 if pressure => procfs.clear_memory_pressure(),
                    8 => procfs.set_memory_pressure(MemoryPressure::default()),
                    9 => procfs.set_raw(path.as_bytes(), format!("raw {step}\n")),
                    _ => procfs.remove_raw(path.as_bytes()).map(drop),
                }
            };

            // Which might be more steps than there are.
            let before = seen(&mem);
            procfs
                .mount()
                .set_failing(Some(usize::try_from(random(6)).unwrap()));
            let failed = change().is_err();
            procfs.mount().set_failing(None);

            if failed {
                assert_eq!(seen(&mem), before, "{seed} {step}");
                change().unwrap();
            }

            match kind {
                0 => drop(processes.insert(pid, Process::new().with_fd(fd, b"/new"))),
                1 | 2 => drop(processes.get_mut(&pid).map(edit)),
                3 => drop(processes.remove(&pid)),
                4 => {
                    if let Some(process) = processes.get_mut(&pid) {
                        process.set_fd(fd, format!("/{step}").as_bytes());
                    }
                }
                5 => {
                    if let Some(process) = processes.get_mut(&pid) {
                        process.remove_fd(fd);
                    }
                }
                6 => current = (detail != 0).then_some(pid),
                7 => edit(processes.entry(*current.get_or_insert(1)).or_default()),
                8 if detail < 2 => tcp = !tcp,
                8 => pressure = !pressure,
                9 => drop(raw.insert(path, format!("raw {step}\n"))),
                _ => drop(raw.remove(&path)),
            }

            let fresh = unix::Memory::new();
            let other = fresh.add_procfs(b"/proc").unwrap();

            for (path, data) in raw.iter().rev() {
                other.set_raw(path.as_bytes(), data.clone()).unwrap();
            }

            if tcp {
                other.set_tcp(Vec::new()).unwrap();
            }

            if pressure {
                other
                    .set_memory_pressure(MemoryPressure::default())
                    .unwrap();
            }

            if let Some(pid) = current {
                other.set_current_pid(pid).unwrap();
            }

            for (pid, process) in processes.iter().rev() {
                other.insert_process(*pid, process.clone()).unwrap();
            }

            assert_eq!(procfs.current_pid(), current, "{seed} {step}");
            assert_eq!(seen(&mem), seen(&fresh), "{seed} {step}: {raw:?}");
        }
    }
}
