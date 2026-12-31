use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(crate) use mac::*;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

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
