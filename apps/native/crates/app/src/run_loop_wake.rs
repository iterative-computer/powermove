//! Lets a thread sleep in its run loop until another thread has work for it.
use objc2_core_foundation::{
    CFRetained, CFRunLoop, CFRunLoopSource, CFRunLoopSourceContext, kCFRunLoopDefaultMode,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};
use std::{
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// A run loop source of one thread's run loop. A signal stays set until a turn
/// takes it, so a wake sent before the thread sleeps is never lost.
pub(crate) struct RunLoopWake {
    source: CFRetained<CFRunLoopSource>,
    run_loop: CFRetained<CFRunLoop>,
}
// SAFETY: CFRunLoopSourceSignal and CFRunLoopWakeUp may be called from any
// thread, as may retain, release and CFRunLoopSourceInvalidate; the source has
// no context data. `wait` uses only the calling thread's own run loop.
unsafe impl Send for RunLoopWake {}
unsafe impl Sync for RunLoopWake {}

impl RunLoopWake {
    /// A wake for the calling thread, the only one that may [`Self::wait`].
    pub(crate) fn for_this_thread() -> anyhow::Result<Self> {
        // `runMode:beforeDate:` returns once a source has run; this one has
        // nothing else to do.
        unsafe extern "C-unwind" fn perform(_: *mut c_void) {}
        let mut context = CFRunLoopSourceContext {
            version: 0,
            info: std::ptr::null_mut(),
            retain: None,
            release: None,
            copyDescription: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(perform),
        };
        // SAFETY: a valid version 0 context, copied by the call.
        let source = unsafe { CFRunLoopSource::new(None, 0, &mut context) }
            .ok_or_else(|| anyhow::anyhow!("No run loop source"))?;
        let run_loop = CFRunLoop::current().ok_or_else(|| anyhow::anyhow!("No run loop"))?;
        // SAFETY: a constant of Core Foundation.
        run_loop.add_source(Some(&source), unsafe { kCFRunLoopDefaultMode });
        Ok(Self { source, run_loop })
    }

    /// Ends the thread's current [`Self::wait`], or else its next one.
    pub(crate) fn wake(&self) {
        self.source.signal();
        self.run_loop.wake_up();
    }

    /// Runs the calling thread's run loop until it is woken or has handled an
    /// event of its own, for at most `limit`.
    pub(crate) fn wait(&self, limit: Option<Duration>) {
        let until = match limit {
            Some(limit) => NSDate::dateWithTimeIntervalSinceNow(limit.as_secs_f64()),
            None => NSDate::distantFuture(),
        };
        // SAFETY: a constant of Foundation.
        NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &until);
    }
}
impl Drop for RunLoopWake {
    fn drop(&mut self) {
        self.source.invalidate();
    }
}

/// Sets `finished`, then wakes the waiting thread, when dropped.
pub(crate) struct WakeOnDrop {
    finished: Arc<AtomicBool>,
    wake: Arc<RunLoopWake>,
}
impl WakeOnDrop {
    pub(crate) fn new(finished: Arc<AtomicBool>, wake: Arc<RunLoopWake>) -> Self {
        Self { finished, wake }
    }
}
impl Drop for WakeOnDrop {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Release);
        self.wake.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Runs `body` on a thread of its own, failing instead of hanging.
    fn within(limit: Duration, body: impl FnOnce() + Send + 'static) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            body();
            let _ = tx.send(());
        });
        rx.recv_timeout(limit)
            .expect("the run loop was never woken, or the test failed on its thread");
    }

    #[test]
    fn a_wake_sent_before_the_wait_is_kept() {
        within(Duration::from_secs(10), || {
            let wake = RunLoopWake::for_this_thread().unwrap();
            wake.wake();
            wake.wait(None);
        });
    }

    #[test]
    fn an_idle_wait_sleeps_until_another_thread_wakes_it() {
        within(Duration::from_secs(10), || {
            let wake = Arc::new(RunLoopWake::for_this_thread().unwrap());
            let woken = Arc::new(AtomicBool::new(false));
            let other = std::thread::spawn({
                let (wake, woken) = (wake.clone(), woken.clone());
                move || {
                    std::thread::sleep(Duration::from_millis(300));
                    woken.store(true, Ordering::Release);
                    wake.wake();
                }
            });
            let mut turns = 0;
            while !woken.load(Ordering::Acquire) {
                wake.wait(None);
                turns += 1;
            }
            other.join().unwrap();
            // A 10 ms poll would take about 30.
            assert!(turns <= 3, "{turns} turns while idle");
        });
    }

    #[test]
    fn a_limited_wait_ends_without_a_wake() {
        within(Duration::from_secs(10), || {
            let wake = RunLoopWake::for_this_thread().unwrap();
            let started = Instant::now();
            wake.wait(Some(Duration::from_millis(200)));
            let waited = started.elapsed();
            assert!(waited > Duration::from_millis(100), "{waited:?}");
            assert!(waited < Duration::from_secs(5), "{waited:?}");
        });
    }

    #[test]
    fn a_worker_that_panics_still_ends_the_wait() {
        within(Duration::from_secs(10), || {
            let wake = Arc::new(RunLoopWake::for_this_thread().unwrap());
            let finished = Arc::new(AtomicBool::new(false));
            let done = WakeOnDrop::new(finished.clone(), wake.clone());
            let worker = std::thread::spawn(move || {
                let _done = done;
                panic!("expected by this test");
            });
            while !finished.load(Ordering::Acquire) {
                wake.wait(None);
            }
            assert!(worker.join().is_err());
        });
    }
}
