//! Structured virtual procfs mount for [`unix::Memory`](crate::unix::Memory).
//!
//! Mounted at a configurable directory with
//! [`unix::Memory::add_procfs`](crate::unix::Memory::add_procfs) (or
//! [`Memory::add_procfs`](crate::Memory::add_procfs) on Unix). File contents,
//! directories, and symbolic links are synthesized dynamically on each
//! filesystem read from the structured state held by [`ProcFs`].

use core::fmt::{self, Write as _};
use core::net::{Ipv4Addr, Ipv6Addr};
use core::ops::Bound;
use std::sync::{Arc, Mutex};

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::Kind;
use crate::shared::guard;
use crate::unix::memory::mount::{
    Name, VirtualEntry, format_cpu_list, raw_children, raw_lookup, split_relative,
};
use crate::unix::{Path, PathBuf};

/// A handle to a structured virtual procfs mount.
///
/// Created by [`unix::Memory::add_procfs`](crate::unix::Memory::add_procfs).
/// Clones share the same underlying state; updates made through any handle are
/// immediately visible on subsequent reads.
///
/// Virtual files synthesized by `ProcFs` report `len() == 0` in metadata (like
/// Linux `/proc` files), while reading them returns the full synthesized bytes.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, MemInfo, Process};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_meminfo(Some(MemInfo {
///     total: 16 << 30,
///     available: 8 << 30,
///     swap_total: None,
///     swap_free: None,
/// }));
/// procfs.insert_process(42, Process::new(42, 1, ["/bin/sh", "-c", "true"]));
/// procfs.set_current_pid(Some(42));
///
/// let mut meminfo = String::new();
/// fs.open(b"/proc/meminfo")?.read_to_string(&mut meminfo)?;
/// assert!(meminfo.contains("MemTotal:"));
/// assert_eq!(fs.read_link(b"/proc/self")?, unix::Path::new("42"));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Default)]
pub struct ProcFs {
    inner: Arc<Mutex<ProcState>>,
}

impl fmt::Debug for ProcFs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        guard(&self.inner).fmt(f)
    }
}

/// Structured state for one process under `<mount>/<pid>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    /// Parent process ID (`ppid`).
    pub ppid: u32,
    /// Process group ID (`pgrp`).
    pub pgrp: u32,
    /// Session ID (`session`).
    pub session: u32,
    /// Command name (`comm`). Derived from the basename of `args[0]` or `exe`
    /// when `None`.
    pub comm: Option<String>,
    /// Single-character process state (`'S'`, `'R'`, `'Z'`, ...).
    pub state: char,
    /// Process start time in clock ticks after boot (field 22 of `stat`).
    pub start_time: u64,
    /// Command-line arguments, synthesized into `cmdline` as NUL-terminated entries.
    pub args: Vec<Vec<u8>>,
    /// Executable symlink target (`exe`), omitted when `None`.
    pub exe: Option<PathBuf>,
    /// Working directory symlink target (`cwd`), omitted when `None`.
    pub cwd: Option<PathBuf>,
    /// Environment variables `(key, value)`, synthesized into `environ` as `KEY=VALUE\0`.
    pub environ: Vec<(Vec<u8>, Vec<u8>)>,
    /// Cgroup v2 path (for example `"/user.slice/app.slice"`), synthesized into
    /// `cgroup` when `Some`.
    pub cgroup: Option<String>,
    /// Allowed CPU IDs, synthesized as `Cpus_allowed_list` in `status` when `Some`.
    pub cpus_allowed: Option<Vec<usize>>,
    /// Open file descriptors and their symlink targets (file paths or synthetic
    /// targets such as `b"socket:[12345]"`).
    pub fds: BTreeMap<u32, PathBuf>,
}

impl Default for Process {
    fn default() -> Self {
        Self {
            ppid: 0,
            pgrp: 0,
            session: 0,
            comm: None,
            state: 'S',
            start_time: 0,
            args: Vec::new(),
            exe: None,
            cwd: None,
            environ: Vec::new(),
            cgroup: None,
            cpus_allowed: None,
            fds: BTreeMap::new(),
        }
    }
}

impl Process {
    /// Construct a sleeping process (`state = 'S'`) with `pgrp` and `session`
    /// set to `pid`, `args` populated from `args`, and `exe` defaulted to the
    /// first non-empty argument.
    #[must_use]
    pub fn new<I, A>(pid: u32, parent_pid: u32, args: I) -> Self
    where
        I: IntoIterator<Item = A>,
        A: AsRef<[u8]>,
    {
        let args: Vec<Vec<u8>> = args.into_iter().map(|arg| arg.as_ref().to_vec()).collect();
        let exe = args
            .first()
            .filter(|arg| !arg.is_empty())
            .map(|arg| PathBuf::from(arg.clone()));

        Self {
            ppid: parent_pid,
            pgrp: pid,
            session: pid,
            comm: None,
            state: 'S',
            start_time: 0,
            args,
            exe,
            cwd: None,
            environ: Vec::new(),
            cgroup: None,
            cpus_allowed: None,
            fds: BTreeMap::new(),
        }
    }

    /// Set the process group ID.
    #[must_use]
    pub const fn with_pgrp(mut self, pgrp: u32) -> Self {
        self.pgrp = pgrp;
        self
    }

    /// Set the session ID.
    #[must_use]
    pub const fn with_session(mut self, session: u32) -> Self {
        self.session = session;
        self
    }

    /// Set an explicit command name (`comm`).
    #[must_use]
    pub fn with_comm(mut self, comm: impl Into<String>) -> Self {
        self.comm = Some(comm.into());
        self
    }

    /// Set the process state character.
    #[must_use]
    pub const fn with_state(mut self, state: char) -> Self {
        self.state = state;
        self
    }

    /// Set the start time in clock ticks after boot.
    #[must_use]
    pub const fn with_start_time(mut self, start_time: u64) -> Self {
        self.start_time = start_time;
        self
    }

    /// Set or clear the `exe` symlink target.
    #[must_use]
    pub fn with_exe(mut self, exe: Option<impl AsRef<Path>>) -> Self {
        self.exe = exe.map(|path| path.as_ref().to_path_buf());
        self
    }

    /// Set the `cwd` symlink target.
    #[must_use]
    pub fn with_cwd(mut self, cwd: impl AsRef<Path>) -> Self {
        self.cwd = Some(cwd.as_ref().to_path_buf());
        self
    }

    /// Append an environment variable entry.
    #[must_use]
    pub fn with_env(mut self, key: impl AsRef<[u8]>, value: impl AsRef<[u8]>) -> Self {
        self.environ
            .push((key.as_ref().to_vec(), value.as_ref().to_vec()));
        self
    }

    /// Set the cgroup v2 path.
    #[must_use]
    pub fn with_cgroup(mut self, cgroup: impl Into<String>) -> Self {
        self.cgroup = Some(cgroup.into());
        self
    }

    /// Set the allowed CPU list (`Cpus_allowed_list`).
    #[must_use]
    pub fn with_cpus_allowed(mut self, cpus: &[usize]) -> Self {
        self.cpus_allowed = Some(cpus.to_vec());
        self
    }

    /// Add an open file descriptor symlink.
    #[must_use]
    pub fn with_fd(mut self, fd: u32, target: impl AsRef<Path>) -> Self {
        self.fds.insert(fd, target.as_ref().to_path_buf());
        self
    }

    fn effective_comm(&self) -> String {
        if let Some(comm) = &self.comm {
            return comm.clone();
        }

        let source = self
            .args
            .first()
            .map(Vec::as_slice)
            .or_else(|| self.exe.as_ref().map(|path| path.as_bytes()))
            .unwrap_or_default();

        let base = source.rsplit(|&byte| byte == b'/').next().unwrap_or(source);
        String::from_utf8_lossy(base).into_owned()
    }

    fn format_stat(&self, pid: u32) -> Vec<u8> {
        let comm = self.effective_comm();
        format!(
            "{pid} ({comm}) {} {} {} {} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {} 0 0\n",
            self.state, self.ppid, self.pgrp, self.session, self.start_time
        )
        .into_bytes()
    }

    fn format_status(&self, pid: u32) -> Vec<u8> {
        let comm = self.effective_comm();
        let mut out = format!(
            "Name:\t{comm}\nState:\t{}\nPid:\t{pid}\nPPid:\t{}\n",
            self.state, self.ppid
        );

        if let Some(cpus) = &self.cpus_allowed {
            let _ = writeln!(out, "Cpus_allowed_list:\t{}", format_cpu_list(cpus));
        }

        out.into_bytes()
    }

    fn format_cmdline(&self) -> Vec<u8> {
        let mut out = Vec::new();

        for arg in &self.args {
            out.extend_from_slice(arg);
            out.push(0);
        }

        out
    }

    fn format_environ(&self) -> Vec<u8> {
        let mut out = Vec::new();

        for (key, value) in &self.environ {
            out.extend_from_slice(key);
            out.push(b'=');
            out.extend_from_slice(value);
            out.push(0);
        }

        out
    }

    fn format_cgroup(&self) -> Option<Vec<u8>> {
        let cgroup = self.cgroup.as_deref()?;

        if cgroup.starts_with("0::") || cgroup.contains('\n') {
            let mut out = cgroup.to_string();

            if !out.ends_with('\n') {
                out.push('\n');
            }

            Some(out.into_bytes())
        } else {
            Some(format!("0::{cgroup}\n").into_bytes())
        }
    }
}

/// Memory statistics synthesized into `<mount>/meminfo`.
///
/// All fields are specified in **bytes** and formatted in KiB (`bytes / 1024`)
/// with the `kB` suffix used by Linux `/proc/meminfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemInfo {
    /// Total usable memory in bytes (`MemTotal`).
    pub total: u64,
    /// Estimated available memory in bytes (`MemAvailable`).
    pub available: u64,
    /// Total swap space in bytes (`SwapTotal`), omitted when `None`.
    pub swap_total: Option<u64>,
    /// Free swap space in bytes (`SwapFree`), omitted when `None`.
    pub swap_free: Option<u64>,
}

impl MemInfo {
    fn format(self) -> Vec<u8> {
        let mut out = format!(
            "MemTotal:       {} kB\nMemAvailable:   {} kB\n",
            self.total >> 10,
            self.available >> 10
        );

        if let Some(swap_total) = self.swap_total {
            let _ = writeln!(out, "SwapTotal:      {} kB", swap_total >> 10);
        }

        if let Some(swap_free) = self.swap_free {
            let _ = writeln!(out, "SwapFree:       {} kB", swap_free >> 10);
        }

        out.into_bytes()
    }
}

/// System load averages synthesized into `<mount>/loadavg`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadAvg {
    /// 1-minute load average.
    pub one: f64,
    /// 5-minute load average.
    pub five: f64,
    /// 15-minute load average.
    pub fifteen: f64,
    /// Number of currently runnable scheduling entities.
    pub running: u64,
    /// Total number of scheduling entities.
    pub total: u64,
    /// PID of the most recently created process.
    pub last_pid: u32,
}

impl LoadAvg {
    fn format(self) -> Vec<u8> {
        format!(
            "{:.2} {:.2} {:.2} {}/{} {}\n",
            self.one, self.five, self.fifteen, self.running, self.total, self.last_pid
        )
        .into_bytes()
    }
}

/// Kernel-wide statistics synthesized into `<mount>/stat`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcStat {
    /// System boot time in seconds since the Unix epoch (`btime`).
    pub boot_time: u64,
}

impl ProcStat {
    fn format(self) -> Vec<u8> {
        format!("cpu  0 0 0 0 0 0 0 0 0 0\nbtime {}\n", self.boot_time).into_bytes()
    }
}

/// One PSI stall metric line (`avg10`, `avg60`, `avg300`, `total`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stall {
    /// Percent of time stalled over the last 10 seconds.
    pub avg10: f64,
    /// Percent of time stalled over the last 60 seconds.
    pub avg60: f64,
    /// Percent of time stalled over the last 300 seconds.
    pub avg300: f64,
    /// Cumulative stall time in microseconds.
    pub total: u64,
}

/// Memory PSI readings synthesized into `<mount>/pressure/memory`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MemoryPressure {
    /// Time in which at least one task stalled on memory (`some`).
    pub some: Stall,
    /// Time in which all non-idle tasks stalled on memory (`full`), omitted when `None`.
    pub full: Option<Stall>,
}

impl MemoryPressure {
    fn format(self) -> Vec<u8> {
        let mut out = format!(
            "some avg10={:.2} avg60={:.2} avg300={:.2} total={}\n",
            self.some.avg10, self.some.avg60, self.some.avg300, self.some.total
        );

        if let Some(full) = self.full {
            let _ = writeln!(
                out,
                "full avg10={:.2} avg60={:.2} avg300={:.2} total={}",
                full.avg10, full.avg60, full.avg300, full.total
            );
        }

        out.into_bytes()
    }
}

/// One IPv4 TCP socket row synthesized into `<mount>/net/tcp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TcpEntry {
    /// Local IPv4 address.
    pub local_addr: Ipv4Addr,
    /// Local port number.
    pub local_port: u16,
    /// Remote IPv4 address.
    pub remote_addr: Ipv4Addr,
    /// Remote port number.
    pub remote_port: u16,
    /// Kernel TCP state byte (for example [`TcpEntry::LISTEN`] or [`TcpEntry::ESTABLISHED`]).
    pub state: u8,
    /// Owning user ID.
    pub uid: u32,
    /// Socket inode number (matching `socket:[<inode>]` under `<pid>/fd`).
    pub inode: u64,
}

impl TcpEntry {
    /// Kernel state byte for `TCP_ESTABLISHED`.
    pub const ESTABLISHED: u8 = 0x01;
    /// Kernel state byte for `TCP_LISTEN`.
    pub const LISTEN: u8 = 0x0A;

    /// Construct a listening IPv4 socket row.
    #[must_use]
    pub const fn listen(local_addr: Ipv4Addr, local_port: u16, inode: u64) -> Self {
        Self {
            local_addr,
            local_port,
            remote_addr: Ipv4Addr::UNSPECIFIED,
            remote_port: 0,
            state: Self::LISTEN,
            uid: 0,
            inode,
        }
    }
}

/// One IPv6 TCP socket row synthesized into `<mount>/net/tcp6`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tcp6Entry {
    /// Local IPv6 address.
    pub local_addr: Ipv6Addr,
    /// Local port number.
    pub local_port: u16,
    /// Remote IPv6 address.
    pub remote_addr: Ipv6Addr,
    /// Remote port number.
    pub remote_port: u16,
    /// Kernel TCP state byte (for example [`Tcp6Entry::LISTEN`] or [`Tcp6Entry::ESTABLISHED`]).
    pub state: u8,
    /// Owning user ID.
    pub uid: u32,
    /// Socket inode number (matching `socket:[<inode>]` under `<pid>/fd`).
    pub inode: u64,
}

impl Tcp6Entry {
    /// Kernel state byte for `TCP_ESTABLISHED`.
    pub const ESTABLISHED: u8 = 0x01;
    /// Kernel state byte for `TCP_LISTEN`.
    pub const LISTEN: u8 = 0x0A;

    /// Construct a listening IPv6 socket row.
    #[must_use]
    pub const fn listen(local_addr: Ipv6Addr, local_port: u16, inode: u64) -> Self {
        Self {
            local_addr,
            local_port,
            remote_addr: Ipv6Addr::UNSPECIFIED,
            remote_port: 0,
            state: Self::LISTEN,
            uid: 0,
            inode,
        }
    }
}

fn format_ipv4_hex(addr: Ipv4Addr) -> String {
    let word = u32::from_ne_bytes(addr.octets());
    format!("{word:08X}")
}

fn format_ipv6_hex(addr: Ipv6Addr) -> String {
    let octets = addr.octets();
    let mut out = String::with_capacity(32);

    for &bytes in octets.as_chunks::<4>().0 {
        let word = u32::from_ne_bytes(bytes);
        let _ = write!(out, "{word:08X}");
    }

    out
}

fn format_tcp(entries: &[TcpEntry]) -> Vec<u8> {
    let mut out = String::from(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
    );

    for (index, entry) in entries.iter().enumerate() {
        let local = format_ipv4_hex(entry.local_addr);
        let remote = format_ipv4_hex(entry.remote_addr);
        let _ = writeln!(
            out,
            "{index:4}: {local}:{:04X} {remote}:{:04X} {:02X} 00000000:00000000 00:00000000 00000000 {:5}        0 {} 1 0 100 0 0 10 0",
            entry.local_port, entry.remote_port, entry.state, entry.uid, entry.inode
        );
    }

    out.into_bytes()
}

fn format_tcp6(entries: &[Tcp6Entry]) -> Vec<u8> {
    let mut out = String::from(
        "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
    );

    for (index, entry) in entries.iter().enumerate() {
        let local = format_ipv6_hex(entry.local_addr);
        let remote = format_ipv6_hex(entry.remote_addr);
        let _ = writeln!(
            out,
            "{index:4}: {local}:{:04X} {remote}:{:04X} {:02X} 00000000:00000000 00:00000000 00000000 {:5}        0 {} 1 0 100 0 0 10 0",
            entry.local_port, entry.remote_port, entry.state, entry.uid, entry.inode
        );
    }

    out.into_bytes()
}

/// File lock API kind in `<mount>/locks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    /// BSD `flock(2)` lock (`FLOCK`).
    Flock,
    /// POSIX `fcntl(2)` lock (`POSIX`).
    Posix,
    /// Open file description lock (`OFDLCK`).
    Ofd,
}

impl LockKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Flock => "FLOCK",
            Self::Posix => "POSIX",
            Self::Ofd => "OFDLCK",
        }
    }
}

/// File lock enforcement mode in `<mount>/locks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockMode {
    /// Advisory lock (`ADVISORY`).
    Advisory,
    /// Mandatory lock (`MANDATORY`).
    Mandatory,
}

impl LockMode {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Advisory => "ADVISORY",
            Self::Mandatory => "MANDATORY",
        }
    }
}

/// File lock access direction in `<mount>/locks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockAccess {
    /// Shared read lock (`READ`).
    Read,
    /// Exclusive write lock (`WRITE`).
    Write,
}

impl LockAccess {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "READ",
            Self::Write => "WRITE",
        }
    }
}

/// One file lock entry synthesized into `<mount>/locks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcLock {
    /// Lock API kind (`FLOCK`, `POSIX`, `OFDLCK`).
    pub kind: LockKind,
    /// Lock enforcement mode (`ADVISORY`, `MANDATORY`).
    pub mode: LockMode,
    /// Access direction (`READ`, `WRITE`).
    pub access: LockAccess,
    /// Whether this entry represents a waiter (`->` prefix).
    pub waiting: bool,
    /// Process ID holding or waiting on the lock.
    pub pid: u32,
    /// Device major number.
    pub major: u32,
    /// Device minor number.
    pub minor: u32,
    /// Target file inode number.
    pub inode: u64,
}

impl ProcLock {
    /// Construct a held advisory `FLOCK` lock.
    #[must_use]
    pub const fn flock(access: LockAccess, pid: u32, major: u32, minor: u32, inode: u64) -> Self {
        Self {
            kind: LockKind::Flock,
            mode: LockMode::Advisory,
            access,
            waiting: false,
            pid,
            major,
            minor,
            inode,
        }
    }
}

fn format_locks(locks: &[ProcLock]) -> Vec<u8> {
    let mut out = String::new();

    for (index, lock) in locks.iter().enumerate() {
        let number = index.saturating_add(1);
        let arrow = if lock.waiting { "-> " } else { "" };
        let _ = writeln!(
            out,
            "{number}: {arrow}{}  {}  {} {} {:02x}:{:02x}:{} 0 EOF",
            lock.kind.as_str(),
            lock.mode.as_str(),
            lock.access.as_str(),
            lock.pid,
            lock.major,
            lock.minor,
            lock.inode
        );
    }

    out.into_bytes()
}

#[derive(Debug, Default)]
struct ProcState {
    current_pid: Option<u32>,
    processes: BTreeMap<u32, Process>,
    meminfo: Option<MemInfo>,
    loadavg: Option<LoadAvg>,
    stat: Option<ProcStat>,
    memory_pressure: Option<MemoryPressure>,
    tcp: Option<Vec<TcpEntry>>,
    tcp6: Option<Vec<Tcp6Entry>>,
    locks: Option<Vec<ProcLock>>,
    raw: BTreeMap<Vec<Name>, Vec<u8>>,
}

impl ProcState {
    fn ensure_current_process(&mut self) -> &mut Process {
        let pid = *self.current_pid.get_or_insert(1);
        self.processes
            .entry(pid)
            .or_insert_with(|| Process::new(pid, 0, Vec::<&[u8]>::new()))
    }
}

impl ProcFs {
    /// Construct an empty, unmounted `ProcFs` handle.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Configure the current process ID, exposing `<mount>/self` as a symbolic
    /// link to `<pid>` when `Some`.
    pub fn set_current_pid(&self, pid: Option<u32>) {
        guard(&self.inner).current_pid = pid;
    }

    /// Return the configured current process ID, if any.
    #[must_use]
    pub fn current_pid(&self) -> Option<u32> {
        guard(&self.inner).current_pid
    }

    /// Set the parent process ID (`ppid`) of the current process.
    ///
    /// If no current process is configured yet, sets `current_pid` to `1` and
    /// inserts a default process entry for it.
    pub fn set_parent_pid(&self, ppid: u32) {
        let mut state = guard(&self.inner);
        state.ensure_current_process().ppid = ppid;
    }

    /// Set or clear the current process's cgroup v2 path (`<mount>/self/cgroup`).
    ///
    /// When `Some`, ensures a current process entry exists (defaulting to PID `1`
    /// if `current_pid` was unset).
    pub fn set_own_cgroup(&self, cgroup: Option<&str>) {
        let mut state = guard(&self.inner);

        match cgroup {
            Some(cgroup) => {
                state.ensure_current_process().cgroup = Some(cgroup.to_string());
            }
            None => {
                if let Some(pid) = state.current_pid
                    && let Some(process) = state.processes.get_mut(&pid)
                {
                    process.cgroup = None;
                }
            }
        }
    }

    /// Set or clear the current process's allowed CPUs (`Cpus_allowed_list` in
    /// `<mount>/self/status`).
    ///
    /// When `Some`, ensures a current process entry exists (defaulting to PID `1`
    /// if `current_pid` was unset).
    pub fn set_allowed_cpus(&self, cpus: Option<&[usize]>) {
        let mut state = guard(&self.inner);

        match cpus {
            Some(cpus) => {
                state.ensure_current_process().cpus_allowed = Some(cpus.to_vec());
            }
            None => {
                if let Some(pid) = state.current_pid
                    && let Some(process) = state.processes.get_mut(&pid)
                {
                    process.cpus_allowed = None;
                }
            }
        }
    }

    /// Insert or replace the process entry at `<mount>/<pid>`.
    pub fn insert_process(&self, pid: u32, process: Process) {
        guard(&self.inner).processes.insert(pid, process);
    }

    /// Mutate the process entry at `<mount>/<pid>` in place, returning `true`
    /// if the process existed.
    pub fn edit_process(&self, pid: u32, f: impl FnOnce(&mut Process)) -> bool {
        let mut state = guard(&self.inner);

        match state.processes.get_mut(&pid) {
            Some(process) => {
                f(process);
                true
            }
            None => false,
        }
    }

    /// Remove the process entry at `<mount>/<pid>`.
    pub fn remove_process(&self, pid: u32) {
        guard(&self.inner).processes.remove(&pid);
    }

    /// Add or replace an open file descriptor symlink at `<mount>/<pid>/fd/<fd>`.
    /// Returns `true` if process `pid` existed.
    pub fn set_fd(&self, pid: u32, fd: u32, target: impl AsRef<Path>) -> bool {
        let target = target.as_ref().to_path_buf();
        self.edit_process(pid, |process| {
            process.fds.insert(fd, target);
        })
    }

    /// Remove file descriptor `<fd>` from process `<pid>`.
    pub fn remove_fd(&self, pid: u32, fd: u32) {
        if let Some(process) = guard(&self.inner).processes.get_mut(&pid) {
            process.fds.remove(&fd);
        }
    }

    /// Set or remove `<mount>/meminfo`.
    pub fn set_meminfo(&self, meminfo: Option<MemInfo>) {
        guard(&self.inner).meminfo = meminfo;
    }

    /// Set or remove `<mount>/loadavg`.
    pub fn set_loadavg(&self, loadavg: Option<LoadAvg>) {
        guard(&self.inner).loadavg = loadavg;
    }

    /// Set or remove `<mount>/stat`.
    pub fn set_stat(&self, stat: Option<ProcStat>) {
        guard(&self.inner).stat = stat;
    }

    /// Set or remove `<mount>/pressure/memory`.
    pub fn set_memory_pressure(&self, pressure: Option<MemoryPressure>) {
        guard(&self.inner).memory_pressure = pressure;
    }

    /// Set or remove `<mount>/net/tcp`.
    pub fn set_tcp(&self, entries: Option<Vec<TcpEntry>>) {
        guard(&self.inner).tcp = entries;
    }

    /// Set or remove `<mount>/net/tcp6`.
    pub fn set_tcp6(&self, entries: Option<Vec<Tcp6Entry>>) {
        guard(&self.inner).tcp6 = entries;
    }

    /// Set or remove `<mount>/locks`.
    pub fn set_locks(&self, locks: Option<Vec<ProcLock>>) {
        guard(&self.inner).locks = locks;
    }

    /// Set raw bytes for an arbitrary mount-relative file path (creating
    /// intermediate directories automatically).
    ///
    /// Returns `false` if `path` is empty or contains `.`, `..`, or NUL bytes.
    pub fn set_raw(&self, path: impl AsRef<Path>, data: impl Into<Vec<u8>>) -> bool {
        let Some(components) = split_relative(path.as_ref()).filter(|parts| !parts.is_empty())
        else {
            return false;
        };

        guard(&self.inner).raw.insert(components, data.into());
        true
    }

    /// Remove a raw file previously added with [`Self::set_raw`].
    pub fn remove_raw(&self, path: impl AsRef<Path>) {
        if let Some(components) = split_relative(path.as_ref()).filter(|parts| !parts.is_empty()) {
            guard(&self.inner).raw.remove(&components);
        }
    }

    pub(crate) fn lookup(&self, components: &[Name]) -> Option<VirtualEntry> {
        let state = guard(&self.inner);

        if let Some(entry) = raw_lookup(&state.raw, components) {
            if matches!(entry, VirtualEntry::File) {
                return Some(entry);
            }

            // A raw prefix directory may coincide with a structured directory;
            // if a structured entry exists it is either Dir or overridden below.
            if state.lookup_structured(components).is_none() {
                return Some(entry);
            }
        }

        state.lookup_structured(components)
    }

    pub(crate) fn read(&self, components: &[Name]) -> Option<Vec<u8>> {
        let state = guard(&self.inner);

        if let Some(raw) = state.raw.get(components) {
            return Some(raw.clone());
        }

        state.read_structured(components)
    }

    pub(crate) fn next_child(&self, dir: &[Name], after: Option<&[u8]>) -> Option<(Name, Kind)> {
        let state = guard(&self.inner);
        let mut entries = BTreeMap::new();
        state.structured_children(dir, &mut entries);
        raw_children(&state.raw, dir, &mut entries);

        let start = after.map_or(Bound::Unbounded, Bound::Excluded);
        entries
            .range::<[u8], _>((start, Bound::Unbounded))
            .next()
            .map(|(name, kind)| (name.clone(), *kind))
    }
}

/// Strictly parse an ASCII canonical base-10 `u32` (no signs or leading zeros).
fn parse_u32_name(name: &[u8]) -> Option<u32> {
    if name.is_empty() || (name.len() > 1 && name.first() == Some(&b'0')) {
        return None;
    }

    if !name.iter().all(u8::is_ascii_digit) {
        return None;
    }

    core::str::from_utf8(name).ok()?.parse::<u32>().ok()
}

impl ProcState {
    fn lookup_structured(&self, components: &[Name]) -> Option<VirtualEntry> {
        match components {
            [] => Some(VirtualEntry::Dir),
            [first] => match &**first {
                b"self" => self
                    .current_pid
                    .map(|pid| VirtualEntry::Symlink(Arc::from(Path::new(&pid.to_string())))),
                b"meminfo" => self.meminfo.as_ref().map(|_| VirtualEntry::File),
                b"loadavg" => self.loadavg.as_ref().map(|_| VirtualEntry::File),
                b"stat" => self.stat.as_ref().map(|_| VirtualEntry::File),
                b"locks" => self.locks.as_ref().map(|_| VirtualEntry::File),
                b"pressure" => self.memory_pressure.as_ref().map(|_| VirtualEntry::Dir),
                b"net" => (self.tcp.is_some() || self.tcp6.is_some()).then_some(VirtualEntry::Dir),
                name => {
                    let pid = parse_u32_name(name)?;
                    self.processes
                        .contains_key(&pid)
                        .then_some(VirtualEntry::Dir)
                }
            },
            [first, second] => match (&**first, &**second) {
                (b"pressure", b"memory") => {
                    self.memory_pressure.as_ref().map(|_| VirtualEntry::File)
                }
                (b"net", b"tcp") => self.tcp.as_ref().map(|_| VirtualEntry::File),
                (b"net", b"tcp6") => self.tcp6.as_ref().map(|_| VirtualEntry::File),
                (pid_name, entry) => {
                    let pid = parse_u32_name(pid_name)?;
                    let process = self.processes.get(&pid)?;

                    match entry {
                        b"stat" | b"status" | b"cmdline" | b"environ" => Some(VirtualEntry::File),
                        b"cgroup" => process.cgroup.as_ref().map(|_| VirtualEntry::File),
                        b"exe" => process
                            .exe
                            .as_ref()
                            .map(|path| VirtualEntry::Symlink(Arc::from(path.as_path()))),
                        b"cwd" => process
                            .cwd
                            .as_ref()
                            .map(|path| VirtualEntry::Symlink(Arc::from(path.as_path()))),
                        b"fd" => Some(VirtualEntry::Dir),
                        _ => None,
                    }
                }
            },
            [first, second, third] if &**second == b"fd" => {
                let pid = parse_u32_name(first)?;
                let fd = parse_u32_name(third)?;
                let target = self.processes.get(&pid)?.fds.get(&fd)?;
                Some(VirtualEntry::Symlink(Arc::from(target.as_path())))
            }
            _ => None,
        }
    }

    fn read_structured(&self, components: &[Name]) -> Option<Vec<u8>> {
        match components {
            [first] => match &**first {
                b"meminfo" => self.meminfo.map(MemInfo::format),
                b"loadavg" => self.loadavg.map(LoadAvg::format),
                b"stat" => self.stat.map(ProcStat::format),
                b"locks" => self.locks.as_deref().map(format_locks),
                _ => None,
            },
            [first, second] => match (&**first, &**second) {
                (b"pressure", b"memory") => self.memory_pressure.map(MemoryPressure::format),
                (b"net", b"tcp") => self.tcp.as_deref().map(format_tcp),
                (b"net", b"tcp6") => self.tcp6.as_deref().map(format_tcp6),
                (pid_name, entry) => {
                    let pid = parse_u32_name(pid_name)?;
                    let process = self.processes.get(&pid)?;

                    match entry {
                        b"stat" => Some(process.format_stat(pid)),
                        b"status" => Some(process.format_status(pid)),
                        b"cmdline" => Some(process.format_cmdline()),
                        b"environ" => Some(process.format_environ()),
                        b"cgroup" => process.format_cgroup(),
                        _ => None,
                    }
                }
            },
            _ => None,
        }
    }

    fn structured_children(&self, dir: &[Name], entries: &mut BTreeMap<Name, Kind>) {
        match dir {
            [] => {
                if self.current_pid.is_some() {
                    entries.insert(Name::from(&b"self"[..]), Kind::Symlink);
                }

                if self.meminfo.is_some() {
                    entries.insert(Name::from(&b"meminfo"[..]), Kind::File);
                }

                if self.loadavg.is_some() {
                    entries.insert(Name::from(&b"loadavg"[..]), Kind::File);
                }

                if self.stat.is_some() {
                    entries.insert(Name::from(&b"stat"[..]), Kind::File);
                }

                if self.locks.is_some() {
                    entries.insert(Name::from(&b"locks"[..]), Kind::File);
                }

                if self.memory_pressure.is_some() {
                    entries.insert(Name::from(&b"pressure"[..]), Kind::Dir);
                }

                if self.tcp.is_some() || self.tcp6.is_some() {
                    entries.insert(Name::from(&b"net"[..]), Kind::Dir);
                }

                for pid in self.processes.keys() {
                    entries.insert(Name::from(pid.to_string().into_bytes()), Kind::Dir);
                }
            }
            [first] => match &**first {
                b"pressure" => {
                    if self.memory_pressure.is_some() {
                        entries.insert(Name::from(&b"memory"[..]), Kind::File);
                    }
                }
                b"net" => {
                    if self.tcp.is_some() {
                        entries.insert(Name::from(&b"tcp"[..]), Kind::File);
                    }

                    if self.tcp6.is_some() {
                        entries.insert(Name::from(&b"tcp6"[..]), Kind::File);
                    }
                }
                pid_name => {
                    if let Some(pid) = parse_u32_name(pid_name)
                        && let Some(process) = self.processes.get(&pid)
                    {
                        entries.insert(Name::from(&b"stat"[..]), Kind::File);
                        entries.insert(Name::from(&b"status"[..]), Kind::File);
                        entries.insert(Name::from(&b"cmdline"[..]), Kind::File);
                        entries.insert(Name::from(&b"environ"[..]), Kind::File);
                        entries.insert(Name::from(&b"fd"[..]), Kind::Dir);

                        if process.cgroup.is_some() {
                            entries.insert(Name::from(&b"cgroup"[..]), Kind::File);
                        }

                        if process.exe.is_some() {
                            entries.insert(Name::from(&b"exe"[..]), Kind::Symlink);
                        }

                        if process.cwd.is_some() {
                            entries.insert(Name::from(&b"cwd"[..]), Kind::Symlink);
                        }
                    }
                }
            },
            [first, second] if &**second == b"fd" => {
                if let Some(pid) = parse_u32_name(first)
                    && let Some(process) = self.processes.get(&pid)
                {
                    for fd in process.fds.keys() {
                        entries.insert(Name::from(fd.to_string().into_bytes()), Kind::Symlink);
                    }
                }
            }
            _ => {}
        }
    }
}
