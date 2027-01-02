//! The viewer's scope tap. Analysis records on the render worker, at most ten
//! times a second; one other thread waits for the GPU, so neither the render
//! worker nor the main thread ever does. The latest frame always gets its turn:
//! one that arrives too soon waits, so a settled viewer's plot shows its picture.
use crate::ScopeTap;
use pm_gpu::bridge_out::surface::ExportedSurface;
use pm_render::scopes::{ScopeConfig, ScopeFrame, ScopePass, ScopeReadback};
use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_millis(100);
/// How often a waiting frame looks again while the last analysis is in flight.
const BUSY_RETRY: Duration = Duration::from_millis(10);

/// What a tap reports: counts, or why the frame can't be read.
pub type ScopeResult = Result<ScopeFrame, String>;

struct Job {
    readback: ScopeReadback,
    tap: Weak<ScopeTap>,
}

/// Holds the frame until its analysis is recorded, so the pool can't reuse it.
struct Waiting {
    surface: Arc<ExportedSurface>,
    config: ScopeConfig,
}

struct Subscription {
    tap: Weak<ScopeTap>,
    last: Option<Instant>,
    waiting: Option<Waiting>,
}

/// Lives with the engine; the pass and its worker start on first use.
pub(crate) struct Tap {
    pass: ScopePass,
    jobs: SyncSender<Job>,
    busy: Arc<AtomicBool>,
    // One pending surface and throttle per viewer, one shared GPU pass.
    subscriptions: Vec<Subscription>,
}

impl Tap {
    pub(crate) fn new(device: wgpu::Device) -> Self {
        let (jobs, inbox) = sync_channel(1);
        let busy = Arc::new(AtomicBool::new(false));
        let pass = ScopePass::new(&device);
        let finished = busy.clone();
        std::thread::Builder::new()
            .name("pm-scopes".into())
            .spawn(move || worker(device, inbox, finished))
            .expect("the scope worker starts");
        Self {
            pass,
            jobs,
            busy,
            subscriptions: Vec::new(),
        }
    }

    /// Takes `surface` as the latest frame and analyzes it if a result is due.
    pub(crate) fn frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: &Arc<ExportedSurface>,
        config: ScopeConfig,
        tap: &Arc<ScopeTap>,
    ) {
        let tap = Arc::downgrade(tap);
        let waiting = Some(Waiting {
            surface: surface.clone(),
            config,
        });
        if let Some(sub) = self.subscriptions.iter_mut().find(|s| s.tap.ptr_eq(&tap)) {
            sub.waiting = waiting;
        } else {
            self.subscriptions.push(Subscription {
                tap,
                last: None,
                waiting,
            });
        }
        self.flush(device, queue);
    }

    /// Rotate each served viewer to the back. A busy viewer cannot replace
    /// the final analysis of another viewer that has stopped rendering.
    pub(crate) fn flush(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Duration> {
        self.subscriptions.retain(|s| s.tap.strong_count() > 0);
        let now = Instant::now();
        let (index, wait) = self
            .subscriptions
            .iter()
            .enumerate()
            .filter(|(_, sub)| sub.waiting.is_some())
            .map(|(i, sub)| {
                (
                    i,
                    sub.last
                        .map_or(Duration::ZERO, |last| INTERVAL.saturating_sub(now - last)),
                )
            })
            .min_by_key(|(_, wait)| *wait)?;
        if self.busy.load(Ordering::Acquire) {
            return Some(wait.max(BUSY_RETRY));
        }
        if !wait.is_zero() {
            return Some(wait);
        }
        let mut sub = self.subscriptions.remove(index);
        let waiting = sub.waiting.take()?;
        sub.last = Some(now);
        let tap = sub.tap.clone();
        self.subscriptions.push(sub);
        let readback = self
            .pass
            .analyze(device, queue, &waiting.surface.texture, waiting.config);
        self.busy.store(true, Ordering::Release);
        let job = Job { readback, tap };
        if self.jobs.try_send(job).is_err() {
            self.busy.store(false, Ordering::Release);
        }
        self.subscriptions
            .iter()
            .any(|s| s.waiting.is_some())
            .then_some(BUSY_RETRY)
    }
}

fn worker(device: wgpu::Device, inbox: Receiver<Job>, busy: Arc<AtomicBool>) {
    for job in inbox {
        let result = job.readback.wait(&device);
        busy.store(false, Ordering::Release);
        // The newest result replaces one the panel hasn't taken yet.
        if let Some(tap) = job.tap.upgrade() {
            let _ = tap.1.force_send(result);
        }
    }
}
