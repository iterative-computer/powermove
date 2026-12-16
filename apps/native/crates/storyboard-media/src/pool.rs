//! Worker threads that take the most wanted job first.
use std::cmp::Ordering as By;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// How soon a request is wanted. Waiting work starts with the most wanted,
/// and within one priority in the order it was asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    /// Ahead of need: elements just outside the view, the next zoom level.
    Prefetch,
    /// On screen.
    #[default]
    Visible,
    /// What the person is looking at right now: hovered, selected, opened.
    Now,
}

type Job = Box<dyn FnOnce() + Send>;

struct Queued {
    priority: Priority,
    sequence: u64,
    job: Job,
}

impl PartialEq for Queued {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == By::Equal
    }
}

impl Eq for Queued {}

impl PartialOrd for Queued {
    fn partial_cmp(&self, other: &Self) -> Option<By> {
        Some(self.cmp(other))
    }
}

impl Ord for Queued {
    fn cmp(&self, other: &Self) -> By {
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.sequence.cmp(&self.sequence))
    }
}

#[derive(Default)]
struct Jobs {
    waiting: BinaryHeap<Queued>,
    closed: bool,
}

#[derive(Default)]
struct Queue {
    jobs: Mutex<Jobs>,
    ready: Condvar,
    sequence: AtomicU64,
}

/// A few named threads working through one queue. Dropping the pool lets
/// its threads finish the jobs already queued and end.
pub(crate) struct Pool {
    queue: Arc<Queue>,
}

impl Pool {
    pub fn new(name: &str, threads: usize) -> Self {
        let queue = Arc::new(Queue::default());
        for i in 0..threads.max(1) {
            let queue = queue.clone();
            std::thread::Builder::new()
                .name(format!("{name}-{i}"))
                .spawn(move || work(&queue))
                .expect("a media worker thread starts");
        }
        Self { queue }
    }

    pub fn submit(&self, priority: Priority, job: impl FnOnce() + Send + 'static) {
        let sequence = self.queue.sequence.fetch_add(1, Ordering::Relaxed);
        let mut jobs = self.queue.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.waiting.push(Queued {
            priority,
            sequence,
            job: Box::new(job),
        });
        drop(jobs);
        self.queue.ready.notify_one();
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.queue
            .jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed = true;
        self.queue.ready.notify_all();
    }
}

fn work(queue: &Queue) {
    loop {
        let job = {
            let mut jobs = queue.jobs.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(queued) = jobs.waiting.pop() {
                    break queued.job;
                }
                if jobs.closed {
                    return;
                }
                jobs = queue.ready.wait(jobs).unwrap_or_else(|e| e.into_inner());
            }
        };
        #[cfg(target_os = "macos")]
        objc2::rc::autoreleasepool(|_| {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        });
        #[cfg(not(target_os = "macos"))]
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn the_most_wanted_job_runs_first_then_in_order_asked() {
        let pool = Pool::new("pool-test", 1);
        let (gate_open, gate) = mpsc::channel::<()>();
        let (done, order) = mpsc::channel();
        pool.submit(Priority::Visible, move || {
            gate.recv().unwrap();
        });
        for (priority, name) in [
            (Priority::Prefetch, "prefetch"),
            (Priority::Visible, "visible 1"),
            (Priority::Now, "now"),
            (Priority::Visible, "visible 2"),
        ] {
            let done = done.clone();
            pool.submit(priority, move || done.send(name).unwrap());
        }
        gate_open.send(()).unwrap();
        let order: Vec<_> = (0..4).map(|_| order.recv().unwrap()).collect();
        assert_eq!(order, ["now", "visible 1", "visible 2", "prefetch"]);
    }

    #[test]
    fn a_panicking_job_does_not_stop_the_pool() {
        let pool = Pool::new("pool-test", 1);
        pool.submit(Priority::Visible, || panic!("a bad file"));
        let (done, answer) = mpsc::channel();
        pool.submit(Priority::Visible, move || done.send(1).unwrap());
        assert_eq!(
            answer.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(1)
        );
    }
}
