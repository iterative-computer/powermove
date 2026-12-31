//! Resumable exports belong to a native document owner, not a requesting run.
//! Waiting is on workers, after releasing any host's lock.
use crate::{Error, ExportChild, Result, VideoExportRequest};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
#[derive(Clone, Debug)]
pub struct Progress {
    pub frames: u64,
    pub total: Option<u64>,
    pub encoder: Option<String>,
    pub seconds: f64,
}
struct Job {
    project: String,
    document: u64,
    child: Arc<dyn ExportChild>,
    cancel: Arc<AtomicBool>,
    background: bool,
    started: Instant,
    result: Mutex<Option<Result<Value>>>,
    done: Condvar,
    reported: AtomicBool,
    /// In line behind the exports started before it.
    waiting: AtomicBool,
    /// The place in that line.
    order: u64,
    /// What the file is, for a list of exports.
    about: Value,
}
impl Job {
    fn new(request: Option<&VideoExportRequest>, project: &str, document: u64, child: Arc<dyn ExportChild>, order: u64) -> Self {
        Self {
            project: project.into(),
            document,
            child,
            cancel: request.map(|r| r.cancel.clone()).unwrap_or_default(),
            background: true,
            started: Instant::now(),
            result: Mutex::new(None),
            done: Condvar::new(),
            reported: AtomicBool::new(false),
            waiting: AtomicBool::new(false),
            order,
            about: request.map_or(json!({}), |r| {
                json!({
                    "name": r.options.name.clone().or_else(|| r.snapshot.project["name"].as_str().map(str::to_owned)),
                    "format": r.options.format,
                    "by": r.by,
                })
            }),
        }
    }
    fn running(&self) -> bool {
        self.result.lock().is_ok_and(|r| r.is_none())
    }
}
pub struct ExportJobs {
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    pub wait: Duration,
    pub limit: Duration,
}
impl Default for ExportJobs {
    fn default() -> Self {
        Self {
            jobs: Mutex::new(HashMap::new()),
            wait: Duration::from_secs(20 * 60),
            limit: Duration::from_secs(12 * 60 * 60),
        }
    }
}
pub struct Pending {
    pub id: String,
    job: Arc<Job>,
    wait: Duration,
    limit: Duration,
}
impl ExportJobs {
    pub fn with_limits(wait: Duration, limit: Duration) -> Self {
        Self {
            wait,
            limit,
            ..Default::default()
        }
    }

    pub fn prepare(
        &self,
        request: VideoExportRequest,
        child: Arc<dyn ExportChild>,
        background: bool,
        checkpoint: impl FnOnce() -> Result<()>,
    ) -> Result<Pending> {
        self.submit(request, child, background, false, checkpoint)
    }

    /// As [`Self::prepare`], but while other exports run this one waits in line
    /// for them instead of being refused: what it renders is already fixed.
    pub fn enqueue(&self, request: VideoExportRequest, child: Arc<dyn ExportChild>) -> Result<Pending> {
        self.submit(request, child, true, true, || Ok(()))
    }

    /// An export that is already written (captions, a project file), listed
    /// and read like the others.
    pub fn settled(&self, project: &str, document: u64, child: Arc<dyn ExportChild>, about: Value, result: Value) -> Result<Pending> {
        let mut jobs = self.held()?;
        let mut job = Job::new(None, project, document, child, next_order(&jobs));
        job.about = about;
        job.result = Mutex::new(Some(Ok(result)));
        Ok(self.keep(&mut jobs, Arc::new(job)))
    }

    /// The exports of `project`, oldest first, each as [`Pending::status`]
    /// gives it with its name, format and who asked.
    pub fn list(&self, project: &str) -> Result<Vec<Value>> {
        let mut rows: Vec<Pending> = self
            .held()?
            .iter()
            .filter(|(_, job)| job.project == project)
            .map(|(id, job)| self.pending(id, job))
            .collect();
        rows.sort_by_key(|p| p.job.order);
        rows.iter().map(Pending::described).collect()
    }

    /// Any export by its id.
    pub fn get(&self, id: &str) -> Result<Pending> {
        let jobs = self.held()?;
        jobs.get(id).map(|job| self.pending(id, job)).ok_or_else(unknown)
    }

    fn held(&self) -> Result<std::sync::MutexGuard<'_, HashMap<String, Arc<Job>>>> {
        self.jobs
            .lock()
            .map_err(|_| Error::unavailable("native export job coordinator"))
    }

    fn pending(&self, id: &str, job: &Arc<Job>) -> Pending {
        Pending { id: id.into(), job: job.clone(), wait: self.wait, limit: self.limit }
    }

    /// Keeps `job`, and recent terminal results for repeated status polls.
    fn keep(&self, jobs: &mut HashMap<String, Arc<Job>>, job: Arc<Job>) -> Pending {
        if jobs.len() >= 64
            && let Some(id) = jobs
                .iter()
                .filter(|(_, job)| !job.running())
                .min_by_key(|(_, job)| job.order)
                .map(|(id, _)| id.clone())
        {
            jobs.remove(&id);
        }
        let id = pm_kernel::new_id("export");
        jobs.insert(id.clone(), job.clone());
        self.pending(&id, &job)
    }

    fn submit(
        &self,
        request: VideoExportRequest,
        child: Arc<dyn ExportChild>,
        background: bool,
        line: bool,
        checkpoint: impl FnOnce() -> Result<()>,
    ) -> Result<Pending> {
        let mut jobs = self.held()?;
        if !line && let Some((id, _)) = jobs.iter().find(|(_, j)| j.running()) {
            return Err(Error::invalid(format!(
                "An export is already running. Call export_video with {{\"jobId\":\"{id}\"}} to wait for it."
            )));
        }
        checkpoint()?;
        let mut job = Job::new(
            Some(&request),
            &request.snapshot.project_id,
            request.snapshot.document_id,
            child.clone(),
            next_order(&jobs),
        );
        job.background = background;
        // Those ahead of it: later ones wait for this one.
        let ahead: Vec<Arc<Job>> = jobs.values().filter(|j| j.running()).cloned().collect();
        job.waiting = AtomicBool::new(!ahead.is_empty());
        let job = Arc::new(job);
        let worker = job.clone();
        std::thread::Builder::new()
            .name("pm-mcp-export".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    for earlier in &ahead {
                        while earlier.running() {
                            if request.cancel.load(Ordering::Acquire) {
                                return Err(Error {
                                    code: "export_cancelled".into(),
                                    message: "Export cancelled.".into(),
                                    backing: None,
                                });
                            }
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    }
                    worker.waiting.store(false, Ordering::Release);
                    crate::run_video(child.as_ref(), &request)
                }))
                .unwrap_or_else(|_| {
                    Err(Error::unavailable(
                        "native export worker stopped before reporting its outcome",
                    ))
                });
                if let Ok(mut state) = worker.result.lock() {
                    *state = Some(result);
                    worker.done.notify_all();
                }
            })?;
        Ok(self.keep(&mut jobs, job))
    }

    pub fn find(&self, project: &str, document: u64, id: &str, legacy: bool) -> Result<Pending> {
        let job = self
            .jobs
            .lock()
            .map_err(|_| Error::unavailable("native export job coordinator"))?
            .get(id)
            .filter(|job| !legacy || !job.reported.load(Ordering::SeqCst))
            .cloned()
            .ok_or_else(unknown)?;
        if job.project != project {
            return Err(Error::invalid(
                "This export job belongs to another project. Ask for it from a session in that project.",
            ));
        }
        if job.document != document {
            return Err(unknown());
        }
        Ok(Pending {
            id: id.into(),
            job,
            wait: self.wait,
            limit: self.limit,
        })
    }

    pub fn consume(&self, id: &str) -> Result<bool> {
        let mut jobs = self
            .jobs
            .lock()
            .map_err(|_| Error::unavailable("native export job coordinator"))?;
        let Some(job) = jobs.get(id) else {
            return Ok(false);
        };
        let first = !job.reported.swap(true, Ordering::SeqCst);
        let complete = job
            .result
            .lock()
            .map_err(|_| Error::unavailable("native export result"))?
            .is_some();
        if complete && !job.background {
            jobs.remove(id);
        }
        Ok(first)
    }
    pub fn has_running(&self) -> bool {
        self.jobs.lock().is_ok_and(|jobs| {
            jobs.values()
                .any(|job| job.result.lock().is_ok_and(|r| r.is_none()))
        })
    }
    /// Why exports ended without a file, for a host whose client left.
    pub fn failures(&self) -> Vec<String> {
        self.jobs.lock().map_or_else(|_| vec![], |jobs| {
            jobs.values()
                .filter_map(|job| match &*job.result.lock().ok()? {
                    Some(Err(error)) => Some(error.message.clone()),
                    _ => None,
                })
                .collect()
        })
    }
    /// Cancels every export that hasn't finished.
    pub fn cancel_running(&self) {
        if let Ok(jobs) = self.jobs.lock() {
            for job in jobs.values().filter(|job| job.running()) {
                job.cancel.store(true, Ordering::Release);
            }
        }
    }
    /// Worker-only drain. A deadline refusal never claims that a child stopped.
    pub fn drain(&self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        let jobs = self
            .jobs
            .lock()
            .map_err(|_| Error::unavailable("native export coordinator"))?
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for job in jobs {
            let state = job
                .result
                .lock()
                .map_err(|_| Error::unavailable("native export result"))?;
            let (state, _) = job
                .done
                .wait_timeout_while(
                    state,
                    deadline.saturating_duration_since(Instant::now()),
                    |r| r.is_none(),
                )
                .map_err(|_| Error::unavailable("native export result"))?;
            if state.is_none() {
                return Err(Error::unavailable(
                    "native export worker is still running; outcome unknown",
                ));
            }
        }
        Ok(())
    }
}
impl Pending {
    pub fn submitted(&self) -> Value {
        json!({"status":"running","jobId":self.id})
    }

    pub fn status(&self) -> Result<Value> {
        self.poll(false)
    }

    pub fn cancel(&self) -> Result<Value> {
        self.poll(true)
    }

    /// [`Self::status`] with the export's name, format and who asked.
    pub fn described(&self) -> Result<Value> {
        let mut value = self.status()?;
        for (key, about) in self.job.about.as_object().into_iter().flatten() {
            value[key] = about.clone();
        }
        Ok(value)
    }

    fn poll(&self, cancel: bool) -> Result<Value> {
        let state = self
            .job
            .result
            .lock()
            .map_err(|_| Error::unavailable("native export result"))?;
        if let Some(result) = state.as_ref() {
            return Ok(match result {
                Ok(delivery) => {
                    let mut value = delivery.clone();
                    value["jobId"] = json!(self.id);
                    value["status"] = json!("done");
                    value
                }
                Err(error) => {
                    let status = if error.code == "export_cancelled" {
                        "cancelled"
                    } else {
                        "failed"
                    };
                    json!({"jobId":self.id,"status":status,"error":{"code":error.code,"message":error.message}})
                }
            });
        }
        if cancel {
            self.job.cancel.store(true, Ordering::Release);
        }
        drop(state);
        let mut value = self.submitted();
        let waiting = self.job.waiting.load(Ordering::Acquire);
        if self.job.cancel.load(Ordering::Acquire) {
            value["status"] = json!("cancelling");
        } else if waiting {
            value["status"] = json!("queued");
        }
        if !cancel && !waiting {
            self.add_progress(&mut value);
        }
        Ok(value)
    }

    pub fn wait(&self) -> Result<(Value, bool)> {
        self.wait_for(self.wait, || false)
    }

    /// Waits up to `timeout` (and never past the job's overall limit), polling
    /// `stop` every 50 ms. When `stop()` returns true, cancels the export job
    /// immediately so a stopped or timed-out script never leaves an orphan
    /// 20-minute export wait.
    pub fn wait_for(
        &self,
        timeout: Duration,
        mut stop: impl FnMut() -> bool,
    ) -> Result<(Value, bool)> {
        let wait_deadline = Instant::now() + timeout;
        let mut state = self
            .job
            .result
            .lock()
            .map_err(|_| Error::unavailable("native export result"))?;
        loop {
            if let Some(result) = state.as_ref() {
                return result.clone().map(|v| (v, true));
            }
            if stop() {
                self.job.cancel.store(true, Ordering::Release);
                return Err(Error::invalid(
                    "The script stopped or timed out while waiting for export_video; the export was cancelled.",
                ));
            }
            let now = Instant::now();
            let overall_left = self.limit.saturating_sub(self.job.started.elapsed());
            if overall_left.is_zero() {
                return Err(Error::invalid(
                    "Powermove timed out while running __mcp_export_video. Inspect get_workspace_state or capture_panel before retrying; an edit may already have completed.",
                ));
            }
            let wait_left = wait_deadline.saturating_duration_since(now);
            if wait_left.is_zero() {
                break;
            }
            let slice = wait_left.min(overall_left).min(Duration::from_millis(50));
            let (next, _) = self
                .job
                .done
                .wait_timeout_while(state, slice, |s| s.is_none())
                .map_err(|_| Error::unavailable("native export result"))?;
            state = next;
        }
        // Progress is an external host callback. It must not prevent the worker
        // from publishing completion or another caller from draining the job.
        drop(state);
        let mut value = json!({"status":"running","jobId":self.id,"next":format!("The export continues in Powermove. Call export_video with {{\"jobId\":\"{}\"}} to keep waiting for its file.",self.id)});
        self.add_progress(&mut value);
        Ok((value, false))
    }

    fn add_progress(&self, value: &mut Value) {
        if let Some(progress) = self.job.child.video_progress(self.job.document) {
            let mut fields = json!({"frames":progress.frames});
            if let Some(total) = progress.total.filter(|n| *n > 0) {
                fields["totalFrames"] = json!(total);
                let done = progress.frames as f64 / total as f64;
                if done > 0.0 && done < 1.0 && progress.seconds.is_finite() {
                    fields["secondsRemaining"] =
                        json!((progress.seconds * (1.0 - done) / done).round() as i64);
                }
            }
            if let Some(encoder) = progress.encoder.filter(|s| !s.is_empty()) {
                fields["encoder"] = json!(encoder)
            }
            value["progress"] = fields;
        }
    }
}
fn next_order(jobs: &HashMap<String, Arc<Job>>) -> u64 {
    jobs.values().map(|job| job.order + 1).max().unwrap_or(0)
}
fn unknown() -> Error {
    Error::invalid("Unknown export job. A finished job is reported once; check the export folder.")
}
