//! Lets a thread sleep in its run loop until another thread has work for it.

use objc2_core_foundation::{
    CFRetained, CFRunLoop, CFRunLoopSource, CFRunLoopSourceContext, kCFRunLoopDefaultMode,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};
use std::{ffi::c_void, time::Duration};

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
