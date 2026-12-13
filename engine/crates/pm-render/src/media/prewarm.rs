//! Bounded, nonblocking source and decoder preparation for planned views.

use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex, OnceLock, Weak};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::JoinHandle;
use std::time::Duration;

const MAX_PENDING: usize = 16;
const MAX_PREPARED_SESSIONS: usize = 8;
const MAX_ACTIVE_WORKERS: usize = 2;
static WORKER_SLOTS: OnceLock<(Mutex<usize>, Condvar)> = OnceLock::new();

fn worker_slots() -> &'static (Mutex<usize>, Condvar) {
    WORKER_SLOTS.get_or_init(|| (Mutex::new(0), Condvar::new()))
}

struct WorkerSlot;

impl WorkerSlot {
    fn acquire_until(stop: &AtomicBool) -> Option<Self> {
        let (lock, cvar) = worker_slots();
        let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            if *active < MAX_ACTIVE_WORKERS {
                *active += 1;
                return Some(Self);
            }
            // Wait on the condvar instead of spinning at 1 kHz; bounded
            // timeout ensures cancellation is noticed promptly.
            let (next, _) = cvar
                .wait_timeout(active, Duration::from_millis(25))
                .unwrap_or_else(|e| e.into_inner());
            active = next;
        }
    }
}

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        let (lock, cvar) = worker_slots();
        let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
        *active = active.saturating_sub(1);
        cvar.notify_one();
    }
}

#[derive(Clone, Hash, Eq, PartialEq)]
struct Key {
    path: PathBuf,
    instance: u64,
    export: bool,
    decode: bool,
    stamp: (u64, u128),
    settings: String,
}

struct Job {
    key: Key,
    stamp: (u64, u128),
    existing: Option<Arc<MediaSource>>,
    seconds: f64,
    interpret: Option<Interpretation>,
    composition: pm_time::Rate,
}

struct Completed {
    key: Key,
    stamp: (u64, u128),
    source: Option<Arc<MediaSource>>,
    prepared: Result<bool, MediaFailure>,
}

pub(super) struct BackgroundPrepare {
    sender: Option<SyncSender<Job>>,
    results: Receiver<Completed>,
    pending: HashSet<Key>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl BackgroundPrepare {
    pub(super) fn new(service: Arc<DecodeService>) -> Option<Self> {
        let (sender, jobs) = mpsc::sync_channel::<Job>(MAX_PENDING);
        let (finished, results) = mpsc::sync_channel::<Completed>(MAX_PENDING);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let worker = std::thread::Builder::new()
            .name("pm-media-prepare".into())
            .spawn(move || {
                let mut sources: HashMap<(PathBuf, (u64, u128)), Weak<MediaSource>> =
                    HashMap::new();
                'work: loop {
                    let job = match jobs.recv_timeout(Duration::from_millis(500)) {
                        Ok(job) => job,
                        Err(
                            mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected,
                        ) => break,
                    };
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    // Idle renderers hold no global startup capacity.
                    let Some(_slot) = WorkerSlot::acquire_until(&stop) else {
                        break 'work;
                    };
                    let route = (job.key.path.clone(), job.stamp);
                    let existing = sources.get(&route).and_then(Weak::upgrade);
                    let completed = prepare_one(job, existing, &service, &stop, true);
                    if let Some(source) = &completed.source {
                        if sources.len() >= MAX_PENDING && !sources.contains_key(&route) {
                            sources.clear();
                        }
                        sources.insert(route, Arc::downgrade(source));
                    }
                    sources.retain(|_, source| source.strong_count() != 0);
                    // The owner may be rendering or closing. Never wait for it.
                    if finished.try_send(completed).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            sender: Some(sender),
            results,
            pending: HashSet::new(),
            cancel,
            worker: Some(worker),
        })
    }
}

impl Drop for BackgroundPrepare {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.sender.take();
        // Index building cannot be interrupted. A busy worker owns only its
        // service and channels and may finish after the renderer is gone.
        if let Some(worker) = self.worker.take()
            && worker.is_finished()
        {
            let _ = worker.join();
        }
    }
}

/// Opens a job's source and, when requested, decodes its selected frame.
/// Background decoder preparation is `bounded` by the prepared-session cap;
/// a frame about to draw the source is not.
fn prepare_one(
    job: Job,
    shared: Option<Arc<MediaSource>>,
    service: &DecodeService,
    cancel: &AtomicBool,
    bounded: bool,
) -> Completed {
    let mut source = job.existing.or(shared);
    let prepared = (|| {
        if cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        if source.is_none() {
            MediaSource::prewarm_cancelled(&job.key.path, cancel)
                .map_err(|e| MediaFailure::Failed(e.to_string()))?;
            if cancel.load(Ordering::Relaxed) || stamp(&job.key.path) != Some(job.stamp) {
                return Ok(false);
            }
            source =
                Some(MediaSource::open(&job.key.path).map_err(|e| {
                    MediaFailure::Failed(format!("{}: {e}", job.key.path.display()))
                })?);
        }
        let src = source.as_ref().expect("source opened");
        let none = Interpretation::default();
        let interp = job.interpret.as_ref().unwrap_or(&none);
        video_drawable(src, interp).map_err(|m| MediaFailure::Unsupported(Feature::Media(m)))?;
        if !job.key.decode {
            return Ok(false);
        }
        let v = src
            .probe
            .video
            .as_ref()
            .ok_or_else(|| MediaFailure::Failed("no video stream".into()))?;
        let reading = resolve_video(v, interp);
        let timing = Timing::new(src, &reading, job.composition);
        let ticks = (job.seconds * pm_time::TICKS_PER_SECOND as f64).round() as i64;
        let Some(pick) = timing.pick(src, ticks) else {
            return Ok(false);
        };
        if cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        if bounded && service.usage().sessions >= MAX_PREPARED_SESSIONS {
            return Ok(false);
        }
        let purpose = if job.key.export {
            DecodePurpose::Export
        } else {
            DecodePurpose::Display
        };
        // Warm the exact selected decoded frame as well as its decoder. The
        // service's bounded frame cache is shared with both the viewer and
        // export path, so the first planned render can reuse it without
        // retaining a converted GPU texture. A changed source or cancelled
        // preparation is discarded by the usual completion checks.
        let mut session = service
            .session(src, job.key.instance, purpose)
            .map_err(|e| MediaFailure::Failed(e.to_string()))?;
        let frame = session
            .frame_with(pick.frame, &mut |_| cancel.load(Ordering::Relaxed))
            .map_err(|e| MediaFailure::Failed(e.to_string()))?;
        if frame.is_none() || cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        Ok(true)
    })();
    Completed {
        key: job.key,
        stamp: job.stamp,
        source,
        prepared,
    }
}

/// A video draw of a planned frame: what the selected frame depends on.
pub(crate) struct PlannedVideoDraw {
    pub layer: String,
    pub path: PathBuf,
    pub instance: u64,
    pub seconds: f64,
    pub interpret: Option<Interpretation>,
    pub composition: pm_time::Rate,
}

impl MediaCache {
    /// Before a frame draws: opens the frame's video sources and decodes
    /// their selected frames into the shared decoded-frame cache, on a
    /// bounded pool of workers, when two or more of them need it. A source
    /// needs it when it is not open, or when this renderer has never drawn
    /// it and its selected frame is not decoded (background preparation
    /// opened it but stopped at its session cap). Drawing then finds each
    /// frame ready instead of decoding them one layer at a time.
    pub(crate) fn open_cold(&mut self, videos: &[PlannedVideoDraw], export: bool) {
        self.drain_prepared();
        // One draw cannot benefit from parallel opening, but completions
        // above still need to be adopted before the normal draw path.
        if videos.len() < 2 {
            return;
        }
        let purpose = if export {
            DecodePurpose::Export
        } else {
            DecodePurpose::Display
        };
        let jobs: Vec<Job> = {
            // Borrow paths only for this frame. Small frames keep the direct
            // checks; building hash tables costs more than those checks.
            let many_jobs = videos.len() > 8;
            let mut queued_paths: HashSet<&Path> = HashSet::new();
            let cached_paths: Option<HashSet<&Path>> = (videos.len() > 4 && self.frames.len() > 4)
                .then(|| self.frames.keys().map(|key| key.path.as_path()).collect());
            let mut jobs: Vec<Job> = Vec::new();
            for v in videos {
                let Some(current) = stamp(&v.path) else {
                    continue;
                };
                // One job per file: layers of a file share its decoded frames.
                let queued = if many_jobs {
                    queued_paths.contains(v.path.as_path())
                } else {
                    jobs.iter().any(|j| j.key.path == v.path)
                };
                if queued {
                    continue;
                }
                let existing = self
                    .sources
                    .get(&v.path)
                    .filter(|(seen, _)| *seen == current)
                    .map(|(_, src)| src.clone());
                if let Some(src) = &existing {
                    // PM_FIX_COLD_DRAWN: a source this renderer has drawn
                    // recently is warm (its scrub worker owns its decoder),
                    // whatever the converted-frame cache still holds.
                    if pm_media::decode::diag::knob("PM_FIX_COLD_DRAWN") == Some(1)
                        && self.source_seen.contains_key(&v.path)
                    {
                        continue;
                    }
                    let has_frame = match &cached_paths {
                        Some(paths) => paths.contains(v.path.as_path()),
                        None => self.frames.keys().any(|key| key.path == v.path),
                    };
                    if has_frame || self.selected_frame_decoded(src, v, purpose) {
                        continue;
                    }
                }
                jobs.push(Job {
                    key: Key {
                        path: v.path.clone(),
                        instance: v.instance,
                        export,
                        decode: true,
                        stamp: current,
                        settings: String::new(),
                    },
                    stamp: current,
                    existing,
                    seconds: v.seconds,
                    interpret: v.interpret.clone(),
                    composition: v.composition,
                });
                // A cached first draw must not hide an uncached later draw
                // of the same file at another selected frame.
                if many_jobs {
                    queued_paths.insert(v.path.as_path());
                }
            }
            jobs
        };
        if jobs.len() < 2 {
            return;
        }
        pm_media::decode::diag::bump(&pm_media::decode::diag::OPEN_COLD_FRAMES, 1);
        pm_media::decode::diag::bump(&pm_media::decode::diag::OPEN_COLD_JOBS, jobs.len() as u64);
        // One worker per core at most: probes, indexes and decoder startup
        // are CPU work, and 50-clip projects must not start 50 at once.
        let workers = std::thread::available_parallelism()
            .map_or(2, |n| n.get())
            .min(jobs.len());
        let service = self.service.clone();
        let cancel = AtomicBool::new(false);
        let next = AtomicUsize::new(0);
        let jobs: Vec<Mutex<Option<Job>>> = jobs.into_iter().map(|j| Mutex::new(Some(j))).collect();
        let completed: Vec<Completed> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    let (service, cancel, next, jobs) = (&service, &cancel, &next, &jobs);
                    scope.spawn(move || {
                        let mut done = Vec::new();
                        loop {
                            let i = next.fetch_add(1, Ordering::Relaxed);
                            let Some(job) = jobs.get(i).and_then(|j| j.lock().unwrap().take())
                            else {
                                break done;
                            };
                            done.push(prepare_one(job, None, service, cancel, false));
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .flatten()
                .collect()
        });
        for result in completed {
            // Failures surface again, named, when the layer draws.
            let _ = self.adopt_prepared(result);
        }
    }

    /// Whether `v`'s selected frame of an open source is in the decoded
    /// cache.
    fn selected_frame_decoded(
        &self,
        src: &MediaSource,
        v: &PlannedVideoDraw,
        purpose: DecodePurpose,
    ) -> bool {
        let Some(video) = src.probe.video.as_ref() else {
            return false;
        };
        let none = Interpretation::default();
        let reading = resolve_video(video, v.interpret.as_ref().unwrap_or(&none));
        let timing = Timing::new(src, &reading, v.composition);
        let ticks = (v.seconds * pm_time::TICKS_PER_SECOND as f64).round() as i64;
        timing.pick(src, ticks).is_some_and(|pick| {
            self.service.cache().contains(&pm_media::cache::FrameKey {
                source: src.id,
                sample: src.index.frames[pick.frame].sample,
                purpose,
            })
        })
    }

    fn adopt_prepared(&mut self, result: Completed) -> Result<bool, MediaFailure> {
        if let Some(background) = &mut self.background {
            background.pending.remove(&result.key);
        }
        let valid = stamp(&result.key.path) == Some(result.stamp);
        if let Some(src) = result.source {
            let current_id = self.sources.get(&result.key.path).map(|(_, s)| s.id);
            if valid
                && self.sources.get(&result.key.path).map(|(seen, _)| *seen) != Some(result.stamp)
            {
                if let Some((_, old)) = self.sources.remove(&result.key.path) {
                    self.viewer.release(Some(old.id));
                    self.source_viewer.release(Some(old.id));
                    self.service.release(None, Some(old.id));
                    self.frames.retain(|key, _| key.path != result.key.path);
                    self.recount();
                }
                self.sources
                    .insert(result.key.path.clone(), (result.stamp, src));
            } else if current_id != Some(src.id) {
                self.service.release(None, Some(src.id));
            }
        }
        if valid { result.prepared } else { Ok(false) }
    }

    pub(super) fn drain_prepared(&mut self) {
        while let Some(result) = self
            .background
            .as_ref()
            .and_then(|background| background.results.try_recv().ok())
        {
            let _ = self.adopt_prepared(result);
        }
    }

    /// Explicit synchronization for headless benchmarks and tests. The UI
    /// presenter never waits here; an unready source takes the normal path.
    pub(crate) fn wait_for_preparation(&mut self) -> Vec<MediaFailure> {
        let mut failures = Vec::new();
        while self
            .background
            .as_ref()
            .is_some_and(|background| !background.pending.is_empty())
        {
            match self.background.as_ref().expect("worker").results.recv() {
                Ok(result) => {
                    if let Err(error) = self.adopt_prepared(result) {
                        failures.push(error);
                    }
                }
                Err(_) => break,
            }
        }
        failures
    }

    /// Queue source probe/index without blocking the presenter. Paused and
    /// export preparation also warm the selected picture and decoder.
    /// Returns true for a queued job; full queues defer to render time.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_video(
        &mut self,
        path: &Path,
        instance: u64,
        seconds: f64,
        export: bool,
        read_ahead: bool,
        interpret: Option<&Interpretation>,
        composition: pm_time::Rate,
    ) -> Result<bool, MediaFailure> {
        self.source_seen
            .insert(path.to_path_buf(), std::time::Instant::now());
        self.drain_prepared();
        let current = stamp(path)
            .ok_or_else(|| MediaFailure::Failed(format!("{} is offline", path.display())))?;
        // A playing stream needs its decoder references and near frames.
        // Opening a future clip's decoder beside it can evict that working
        // set even though the future clip is not visible yet. Prepare its
        // probe/index now; the display worker opens its decoder at the cut.
        // Paused startup and export still prepare the exact selected frame.
        let decode = export || !read_ahead;
        if !decode
            && self
                .sources
                .get(path)
                .is_some_and(|(seen, _)| *seen == current)
        {
            return Ok(false);
        }
        // The display worker already decodes ahead for a hot stream. A
        // preparation job uses the same pooled decoder: seeking it farther
        // ahead forces playback back to the GOP start and evicts the frames
        // playback needs from a small cache. Only cold streams need warming.
        if !export
            && self
                .video_seen
                .get(&(path.to_path_buf(), instance))
                .is_some_and(|seen| self.frame_epoch.wrapping_sub(*seen) <= 1)
            && self
                .sources
                .get(path)
                .is_some_and(|(seen, _)| *seen == current)
        {
            return Ok(false);
        }
        if self
            .background
            .as_ref()
            .and_then(|background| background.worker.as_ref())
            .is_some_and(JoinHandle::is_finished)
        {
            self.background = None;
        }
        if self.background.is_none() {
            self.background = BackgroundPrepare::new(self.service.clone());
        }
        let Some(background) = &mut self.background else {
            // Thread creation failed; rendering still has its normal path.
            return Ok(false);
        };
        // Probe-only work is shared by every instance and every time of
        // the same file revision. Exact preparation retains its frame key.
        let key = Key {
            path: path.to_path_buf(),
            instance: if decode { instance } else { 0 },
            export,
            decode,
            stamp: current,
            settings: if decode {
                format!("{interpret:?}|{composition:?}|{seconds:?}")
            } else {
                String::new()
            },
        };
        if background.pending.contains(&key) || background.pending.len() >= MAX_PENDING {
            return Ok(false);
        }
        let existing = self.sources.get(path).and_then(|(seen, source)| {
            if *seen == current {
                Some(source.clone())
            } else {
                None
            }
        });
        let job = Job {
            key: key.clone(),
            stamp: current,
            existing,
            seconds,
            interpret: interpret.cloned(),
            composition,
        };
        match background
            .sender
            .as_ref()
            .expect("worker sender")
            .try_send(job)
        {
            Ok(()) => {
                background.pending.insert(key);
                Ok(true)
            }
            Err(TrySendError::Full(_)) => Ok(false),
            Err(TrySendError::Disconnected(_)) => Err(MediaFailure::Failed(
                "media preparation worker stopped".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playing_preparation_opens_the_source_without_a_competing_decoder() {
        let gpu = pm_gpu::Gpu::new("playing-source-preparation").unwrap();
        let mut media = MediaCache::new(&gpu.device);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/vp9-opus.webm");
        assert!(
            media
                .prepare_video(&path, 7, 0., false, true, None, pm_time::Rate::FPS_30)
                .unwrap()
        );
        assert!(
            !media
                .prepare_video(&path, 8, 1., false, true, None, pm_time::Rate::FPS_30)
                .unwrap(),
            "probe-only lookahead shares pending work across instances and times"
        );
        assert!(media.wait_for_preparation().is_empty());
        assert!(media.sources.contains_key(&path), "the cold index is ready");
        let usage = media.service.usage();
        assert_eq!(usage.sessions, 0, "a future clip must not compete: {usage:?}");
        assert_eq!(usage.frame_cache + usage.decoders, 0);
        assert!(
            !media
                .prepare_video(&path, 7, 1., false, true, None, pm_time::Rate::FPS_30)
                .unwrap(),
            "the prepared index needs no repeated background job"
        );
        // Paused startup still prepares the selected picture and decoder.
        assert!(
            media
                .prepare_video(&path, 7, 0., false, false, None, pm_time::Rate::FPS_30)
                .unwrap()
        );
        assert!(media.wait_for_preparation().is_empty());
        assert_eq!(media.service.usage().sessions, 1);
        assert!(media.service.usage().frame_cache > 0);
        // Export remains independent even when its caller reads ahead.
        assert!(
            media
                .prepare_video(&path, 7, 0., true, true, None, pm_time::Rate::FPS_30)
                .unwrap()
        );
        assert!(media.wait_for_preparation().is_empty());
        assert_eq!(media.service.usage().sessions, 2);
    }

    #[test]
    fn active_video_preparation_leaves_the_display_decoder_alone() {
        let gpu = pm_gpu::Gpu::new("active-video-preparation").unwrap();
        let mut media = MediaCache::new(&gpu.device);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/vp9-opus.webm");
        media.source(&path).unwrap();
        media.video_seen.insert((path.clone(), 7), media.frame_epoch);
        assert!(
            !media
                .prepare_video(&path, 7, 1., false, false, None, pm_time::Rate::FPS_30)
                .unwrap()
        );
        assert!(
            media.background.is_none(),
            "a hot stream needs no preparation worker"
        );
        // Another instance of the same file is still a cold stream.
        assert!(
            media
                .prepare_video(&path, 8, 1., false, false, None, pm_time::Rate::FPS_30)
                .unwrap()
        );
        assert!(media.wait_for_preparation().is_empty());
        media.frame_epoch += 2;
        assert!(
            media
                .prepare_video(&path, 7, 1., false, false, None, pm_time::Rate::FPS_30)
                .unwrap()
        );
        assert!(media.wait_for_preparation().is_empty());
        // Export's explicit preparation remains independent of display.
        media.video_seen.insert((path.clone(), 7), media.frame_epoch);
        assert!(
            media
                .prepare_video(&path, 7, 1., true, false, None, pm_time::Rate::FPS_30)
                .unwrap()
        );
        assert!(media.wait_for_preparation().is_empty());
    }
}
