//! The GPU libraries tear down process-wide state at exit. Count a model
//! from before the first allocation through the last native destructor,
//! including loads in progress and models borrowed outside the worker.
use std::{
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

struct Lifetime {
    closing: AtomicBool,
    live: Mutex<usize>,
    drained: Condvar,
}

impl Lifetime {
    const fn new() -> Self {
        Self {
            closing: AtomicBool::new(false),
            live: Mutex::new(0),
            drained: Condvar::new(),
        }
    }

    fn acquire(&self) -> Option<Lease<'_>> {
        let mut live = self.live.lock().unwrap();
        if self.closing.load(Ordering::Acquire) {
            return None;
        }
        *live += 1;
        Some(Lease(self))
    }

    fn close(&self, timeout: Duration, release: impl FnOnce()) -> bool {
        let start = std::time::Instant::now();
        self.closing.store(true, Ordering::Release);
        release();
        let live = self.live.lock().unwrap();
        let (remaining, _) = self
            .drained
            .wait_timeout_while(live, timeout.saturating_sub(start.elapsed()), |n| *n != 0)
            .unwrap();
        *remaining == 0
    }
}

static MODELS: Lifetime = Lifetime::new();

pub(crate) struct Lease<'a>(&'a Lifetime);
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut live = self.0.live.lock().unwrap();
        *live -= 1;
        if *live == 0 {
            self.0.drained.notify_all();
        }
    }
}

pub(crate) fn acquire() -> Option<Lease<'static>> {
    MODELS.acquire()
}

/// Once set, no new model can start loading.
pub fn closing() -> bool {
    MODELS.closing.load(Ordering::Acquire)
}

/// Stop admission, ask the worker to release its caches, then wait for
/// the last model, using one deadline for all of them. Only for exit.
pub fn shutdown(timeout: Duration, release: impl FnOnce()) -> bool {
    MODELS.close(timeout, release)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_covers_loads_and_borrowers_and_closes_admission_first() {
        let models = Lifetime::new();
        let first = models.acquire().unwrap();
        let last = models.acquire().unwrap();
        assert!(!models.close(Duration::ZERO, || {
            assert!(models.acquire().is_none());
            drop(first);
        }));
        assert!(models.acquire().is_none());
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            scope.spawn(move || {
                rx.recv().unwrap();
                drop(last);
            });
            assert!(models.close(Duration::from_secs(2), || tx.send(()).unwrap()));
        });
    }
}
