//! Powermove: keeps `Queue::compact_blas` apart from everything that submits
//! (engine/third_party/wgpu/POWERMOVE.md).
//!
//! wgpu-core 30.0.1 locks the pending writes and then the command indices to
//! compact, and the other way around to submit. One thread compacting while
//! another submits to the same device could wait for each other forever.

use std::cell::Cell;
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

static GATE: RwLock<()> = RwLock::new(());
std::thread_local! {
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

pub(crate) struct Submitting(Option<RwLockReadGuard<'static, ()>>);

/// Held by what may submit. Submissions still pass each other.
pub(crate) fn submitting() -> Submitting {
    // A callback run by a submission may submit or map again.
    if INSIDE.replace(true) {
        return Submitting(None);
    }
    Submitting(Some(GATE.read().unwrap_or_else(PoisonError::into_inner)))
}
impl Drop for Submitting {
    fn drop(&mut self) {
        if self.0.is_some() {
            INSIDE.set(false);
        }
    }
}

/// Held to compact. Nothing calls back from there.
pub(crate) fn compacting() -> Option<RwLockWriteGuard<'static, ()>> {
    (!INSIDE.get()).then(|| GATE.write().unwrap_or_else(PoisonError::into_inner))
}
