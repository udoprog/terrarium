use std::sync::Arc;

use alloc::vec::Vec;

#[cfg(unix)]
use crate::capabilities::Capabilities;

use super::FileId;

pub(crate) type ReadElsewhere = Arc<dyn Fn() -> std::io::Result<Vec<u8>> + Send + Sync>;

pub(crate) struct MemoryFile<B> {
    pub(crate) id: FileId,
    pub(crate) data: MemoryData<B>,
    /// Whether its owner is allowed to execute it. Only Unix has this.
    #[cfg(unix)]
    pub(crate) executable: bool,
    /// What it is allowed to do when it runs, which only Unix has.
    #[cfg(unix)]
    #[cfg_attr(
        not(feature = "memory"),
        expect(dead_code, reason = "only a memory filesystem has them")
    )]
    pub(crate) capabilities: Capabilities,
    pub(crate) changed: i64,
    pub(crate) modified: i64,
    /// Whether what is staged has been applied, which it then can't be
    /// written to.
    #[cfg_attr(
        not(feature = "staged"),
        expect(dead_code, reason = "only what is staged is applied")
    )]
    pub(crate) applied: bool,
}

#[derive(Clone)]
pub(crate) enum MemoryData<B> {
    Memory(Arc<Vec<u8>>),
    /// What is in something in the base, and how much of it there is.
    #[cfg_attr(
        not(feature = "staged"),
        expect(dead_code, reason = "only what is staged has a base")
    )]
    Base(B, u64),
    /// What is read from somewhere else, and how much of it there is.
    #[cfg_attr(
        not(feature = "staged"),
        expect(dead_code, reason = "only what is staged is read from elsewhere")
    )]
    Elsewhere(ReadElsewhere, u64),
}

impl<B> MemoryFile<B> {
    pub(crate) fn new(id: FileId, data: MemoryData<B>, now: i64) -> Self {
        Self {
            id,
            data,
            #[cfg(unix)]
            executable: false,
            #[cfg(unix)]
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
}
