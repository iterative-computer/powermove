//! The answer to a request made of a background worker: taken without
//! waiting on the canvas's thread, waited for in tests and tools, and
//! cancelled by dropping it (the worker skips cancelled work it has not
//! started).
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Called on a worker thread when an answer arrives, so the canvas can
/// redraw. It must return quickly (send on a channel, notify a view).
pub type Waker = Arc<dyn Fn() + Send + Sync>;

struct Slot<T> {
    value: Mutex<Option<T>>,
    ready: Condvar,
    cancelled: AtomicBool,
    waker: Option<Waker>,
}

/// An answer that will arrive.
pub struct Ticket<T> {
    slot: Arc<Slot<T>>,
}

/// The worker's side of a `Ticket`.
pub(crate) struct Promise<T> {
    slot: Arc<Slot<T>>,
}

pub(crate) fn ticket<T>(waker: Option<Waker>) -> (Ticket<T>, Promise<T>) {
    let slot = Arc::new(Slot {
        value: Mutex::new(None),
        ready: Condvar::new(),
        cancelled: AtomicBool::new(false),
        waker,
    });
    (Ticket { slot: slot.clone() }, Promise { slot })
}

impl<T> Ticket<T> {
    /// A ticket that already holds its answer.
    pub fn ready(value: T) -> Self {
        let (ticket, promise) = self::ticket(None);
        promise.fulfil(value);
        ticket
    }

    /// The answer, if it has arrived. Never waits for the worker: a worker
    /// holds the lock only to move the answer in.
    pub fn try_take(&self) -> Option<T> {
        self.slot.value.try_lock().ok()?.take()
    }

    /// Whether the answer has arrived (and not been taken).
    pub fn is_ready(&self) -> bool {
        self.slot.value.try_lock().is_ok_and(|v| v.is_some())
    }

    /// Waits for the answer. For tools and tests, never the canvas.
    pub fn wait(self) -> T {
        let mut value = self.slot.value.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(v) = value.take() {
                return v;
            }
            value = self
                .slot
                .ready
                .wait(value)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Waits up to `timeout` for the answer.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<T> {
        let deadline = Instant::now() + timeout;
        let mut value = self.slot.value.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(v) = value.take() {
                return Some(v);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            value = self
                .slot
                .ready
                .wait_timeout(value, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

impl<T> Drop for Ticket<T> {
    fn drop(&mut self) {
        self.slot.cancelled.store(true, Ordering::Release);
    }
}

impl<T> Promise<T> {
    /// Whether the ticket was dropped: nobody wants the answer.
    pub fn is_cancelled(&self) -> bool {
        self.slot.cancelled.load(Ordering::Acquire)
    }

    pub fn fulfil(self, value: T) {
        if self.is_cancelled() {
            return;
        }
        *self.slot.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
        self.slot.ready.notify_all();
        if let Some(waker) = &self.slot.waker {
            waker();
        }
    }

    /// A flag that reads the ticket's cancellation without the promise.
    pub fn cancelled(&self) -> impl Fn() -> bool + Send + Sync + 'static
    where
        T: Send + 'static,
    {
        let slot = Arc::downgrade(&self.slot);
        move || {
            slot.upgrade()
                .is_none_or(|s| s.cancelled.load(Ordering::Acquire))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn an_answer_arrives_once_and_wakes_the_canvas() {
        let woken = Arc::new(AtomicUsize::new(0));
        let count = woken.clone();
        let (ticket, promise) = ticket::<u32>(Some(Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        })));
        assert!(ticket.try_take().is_none());
        std::thread::spawn(move || promise.fulfil(7));
        assert_eq!(ticket.wait_timeout(Duration::from_secs(5)), Some(7));
        assert!(ticket.try_take().is_none());
        assert_eq!(woken.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn dropping_the_ticket_cancels_the_work() {
        let (ticket, promise) = ticket::<u32>(None);
        let cancelled = promise.cancelled();
        assert!(!promise.is_cancelled() && !cancelled());
        drop(ticket);
        assert!(promise.is_cancelled() && cancelled());
        promise.fulfil(1);
    }
}
