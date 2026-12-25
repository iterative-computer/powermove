//! Renders other people in a project asked this account for, made on this
//! Mac: each is a row of Background Tasks, gives way while the person works,
//! and goes on after a quit.
use pm_cloud_client::{
    Cloud, Error, FileError, Problem,
    person::Person,
    shared::render::Renderer,
    transfer::Transfer,
    wire::{
        Uuid,
        people::Project,
        renders::{RenderDetail, RenderFailure, RenderRequest, RenderState},
    },
};
use gpui::{App, AppContext as _, Global};
use pm_compat_runner::shared_mac::roomy;
use pm_promedia::tasks::{BackgroundTasks, ProgressUnit, TaskFailureCode, TaskFailure, TaskKind, TaskSpec, TaskState, Ticket};
use pm_protocol::{common::TICKS_PER_SECOND, priority::ExportSettings};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

/// How often whoever asked is told how far it is.
const TELL: Duration = Duration::from_secs(15);
/// How long one that lost the cloud waits before it goes on.
const AGAIN: Duration = Duration::from_secs(60);

/// By the request's id.
#[derive(Default)]
struct Going(BTreeMap<String, Transfer>);
impl Global for Going {}
/// What a quit leaves of one said yes to: `<profile>/renders/<id>.json`.
#[derive(Serialize, Deserialize)]
struct Left {
    account: String,
    project: Uuid,
    id: Uuid,
}
fn left(profile: &Path, id: &Uuid) -> PathBuf {
    profile.join("renders").join(format!("{id}.json"))
}

pub fn init(cx: &mut App) {
    cx.set_global(Going::default());
    crate::cloud::on_change(cx, |_, cx| {
        // Signed out, or someone else: those of whoever it was wait for them.
        for transfer in std::mem::take(&mut cx.global_mut::<Going>().0).into_values() {
            transfer.cancel();
        }
        resume(cx);
    });
    resume(cx);
}
/// Goes on with what the account said yes to before.
fn resume(cx: &mut App) {
    let account = crate::cloud::shared_account(cx).map(|account| account.id);
    let (Some(account), Some(profile)) = (account, crate::cloud::profile(cx)) else {
        return;
    };
    let files = fs::read_dir(profile.join("renders")).into_iter().flatten().flatten();
    let all: Vec<Left> = (files.filter(|file| file.path().extension().is_some_and(|end| end == "json")))
        .filter_map(|file| serde_json::from_slice(&fs::read(file.path()).ok()?).ok())
        .filter(|left: &Left| left.account == account)
        .collect();
    for one in all {
        resume_one(profile.clone(), one, cx);
    }
}
fn resume_one(profile: PathBuf, one: Left, cx: &mut App) {
    let read = {
        let (project, id) = (one.project.clone(), one.id.clone());
        move |cloud: &Cloud| Ok((cloud.render(&project, &id)?.request, cloud.project(&project)?))
    };
    super::run(cx, read, move |answer, cx| match answer {
        Ok((request, project)) if request.state == RenderState::Accepted => {
            go(profile, project, request, cx);
        }
        // Whoever asked waits for it, so it isn't left for the next launch.
        Err(error) if error.passes() => {
            cx.spawn(async move |cx| {
                cx.background_executor().timer(AGAIN).await;
                cx.update(|cx| {
                    let account = crate::cloud::shared_account(cx).map(|account| account.id);
                    if account.as_ref() == Some(&one.account) {
                        resume_one(profile, one, cx);
                    }
                });
            })
            .detach();
        }
        // Goes on when they are signed in again.
        Err(Error::SignedOut) => {}
        // Over, or no longer this account's to make.
        _ => forget(&profile, &one.id),
    });
}
fn forget(profile: &Path, id: &Uuid) {
    let _ = fs::remove_file(left(profile, id));
    let _ = fs::remove_dir_all(profile.join("renders").join(id.as_str()));
}

/// Says yes to the render of `project` that was `shown`, which the person
/// signs, and makes it. `accepted` hears whether the cloud took the yes.
pub fn accept(
    profile: PathBuf,
    project: Project,
    shown: RenderDetail,
    cx: &mut App,
    accepted: impl FnOnce(Result<(), Error>, &mut App) + 'static,
) {
    let Some(account) = crate::cloud::shared_account(cx) else {
        return accepted(Err(Error::SignedOut), cx);
    };
    let keys = crate::sharing::keys(&profile, &account.id, cx);
    let (at, of) = (profile.clone(), project.clone());
    let yes = move |cloud: &Cloud| {
        let person = Person { cloud, account: &account.id, keys: &keys };
        let renderer = Renderer { cloud, profile: &at, transfer: &Transfer::default(), project: &of };
        let request = renderer.accept(&person, &shown)?;
        let left = Left { account: account.id.clone(), project: of.id.clone(), id: request.id.clone() };
        let file = self::left(&at, &request.id);
        let written = fs::create_dir_all(at.join("renders"))
            .and_then(|()| fs::write(file, serde_json::to_vec(&left)?));
        if let Err(error) = written {
            // It is made all the same, though not after a quit.
            eprintln!("[cloud] a render can't be written down: {error}");
        }
        Ok(request)
    };
    super::run(cx, yes, move |answer, cx| {
        let answer = answer.map(|request| go(profile, project, request, cx));
        accepted(answer, cx)
    });
}

/// Whether the person plays, scrubs, drags or exports now.
fn at_work(cx: &App) -> bool {
    crate::library_sync::at_work(cx)
        || crate::entry::editors(cx).iter().any(|editor| editor.read(cx).builtins.scrubbing)
}
fn go(profile: PathBuf, project: Project, request: RenderRequest, cx: &mut App) {
    let id = request.id.to_string();
    let Some(cloud) = super::cloud(cx).filter(|_| !cx.global::<Going>().0.contains_key(&id)) else {
        return;
    };
    let busy = Arc::new(AtomicBool::new(at_work(cx)));
    let transfer = Transfer::new(busy.clone());
    let Some(row) = Row::start(&project.name, &request, transfer.clone()) else {
        return;
    };
    cx.global_mut::<Going>().0.insert(id.clone(), transfer.clone());
    let seen = Arc::downgrade(&busy);
    cx.spawn(async move |cx| {
        while let Some(busy) = seen.upgrade() {
            cx.update(|cx| busy.store(at_work(cx), Ordering::Relaxed));
            drop(busy);
            cx.background_executor().timer(Duration::from_millis(100)).await;
        }
    })
    .detach();
    let work = move || {
        let renderer =
            Renderer { cloud: &cloud, profile: &profile, transfer: &transfer, project: &project };
        let ended = row.follow(&renderer, &request, |drawn| loop {
            match crate::render_request::deliver(&renderer, &request, drawn, &busy) {
                Err(error) if error.passes() => rest(&transfer, AGAIN)?,
                ended => return ended.map(drop),
            }
        });
        let stopped = row.stopped();
        if stopped {
            let told = cloud.fail_render(&project.id, &request.id, RenderFailure::Stopped, &[]);
            if let Err(error) = told {
                eprintln!("[cloud] nobody was told a render was stopped: {error}");
            }
        }
        let goes_on = || {
            let now = cloud.render(&project.id, &request.id);
            now.map_or_else(|_| true, |now| now.request.state == RenderState::Accepted)
        };
        // Signed out during it: it goes on when they are back.
        if stopped || !matches!(ended, Err(Error::Stopped)) || !goes_on() {
            forget(&profile, &request.id);
        }
        row.end(ended);
    };
    let work = cx.background_spawn(async move {
        if let Err(error) = roomy(work) {
            eprintln!("[cloud] a render didn't start: {error}");
        }
    });
    cx.spawn(async move |cx| {
        work.await;
        cx.update(|cx| {
            cx.global_mut::<Going>().0.remove(&id);
            super::refresh(cx);
        });
    })
    .detach();
}
fn rest(transfer: &Transfer, most: Duration) -> Result<(), Error> {
    let since = Instant::now();
    while since.elapsed() < most {
        if transfer.cancelled() {
            return Err(Error::Stopped);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(())
}

/// One in Background Tasks.
struct Row {
    tasks: Arc<std::sync::Mutex<BackgroundTasks>>,
    ticket: Ticket,
    frames: u64,
    transfer: Transfer,
}
fn frames(settings: &ExportSettings) -> u64 {
    let ticks = (settings.range.end.get() - settings.range.start.get()).max(0) as f64;
    let rate = f64::from(settings.frame_rate.num) / f64::from(settings.frame_rate.den.max(1));
    ((ticks / TICKS_PER_SECOND as f64 * rate).round() as u64).max(1)
}
impl Row {
    fn start(project: &str, request: &RenderRequest, transfer: Transfer) -> Option<Self> {
        let tasks = crate::export_coordinator::tasks();
        let frames = frames(&request.settings);
        let name = request.from.as_ref().map_or("Someone", |who| who.name.as_str());
        let ticket = {
            let mut tasks = tasks.lock().unwrap();
            let spec = TaskSpec {
                title: format!("{project} for {name}"),
                kind: TaskKind::Render,
                unit: ProgressUnit::Frames,
                // `start_next` then starts this one, whatever else waits.
                priority: i32::MAX,
                total: frames,
            };
            let project = request.project_id.to_string();
            let id = tasks.enqueue(project.clone(), project, spec).ok()?;
            tasks.start_next().filter(|ticket| ticket.id == id)?
        };
        Some(Self { tasks, ticket, frames, transfer })
    }
    /// Shows how much `work` has drawn, and tells whoever asked. Stop in the
    /// list, or the end of what was asked for, ends it.
    fn follow(
        &self,
        renderer: &Renderer<'_>,
        request: &RenderRequest,
        work: impl FnOnce(&AtomicU32) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (drawn, over) = (AtomicU32::new(0), AtomicBool::new(false));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let (mut told, mut said) = (Instant::now(), 0);
                while !over.load(Ordering::Acquire) && !self.transfer.cancelled() {
                    std::thread::sleep(Duration::from_millis(250));
                    let now = drawn.load(Ordering::Relaxed);
                    let shown = self.frames * u64::from(now.min(1000)) / 1000;
                    let mut tasks = self.tasks.lock().unwrap();
                    let _ = tasks.progress(self.ticket, shown, self.frames);
                    drop(tasks);
                    if self.stopped() {
                        self.transfer.cancel();
                    }
                    if now != said && told.elapsed() > TELL {
                        (told, said) = (Instant::now(), now);
                        let project = &renderer.project.id;
                        match renderer.cloud.render_progress(project, &request.id, now) {
                            // They no longer want it, or it isn't theirs to ask.
                            Err(Error::Refused(why)) if why.status < 429 => self.transfer.cancel(),
                            _ => {}
                        }
                    }
                }
            });
            let ended = work(&drawn);
            over.store(true, Ordering::Release);
            ended
        })
    }
    /// The person pressed Cancel in the list.
    fn stopped(&self) -> bool {
        matches!(
            self.tasks.lock().unwrap().worker_state(self.ticket),
            Ok(TaskState::CancelRequested | TaskState::PauseRequested)
        )
    }
    fn end(self, ended: Result<(), Error>) {
        let mut tasks = self.tasks.lock().unwrap();
        let _ = match ended {
            Err(Error::Stopped) => {
                let _ = tasks.cancel(self.ticket.id);
                tasks.settle_control(self.ticket)
            }
            ended => tasks.finish(self.ticket, ended.map_err(|why| TaskFailure {
                code: match why {
                    Error::File(FileError { problem: Problem::Disk, .. }) => TaskFailureCode::DiskFull,
                    _ => TaskFailureCode::Unknown,
                },
                diagnostic: why.to_string(),
            })),
        };
    }
}
