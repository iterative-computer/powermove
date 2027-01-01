//! The threads of an engine that hold its graphics device. Nothing waits for
//! one while the engine runs, but the service does when it ends: off the Mac
//! the driver unloads itself as the program exits, and a thread that still
//! lets a device go by then crashes in it.
use std::{
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::Duration,
};

#[derive(Clone, Default)]
pub(crate) struct Threads(Arc<Running>);
#[derive(Default)]
struct Running {
    count: Mutex<usize>,
    ended: Condvar,
}
impl Threads {
    pub(crate) fn spawn(
        &self,
        name: &str,
        work: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<()> {
        struct Counted(Arc<Running>);
        impl Drop for Counted {
            fn drop(&mut self) {
                *self.0.count.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
                self.0.ended.notify_all();
            }
        }
        *self.0.count.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        let counted = Counted(self.0.clone());
        std::thread::Builder::new().name(name.into()).spawn(move || {
            // After all that `work` holds.
            let _counted = counted;
            work();
        })?;
        Ok(())
    }
    /// Waits until all have ended, `most` at the longest.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn wait(&self, most: Duration) {
        let count = self.0.count.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.0.ended.wait_timeout_while(count, most, |count| *count > 0));
    }
}

#[test]
fn a_wait_lasts_until_what_a_thread_held_is_gone() {
    struct Slow(Arc<Mutex<bool>>);
    impl Drop for Slow {
        fn drop(&mut self) {
            std::thread::sleep(Duration::from_millis(50));
            *self.0.lock().unwrap() = true;
        }
    }
    let (threads, gone) = (Threads::default(), Arc::<Mutex<bool>>::default());
    let held = Slow(gone.clone());
    threads.spawn("slow", move || drop(held)).unwrap();
    threads.wait(Duration::from_secs(10));
    assert!(*gone.lock().unwrap());
}
