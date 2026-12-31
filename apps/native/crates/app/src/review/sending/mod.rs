//! Sends the edit as it is to a client: draws it once, on this Mac, and brings
//! it to their link. It is a job of the render queue, and goes on where it was
//! after a quit or without the cloud. Cancelled, it was never sent.
mod film;
mod pictures;
pub(crate) mod sheet;

use super::links;
use crate::{
    export_coordinator::{Frozen, draw, tasks},
    raster_overrides::JobOverrides,
    render_queue::{Left, ToClient, Store, store},
    session::Controller,
};
use gpui::{App, AppContext as _, AsyncApp, ClipboardItem, Context, Entity, Global, Window};
use pm_cloud_client::{
    Cloud, Error,
    review::{Finished, send_video},
    transfer::Transfer,
    wire::{Uuid, reviews::{Film, NewReview, NewVideo, Review}},
};
use pm_compat_runner::shared_mac::roomy;
use pm_engine_service::jobs::Activity;
use pm_kernel::Published;
use pm_promedia::tasks::{BackgroundTasks, ProgressUnit, TaskKind, TaskSpec, TaskState, Ticket};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError, atomic::{AtomicBool, AtomicU32, Ordering}},
    time::Duration,
};

/// How long one that lost the cloud waits before it goes on.
const AGAIN: Duration = Duration::from_secs(60);
const LOOK: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Waits,
    /// How much is drawn, 0 to 1.
    Draws(f32),
    Sends { sent: u64, of: u64 },
    /// The cloud looks at the file.
    Checks,
    /// Why it stopped. It can be tried again.
    Stopped(String),
}
/// A video on its way.
#[derive(Clone, Debug, PartialEq)]
pub struct Sending {
    pub review: Uuid,
    pub video: Uuid,
    pub number: u32,
    pub client: String,
    pub stage: Stage,
}
/// Those of the project whose own id is `document`, oldest first.
pub fn under_way(document: &str, cx: &App) -> Vec<Sending> {
    let Some(going) = cx.try_global::<Going>() else { return vec![] };
    let stopped = going.stopped.iter().map(|(id, send)| (*id, send.clone(), Stage::Stopped(send.stopped.clone().unwrap_or_default())));
    let runs = going.all.iter().filter(|(_, run)| !run.job.withdrawn.load(Ordering::Relaxed));
    let mut all: Vec<_> = runs.map(|(id, run)| (*id, run.job.send(), run.job.stage())).chain(stopped).collect();
    all.sort_by_key(|(id, ..)| *id);
    let mine = all.into_iter().filter(|(_, send, _)| send.document == document);
    let sending = |(_, send, stage): (u64, ToClient, Stage)| Sending {
        review: send.review,
        video: send.video,
        number: send.number,
        client: send.client,
        stage,
    };
    mine.map(sending).collect()
}
/// It isn't sent after all.
pub fn cancel(video: &Uuid, cx: &mut App) {
    act(video, "cancel", cx);
}
/// Tries one that stopped once more.
pub fn again(video: &Uuid, cx: &mut App) {
    act(video, "retry", cx);
}
fn act(video: &Uuid, what: &'static str, cx: &mut App) {
    let Some(going) = cx.try_global::<Going>() else { return };
    if let Some(run) = going.all.values().find(|run| run.job.send.video == *video) {
        if what == "cancel" {
            run.job.withdraw();
        }
        return;
    }
    let Some(id) = going.stopped.iter().find(|(_, send)| send.video == *video).map(|(id, _)| *id) else { return };
    let Some(queue) = queue(cx) else { return };
    let what = if what == "cancel" { "remove" } else { what };
    let done = queue.submit(move |queue| queue.action(id, what));
    cx.spawn(async move |cx| {
        let _ = done.recv().await;
        cx.update(resume);
    })
    .detach();
}
/// The export sheet, set to a review link: to `review`, or to choose.
pub fn open(controller: &mut Controller, review: Option<Uuid>, window: &mut Window, cx: &mut Context<Controller>) {
    // It sends the person's own edit, so that is what is looked at.
    super::flip::leave(controller, cx);
    controller.want_link(review);
    controller.show_builtin("export", window, cx);
}

/// What was asked of the cloud when Send was pressed: with this Mac's own ids,
/// so that asking again sends no second.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Order {
    review: Uuid,
    /// The link, when it is made with this video, and its workspace.
    make: Option<(Uuid, NewReview)>,
    video: NewVideo,
}
fn tell(cloud: &Cloud, order: &Order) -> Result<Review, Error> {
    if let Some((workspace, new)) = &order.make {
        cloud.make_review(workspace, new)?;
    }
    cloud.send_video(&order.review, &order.video)
}

/// Those on their way for whoever is signed in, by their place in the queue.
#[derive(Default)]
pub(super) struct Going {
    account: Option<String>,
    followed: bool,
    all: BTreeMap<u64, Run>,
    stopped: BTreeMap<u64, ToClient>,
}
impl Global for Going {}
struct Run {
    job: Job,
    /// Let go of when the account changed.
    waits: bool,
}
#[derive(Clone)]
struct Job {
    id: u64,
    send: ToClient,
    cloud: Cloud,
    queue: Store,
    transfer: Transfer,
    /// 0 until the cloud gave it one.
    number: Arc<AtomicU32>,
    stage: Arc<Mutex<Stage>>,
    withdrawn: Arc<AtomicBool>,
}
impl Job {
    fn send(&self) -> ToClient {
        ToClient { number: self.number.load(Ordering::Relaxed), ..self.send.clone() }
    }
    fn stage(&self) -> Stage {
        self.stage.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
    fn to(&self, stage: Stage) {
        *self.stage.lock().unwrap_or_else(PoisonError::into_inner) = stage;
    }
    /// How far it is, 0 to 1, for the queue's list, which has a Cancel too.
    /// Whether it goes on.
    fn moves(&self, share: f64, row: &Row) -> bool {
        let id = self.id;
        let cancelled = self.queue.submit(move |queue| {
            queue.progress(id, share);
            Ok(queue.cancelled(id))
        });
        if row.stopped() || cancelled.recv_blocking() == Ok(Ok(true)) {
            self.withdraw();
        }
        !self.transfer.cancelled()
    }
    fn withdraw(&self) {
        self.withdrawn.store(true, Ordering::Relaxed);
        self.transfer.cancel();
    }
}
fn queue(cx: &App) -> Option<Store> {
    crate::cloud::profile(cx).map(|profile| store(&profile))
}
fn account(cx: &App) -> Option<String> {
    crate::cloud::shared_account(cx).map(|account| account.id)
}

pub fn init(cx: &mut App) {
    cx.set_global(Going { account: account(cx), ..Going::default() });
    crate::cloud::on_change(cx, |_, cx| {
        let who = account(cx);
        let going = cx.global_mut::<Going>();
        if going.account == who {
            return;
        }
        going.account = who;
        going.stopped.clear();
        for run in going.all.values_mut() {
            run.job.transfer.cancel();
            run.waits = true;
        }
        resume(cx);
    });
    resume(cx);
}
/// Goes on with what the account sent and isn't there yet.
pub(crate) fn resume(cx: &mut App) {
    let (Some(account), Some(queue)) = (account(cx), queue(cx)) else { return };
    let sends = queue.submit(|queue| Ok(queue.sends()));
    cx.spawn(async move |cx| {
        let Ok(Ok(sends)) = sends.recv().await else { return };
        cx.update(|cx| {
            if cx.global::<Going>().account.as_ref() != Some(&account) {
                return;
            }
            cx.global_mut::<Going>().stopped.clear();
            for (id, send, left) in sends.into_iter().filter(|(_, send, _)| send.account == account) {
                go(id, send, left, cx);
            }
        });
    })
    .detach();
}
fn go(id: u64, send: ToClient, left: Left, cx: &mut App) {
    if left == Left::Stopped {
        cx.global_mut::<Going>().stopped.insert(id, send);
        return;
    }
    let (Some(cloud), Some(queue)) = (crate::collab::cloud(cx), queue(cx)) else { return };
    if cx.global::<Going>().all.contains_key(&id) {
        return;
    }
    let job = Job {
        id,
        number: Arc::new(AtomicU32::new(send.number)),
        send,
        cloud,
        queue,
        transfer: Transfer::new(crate::collab::renders::while_at_work(cx)),
        stage: Arc::new(Mutex::new(Stage::Waits)),
        withdrawn: Arc::new(AtomicBool::new(left == Left::Withdraw)),
    };
    cx.global_mut::<Going>().all.insert(id, Run { job: job.clone(), waits: false });
    follow(cx);
    cx.spawn(async move |cx| {
        let ended = match left {
            Left::Withdraw => withdraw(&job, cx).await.map(|()| None),
            _ => see_through(&job, left, cx).await.map(Some),
        };
        over(&job, left, ended, cx).await;
    })
    .detach();
}
/// Has the windows show how far they are, while there are any.
fn follow(cx: &mut App) {
    if std::mem::replace(&mut cx.global_mut::<Going>().followed, true) {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(LOOK).await;
            let more = cx.update(|cx| {
                for editor in crate::entry::editors(cx) {
                    editor.update(cx, |editor, cx| {
                        editor.sync_export_toolbar();
                        if editor.builtins.windows.contains_key("export") {
                            editor.publish_render_queue();
                        }
                        cx.notify();
                    });
                }
                let going = cx.global_mut::<Going>();
                going.followed = !going.all.is_empty();
                going.followed
            });
            if !more {
                return;
            }
        }
    })
    .detach();
}
/// What came of what was `left` of it.
async fn over(job: &Job, left: Left, ended: Result<Option<Review>, Error>, cx: &AsyncApp) {
    let id = job.id;
    let withdrawn = job.withdrawn.load(Ordering::Relaxed);
    let gone = matches!(&ended, Err(Error::Refused(why)) if why.status == 404);
    let why = ended.as_ref().err().map(sheet::refusal);
    let stopped = matches!(ended, Err(Error::Stopped | Error::SignedOut));
    let there = matches!(ended, Ok(Some(_))) && !withdrawn;
    let kept = job.queue.run(move |queue| match why {
        // Nobody is to have it: the cloud hears that next, or just did.
        _ if withdrawn && left != Left::Withdraw => queue.withdraw_send(id),
        None if withdrawn => queue.forget_send(id),
        None => queue.finish(id, "Done", String::new()),
        // The link is gone, and with it whoever it was for.
        Some(_) if gone => queue.forget_send(id),
        // It goes on when they are signed in again.
        Some(_) if stopped => {
            let undrawn = queue.sends().iter().any(|(one, _, left)| *one == id && *left == Left::Draw);
            if undrawn { queue.send_waits(id) } else { Ok(()) }
        }
        Some(why) => queue.send_stopped(id, why),
    }).await;
    if let Err(error) = kept {
        eprintln!("a client's video: {error}");
    }
    cx.update(|cx| {
        let run = cx.global_mut::<Going>().all.remove(&id);
        let waits = run.is_some_and(|run| run.waits);
        if let Ok(Some(review)) = ended {
            if there {
                ready(&job.send(), review.url.clone(), cx);
            }
            links::put(review, cx);
        } else if !withdrawn && !stopped {
            let name = job.send().called();
            let then = if gone { "Its link isn’t there any more." } else { "It can be tried again in Export › Queue." };
            say(&format!("{name} wasn’t sent"), then, cx);
        }
        // Whoever it waited for may be back, or it is still to be withdrawn.
        if waits || !stopped || withdrawn && left != Left::Withdraw {
            resume(cx);
        }
    });
}
/// The client sees it from now on.
fn ready(send: &ToClient, url: Option<String>, cx: &mut App) {
    let text = format!("V{} is ready for {}", send.number, send.client);
    let editors = crate::entry::editors(cx);
    let of = |editor: &&Entity<Controller>| editor.read(cx).published.as_ref().is_some_and(|open| own_id(open) == send.document);
    let editor = editors.iter().find(of).or(editors.first()).cloned();
    crate::notifications::review_ready(send.video.as_str(), &text, cx);
    let (Some(editor), Some(url)) = (editor, url) else { return };
    editor.update(cx, |editor, cx| {
        let copy = move |cx: &mut App| cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
        editor.action_toast = Some(cx.new(|cx| {
            crate::action_toast::ToastView::with_icon_action("paperplane.fill", text, "Copy Link", copy, cx)
        }));
        cx.notify();
    });
}
fn say(title: &str, body: &str, cx: &mut App) {
    crate::notifications::export_said(title, body, cx);
    for editor in crate::entry::editors(cx) {
        editor.update(cx, |editor, cx| editor.note(format!("{title}. {body}"), cx));
    }
}
/// Off the main thread, on a stack the edit's trees fit.
async fn off<T: Send + 'static>(
    cx: &AsyncApp,
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    cx.background_spawn(async move { roomy(work).unwrap_or_else(|e| Err(Error::Here(e.to_string()))) }).await
}
async fn rest(job: &Job, cx: &AsyncApp) -> Result<(), Error> {
    let mut left = AGAIN;
    while !left.is_zero() {
        looked(job, cx).await?;
        left = left.saturating_sub(LOOK);
    }
    Ok(())
}
/// A moment later: whether it goes on. The queue's list has a Cancel too.
async fn looked(job: &Job, cx: &AsyncApp) -> Result<(), Error> {
    let id = job.id;
    if job.queue.run(move |queue| Ok(queue.cancelled(id))).await == Ok(true) {
        job.withdraw();
    }
    if job.transfer.cancelled() {
        return Err(Error::Stopped);
    }
    cx.background_executor().timer(LOOK).await;
    Ok(())
}
async fn withdraw(job: &Job, cx: &AsyncApp) -> Result<(), Error> {
    loop {
        let (cloud, send) = (job.cloud.clone(), job.send.clone());
        match off(cx, move || cloud.withdraw_video(&send.review, &send.video)).await {
            Ok(review) => {
                cx.update(|cx| links::put(review, cx));
                return Ok(());
            }
            // The cloud never had it, or has it no more.
            Err(Error::Refused(_)) => return Ok(()),
            Err(error @ (Error::SignedOut | Error::Stopped)) => return Err(error),
            Err(_) => {
                cx.background_executor().timer(AGAIN).await;
                if job.transfer.cancelled() {
                    return Err(Error::Stopped);
                }
            }
        }
    }
}
async fn see_through(job: &Job, mut left: Left, cx: &AsyncApp) -> Result<Review, Error> {
    let mut known = None;
    loop {
        match step(job, &mut left, &mut known, cx).await {
            Err(error) if error.passes() => rest(job, cx).await?,
            Ok(None) => {}
            Ok(Some(review)) => return Ok(review),
            Err(error) => return Err(error),
        }
    }
}
fn here(why: impl ToString) -> Error {
    Error::Here(why.to_string())
}
/// The next thing there is to do for it; the link once it is all done.
async fn step(job: &Job, left: &mut Left, known: &mut Option<Order>, cx: &AsyncApp) -> Result<Option<Review>, Error> {
    let id = job.id;
    let input = match (&known, &left) {
        (Some(_), Left::Bring) => Value::Null,
        _ => job.queue.run(move |queue| queue.input(id)).await.map_err(here)?,
    };
    if known.is_none() {
        let order: Order = serde_json::from_value(input["send"].clone()).map_err(here)?;
        if job.number.load(Ordering::Relaxed) == 0 {
            let (cloud, asked) = (job.cloud.clone(), order.clone());
            let review = off(cx, move || tell(&cloud, &asked)).await?;
            job.number.store(took(id, &job.send.video, &job.queue, review, cx).await?, Ordering::Relaxed);
        }
        *known = Some(order);
        return Ok(None);
    }
    let film = known.as_ref().ok_or(Error::Unexpected)?.video.film.clone();
    if *left == Left::Draw {
        draws(job, input, cx).await?;
        *left = Left::Bring;
        return Ok(None);
    }
    brings(job, film, cx).await.map(Some)
}
/// The cloud has it, with its number.
async fn took(id: u64, video: &Uuid, queue: &Store, review: Review, cx: &AsyncApp) -> Result<u32, Error> {
    let number = review.videos.iter().find(|one| one.id == *video).ok_or(Error::Unexpected)?.number;
    queue.run(move |queue| queue.send_numbered(id, number)).await.map_err(here)?;
    cx.update(|cx| links::put(review, cx));
    Ok(number)
}

/// What an open window lends the drawing: its project, whose extensions draw
/// some of the layers, and them.
type Lent = (Option<Arc<Published>>, Activity, Option<JobOverrides>);
/// `needs`: extensions of the project of `document` draw some of its layers,
/// and only its window has them. `None` until that is open.
fn lent(document: &str, needs: bool, cx: &App) -> Option<Lent> {
    let editors = crate::entry::editors(cx);
    let activity = editors.first().map(|editor| editor.read(cx).engine.export_activity()).unwrap_or_default();
    if !needs {
        return Some((None, activity, None));
    }
    editors.iter().find_map(|editor| {
        let editor = editor.read(cx);
        let published = editor.published.clone().filter(|open| own_id(open) == document)?;
        let jobs = editor.extensions.overrides.as_ref()?.jobs();
        jobs.epoch()?;
        Some((Some(published), activity.clone(), Some(jobs)))
    })
}
/// The id inside the project's file, or that it goes by until it has one.
pub(crate) fn own_id(open: &Published) -> &str {
    open.file_project.as_deref().unwrap_or(&open.project)
}

async fn draws(job: &Job, input: Value, cx: &AsyncApp) -> Result<(), Error> {
    let id = job.id;
    let (published, activity, overrides) = loop {
        let lent = cx.update(|cx| lent(&job.send.document, input["overrides"] == true, cx));
        if let Some(lent) = lent
            && job.queue.run(move |queue| queue.draw_send(id)).await.map_err(here)?
        {
            break lent;
        }
        looked(job, cx).await?;
    };
    let file = job.queue.run(move |queue| Ok(queue.send_file(id))).await.map_err(here)?;
    let work = job.clone();
    let drawn = off(cx, move || {
        let job = work;
        let _ = std::fs::remove_file(&file);
        let mut frozen = Frozen::restore(&input, published.as_deref(), job.id).map_err(here)?;
        frozen.destination = file;
        let mut plan = frozen.plan().map_err(here)?;
        film::for_page(&mut plan).map_err(here)?;
        let row = Row::start(&job, ProgressUnit::Frames, plan.frames);
        let ended = draw(&frozen, &plan, activity, overrides, |share| {
            job.to(Stage::Draws(share as f32));
            row.shows((share * plan.frames as f64) as u64, plan.frames);
            job.moves(share, &row)
        });
        match &ended {
            // The one that says how much is sent takes its place.
            Ok(()) => row.leaves(),
            Err(_) if job.transfer.cancelled() => row.ends(None),
            Err(why) => row.ends(Some(why)),
        }
        ended.map_err(|why| if job.transfer.cancelled() { Error::Stopped } else { here(why) })
    })
    .await;
    if drawn.is_ok() {
        job.queue.run(move |queue| queue.send_drawn(id)).await.map_err(here)?;
    }
    // What waited for this one to be drawn.
    cx.update(|cx| {
        if let Some(editor) = crate::entry::editors(cx).first().cloned() {
            cx.defer(move |cx| editor.update(cx, |v, cx| v.render_waiting(cx)));
        }
    });
    drawn
}
async fn brings(job: &Job, film: Film, cx: &AsyncApp) -> Result<Review, Error> {
    let id = job.id;
    let file = job.queue.run(move |queue| Ok(queue.send_file(id))).await.map_err(here)?;
    let size = std::fs::metadata(&file).map_err(here)?.len();
    job.to(Stage::Sends { sent: 0, of: size });
    let work = job.clone();
    off(cx, move || {
        let (job, over) = (work, AtomicBool::new(false));
        let row = Row::start(&job, ProgressUnit::Bytes, size);
        let answer = std::thread::scope(|scope| {
            let _over = Over(&over);
            scope.spawn(|| {
                while !over.load(Ordering::Acquire) {
                    let sent = job.transfer.progress().done().min(size);
                    if matches!(job.stage(), Stage::Sends { .. }) {
                        job.to(Stage::Sends { sent, of: size });
                    }
                    row.shows(sent, size);
                    job.moves(sent as f64 / size.max(1) as f64, &row);
                    std::thread::sleep(LOOK);
                }
            });
            pictures::of(&file, &film, || !job.transfer.cancelled())
                .map_err(|why| if job.transfer.cancelled() { Error::Stopped } else { here(why) })
                .and_then(|(poster, strip)| {
                    let finished = Finished { file, poster, strip };
                    let there = || job.to(Stage::Checks);
                    send_video(&job.cloud, &job.send.review, &job.send.video, &finished, &job.transfer, there)
                })
        });
        match &answer {
            Ok(_) => row.finishes(),
            Err(Error::Stopped) => row.ends(None),
            // It goes on by itself.
            Err(why) if why.passes() => row.leaves(),
            Err(why) => row.ends(Some(&sheet::refusal(why))),
        }
        answer
    })
    .await
}

/// Says so when what it is told of is over, however that ends.
struct Over<'a>(&'a AtomicBool);
impl Drop for Over<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// One in Background Tasks.
struct Row(Option<Ticket>);
impl Row {
    fn start(job: &Job, unit: ProgressUnit, total: u64) -> Self {
        let (tasks, send) = (tasks(), job.send());
        let mut tasks = tasks.lock().unwrap();
        let spec = TaskSpec {
            title: send.called(),
            kind: TaskKind::Send,
            unit,
            // `start_next` then starts this one, whatever else waits.
            priority: i32::MAX,
            total,
        };
        let id = tasks.enqueue(send.document.clone(), send.document, spec).ok();
        Self(id.and_then(|id| tasks.start_next().filter(|ticket| ticket.id == id)))
    }
    fn on<T>(&self, act: impl FnOnce(&mut BackgroundTasks, Ticket) -> T) -> Option<T> {
        self.0.map(|ticket| act(&mut tasks().lock().unwrap(), ticket))
    }
    fn shows(&self, done: u64, total: u64) {
        self.on(|tasks, ticket| tasks.progress(ticket, done.min(total), total));
    }
    /// Cancel was pressed in the list.
    fn stopped(&self) -> bool {
        self.on(|tasks, ticket| tasks.worker_state(ticket)) == Some(Ok(TaskState::CancelRequested))
    }
    fn finishes(self) {
        self.on(|tasks, ticket| tasks.finish(ticket, Ok(())));
    }
    fn leaves(self) {
        self.on(|tasks, ticket| tasks.finish(ticket, Ok(())).and_then(|()| tasks.retire(ticket.id)));
    }
    /// `None`: it was cancelled.
    fn ends(self, failed: Option<&str>) {
        self.on(|tasks, ticket| match failed {
            Some(why) => tasks.finish(ticket, Err(why.to_owned().into())),
            None => {
                let _ = tasks.cancel(ticket.id);
                tasks.settle_control(ticket)
            }
        });
    }
}
