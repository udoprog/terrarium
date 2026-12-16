use std::ffi::OsString;
use std::sync::{Arc, Mutex};

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::capabilities::Capabilities;

use super::tree::Step;
use super::{FileId, Kind, Metadata};

pub(crate) type ReadElsewhere = Arc<dyn Fn() -> std::io::Result<Vec<u8>> + Send + Sync>;

#[derive(Clone)]
pub(crate) enum MemoryNode<I, B, S> {
    Dir(I, BTreeMap<OsString, I>),
    Symlink(I, S),
    File(Arc<Mutex<MemoryFile<B>>>),
}

#[derive(Clone)]
pub(crate) struct MemorySymlinkTarget<I> {
    pub(crate) root: Option<I>,
    pub(crate) steps: Vec<Step>,
}

pub(crate) struct MemoryFile<B> {
    pub(crate) id: FileId,
    pub(crate) data: MemoryData<B>,
    pub(crate) executable: bool,
    pub(crate) capabilities: Capabilities,
    pub(crate) changed: i64,
    pub(crate) modified: i64,
    pub(crate) applied: bool,
}

#[derive(Clone)]
pub(crate) enum MemoryData<B> {
    Memory(Arc<Vec<u8>>),
    Base(B, u64),
    Elsewhere(ReadElsewhere, u64),
}

impl<B> MemoryFile<B> {
    pub(crate) fn new(id: FileId, data: MemoryData<B>, executable: bool, now: i64) -> Self {
        Self {
            id,
            data,
            executable,
            capabilities: Capabilities::NONE,
            changed: now,
            modified: now,
            applied: false,
        }
    }

    pub(crate) fn len(&self) -> u64 {
        match &self.data {
            MemoryData::Memory(data) => data.len() as u64,
            MemoryData::Base(_, size) | MemoryData::Elsewhere(_, size) => *size,
        }
    }

    pub(crate) fn written(&mut self, now: i64) {
        self.capabilities = Capabilities::NONE;
        self.modified = now;
        self.changed = now;
    }

    pub(crate) fn metadata(&self) -> Metadata {
        Metadata {
            kind: Kind::File,
            size: self.len(),
            executable: self.executable,
            changed: self.changed,
            modified: self.modified,
            id: self.id,
        }
    }
}

impl MemoryFile<core::convert::Infallible> {
    pub(crate) fn plain(data: Vec<u8>, executable: bool, id: FileId, now: i64) -> Self {
        Self::new(id, MemoryData::Memory(Arc::new(data)), executable, now)
    }
}
