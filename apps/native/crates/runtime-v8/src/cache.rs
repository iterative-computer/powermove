use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SnapshotKind {
    Editor,
    Rest,
    Agent,
    Extension,
    Compat,
    Compiler,
    Store,
}
impl SnapshotKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Editor => "editor",
            Self::Rest => "rest",
            Self::Agent => "agent",
            Self::Extension => "extension",
            Self::Compat => "compat",
            Self::Compiler => "compiler",
            Self::Store => "store",
        }
    }
}

/// Domain-separated and length-delimited. No concatenation ambiguity or secret inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey(pub [u8; 32]);
impl CacheKey {
    pub fn new(version: &str, snapshot: &[u8], bundle: &[u8], flags: &str) -> Self {
        Self::prefix(version, snapshot, flags).key(bundle)
    }
    /// Everything but the bundle, hashed once per isolate: a snapshot is
    /// megabytes, and every eval is keyed.
    pub fn prefix(version: &str, snapshot: &[u8], flags: &str) -> CachePrefix {
        let mut h = Sha256::new();
        for part in [
            b"pm-runtime-v8/cache/v1".as_slice(),
            version.as_bytes(),
            snapshot,
            flags.as_bytes(),
        ] {
            h.update((part.len() as u64).to_le_bytes());
            h.update(part);
        }
        CachePrefix(h.finalize().into())
    }
}
/// The digest of a cache key's V8 version, snapshot and flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachePrefix([u8; 32]);
impl CachePrefix {
    pub fn key(&self, bundle: &[u8]) -> CacheKey {
        let mut h = Sha256::new();
        h.update(self.0);
        h.update((bundle.len() as u64).to_le_bytes());
        h.update(bundle);
        CacheKey(h.finalize().into())
    }
}
/// Bounded cache: eviction only removes derived code, never authored sources/storage.
/// Entries are shared, not copied, on a hit; eviction drops least-recently-used
/// entries one at a time rather than clearing everything, so a large insert
/// does not cost the entries that still fit beside it.
#[derive(Clone)]
pub struct CodeCache {
    inner: Arc<Mutex<Cache>>,
    budget: usize,
}
#[derive(Default)]
struct Cache {
    entries: HashMap<CacheKey, Entry>,
    bytes: usize,
    /// Monotonic use counter: each hit and insert takes the next tick.
    tick: u64,
    #[cfg(test)]
    insertions: usize,
}
struct Entry {
    data: Arc<[u8]>,
    tick: u64,
}
impl CodeCache {
    pub fn new(budget: usize) -> Self {
        Self {
            inner: Default::default(),
            budget,
        }
    }
    /// The entry's shared bytes: a hit costs an atomic increment, not a copy
    /// of what can be a megabyte of compiled code or compiler output.
    pub fn get(&self, key: CacheKey) -> Option<Arc<[u8]>> {
        let mut c = self.inner.lock().unwrap();
        c.tick += 1;
        let tick = c.tick;
        let entry = c.entries.get_mut(&key)?;
        entry.tick = tick;
        Some(entry.data.clone())
    }
    pub fn insert(&self, key: CacheKey, data: Vec<u8>) {
        if data.len() > self.budget {
            return;
        }
        let mut c = self.inner.lock().unwrap();
        #[cfg(test)]
        {
            c.insertions += 1;
        }
        if let Some(old) = c.entries.remove(&key) {
            c.bytes -= old.data.len();
        }
        // Evict least-recently-used entries until the insert fits. Entries are
        // few (tens per cache), eviction is rare, and scanning for the oldest
        // keeps the policy exact without an ordering structure to maintain.
        while c.bytes + data.len() > self.budget {
            let Some(oldest) = c
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.tick)
                .map(|(key, _)| *key)
            else {
                break;
            };
            if let Some(entry) = c.entries.remove(&oldest) {
                c.bytes -= entry.data.len();
            }
        }
        c.tick += 1;
        let tick = c.tick;
        c.bytes += data.len();
        c.entries.insert(
            key,
            Entry {
                data: data.into(),
                tick,
            },
        );
    }
    /// Snapshot of the accounting, for tests and diagnostics.
    #[cfg(test)]
    pub(crate) fn stats(&self) -> (usize, usize) {
        let c = self.inner.lock().unwrap();
        (c.entries.len(), c.bytes)
    }
    #[cfg(test)]
    pub(crate) fn insertions(&self) -> usize {
        self.inner.lock().unwrap().insertions
    }
}
