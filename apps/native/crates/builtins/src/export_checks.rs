//! The worker threads of the Export sheet's encoder checks.
//!
//! One encoder takes up to a second to open and try, and a driver that stalls
//! many: nobody who uses the app waits for that. Closing the sheet or the
//! project only asks a check to stop, which it does before its next encoder.
//! But a process can't end while one is in NVIDIA's driver: the driver's exit
//! handlers then crash or hang. So the end of the process waits for the
//! checks. The app itself leaves without exit handlers
//! (`quit_limit::stop_jobs_and_exit`), so only other programs do, like tests.
//!
//! None of it is needed on a Mac: a check there runs to its end, and one that
//! was replaced isn't shown.
#[cfg(target_os = "linux")]
pub(crate) use linux::Checks;

#[cfg(not(target_os = "linux"))]
#[derive(Default)]
pub(crate) struct Checks;
#[cfg(not(target_os = "linux"))]
impl Checks {
    pub fn start(&mut self, check: impl FnOnce(&dyn Fn() -> bool) + Send + 'static) -> Result<(), String> {
        let named = std::thread::Builder::new().name("pm-export-checks".into());
        named.spawn(move || check(&|| false)).map(drop).map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        sync::{
            Arc, Mutex, Once,
            atomic::{AtomicBool, Ordering},
        },
        thread::JoinHandle,
    };

    type Stop = Arc<AtomicBool>;
    /// Held by the check that is at the encoders. A check that was asked to
    /// stop is still in the driver for a while, and the next one, of this panel
    /// or of the next project's, must not open encoders beside it.
    static TURN: Mutex<()> = Mutex::new(());
    /// Every check that may still run, whoever asked for it. `None` once the
    /// process ends: no check starts any more.
    static RUNNING: Mutex<Option<Vec<(Stop, JoinHandle<()>)>>> = Mutex::new(Some(Vec::new()));

    /// A panel's checks: a newer one ends the one before, and the last ends
    /// with the panel.
    #[derive(Default)]
    pub(crate) struct Checks(Stop);
    impl Checks {
        pub fn start(&mut self, check: impl FnOnce(&dyn Fn() -> bool) + Send + 'static) -> Result<(), String> {
            self.stop();
            let stop = Stop::default();
            self.0 = stop.clone();
            let asked = stop.clone();
            // Held until the thread is on the list, so an exit can't miss it.
            let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
            let Some(running) = running.as_mut() else { return Ok(()) };
            running.retain(|(_, thread)| !thread.is_finished());
            let thread = std::thread::Builder::new()
                .name("pm-export-checks".into())
                .spawn(move || {
                    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
                    let stopped = || asked.load(Ordering::Acquire);
                    if stopped() {
                        return;
                    }
                    static FIRST: Once = Once::new();
                    FIRST.call_once(wait_at_exit);
                    check(&stopped)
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

    /// Exit handlers run newest first, and this one must come before NVIDIA's,
    /// which are all there once its driver has started. The one added before
    /// that is for an exit meanwhile.
    fn wait_at_exit() {
        extern "C" fn wait() {
            let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            running.iter().for_each(|(stop, _)| stop.store(true, Ordering::Release));
            for (_, thread) in running {
                let _ = thread.join();
            }
        }
        // SAFETY: `wait` is a plain function of this program and doesn't unwind.
        unsafe { libc::atexit(wait) };
        pm_export::movie::start_nvidia();
        // SAFETY: as above.
        unsafe { libc::atexit(wait) };
    }
}

#[cfg(all(test, target_os = "linux"))]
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
    /// Two checks at once had two threads in the driver. The next one, of the
    /// same panel or another, starts when the one before is out of it.
    #[test]
    fn checks_take_turns_and_only_the_newest_goes_on() {
        let (mut checks, mut others) = (Checks::default(), Checks::default());
        let ((tell, told), (entered, enter), (go, wait)) = (mpsc::channel(), mpsc::channel(), mpsc::channel::<()>());
        let (first, skipped, other) = (tell.clone(), tell.clone(), tell.clone());
        checks
            .start(move |stopped| {
                entered.send(()).unwrap();
                wait.recv().unwrap();
                first.send(("first", stopped())).unwrap();
            })
            .unwrap();
        enter.recv().unwrap();
        checks.start(move |stopped| skipped.send(("skipped", stopped())).unwrap()).unwrap();
        checks.start(move |stopped| tell.send(("newest", stopped())).unwrap()).unwrap();
        others.start(move |stopped| other.send(("other", stopped())).unwrap()).unwrap();
        assert!(told.recv_timeout(Duration::from_millis(200)).is_err(), "a check ran beside the first");
        go.send(()).unwrap();
        assert_eq!(told.recv().unwrap(), ("first", true));
        let mut rest = [told.recv().unwrap(), told.recv().unwrap()];
        rest.sort();
        assert_eq!(rest, [("newest", false), ("other", false)]);
        assert!(told.recv().is_err(), "a check that was replaced before its turn ran");
    }
}
