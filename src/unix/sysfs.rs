//! Structured virtual sysfs mount for [`unix::Memory`](crate::unix::Memory).
//!
//! Mounted at a configurable directory with
//! [`unix::Memory::add_sysfs`](crate::unix::Memory::add_sysfs) (or
//! [`Memory::add_sysfs`](crate::Memory::add_sysfs) on Unix). CPU topology
//! attributes and cgroup v2 hierarchy files are synthesized dynamically on
//! read from the structured state held by [`SysFs`].

use core::fmt::{self, Write as _};
use core::ops::Bound;
use std::sync::{Arc, Mutex};

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::Kind;
use crate::shared::guard;
use crate::unix::Path;
use crate::unix::memory::mount::{
    Name, VirtualEntry, format_cpu_list, raw_children, raw_lookup, split_relative,
};

/// A handle to a structured virtual sysfs mount.
///
/// Created by [`unix::Memory::add_sysfs`](crate::unix::Memory::add_sysfs).
/// Clones share the same underlying state; updates made through any handle are
/// immediately visible on subsequent reads.
///
/// Virtual files synthesized by `SysFs` report `len() == 0` in metadata (like
/// Linux cgroup v2 virtual files), while reading them returns the full
/// synthesized bytes.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, Cgroup, MemoryLimit};
///
/// let fs = unix::Memory::new();
/// let sysfs = fs.add_sysfs(b"/sys")?;
/// sysfs.set_online_cpus(Some(&[0, 1, 2, 3]));
/// sysfs.set_cgroup(
///     b"user.slice/app.slice",
///     Cgroup::default()
///         .with_memory_current(4096)
///         .with_memory_max(MemoryLimit::Max),
/// );
///
/// let mut cpus = String::new();
/// fs.open(b"/sys/devices/system/cpu/online")?.read_to_string(&mut cpus)?;
/// assert_eq!(cpus, "0-3\n");
///
/// let mut max = String::new();
/// fs.open(b"/sys/fs/cgroup/user.slice/app.slice/memory.max")?.read_to_string(&mut max)?;
/// assert_eq!(max, "max\n");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Default)]
pub struct SysFs {
    inner: Arc<Mutex<SysState>>,
}

impl fmt::Debug for SysFs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        guard(&self.inner).fmt(f)
    }
}

/// Hard memory limit synthesized into `memory.max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryLimit {
    /// Unlimited (`max`).
    Max,
    /// Hard limit in bytes.
    Bytes(u64),
}

impl MemoryLimit {
    fn format(self) -> Vec<u8> {
        match self {
            Self::Max => b"max\n".to_vec(),
            Self::Bytes(bytes) => format!("{bytes}\n").into_bytes(),
        }
    }
}

/// Cgroup v2 memory breakdown synthesized into `memory.stat`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryStat {
    /// Anonymous memory in bytes (`anon`).
    pub anon: Option<u64>,
    /// Page cache and tmpfs bytes (`file`).
    pub file: Option<u64>,
    /// Shared memory / tmpfs bytes (`shmem`).
    pub shmem: Option<u64>,
    /// Additional `key value` counters formatted in sorted key order.
    pub extra: BTreeMap<String, u64>,
}

impl MemoryStat {
    fn format(&self) -> Vec<u8> {
        let mut out = String::new();

        if let Some(anon) = self.anon
            && !self.extra.contains_key("anon")
        {
            let _ = writeln!(out, "anon {anon}");
        }

        if let Some(file) = self.file
            && !self.extra.contains_key("file")
        {
            let _ = writeln!(out, "file {file}");
        }

        if let Some(shmem) = self.shmem
            && !self.extra.contains_key("shmem")
        {
            let _ = writeln!(out, "shmem {shmem}");
        }

        for (key, value) in &self.extra {
            let _ = writeln!(out, "{key} {value}");
        }

        out.into_bytes()
    }
}

/// Cgroup v2 memory event counters synthesized into `memory.events` and
/// `memory.events.local`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryEvents {
    /// Times the cgroup was reclaimed due to high pressure below `memory.low`.
    pub low: u64,
    /// Times processes in the cgroup were throttled at `memory.high`.
    pub high: u64,
    /// Times memory usage hit `memory.max`.
    pub max: u64,
    /// Times the cgroup hit an out-of-memory condition.
    pub oom: u64,
    /// Number of processes killed by the OOM killer.
    pub oom_kill: u64,
    /// Number of OOM group kills.
    pub oom_group_kill: u64,
}

impl MemoryEvents {
    fn format(self) -> Vec<u8> {
        format!(
            "low {}\nhigh {}\nmax {}\noom {}\noom_kill {}\noom_group_kill {}\n",
            self.low, self.high, self.max, self.oom, self.oom_kill, self.oom_group_kill
        )
        .into_bytes()
    }
}

/// Structured state for one cgroup v2 directory under `<mount>/fs/cgroup/...`.
///
/// Each attribute file appears only when its corresponding field is `Some`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cgroup {
    /// Available controllers synthesized into `cgroup.controllers`.
    pub controllers: Option<Vec<String>>,
    /// Process IDs in this cgroup synthesized into `cgroup.procs`.
    pub procs: Option<Vec<u32>>,
    /// Current memory usage in bytes synthesized into `memory.current`.
    pub memory_current: Option<u64>,
    /// Hard memory limit synthesized into `memory.max`.
    pub memory_max: Option<MemoryLimit>,
    /// Memory breakdown synthesized into `memory.stat`.
    pub memory_stat: Option<MemoryStat>,
    /// Hierarchical memory events synthesized into `memory.events`.
    pub memory_events: Option<MemoryEvents>,
    /// Local memory events synthesized into `memory.events.local`.
    pub memory_events_local: Option<MemoryEvents>,
}

impl Cgroup {
    /// Set `cgroup.controllers`.
    #[must_use]
    pub fn with_controllers<I, S>(mut self, controllers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.controllers = Some(controllers.into_iter().map(Into::into).collect());
        self
    }

    /// Set `cgroup.procs`.
    #[must_use]
    pub fn with_procs(mut self, procs: &[u32]) -> Self {
        self.procs = Some(procs.to_vec());
        self
    }

    /// Set `memory.current`.
    #[must_use]
    pub const fn with_memory_current(mut self, bytes: u64) -> Self {
        self.memory_current = Some(bytes);
        self
    }

    /// Set `memory.max`.
    #[must_use]
    pub const fn with_memory_max(mut self, limit: MemoryLimit) -> Self {
        self.memory_max = Some(limit);
        self
    }

    /// Set `memory.stat`.
    #[must_use]
    pub fn with_memory_stat(mut self, stat: MemoryStat) -> Self {
        self.memory_stat = Some(stat);
        self
    }

    /// Set `memory.events`.
    #[must_use]
    pub const fn with_memory_events(mut self, events: MemoryEvents) -> Self {
        self.memory_events = Some(events);
        self
    }

    /// Set `memory.events.local`.
    #[must_use]
    pub const fn with_memory_events_local(mut self, events: MemoryEvents) -> Self {
        self.memory_events_local = Some(events);
        self
    }

    fn has_file(&self, name: &[u8]) -> bool {
        match name {
            b"cgroup.controllers" => self.controllers.is_some(),
            b"cgroup.procs" => self.procs.is_some(),
            b"memory.current" => self.memory_current.is_some(),
            b"memory.max" => self.memory_max.is_some(),
            b"memory.stat" => self.memory_stat.is_some(),
            b"memory.events" => self.memory_events.is_some(),
            b"memory.events.local" => self.memory_events_local.is_some(),
            _ => false,
        }
    }

    fn read_file(&self, name: &[u8]) -> Option<Vec<u8>> {
        match name {
            b"cgroup.controllers" => self
                .controllers
                .as_ref()
                .map(|list| format!("{}\n", list.join(" ")).into_bytes()),
            b"cgroup.procs" => self.procs.as_ref().map(|pids| {
                let mut out = String::new();

                for pid in pids {
                    let _ = writeln!(out, "{pid}");
                }

                out.into_bytes()
            }),
            b"memory.current" => self
                .memory_current
                .map(|bytes| format!("{bytes}\n").into_bytes()),
            b"memory.max" => self.memory_max.map(MemoryLimit::format),
            b"memory.stat" => self.memory_stat.as_ref().map(MemoryStat::format),
            b"memory.events" => self.memory_events.map(MemoryEvents::format),
            b"memory.events.local" => self.memory_events_local.map(MemoryEvents::format),
            _ => None,
        }
    }

    fn insert_files(&self, entries: &mut BTreeMap<Name, Kind>) {
        let files = [
            (self.controllers.is_some(), &b"cgroup.controllers"[..]),
            (self.procs.is_some(), &b"cgroup.procs"[..]),
            (self.memory_current.is_some(), &b"memory.current"[..]),
            (self.memory_max.is_some(), &b"memory.max"[..]),
            (self.memory_stat.is_some(), &b"memory.stat"[..]),
            (self.memory_events.is_some(), &b"memory.events"[..]),
            (
                self.memory_events_local.is_some(),
                &b"memory.events.local"[..],
            ),
        ];

        for (present, name) in files {
            if present {
                entries.insert(Name::from(name), Kind::File);
            }
        }
    }
}

#[derive(Debug, Default)]
struct SysState {
    online_cpus: Option<Vec<usize>>,
    possible_cpus: Option<Vec<usize>>,
    present_cpus: Option<Vec<usize>>,
    cgroups: BTreeMap<Vec<Name>, Cgroup>,
    raw: BTreeMap<Vec<Name>, Vec<u8>>,
}

impl SysFs {
    /// Construct an empty, unmounted `SysFs` handle.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Set or remove `<mount>/devices/system/cpu/online`.
    pub fn set_online_cpus(&self, cpus: Option<&[usize]>) {
        guard(&self.inner).online_cpus = cpus.map(<[usize]>::to_vec);
    }

    /// Set or remove `<mount>/devices/system/cpu/possible`.
    pub fn set_possible_cpus(&self, cpus: Option<&[usize]>) {
        guard(&self.inner).possible_cpus = cpus.map(<[usize]>::to_vec);
    }

    /// Set or remove `<mount>/devices/system/cpu/present`.
    pub fn set_present_cpus(&self, cpus: Option<&[usize]>) {
        guard(&self.inner).present_cpus = cpus.map(<[usize]>::to_vec);
    }

    /// Insert or replace the cgroup at `<mount>/fs/cgroup/<path>`.
    ///
    /// Pass `b""` or `b"/"` for the root cgroup. Intermediate ancestor slice
    /// directories are synthesized automatically. Returns `false` if `path`
    /// contains `.`, `..`, or NUL bytes.
    pub fn set_cgroup(&self, path: impl AsRef<Path>, cgroup: Cgroup) -> bool {
        let Some(components) = split_relative(path.as_ref()) else {
            return false;
        };

        guard(&self.inner).cgroups.insert(components, cgroup);
        true
    }

    /// Mutate the cgroup at `<mount>/fs/cgroup/<path>` in place, returning
    /// `true` if one existed.
    pub fn edit_cgroup(&self, path: impl AsRef<Path>, f: impl FnOnce(&mut Cgroup)) -> bool {
        let Some(components) = split_relative(path.as_ref()) else {
            return false;
        };

        let mut state = guard(&self.inner);

        match state.cgroups.get_mut(&components) {
            Some(cgroup) => {
                f(cgroup);
                true
            }
            None => false,
        }
    }

    /// Remove the cgroup at `<mount>/fs/cgroup/<path>`.
    pub fn remove_cgroup(&self, path: impl AsRef<Path>) {
        if let Some(components) = split_relative(path.as_ref()) {
            guard(&self.inner).cgroups.remove(&components);
        }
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

impl SysState {
    fn has_cpu(&self) -> bool {
        self.online_cpus.is_some() || self.possible_cpus.is_some() || self.present_cpus.is_some()
    }

    fn has_cgroup_dir(&self, rel: &[Name]) -> bool {
        if self.cgroups.contains_key(rel) {
            return true;
        }

        self.cgroups
            .keys()
            .any(|key| key.len() > rel.len() && key.get(..rel.len()) == Some(rel))
    }

    fn lookup_structured(&self, components: &[Name]) -> Option<VirtualEntry> {
        match components {
            [] => Some(VirtualEntry::Dir),
            [a] if &**a == b"devices" => self.has_cpu().then_some(VirtualEntry::Dir),
            [a, b] if &**a == b"devices" && &**b == b"system" => {
                self.has_cpu().then_some(VirtualEntry::Dir)
            }
            [a, b, c] if &**a == b"devices" && &**b == b"system" && &**c == b"cpu" => {
                self.has_cpu().then_some(VirtualEntry::Dir)
            }
            [a, b, c, d] if &**a == b"devices" && &**b == b"system" && &**c == b"cpu" => {
                let present = match &**d {
                    b"online" => self.online_cpus.is_some(),
                    b"possible" => self.possible_cpus.is_some(),
                    b"present" => self.present_cpus.is_some(),
                    _ => false,
                };
                present.then_some(VirtualEntry::File)
            }
            [a] if &**a == b"fs" => (!self.cgroups.is_empty()).then_some(VirtualEntry::Dir),
            [a, b, rest @ ..] if &**a == b"fs" && &**b == b"cgroup" => {
                if self.cgroups.is_empty() {
                    return None;
                }

                if self.has_cgroup_dir(rest) {
                    return Some(VirtualEntry::Dir);
                }

                let (file_name, parent) = rest.split_last()?;
                let cgroup = self.cgroups.get(parent)?;
                cgroup.has_file(file_name).then_some(VirtualEntry::File)
            }
            _ => None,
        }
    }

    fn read_structured(&self, components: &[Name]) -> Option<Vec<u8>> {
        match components {
            [a, b, c, d] if &**a == b"devices" && &**b == b"system" && &**c == b"cpu" => {
                let cpus = match &**d {
                    b"online" => self.online_cpus.as_deref()?,
                    b"possible" => self.possible_cpus.as_deref()?,
                    b"present" => self.present_cpus.as_deref()?,
                    _ => return None,
                };
                Some(format!("{}\n", format_cpu_list(cpus)).into_bytes())
            }
            [a, b, rest @ ..] if &**a == b"fs" && &**b == b"cgroup" => {
                let (file_name, parent) = rest.split_last()?;
                self.cgroups.get(parent)?.read_file(file_name)
            }
            _ => None,
        }
    }

    fn structured_children(&self, dir: &[Name], entries: &mut BTreeMap<Name, Kind>) {
        match dir {
            [] => {
                if self.has_cpu() {
                    entries.insert(Name::from(&b"devices"[..]), Kind::Dir);
                }

                if !self.cgroups.is_empty() {
                    entries.insert(Name::from(&b"fs"[..]), Kind::Dir);
                }
            }
            [a] if &**a == b"devices" => {
                if self.has_cpu() {
                    entries.insert(Name::from(&b"system"[..]), Kind::Dir);
                }
            }
            [a, b] if &**a == b"devices" && &**b == b"system" => {
                if self.has_cpu() {
                    entries.insert(Name::from(&b"cpu"[..]), Kind::Dir);
                }
            }
            [a, b, c] if &**a == b"devices" && &**b == b"system" && &**c == b"cpu" => {
                if self.online_cpus.is_some() {
                    entries.insert(Name::from(&b"online"[..]), Kind::File);
                }

                if self.possible_cpus.is_some() {
                    entries.insert(Name::from(&b"possible"[..]), Kind::File);
                }

                if self.present_cpus.is_some() {
                    entries.insert(Name::from(&b"present"[..]), Kind::File);
                }
            }
            [a] if &**a == b"fs" => {
                if !self.cgroups.is_empty() {
                    entries.insert(Name::from(&b"cgroup"[..]), Kind::Dir);
                }
            }
            [a, b, rest @ ..] if &**a == b"fs" && &**b == b"cgroup" => {
                if let Some(cgroup) = self.cgroups.get(rest) {
                    cgroup.insert_files(entries);
                }

                let depth = rest.len();

                for key in self.cgroups.keys() {
                    if key.len() > depth
                        && key.get(..depth) == Some(rest)
                        && let Some(child) = key.get(depth)
                    {
                        entries.insert(child.clone(), Kind::Dir);
                    }
                }
            }
            _ => {}
        }
    }
}
