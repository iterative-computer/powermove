//! The worker threads of the Export sheet's encoder checks.
//!
//! One encoder takes up to a second to open and try, and a driver that stalls
//! many: nobody who uses the app waits for that. Closing the sheet or the
//! project only asks a check to stop, which it does before its next encoder.
//! But a process can't end while one is in NVIDIA's driver: the driver's exit
//! handler and the encoder wait for each other. So the end of the process
//! waits for them. The app itself leaves without exit handlers
//! (`quit_limit::stop_jobs_and_exit`), so only other programs do, like tests.
use std::{
    sync::{
        Arc, Mutex, Once,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
};

type Stop = Arc<AtomicBool>;
/// Every check that may still run, whoever asked for it.
static RUNNING: Mutex<Vec<(Stop, JoinHandle<()>)>> = Mutex::new(Vec::new());

/// A panel's checks: a newer one ends the one before, and the last ends with
/// the panel.
#[derive(Default)]
pub(crate) struct Checks(Stop);
impl Checks {
    pub fn start(&mut self, check: impl FnOnce(&dyn Fn() -> bool) + Send + 'static) -> Result<(), String> {
        static FIRST: Once = Once::new();
        FIRST.call_once(wait_at_exit);
        self.stop();
        let stop = Stop::default();
        self.0 = stop.clone();
        let asked = stop.clone();
        // Held until the thread is on the list, so an exit can't miss it.
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        running.retain(|(_, thread)| !thread.is_finished());
        let thread = std::thread::Builder::new()
            .name("pm-export-checks".into())
            .spawn(move || {
                let encoders = std::cell::Cell::new(0);
                check(&|| {
                    // Exit handlers run newest first. The driver adds its own
                    // as its first encoder opens, and ours must come before it.
                    if encoders.replace(encoders.get() + 1) == 1 {
                        wait_at_exit();
                    }
                    asked.load(Ordering::Acquire)
                })
            })
            .map_err(|e| e.to_string())?;
        running.push((stop, thread));
        Ok(())
    }
    /// The check under way ends before its next encoder. Waits for nothing.
    pub fn stop(&self) {
        self.0.store(true, Ordering::Release);
    }
}
impl Drop for Checks {
    fn drop(&mut self) {
        self.stop();
    }
}

/// No driver of the Mac's holds up an exit.
#[cfg(not(target_os = "linux"))]
fn wait_at_exit() {}
#[cfg(target_os = "linux")]
fn wait_at_exit() {
    extern "C" fn wait() {
        let running = std::mem::take(&mut *RUNNING.lock().unwrap_or_else(|e| e.into_inner()));
        running.iter().for_each(|(stop, _)| stop.store(true, Ordering::Release));
        for (_, thread) in running {
            let _ = thread.join();
        }
    }
    // SAFETY: `wait` is a plain function of this program and doesn't unwind.
    unsafe { libc::atexit(wait) };
}

#[cfg(test)]
mod tests {
    use super::Checks;
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    /// A driver that stalls held up whoever closed the project.
    #[test]
    fn nobody_waits_for_a_check_that_hangs() {
        let (mut checks, (entered, enter), (release, held)) = (Checks::default(), mpsc::channel(), mpsc::channel::<()>());
        let (tell, told) = mpsc::channel();
        checks
            .start(move |stopped| {
                assert!(!stopped());
                entered.send(()).unwrap();
                let _ = held.recv_timeout(Duration::from_secs(20));
                tell.send(stopped()).unwrap();
            })
            .unwrap();
        enter.recv().unwrap();
        let closed = Instant::now();
        drop(checks);
        assert!(closed.elapsed() < Duration::from_secs(5), "closing waited for the check");
        release.send(()).unwrap();
        assert!(told.recv().unwrap(), "the check goes on after its panel");
    }
    /// The check asked for last is the only one that goes on.
    #[test]
    fn a_newer_check_ends_the_one_before() {
        let (mut checks, (tell, told), (go, wait)) = (Checks::default(), mpsc::channel(), mpsc::channel::<()>());
        let first = tell.clone();
        checks
            .start(move |stopped| {
                wait.recv().unwrap();
                first.send(("first", stopped())).unwrap();
            })
            .unwrap();
        checks.start(move |stopped| tell.send(("second", stopped())).unwrap()).unwrap();
        assert_eq!(told.recv().unwrap(), ("second", false));
        go.send(()).unwrap();
        assert_eq!(told.recv().unwrap(), ("first", true));
    }
}
