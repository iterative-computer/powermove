//! Layer commands run one after another, each on what the one before it made.
//! A command is planned in the background from a publication, and the window
//! shows a write only later; planned from what the window shows, a second
//! press would be refused as stale, or put the first one's value back.
use super::*;
use crate::layer_commands::Plan;
use crate::timeline_surface::TimelineSurface;
use pm_kernel::selection::Selection;
use std::{collections::VecDeque, time::Duration};

/// How long arrow keys rest before a run of nudges becomes its undo step.
const NUDGE_IDLE: Duration = Duration::from_millis(180);
/// How often a command is planned again after another edit of the person's own
/// came in between.
const TRIES: usize = 5;
/// How long a timeline that is stuck may hold the line.
const TIMELINE: Duration = Duration::from_secs(2);

type Next<T> = Box<dyn FnOnce(&mut T, &mut Context<T>)>;
type ForTimeline = Box<dyn FnOnce(&mut TimelineSurface, &mut Context<TimelineSurface>)>;
type Answer = Pending<Result<Ack, KernelFailure>>;
type Planner = Arc<dyn Fn(&Published) -> Option<Plan> + Send + Sync>;

/// Whose keys stand in the line: the Controller, or in the tests something
/// that needs no window of the system's.
pub(crate) trait Keyed: Sized + 'static {
    /// What is kept of a plan until the kernel has answered.
    type Sent: 'static;
    fn line(&self) -> &Line<Self>;
    fn line_mut(&mut self) -> &mut Line<Self>;
    fn kernel(&self) -> &KernelHandle;
    fn project(&self) -> Option<&str>;
    /// The project as the window shows it.
    fn shown(&self) -> Option<Arc<Published>>;
    fn timeline(&self) -> Option<&Entity<TimelineSurface>>;
    /// The time a key pressed now is meant for.
    fn pressed_at(&self) -> f64;
    fn ask(&mut self, call: Call, cx: &mut Context<Self>);
    /// `on`: what the plan was made from. `None` once a plan that only selects
    /// is with the kernel.
    fn hand_in(&mut self, plan: Plan, on: &Published, cx: &mut Context<Self>) -> Option<(Self::Sent, Answer)>;
    fn handed_in(&mut self, sent: Self::Sent, answer: Option<Result<Ack, KernelFailure>>, cx: &mut Context<Self>);
    fn say(&mut self, message: &str, cx: &mut Context<Self>);
    /// Whether a plan exists is known only when its turn has come, after the
    /// key is spent, so an empty one says so.
    fn plan_in_line(&mut self, name: &str, args: &[serde_json::Value], cx: &mut Context<Self>) -> bool {
        let work = Work::Named { name: name.to_owned(), args: args.to_vec(), time: self.pressed_at() };
        if work.nudge().is_some() {
            self.extend_nudge_run(cx);
        } else {
            self.end_nudge_run(cx);
        }
        self.press(work, cx)
    }
    /// `made` is asked again when the project is a step further by its turn.
    fn made_in_line(
        &mut self,
        made: impl Fn(&Published) -> Option<Plan> + Send + Sync + 'static,
        cx: &mut Context<Self>,
    ) -> bool {
        self.end_nudge_run(cx);
        self.press(Work::Made(Arc::new(made)), cx)
    }
    /// Undo and Redo go behind what was pressed before them. The kernel may
    /// keep one waiting for an agent's edit; the line goes on then.
    fn history_in_line(&mut self, call: HistoryCall, cx: &mut Context<Self>) {
        self.end_nudge_run(cx);
        if self.line().busy || !self.timeline_rests(cx) {
            self.line_up(What::History(call), cx);
        } else {
            self.line_up(What::Sent, cx);
            self.ask(Call::History(call), cx);
        }
    }
    /// `next` belongs behind what was pressed before it: Save takes that too.
    fn in_line(&mut self, next: impl FnOnce(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        self.end_nudge_run(cx);
        if self.line().busy || !self.timeline_rests(cx) {
            self.line_up(What::Do(Box::new(next)), cx);
        } else {
            next(self, cx);
        }
    }
    fn timeline_in_line(
        &mut self,
        timeline: Entity<TimelineSurface>,
        ask: impl FnOnce(&mut TimelineSurface, &mut Context<TimelineSurface>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.end_nudge_run(cx);
        if self.line().busy {
            self.line_up(What::Timeline(timeline, Box::new(ask)), cx);
        } else {
            self.line_up(What::Sent, cx);
            timeline.update(cx, ask);
        }
    }
    /// Nothing pressed is left to run, here or in the timeline.
    #[cfg(test)]
    fn line_rests(&self, cx: &App) -> bool {
        !self.line().busy && self.line().resting.is_none() && self.timeline_rests(cx)
    }
}

pub(crate) struct Line<T> {
    waiting: VecDeque<Turn<T>>,
    busy: bool,
    /// Arrow-key nudges less than [`NUDGE_IDLE`] apart are one undo step: the
    /// history mark taken before the first, and the timer that ends the run.
    mark: Option<ActorHistoryMark>,
    resting: Option<gpui::Task<()>>,
}
impl<T> Default for Line<T> {
    fn default() -> Self {
        Self { waiting: VecDeque::new(), busy: false, mark: None, resting: None }
    }
}
struct Turn<T> {
    project: String,
    /// What was selected at the press, once the kernel has answered: a click
    /// just before it may still be on its way. A turn that selects something
    /// else hands that on to those pressed with the same selection.
    selection: Option<Selection>,
    asked: Option<Answer>,
    what: What<T>,
}
enum What<T> {
    Plan(Press),
    History(HistoryCall),
    Do(Next<T>),
    /// For the timeline, which has a queue of its own.
    Timeline(Entity<TimelineSurface>, ForTimeline),
    /// Already with the kernel, or the timeline.
    Sent,
    Mark,
    Squash,
}
struct Press {
    work: Work,
    /// What the window showed: an agent's edit since then refuses the command.
    seen: Arc<Published>,
}
#[derive(Clone)]
enum Work {
    Named { name: String, args: Vec<serde_json::Value>, time: f64 },
    Made(Planner),
}
impl Work {
    fn plan(&self, on: &Published) -> Result<Plan, &'static str> {
        let (plan, reason) = match self {
            Work::Named { name, args, time } => {
                let plan = crate::layer_commands::command_plan(name, args, on, *time);
                (plan, crate::layer_commands::nothing_reason(name, on))
            }
            Work::Made(made) => (made(on), None),
        };
        plan.ok_or(reason.unwrap_or("Nothing to change"))
    }
    fn nudge(&self) -> Option<([f64; 2], f64)> {
        let Work::Named { name, args, time } = self else { return None };
        let step = |i: usize| args.get(i).and_then(serde_json::Value::as_f64);
        (name == "nudgeSelection").then(|| Some(([step(0)?, step(1)?], *time)))?
    }
}
/// Whether only the person has changed the project since `seen`.
fn own_since(seen: &Published, newest: &Published) -> bool {
    if seen.snapshot.doc_id != newest.snapshot.doc_id {
        return false;
    }
    let mut at = seen.revision();
    for change in newest.changes.iter().filter(|c| c.revision > seen.revision()) {
        let own = match &change.cause {
            // An extension's are the person's: run by them, or keeping
            // something in step with what they did.
            ChangeCause::Edit { origin, .. } | ChangeCause::Write { origin, .. } => {
                matches!(origin, Origin::Interface | Origin::Extension)
            }
            ChangeCause::Undo { .. }
            | ChangeCause::Redo { .. }
            | ChangeCause::GestureStep { .. }
            | ChangeCause::GestureCancel { .. } => true,
            // A version put back, or what others who share the project did.
            ChangeCause::Restore { .. } | ChangeCause::Revert { .. } | ChangeCause::Recover => false,
        };
        // The log is short of a change that is too long ago.
        if !own || change.base_revision > at {
            return false;
        }
        at = change.revision;
    }
    at == newest.revision()
}

impl Keyed for Controller {
    type Sent = SentPlan;
    fn line(&self) -> &Line<Self> {
        &self.line
    }
    fn line_mut(&mut self) -> &mut Line<Self> {
        &mut self.line
    }
    fn kernel(&self) -> &KernelHandle {
        &self.kernel
    }
    fn project(&self) -> Option<&str> {
        self.session.as_ref().map(|s| &*s.project)
    }
    fn shown(&self) -> Option<Arc<Published>> {
        self.published.clone()
    }
    fn timeline(&self) -> Option<&Entity<TimelineSurface>> {
        self.builtins.timeline.as_ref()
    }
    fn pressed_at(&self) -> f64 {
        self.sought()
    }
    fn ask(&mut self, call: Call, cx: &mut Context<Self>) {
        self.call(call, cx);
    }
    fn hand_in(&mut self, plan: Plan, on: &Published, cx: &mut Context<Self>) -> Option<(SentPlan, Answer)> {
        self.send_plan(plan, Some(on.revision()), on, cx)
    }
    fn handed_in(&mut self, sent: SentPlan, answer: Option<Result<Ack, KernelFailure>>, cx: &mut Context<Self>) {
        self.plan_ended(sent, answer, cx);
    }
    fn say(&mut self, message: &str, cx: &mut Context<Self>) {
        self.message = message.into();
        cx.notify();
    }
}

/// The line itself.
trait Running: Keyed {
    fn press(&mut self, work: Work, cx: &mut Context<Self>) -> bool {
        let Some(seen) = self.shown() else { return false };
        self.line_up(What::Plan(Press { work, seen }), cx);
        true
    }
    fn timeline_rests(&self, cx: &App) -> bool {
        self.timeline().is_none_or(|t| t.read(cx).rests())
    }
    /// The first nudge of a run marks history before its own write; every
    /// nudge restarts the rest timer.
    fn extend_nudge_run(&mut self, cx: &mut Context<Self>) {
        if self.line().resting.is_none() {
            self.line_up(What::Mark, cx);
        }
        self.line_mut().resting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NUDGE_IDLE).await;
            let _ = this.update(cx, |v, cx| v.end_nudge_run(cx));
        }));
    }
    /// Squashes the run into one "Nudge Selection" step. The kernel refuses
    /// when anything else wrote since the mark; the nudges then stay separate.
    fn end_nudge_run(&mut self, cx: &mut Context<Self>) {
        if self.line_mut().resting.take().is_some() {
            self.line_up(What::Squash, cx);
        }
    }
    fn line_up(&mut self, what: What<Self>, cx: &mut Context<Self>) {
        let Some(project) = self.project().map(str::to_owned) else { return };
        let asked = Some(selected(self.kernel(), &project));
        self.line_mut().waiting.push_back(Turn { project, selection: None, asked, what });
        if std::mem::replace(&mut self.line_mut().busy, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                answered(&this, cx).await;
                let Ok(Some(turn)) = this.update(cx, |v, _| v.next_turn()) else { return };
                run(&this, turn, cx).await;
            }
        })
        .detach();
    }
    fn next_turn(&mut self) -> Option<Turn<Self>> {
        let project = self.project().map(str::to_owned);
        // What was pressed in a project that has gone goes with it.
        self.line_mut().waiting.retain(|t| Some(&t.project) == project.as_ref());
        let turn = self.line_mut().waiting.pop_front();
        self.line_mut().busy = turn.is_some();
        turn
    }
    /// Presses of a held arrow key that already wait are one step together:
    /// one by one, a layer would go on moving after the key is let go.
    fn join_nudges(&mut self, turn: &Turn<Self>, press: &mut Press, own: bool, newest: &Published) {
        let Some((mut by, time)) = press.work.nudge() else { return };
        while let Some(next) = self.line().waiting.front()
            && let What::Plan(other) = &next.what
            && let Some((step, at)) = other.work.nudge()
            && at == time
            && next.project == turn.project
            && next.selection == turn.selection
            && own_since(&other.seen, newest) == own
        {
            by = [by[0] + step[0], by[1] + step[1]];
            self.line_mut().waiting.pop_front();
        }
        if let Work::Named { args, .. } = &mut press.work {
            *args = by.iter().map(|d| serde_json::json!(d)).collect();
        }
    }
    /// What `turn` selected is what the keys pressed after it act on.
    fn hand_on_selection(&mut self, turn: &Turn<Self>, now: Selection) {
        for next in self.line_mut().waiting.iter_mut().filter(|t| t.selection == turn.selection) {
            next.selection = Some(now.clone());
        }
    }
}
impl<T: Keyed> Running for T {}

/// The kernel answers in order: what is selected then, and the sign that an
/// Undo sent before is done, or waits for an agent's edit.
fn selected(kernel: &KernelHandle, project: &str) -> Answer {
    kernel.call(project, Request::new(Caller::native(), HistoryCall::Selected))
}
/// Fills in what was selected at each press that waits. Only the line itself
/// takes turns out, so a turn keeps its place meanwhile.
async fn answered<T: Keyed>(this: &WeakEntity<T>, cx: &mut AsyncApp) {
    for at in 0.. {
        let Ok(Some(asked)) = this.update(cx, |v, _| v.line_mut().waiting.get_mut(at).map(|t| t.asked.take())) else {
            return;
        };
        let Some(asked) = asked else { continue };
        let answer = asked.await;
        let _ = this.update(cx, |v, _| {
            if let Some(turn) = v.line_mut().waiting.get_mut(at)
                && let Some(Ok(Ack { reply: Reply::Selection(selection), .. })) = answer
            {
                turn.selection = Some(selection);
            }
        });
    }
}

async fn run<T: Keyed>(this: &WeakEntity<T>, mut turn: Turn<T>, cx: &mut AsyncApp) {
    let Ok(kernel) = this.update(cx, |v, _| v.kernel().clone()) else { return };
    let ask = |call: HistoryCall| kernel.call(&turn.project, Request::new(Caller::native(), call));
    match std::mem::replace(&mut turn.what, What::Sent) {
        What::Mark => {
            let mark = match ask(HistoryCall::Mark).await {
                Some(Ok(Ack { reply: Reply::Mark(mark), .. })) => Some(mark),
                _ => None,
            };
            let _ = this.update(cx, |v, _| v.line_mut().mark = mark);
        }
        What::Squash => {
            let mark = this.update(cx, |v, _| v.line_mut().mark.take());
            if let (Ok(Some(mark)), Some(published)) = (mark, kernel.published(&turn.project)) {
                let expected_revision = published.revision();
                ask(HistoryCall::Squash { mark, label: "Nudge Selection".into(), expected_revision }).await;
            }
        }
        What::History(call) => {
            timeline_rests(this, cx).await;
            let _ = this.update(cx, |v, cx| {
                v.ask(Call::History(call), cx);
                // Undo pressed again and again goes as fast as the kernel does.
                while let Some(Turn { what: What::History(_), .. }) = v.line().waiting.front()
                    && let Some(Turn { what: What::History(call), .. }) = v.line_mut().waiting.pop_front()
                {
                    v.ask(Call::History(call), cx);
                }
            });
            settle(this, &turn, selected(&kernel, &turn.project), cx).await;
        }
        What::Do(next) => {
            timeline_rests(this, cx).await;
            let _ = this.update(cx, |v, cx| next(v, cx));
        }
        What::Timeline(timeline, ask_it) => {
            let _ = this.update(cx, |_, cx| timeline.update(cx, ask_it));
            timeline_rests(this, cx).await;
            settle(this, &turn, selected(&kernel, &turn.project), cx).await;
        }
        What::Sent => {
            timeline_rests(this, cx).await;
            settle(this, &turn, selected(&kernel, &turn.project), cx).await;
        }
        What::Plan(press) => run_press(this, &kernel, &turn, press, cx).await,
    }
}
/// Waits until the timeline has done what it was asked.
async fn timeline_rests<T: Keyed>(this: &WeakEntity<T>, cx: &mut AsyncApp) {
    let reached = this.update(cx, |v, cx| {
        v.timeline().cloned().and_then(|t| t.update(cx, |t, _| t.reached()))
    });
    if let Ok(Some(reached)) = reached {
        let stuck = cx.background_executor().timer(TIMELINE);
        let done = async move {
            let _ = reached.recv().await;
        };
        futures_lite::future::or(done, stuck).await;
    }
}
/// Waits for what was sent before `now` was asked, and hands on what it left
/// selected.
async fn settle<T: Keyed>(this: &WeakEntity<T>, turn: &Turn<T>, now: Answer, cx: &mut AsyncApp) {
    let now = now.await;
    answered(this, cx).await;
    if let Some(Ok(Ack { reply: Reply::Selection(now), .. })) = now {
        let _ = this.update(cx, |v, _| v.hand_on_selection(turn, now));
    }
}
async fn run_press<T: Keyed>(
    this: &WeakEntity<T>,
    kernel: &KernelHandle,
    turn: &Turn<T>,
    mut press: Press,
    cx: &mut AsyncApp,
) {
    for attempt in 1.. {
        answered(this, cx).await;
        let Some(newest) = kernel.published(&turn.project) else { return };
        // Otherwise it is planned from what the window showed, and the kernel
        // refuses it, as the person hasn't seen what it would change.
        let own = own_since(&press.seen, &newest);
        if this.update(cx, |v, _| v.join_nudges(turn, &mut press, own, &newest)).is_err() {
            return;
        }
        let mut on = if own { newest } else { press.seen.clone() };
        if let Some(selection) = &turn.selection
            && on.selection != *selection
        {
            Arc::make_mut(&mut on).selection = selection.clone();
        }
        let (work, from) = (press.work.clone(), on.clone());
        let plan = cx.background_executor().spawn(async move { work.plan(&from) }).await;
        let plan = match plan {
            Ok(plan) => plan,
            Err(reason) => {
                let _ = this.update(cx, |v, cx| v.say(reason, cx));
                return;
            }
        };
        let Ok((sent, now)) = this.update(cx, |v, cx| {
            let sent = v.hand_in(plan, &on, cx);
            (sent, selected(kernel, &turn.project))
        }) else {
            return;
        };
        let Some((sent, pending)) = sent else { return settle(this, turn, now, cx).await };
        let result = pending.await;
        let stale = matches!(
            &result,
            Some(Ok(Ack { reply: Reply::Throw(KernelError::Transaction(TransactionError::Stale { .. })), .. }))
        );
        if stale && own && attempt < TRIES {
            continue;
        }
        let _ = this.update(cx, |v, cx| v.handed_in(sent, result, cx));
        return settle(this, turn, now, cx).await;
    }
}

#[cfg(test)]
#[path = "plan_line_tests.rs"]
pub(crate) mod tests;
