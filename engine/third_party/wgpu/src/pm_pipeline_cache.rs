//! Powermove: one pipeline cache for all of a device's pipelines, so what the
//! driver compiled can be kept between runs without naming a cache at every
//! place that makes a pipeline (POWERMOVE.md).
use core::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use crate::PipelineCache;

#[derive(Debug, Default)]
pub(crate) struct DeviceCache {
    cache: OnceLock<PipelineCache>,
    made: AtomicU64,
}

impl DeviceCache {
    pub(crate) fn set(&self, cache: PipelineCache) {
        let _ = self.cache.set(cache);
    }

    /// The cache a pipeline is made through: its own, or the device's.
    pub(crate) fn or<'a>(&'a self, own: Option<&'a PipelineCache>) -> Option<&'a PipelineCache> {
        own.or_else(|| self.cache.get())
    }

    /// Counts a pipeline that is made, not one begun: what is counted is in
    /// the cache.
    pub(crate) fn count(&self) {
        if self.cache.get().is_some() {
            self.made.fetch_add(1, Ordering::Release);
        }
    }

    pub(crate) fn made(&self) -> u64 {
        self.made.load(Ordering::Acquire)
    }
}
