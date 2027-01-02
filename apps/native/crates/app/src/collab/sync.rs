//! What a window says of its shared project: the titlebar's button, and what
//! follows a push or a pull. The work and its state are [`crate::sharing`]'s;
//! this shows them, and asks the person what they stop at.
use pm_environment::{here, words::HERE};
use super::{changes_panel::Whose, 
    ask_sheet::{self, Also, Pick, Row, Said, Words},
    asking::{self, Say},
    conflict_sheet::{self, Between, Settled, counted},
    extensions::called,
    invite_sheet::refused,
    settings::bytes,
    share_sheet::listed,
    told::Told,
};
use crate::{
    library_surface::places::Shared,
    session::Controller,
    sharing::{Ask, Done, Status},
};
use gpui::{App, Context};
use pm_cloud_client::{
    Error,
    shared::{Answers, Arrived, Asked, Found, Presence, Question, Sent, State},
    transfer::{Phase, Progress, Took},
    wire::{
        avatar::Who,
        Uuid,
        people::{Role, Workspace, WorkspaceRole},
    },
};
use pm_kernel::{ChangeCause, SWITCHED, project_fonts::{FontNotice, Problem}};
use pm_project_history::undone::pulled_in;
use pm_shell::SyncStatus;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// What the person said so far, and what they put off, about one project.
#[derive(Default)]
pub struct Sync {
    /// The project the rest is about, as the kernel names it.
    project: Option<String>,
    /// The last pull's version, and the project as that left it.
    pub(super) brought: Option<(pm_project_history::ObjectId, u64, u64)>,
    /// Clashes of a pull the person put off, and that pull.
    pub(crate) conflicts: Option<(Ask, Asked)>,
    /// Said to the push or pull that is still going on.
    pub(super) answers: Answers,
    /// This Mac was approved for the push that goes on.
    approved: bool,
    /// The agent that asked for what goes on: with the sheet while there is
    /// one, and here while something runs. The next step takes it.
    pub(super) agent: Told,
    /// Where it asked for the project to go.
    pub(crate) into: Option<Uuid>,
    /// The extension whose guest's change the person asked to see, and then
    /// that change.
    pub(super) reviewing: Option<pm_cloud_client::wire::ExtensionCloudId>,
    pub(super) change: Option<pm_cloud_client::shared::GuestChange>,
    /// The extensions it loads that aren't the person's own.
    pub(crate) used: Vec<super::extensions::Used>,
    /// Which of those the window said stand in for the person's.
    pub(super) told: BTreeSet<String>,
    pub(crate) footage: Footage,
    /// What the titlebar's button shows, ready before it is pressed.
    pub(super) panel: Option<super::changes_panel::Panel>,
    /// Waits for a quiet moment to have that ready.
    pub(super) warming: Option<gpui::Task<()>>,
    /// What the branches and the history open with, being found out before that.
    pub(super) ahead: Option<super::ahead::Ahead>,
    /// The versions that was done for.
    pub(super) drawn: Vec<pm_project_history::ObjectId>,
    /// The branches that can be brought back, as far as the cloud said.
    pub(super) removed: Vec<pm_cloud_client::shared::Removed>,
    /// The branch that opens, and whether its picture is there.
    pub(super) goes: Option<(String, bool)>,
    /// The version that is being restored, and the project before.
    pub(super) restores: Option<(String, std::sync::Arc<pm_kernel::Published>)>,
    /// Reads which branches there are.
    pub(super) listing: Option<gpui::Task<()>>,
    /// The list of branches, open or not.
    pub(super) branches: Option<super::branches::Branches>,
    /// The open history.
    pub(super) history: Option<super::history_panel::History>,
    /// What is played in one of these.
    pub(super) playing: Option<super::playing::Playing>,
    /// The panel that opens, or goes on, once its pictures are drawn or its
    /// time is up.
    pub(super) held: Option<(super::compared::Place, super::compared::Waits, gpui::Task<()>)>,
    /// What was chosen of what both changed, until it is brought together.
    pub(super) chosen: super::clashes::Chosen,
    /// Goes on to the next of those.
    pub(super) next: Option<gpui::Task<()>>,
    /// What was pushed just now is said by the button, for as long as this.
    pushed: Option<gpui::Task<()>>,
    /// Everybody the list of branches knew, by name.
    pub(super) people: std::collections::BTreeMap<String, pm_shell::avatar::Person>,
    /// When it closed by itself: a press of the button that closed it doesn't
    /// open it again.
    pub(super) panel_closed: Option<std::time::Instant>,
    /// It is shared as soon as the save that goes on is through.
    pub(crate) share_saved: bool,
    /// The person's own changes go out once what comes in is here.
    pub(super) then_push: bool,
    /// Whose changes the pull that goes on brings.
    pub(super) pulling: Option<Whose>,
    /// The project itself is on its way: its file is empty until it is here,
    /// and the panels stay as they are while a project opens.
    pub(crate) arriving: bool,
    /// Its picture was sent since it opened (`collab::picture`).
    pub(crate) pictured: bool,
}
/// What of a shared project's footage this Mac doesn't have yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Footage {
    /// All that can be had is here, or the project isn't shared.
    #[default]
    Here,
    /// The workspace has the rest, and it is on its way.
    Coming(String),
    /// The workspace has the rest; it couldn't be fetched so far.
    There(String),
}

/// " from Kit", " from Sam and Ada", " from Sam and 2 others"; nothing for nobody.
fn from(by: &[Who]) -> String {
    match by {
        [] => String::new(),
        all => format!(" from {}", pm_shell::avatar::names(all.iter().map(|who| who.name.as_str()))),
    }
}
/// How long the button says that it was pushed.
const PUSHED: std::time::Duration = std::time::Duration::from_millis(1600);
/// A push of less than this is over before a number says anything.
const LONG: u64 = 20_000_000;
fn moving(ask: &Ask, progress: &Progress) -> SyncStatus {
    let (done, total) = (progress.done(), progress.total());
    let share = (total > 0 && progress.phase != Phase::Preparing).then(|| (done.min(total) * 100 / total) as u8);
    // All of it went over, and is still checked, put together and taken in.
    let finishing = share == Some(100) && progress.phase != Phase::Copying;
    let verb = match ask {
        // Nothing of it moves yet.
        Ask::Push { .. } if progress.phase == Phase::Copying => "Preparing",
        Ask::Push { .. } => "Pushing",
        Ask::Pull(_) | Ask::Receive(..) => "Pulling",
        // It may be a pull, a merge or a switch.
        Ask::Finish => "Finishing",
        Ask::Render(_) => "Asking",
        Ask::Merge { .. } => "Merging",
        Ask::GoBack(to) if to.to.is_some() => "Restoring",
        Ask::RemoveBranch(_) => "Deleting",
        Ask::RestoreBranch(_) => "Bringing Back",
        Ask::Switch(_) | Ask::NewBranch(..) => "Opening",
        _ => "Working",
    };
    let title = match share {
        _ if progress.paused => "Paused".into(),
        Some(_) if total < LONG => format!("{verb}…"),
        _ if finishing => "Finishing…".into(),
        Some(share) => format!("{verb} {share}%"),
        None => format!("{verb}…"),
    };
    let files = || format!("{}, {}", counted(progress.files.len(), "file"), part(done, total));
    let tooltip = match progress.phase {
        _ if progress.unreached => "Trying to reach the cloud".into(),
        _ if finishing => format!("{}, {}. Almost done", counted(progress.files.len(), "file"), bytes(total)),
        Phase::Sending | Phase::Fetching if total > 0 => files(),
        Phase::Copying => "Making small copies of footage".into(),
        _ => "Getting ready".into(),
    };
    SyncStatus { title, tooltip, symbol: "sync.done", moving: Some(share.filter(|_| !finishing)) }
}
/// What the titlebar shows, `None` for a project that isn't shared. `edited`:
/// it has changes no version holds yet, which a push would save and send.
pub fn status(state: Option<&State>, offline: bool, conflicts: bool, edited: bool) -> Option<SyncStatus> {
    let shown = |title: String, tooltip: String, symbol| {
        Some(SyncStatus { title, tooltip, symbol, moving: None })
    };
    let unreached = || shown("Offline".into(), here!("The cloud can’t be reached. Your work is safe on this Mac.").into(), "sync.offline");
    let Some(state) = state else {
        // Only looking at a shared project needs the cloud.
        return if offline { unreached() } else { None };
    };
    let (behind, ahead) = (state.behind.count(), state.ahead + usize::from(edited));
    // Nothing of it can go to anybody before it is back.
    if let (Presence::Removed(branch), false) = (&state.presence, offline) {
        let gone = super::branches::gone(branch);
        return shown("Bring Back".into(), format!("{gone}. What you have of it is safe on {HERE}"), "arrow.counterclockwise");
    }
    if conflicts {
        return shown(
            "Conflicts".into(),
            "Choose what to keep to finish pulling".into(),
            "exclamationmark.triangle.fill",
        );
    }
    if offline {
        return unreached();
    }
    if behind > 0 {
        let from = from(&state.behind.by);
        // What was undone counts as an edit, and isn't theirs to push.
        let then = if ahead > 0 && !state.undone() { ". You have changes to push after" } else { "" };
        return shown(
            // Two names would take the titlebar; the tooltip has them.
            match state.behind.by.len() {
                0 | 1 => format!("Pull{from}"),
                people => format!("Pull from {people} People"),
            },
            format!("See what’s new{from}{then}"),
            "sync.pull",
        );
    }
    if ahead > 0 {
        return shown("Push".into(), "See what you changed, and send it to everyone in the project".into(), "sync.push");
    }
    // A branch is this person's own until it is pushed, changed or not.
    if state.presence == Presence::OnlyHere {
        return shown("Push".into(), "Only you have this branch. Share it with everyone in the project".into(), "sync.push");
    }
    let waiting = if state.waiting { "There is a newer version. A member has to let guests read it first" } else { "Everyone has the same version" };
    shown("Up to Date".into(), waiting.into(), "sync.done")
}

/// What the pull that runs has put in the open project already.
pub(crate) fn took(status: &Status) -> Option<Took> {
    status.progress()?.took.filter(|_| matches!(status.running, Some((Ask::Pull(_), _))))
}
/// The same for what is known of a project and what runs on it. A pull is over
/// for the person once the project has it, unless a push goes on from it.
fn shown(status: &Status, state: Option<&State>, conflicts: bool, edited: bool, then_push: bool) -> Option<SyncStatus> {
    if let (Some((ask, _)), Some(progress)) = (&status.running, status.progress())
        // Looking whose project it is comes and goes, and so does a new name.
        && !matches!(ask, Ask::Find(_) | Ask::NameVersion(..) | Ask::RenameBranch(..))
        && (then_push || took(status).is_none())
    {
        let mut said = moving(ask, &progress);
        // What came is here; what goes out after it is still to go.
        if took(status).is_some() {
            (said.title, said.moving) = ("Pushing…".into(), Some(None));
        }
        return Some(said);
    }
    if stuck(status).is_some() {
        return Some(SyncStatus {
            title: "Unfinished".into(),
            tooltip: "The last pull, merge or switch of branch stopped halfway".into(),
            symbol: "exclamationmark.triangle.fill",
            moving: None,
        });
    }
    if status.closed {
        return Some(SyncStatus {
            title: "Not Shared".into(),
            tooltip: here!("This project isn’t shared with you any more. Your copy stays on this Mac").into(),
            symbol: "sync.offline",
            moving: None,
        });
    }
    let mut said = self::status(state, status.offline, conflicts, edited)?;
    // Small copies play meanwhile, so it is no more than a line.
    if let Some(files) = status.rest.as_ref().and_then(|rest| coming(&rest.progress())) {
        said.tooltip = format!("{}. {files}", said.tooltip);
    }
    Some(said)
}
fn coming(rest: &Progress) -> Option<String> {
    let (done, total) = (rest.done(), rest.total());
    (total > done).then(|| format!("Full-size files are still coming, {}", part(done, total)))
}
/// "19 MB of 97 MB", or all of it before any came.
fn part(done: u64, total: u64) -> String {
    match done {
        // Nothing worth a number yet.
        ..1_000_000 => bytes(total),
        done => format!("{} of {}", bytes(done), bytes(total)),
    }
}
/// How the person goes on after a pull that stopped halfway.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Goes {
    Again,
    Without,
    SaveAs,
}
/// What the person says to a project's first share.
#[derive(Clone, Debug, PartialEq)]
enum First {
    /// In this workspace.
    Share(Uuid),
    /// The same, with the review links the person made of it.
    WithLinks(Uuid),
    /// The plans of this one, first.
    Plans(String),
}
/// Who has a project of this workspace.
fn has_it(of: &Workspace) -> String {
    match of.members {
        0 | 1 => "Only you have it, until you invite someone.".to_owned(),
        _ => format!("Everyone in {} can open it and work on it.", of.name),
    }
}
/// Asks to share `project` in the workspace it belongs to, `of`, or in another
/// of `all` that can have it; `moves`: in one it moves to.
fn first_words(project: &str, of: &Workspace, moves: bool, all: &[Workspace]) -> Words<First> {
    let can = |w: &&Workspace| w.hosts && !w.suspended && w.deleted_at.is_none();
    let name = &of.name;
    let pick = |w: &Workspace| Pick { answer: First::Share(w.id.clone()), title: w.name.clone(), note: has_it(w) };
    let others: Vec<_> = all.iter().filter(|w| w.id != of.id).filter(can).collect();
    if can(&of) {
        let goes = here!("It goes to the cloud with its files, fonts and extensions, and its history from now on. Undo steps, notes and earlier versions stay on this Mac.");
        if !others.is_empty() {
            let mut words = Words::new(format!("Share “{project}”"), goes);
            words.options = std::iter::once(of).chain(others).map(pick).collect();
            words.yes = Some(("Share", None));
            return words;
        }
        let first = if moves { format!("It moves to {name}. ") } else { String::new() };
        let mut words = Words::new(format!("Share “{project}” in {name}"), format!("{first}{} {goes}", has_it(of)));
        words.yes = Some(("Share", Some(First::Share(of.id.clone()))));
        return words;
    }
    let owner = of.role == WorkspaceRole::Owner && !of.suspended;
    let mut why = match (of.suspended, &of.plan) {
        (true, _) => format!("It belongs to {name}, which is suspended. Contact support to find out why."),
        (_, Some(_)) => format!("It belongs to {name}, whose plan is for one person, and others are in it."),
        (_, None) if owner => format!("It belongs to {name}, which has no plan. Sharing needs one."),
        (_, None) => format!("It belongs to {name}, which has no plan. Ask an owner to choose one."),
    };
    if !others.is_empty() {
        why += " You can also move it to a workspace that has one:";
    }
    let mut words = Words::new(format!("Share “{project}”"), why);
    words.options = others.iter().copied().map(pick).collect();
    let plans = || First::Plans(of.id.to_string());
    match (others.is_empty(), owner) {
        (true, true) => words.yes = Some(("Show Plans", Some(plans()))),
        (true, false) => {}
        (false, owner) => {
            words.yes = Some(("Move and Share", None));
            words.other = owner.then(|| ("Show Plans", plans()));
        }
    }
    words
}
/// Whether the review links the person made of a project go along with it to
/// `of`, where they are.
fn links_too(of: &Workspace, links: usize) -> Option<Also<First>> {
    let (title, those) = match links {
        0 => return None,
        1 => ("Include Its Review Link".to_owned(), "its comments and send to it"),
        n => (format!("Include Its {n} Review Links"), "their comments and send to them"),
    };
    let note = match of.members {
        0 | 1 => format!("Whoever joins can read {those}."),
        _ => format!("Everyone in {} can read {those}.", of.name),
    };
    Some(Also { title, note, to: First::Share(of.id.clone()), answer: First::WithLinks(of.id.clone()) })
}
/// Asks to move `project` to `workspace`, whose people have it from then on;
/// `go` once they say yes. False where it can't be: nothing is asked of one
/// that isn't shared yet, and of a `shared` one it is said.
pub(crate) fn ask_to_move(project: &str, workspace: &str, shared: bool, at: super::person::At, cx: &mut App, go: impl FnOnce(Uuid, &mut App) + 'static) -> bool {
    let all = super::lists(cx).map(|l| l.workspaces.as_slice()).unwrap_or_default();
    let Some(words) = all.iter().find(|w| w.id.as_str() == workspace).and_then(|to| move_words(project, to, shared)) else {
        return false;
    };
    cx.defer(move |cx| {
        ask_sheet::open(words, &at, cx, move |said, cx| {
            if let Said::Answer(workspace) = said {
                go(workspace, cx);
            }
        });
    });
    true
}
/// A project whose sharing was stopped, for an owner while it can come back.
fn stopped(project: &str, cx: &App) -> Option<Shared> {
    let shared = &super::lists(cx)?.shared;
    shared.iter().find(|one| one.id == project && one.owner && one.deleted_ms.is_some()).cloned()
}
fn again_words(one: &Shared) -> Words<Uuid> {
    let mut words = Words::new(
        format!("Share “{}” Again", one.name),
        format!("Its sharing was stopped. It comes back to {} as it was, for everyone who had it, and what you changed since goes there with your next push.", one.workspace),
    );
    words.yes = Uuid::new(one.id.as_str()).map(|id| ("Share Again", Some(id)));
    words
}
fn move_words(project: &str, to: &Workspace, shared: bool) -> Option<Words<Uuid>> {
    let title = format!("Move “{project}” to {}", to.name);
    let share = first_words(project, to, false, &[]);
    let Some((_, Some(First::Share(workspace)))) = share.yes else {
        return shared.then(|| Words::new(title, format!("{} has no plan that lets it have projects in the cloud.", to.name)));
    };
    let mut words = Words::new(title, match shared {
        true => format!("{} Whoever is only in the workspace it leaves can’t open it any more. Guests keep it.", has_it(to)),
        false => share.text,
    });
    words.yes = Some(("Move", Some(workspace)));
    Some(words)
}
/// Why a pull that stopped halfway couldn’t be finished either.
fn stuck(status: &Status) -> Option<&Error> {
    match &status.last {
        Some((Ask::Finish, Err(why))) => Some(why),
        _ => None,
    }
}

/// `label` is of a merge or a switch. `there`, the branch a switch has put in
/// the window already, can't be left out.
fn didnt_finish(why: &str, label: Option<&str>, there: Option<&str>) -> Words<Goes> {
    // Nobody can tell what would be left out.
    let unread = why == pm_project_history::Error::PullUnreadable.to_string();
    let text = match there {
        _ if unread => "What is left of it can’t be read. Your file is as you saved it. To go on, save it as another file.".to_owned(),
        Some(branch) => format!("This window shows “{branch}” already, but it isn’t saved yet. {why}"),
        None => format!("{why} Try again, or leave it out: the project stays as it was before it."),
    };
    let title = label.map_or("The Last Pull Didn’t Finish".into(), |label| format!("“{label}” Didn’t Finish"));
    let mut words = Words::new(&title, text);
    let again = ("Try Again", Goes::Again);
    // What gets the person on is the button that leads.
    let (yes, other) = match there {
        _ if unread => (("Save As…", Goes::SaveAs), Some(again)),
        Some(_) => (again, None),
        None => (again, Some(("Leave It Out", Goes::Without))),
    };
    (words.yes, words.other) = (Some((yes.0, Some(yes.1))), other);
    words
}

/// What an agent asks the person for of the open project.
impl Controller {
    /// `go`, whose next step tells `told`.
    pub(super) fn telling(&mut self, told: Told, cx: &mut Context<Self>, go: impl FnOnce(&mut Self, &mut Context<Self>)) {
        const NOT_NOW: &str = "It can’t start now: another push or pull of this project is going on, or nobody is signed in. Try again in a moment.";
        let runs = |v: &Self, cx: &App| v.sharing_status(cx).is_some_and(|status| status.running.is_some());
        if runs(self, cx) {
            told.failed(NOT_NOW);
            // What runs may be an agent's: it goes on being told.
            return if told.agent() {} else { go(self, cx) };
        }
        self.sync.agent = told;
        go(self, cx);
        if !runs(self, cx) {
            std::mem::take(&mut self.sync.agent).failed(NOT_NOW);
        }
    }
    pub(super) fn agent_shares(&mut self, into: Option<Uuid>, told: Told, cx: &mut Context<Self>) {
        self.sync.into = into;
        self.telling(told, cx, |v, cx| v.share_project(cx));
    }
    pub(super) fn agent_pushes(&mut self, told: Told, cx: &mut Context<Self>) {
        self.telling(told, cx, |v, cx| v.push_project(None, cx));
    }
    pub(super) fn agent_pulls(&mut self, told: Told, cx: &mut Context<Self>) {
        self.telling(told, cx, |v, cx| match v.sharing_status(cx).and_then(stuck) {
            Some(why) => v.ask_to_finish(super::why(why), cx),
            None => v.pull_project(cx),
        });
    }
    /// The window that asks about an extension: Settings, whose page it is
    /// on, unless an agent brought it up.
    pub(super) fn at_extensions(&mut self, told: &Told, cx: &mut Context<Self>) -> super::person::At {
        let mut at = self.at();
        if !told.agent() {
            at.window = self.settings_window(cx);
        }
        at
    }
}

impl Controller {
    pub(super) fn sharing_status<'a>(&self, cx: &'a App) -> Option<&'a Status> {
        crate::sharing::status(&self.session.as_ref()?.project, cx)
    }
    /// Whether nothing about it waits for an answer or runs.
    pub(super) fn plain(&self, status: &Status) -> bool {
        (status.running.is_none() || took(status).is_some()) && stuck(status).is_none() && !status.closed && self.sync.conflicts.is_none()
    }
    /// Where the project is against the cloud, as it is open now.
    pub(super) fn sharing_state(&self, cx: &App) -> Option<State> {
        let held = self.published.as_ref().and_then(|p| pulled_in(&p.snapshot));
        let status = self.sharing_status(cx)?;
        let mut state = status.state.clone()?.at(held);
        // The project has it, though its file is still being saved.
        if took(status).is_some() {
            state.behind = Default::default();
        }
        Some(state)
    }
    pub(super) fn edited(&self) -> bool {
        self.published.as_ref().is_some_and(|p| p.dirty)
    }
    /// The same, but for a pull that is still being saved: nobody has that to
    /// push.
    pub(crate) fn edited_here(&self) -> bool {
        self.edited() && !self.only_brought()
    }
    /// Whether the project is what the last pull left it as.
    pub(crate) fn only_brought(&self) -> bool {
        let brought = self.sync.brought.as_ref();
        self.published.as_ref().zip(brought).is_some_and(|(p, (_, doc, revision))| *doc == p.snapshot.doc_id && *revision == p.revision())
    }
    /// Puts how the project stands on the titlebar.
    pub(crate) fn show_sync(&mut self, cx: &App) {
        let project = self.session.as_ref().map(|s| s.project.clone());
        if self.sync.project != project {
            let told = std::mem::take(&mut self.sync.told);
            self.host.borrow_mut().close_versions();
            self.sync = Sync { project, told, ..Default::default() };
        }
        let state = self.sharing_state(cx);
        let status = self.sharing_status(cx);
        let status = status.and_then(|status| {
            let edited = self.edited_here() && took(status).is_none();
            // The panel under it says more, and does it.
            let open = self.sync.panel.as_ref().is_some_and(|panel| panel.is_open());
            let half = self.sync.conflicts.is_some() || self.sync.panel.as_ref().is_some_and(|panel| panel.half());
            let mut said = shown(status, state.as_ref(), half && !open, edited, self.sync.then_push)?;
            if open {
                said.tooltip.clear();
            }
            // It is open; what it uses is still looked for.
            if matches!(self.sync.goes, Some((_, true))) && said.moving.is_some() && matches!(status.running, Some((Ask::Switch(_), _))) {
                said.title = "Checking…".into();
            }
            if self.sync.pushed.is_some() && said.symbol == "sync.done" && said.moving.is_none() {
                said.title = "Pushed".into();
            }
            Some(said)
        });
        self.host.borrow_mut().set_sync(status);
    }
    /// The project's sharing was looked at, or something was done to it.
    pub(crate) fn sharing_changed(&mut self, cx: &mut Context<Self>) {
        self.took_in(cx);
        self.show_sync(cx);
        self.warm_changes(cx);
        self.show_branch(cx);
        self.show_footage(cx);
        self.tell_payer(cx);
        if self.sharing_status(cx).is_none_or(|s| s.running.is_none()) {
            self.read_used(cx);
        }
    }
    /// Whether something is being put in the open project, which saves itself.
    pub(crate) fn takes_in(&self, cx: &App) -> bool {
        let running = self.sharing_status(cx).and_then(|status| status.running.as_ref());
        matches!(
            running,
            Some((Ask::Switch(_) | Ask::NewBranch(..) | Ask::Merge { .. } | Ask::Pull(_) | Ask::Receive(..) | Ask::Finish | Ask::GoBack(_), _))
        )
    }
    /// The branch that opens is there with its picture, before it is saved.
    pub(crate) fn branch_came(&mut self, since: u64, now: &pm_kernel::Published) {
        let Some((name, there)) = self.sync.goes.as_mut().filter(|(_, there)| !there) else { return };
        let switched = |change: &pm_kernel::Change| {
            change.revision > since && matches!(&change.cause, ChangeCause::Restore { label, .. } if label == SWITCHED)
        };
        if now.changes.iter().any(|change| switched(change)) {
            *there = true;
            self.host.borrow().set_branch(Some(name.clone()), false);
        }
    }
    /// Whether `asset` came with a pull: one that runs now, or the cloud's
    /// newest version here has it.
    pub(crate) fn brought(&self, asset: &str, cx: &App) -> bool {
        let running = self.sharing_status(cx).and_then(|status| status.running.as_ref());
        if matches!(running, Some((Ask::Pull(_) | Ask::Receive(..) | Ask::Finish, _))) {
            return true;
        }
        let history = self.published.as_ref().and_then(|p| super::history::of(&self.profile, p));
        history.is_some_and(|history| history.cloud_has_asset(asset).unwrap_or(false))
    }
    /// Has the window say of footage that isn't here whether it is coming.
    pub(crate) fn show_footage(&mut self, cx: &mut Context<Self>) {
        let status = self.sharing_status(cx);
        let (coming, left) = status.map_or((false, false), |status| (status.coming(), status.left()));
        let same = match &self.sync.footage {
            Footage::Here => !coming && !left,
            Footage::Coming(_) => coming,
            Footage::There(_) => left && !coming,
        };
        if same {
            return;
        }
        let whose = || self.shared_workspace(cx).unwrap_or_else(|| "the workspace".into());
        self.sync.footage = match coming {
            true => Footage::Coming(whose()),
            false if left => Footage::There(whose()),
            false => Footage::Here,
        };
        if self.project_assets().iter().all(|id| self.media_base.originals.contains_key(id)) {
            return;
        }
        self.builtins.media_observed += 1;
        // Looked up again, or what just came is offline for a moment.
        if self.media_resolved {
            self.resolve_media_again(cx);
        }
        self.decorate_media(cx);
        self.publish_media_catalog();
        self.update_builtins(cx);
    }
    /// File ▸ Share…: who has the project, or which workspace it goes to.
    pub(crate) fn share_project(&mut self, cx: &mut Context<Self>) {
        let Some(published) = &self.published else { return };
        if super::cloud(cx).is_none() {
            self.host.borrow().send_command("cloudSignIn", vec![]);
            return;
        }
        let kept = super::history::of(&self.profile, published).and_then(|h| h.sidecar().ok()).unwrap_or_default();
        if let Some(project) = kept.cloud_project {
            let closed = self.sharing_status(cx).is_some_and(|status| status.closed);
            return match closed || stopped(&project, cx).is_some() {
                true => self.not_shared(&project, cx),
                false => self.share_sheet(&project, cx),
            };
        }
        if !self.has_file() {
            return self.save_and_share(cx);
        }
        // Someone may have shared it already, from another Mac.
        if !self.share(Ask::Find(None), cx) {
            let window = self.host.borrow().window.clone();
            refused("This project can’t be shared yet.", "Save it as a file first, then share it.", &window);
        }
    }
    /// The cloud no longer has it for this person: who can share it again is
    /// asked, and anyone else is told what is left.
    fn not_shared(&mut self, project: &str, cx: &mut Context<Self>) {
        let Some(one) = stopped(project, cx) else {
            let why = here!("Your copy stays on this Mac. If someone lets you in again, it goes on from here. To share it yourself, duplicate it and share the copy.");
            std::mem::take(&mut self.sync.agent).failed(why);
            return refused("This project isn’t shared with you any more.", why, &self.host.borrow().window);
        };
        let (at, this, told) = (self.at(), cx.entity().downgrade(), std::mem::take(&mut self.sync.agent));
        cx.defer(move |cx| {
            let sheet = at.clone();
            ask_sheet::open(again_words(&one), &sheet, cx, move |said, cx| {
                let Said::Answer(project) = said else { return };
                super::run(cx, move |cloud| cloud.restore_project(&project), move |answer, cx| {
                    match answer {
                        Ok(_) => told.done(Value::Null),
                        Err(error) => {
                            told.failed(&super::why(&error));
                            refused("The project isn’t shared yet.", &super::why(&error), &at.window);
                        }
                    }
                    super::refresh(cx);
                    let _ = this.update(cx, |v, cx| v.look_at_sharing(cx));
                });
            });
        });
    }
    /// What others get is what its file holds, so it has to have one.
    fn save_and_share(&mut self, cx: &mut Context<Self>) {
        let mut words = Words::new("Save this project to share it", here!("Give it a name and a place on this Mac first."));
        words.yes = Some(("Save…", Some(())));
        let (at, this) = (self.at(), cx.entity().downgrade());
        cx.defer(move |cx| {
            ask_sheet::open(words, &at, cx, move |said, cx| {
                if said == Said::Answer(()) {
                    let _ = this.update(cx, |v, cx| {
                        v.sync.share_saved = true;
                        v.save_dialog(cx);
                    });
                }
            });
        });
    }
    /// A project nobody shared yet: it goes to the workspace it belongs to.
    fn share_first(&mut self, cx: &mut Context<Self>) {
        let Some(published) = &self.published else { return };
        let kept = super::history::of(&self.profile, published).and_then(|h| h.sidecar().ok()).unwrap_or_default();
        let name = published.snapshot.root().and_then(|r| Some(crate::node_string(r.get("name")?)?.to_owned()));
        let name = crate::library_surface::model::shown_name(name.as_deref().unwrap_or("Untitled"), self.path.as_deref());
        let own = super::scope(&Default::default(), cx).and_then(|s| Some(s.workspace_of(kept.workspace.as_deref())?.to_owned()));
        let (at, this) = (self.at(), cx.entity().downgrade());
        let (told, into) = (std::mem::take(&mut self.sync.agent), self.sync.into.take());
        // An agent may name another: it moves there.
        let to = into.as_ref().map(ToString::to_string).or_else(|| own.clone());
        let workspaces = super::lists(cx).map(|l| l.workspaces.clone()).unwrap_or_default();
        let Some(to) = workspaces.iter().find(|w| to.as_deref() == Some(w.id.as_str())) else {
            let why = "Powermove is still reading your workspaces. Try again in a moment.";
            told.failed(why);
            return refused("This project can’t be shared yet.", why, &at.window);
        };
        let moves = own.as_deref() != Some(to.id.as_str());
        // One that was named already is no longer a question.
        let mut words = first_words(&name, to, moves, if into.is_some() { &[] } else { &workspaces });
        let mut links = crate::takes_panel::document_id(published).map(|id| crate::review::links::of(&id, cx)).unwrap_or_default();
        links.retain(|link| link.project_id.is_none() && link.workspace_id == to.id);
        words.also = links_too(to, links.len());
        cx.defer(move |cx| {
            ask_sheet::open(words, &at, cx, move |said, cx| match said {
                Said::Answer(First::Share(ref workspace) | First::WithLinks(ref workspace)) => {
                    let (workspace, reviews) = (workspace.clone(), matches!(said, Said::Answer(First::WithLinks(_))));
                    let push = move |v: &mut Self, cx: &mut Context<Self>| {
                        v.sync.answers.reviews = reviews;
                        v.push_project(Some(workspace), cx)
                    };
                    let _ = this.update(cx, |v, cx| v.telling(told, cx, push));
                }
                Said::Answer(First::Plans(workspace)) => {
                    told.failed("The workspace has no plan to share with. The person is looking at the plans.");
                    super::settings::show(workspace, cx);
                }
                _ => {}
            });
        });
    }
    /// This file is one of a shared project: opens it there, if they say so.
    fn found(&mut self, mut found: Vec<Found>, cx: &mut Context<Self>) {
        if found.is_empty() {
            return self.share_first(cx);
        }
        // Two workspaces with the same project: the one that has this version.
        found.sort_by_key(|f| f.same.is_none());
        let found = found.remove(0);
        let project = &found.project.project;
        let mut words = Words::new(
            format!("This Project Is Shared in {}", project.workspace.name),
            match found.same {
                Some(_) => "Connect this file to it, and it pulls what is newer.".to_owned(),
                None => "Connect this file to it, and it becomes what the others have now. What is different here stays in Project History and in Undo.".into(),
            },
        );
        words.yes = Some(("Connect", Some(())));
        let (at, this, told) = (self.at(), cx.entity().downgrade(), std::mem::take(&mut self.sync.agent));
        cx.defer(move |cx| {
            ask_sheet::open(words, &at, cx, move |said, cx| {
                if said == Said::Answer(()) {
                    let go = |v: &mut Self, cx: &mut Context<Self>| { let _ = v.share(Ask::Reconnect(found), cx); };
                    let _ = this.update(cx, |v, cx| v.telling(told, cx, go));
                }
            });
        });
    }
    fn push_project(&mut self, workspace: Option<Uuid>, cx: &mut Context<Self>) {
        let answers = self.sync.answers.clone();
        self.share(Ask::Push { answers, workspace }, cx);
        self.show_sync(cx);
    }
    fn pull_project(&mut self, cx: &mut Context<Self>) {
        let state = self.sharing_status(cx).and_then(|status| status.state.as_ref());
        self.sync.pulling = Some(state.map(|state| Whose::is(&state.behind)).unwrap_or_default());
        self.share(Ask::Pull(self.sync.answers.clone()), cx);
        self.show_sync(cx);
    }
    /// The titlebar's button: what it says.
    pub(crate) fn sync_clicked(&mut self, cx: &mut Context<Self>) {
        let Some(status) = self.sharing_status(cx) else {
            return self.share_project(cx);
        };
        if status.running.is_some() {
            return self.moving_menu(cx);
        }
        if let Some(why) = stuck(status) {
            let why = super::why(why);
            return self.ask_to_finish(why, cx);
        }
        if status.closed {
            if let Some(project) = self.cloud_link().project {
                self.not_shared(project.as_str(), cx);
            }
            return self.look_at_sharing(cx);
        }
        if let Some(branch) = self.gone(cx) {
            self.share_or_say(Ask::RestoreBranch(branch), cx);
            return;
        }
        let state = self.sharing_state(cx).map(|s| (s.behind.count(), s.ahead));
        if let Some((ask, asked)) = self.sync.conflicts.clone() {
            return self.asked(ask, asked, cx);
        }
        match state {
            None if !status.offline => self.share_project(cx),
            Some((behind, _)) if behind > 0 => self.pull_project(cx),
            Some((_, ahead)) if ahead > 0 || self.edited() => self.push_project(None, cx),
            // Nothing to send, but it asks again about what guests can't read.
            Some(_) if !status.offline => self.push_project(None, cx),
            _ => self.look_at_sharing(cx),
        }
    }
    /// Pause, Resume and Stop for what is moving, at the pointer.
    fn moving_menu(&self, cx: &App) {
        use pm_shell::MenuEntry;
        let Some((ask, transfer)) = self.sharing_status(cx).and_then(|s| s.running.as_ref()) else {
            return;
        };
        let progress = transfer.progress();
        let mut rows = vec![MenuEntry::header(moving(ask, &progress).tooltip)];
        rows.push(match progress.paused {
            true => MenuEntry::item("Resume", "sync.resume"),
            false => MenuEntry::item("Pause", "sync.pause"),
        });
        rows.push(MenuEntry::item("Stop", "sync.stop"));
        let host = self.host.borrow();
        let (x, y) = host.pointer();
        host.context_menu(&rows, x, y);
    }
    pub(crate) fn sync_transfer(&mut self, command: &str, cx: &mut Context<Self>) {
        if let Some((_, transfer)) = self.sharing_status(cx).and_then(|s| s.running.as_ref()) {
            match command {
                "sync.pause" => transfer.pause(),
                "sync.resume" => transfer.resume(),
                _ => transfer.cancel(),
            }
        }
        self.show_sync(cx);
    }
    /// A pull, a merge or a switch stopped halfway.
    fn ask_to_finish(&mut self, why: String, cx: &mut Context<Self>) {
        let (pull, there) = self.unfinished().unzip();
        let label = pull.filter(|pull| pull.brought.changes == 0 && pull.cloud.is_none()).map(|pull| pull.label);
        let words = didnt_finish(&why, label.as_deref(), there.flatten().as_deref());
        let (at, this, told) = (self.at(), cx.entity().downgrade(), std::mem::take(&mut self.sync.agent));
        cx.defer(move |cx| {
            ask_sheet::open(words, &at, cx, move |said, cx| {
                let ask = match said {
                    Said::Answer(Goes::Again) => Ask::Finish,
                    Said::Answer(Goes::Without) => Ask::SetAside,
                    Said::Answer(Goes::SaveAs) => return drop(this.update(cx, |v, cx| v.save_dialog(cx))),
                    _ => return,
                };
                let _ = this.update(cx, |v, cx| v.telling(told, cx, |v, cx| { let _ = v.share(ask, cx); }));
            });
        });
    }
    /// What was cut short, and the branch whose document it put in place
    /// before that.
    fn unfinished(&self) -> Option<(pm_project_history::pull::Pull, Option<String>)> {
        let published = self.published.as_ref()?;
        let history = super::history::of(&self.profile, published)?;
        let pull = history.pull().ok()??;
        let there = published.snapshot.root().is_some_and(|root| pull.crossed(&root.to_value()));
        let branch = pull.switch.as_ref().filter(|_| there).and_then(|on| {
            history.branches().ok()?.into_iter().find(|branch| branch.id == *on)
        });
        Some((pull, branch.map(|branch| branch.name)))
    }
    /// What came of something asked of the project.
    pub(crate) fn shared_done(&mut self, ask: Ask, done: Result<Done, Error>, cx: &mut Context<Self>) {
        self.sharing_changed(cx);
        if matches!(done, Ok(Done::Pushed(_) | Done::Pulled(_))) {
            crate::library_sync::moved(cx);
        }
        match done {
            Ok(Done::Pushed(_)) => self.send_picture(cx),
            Ok(Done::Pulled(_)) => self.tell_version(cx),
            _ => {}
        }
        // A question is answered first, and the pull goes on.
        let pushes = !matches!(done, Ok(Done::Question(_))) && std::mem::take(&mut self.sync.then_push);
        let pushes = pushes && matches!(done, Ok(Done::Pulled(_) | Done::UpToDate));
        if matches!(ask, Ask::Render(_)) {
            if done.is_ok() {
                crate::notifications::others_wait(cx);
            }
            return self.asked_someone(done);
        }
        // What the button or the timeline shows already: told to VoiceOver
        // and to the agent that asked, not written on the screen again.
        let mut seen = false;
        // What of it is nowhere else on the screen.
        let mut news: Vec<String> = vec![];
        let text = match done {
            Ok(Done::Question(asked)) => {
                // The pull goes on with the answers.
                let ask = match ask {
                    Ask::Finish => Ask::Pull(Answers { on: self.branch(), ..Default::default() }),
                    ask => ask,
                };
                return self.asked(ask, asked, cx);
            }
            Ok(Done::PullFirst) => return self.pull_first(ask, cx),
            Ok(Done::Found(found)) => match ask {
                Ask::Find(Some(workspace)) if found.is_empty() => return self.push_project(Some(workspace), cx),
                _ => return self.found(found, cx),
            },
            Ok(Done::GuestChanges(changes)) => return self.guest_changes(changes, cx),
            Ok(Done::Reconnected) => return self.pull_project(cx),
            // It stands among the others again; the one that is open never left.
            Ok(Done::Settled) if matches!(&ask, Ask::RestoreBranch(branch) if Some(&branch.id) != self.branch().as_ref()) => return self.open_branches(None, cx),
            Ok(Done::Settled) if matches!(ask, Ask::RemoveBranch(_)) => {
                self.read_removed(cx);
                None
            }
            Ok(Done::Settled) => None,
            Ok(Done::WentBack(went)) => {
                if let Ask::GoBack(to) = &ask {
                    self.went_back(to, &went, cx);
                }
                None
            }
            Ok(Done::UpToDate) if matches!(ask, Ask::Switch(_)) => None,
            Ok(Done::UpToDate) if matches!(ask, Ask::Merge { .. }) => Some("There is nothing new to merge.".to_owned()),
            Ok(Done::PushFirst | Done::Asked(_)) => None,
            Ok(Done::UpToDate) => Some("Everyone has the same version.".to_owned()),
            Ok(Done::Pushed(sent)) => {
                // What the person chose to keep together and has yet to sign.
                if let Some(team) = sent.apart.first() {
                    let ask = Ask::KeepTogether(team.clone(), Answers::default());
                    let this = cx.entity().downgrade();
                    cx.defer(move |cx| {
                        let _ = this.update(cx, |v, cx| v.share(ask, cx));
                    });
                }
                let state = self.sharing_status(cx).and_then(|s| s.state.as_ref());
                seen = sent.brought.is_empty() && sent.withheld.is_empty();
                let text = pushed(&sent, state.is_some_and(|state| state.presence != Presence::Shared));
                self.sync.pushed = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(PUSHED).await;
                    let _ = this.update(cx, |v: &mut Self, cx| {
                        v.sync.pushed = None;
                        v.show_sync(cx);
                    });
                }));
                self.sent_pulled(cx);
                Some(text)
            }
            Ok(Done::Pulled(arrived)) => {
                let state = self.sharing_status(cx).and_then(|s| s.state.as_ref());
                let guest = state.is_some_and(|state| state.role.is_guest());
                let mut text = pulled(&arrived, guest);
                news.extend(to_review(&arrived, guest));
                // Opened here for the first time: all of it is new.
                let opened = matches!(ask, Ask::Receive(..)) && arrived.extensions.is_empty();
                let blocked = self.newly_blocked(cx);
                if opened && blocked.is_none() {
                    text.clear();
                }
                news.extend(blocked);
                news.extend(arrived.rest.as_ref().map(|rest| format!("What it uses isn’t all here yet. {}", super::why(rest))));
                let text = std::iter::once(text).filter(|text| !text.is_empty()).chain(news.iter().cloned()).collect::<Vec<_>>().join(" ");
                if let (Some(went), Ask::Pull(_) | Ask::Merge { .. }) = (arrived.went, &ask) {
                    let merged = match &ask {
                        Ask::Merge { from, into, .. } => Some([from.clone(), into.clone()]),
                        _ => None,
                    };
                    self.pull_took(went, text.clone(), merged, cx);
                    seen = true;
                }
                #[cfg(debug_assertions)]
                if super::fake_project::project().is_some() && matches!(ask, Ask::Pull(_)) {
                    self.made_up_came(cx);
                    seen = true;
                }
                // The titlebar says which branch is open.
                seen |= matches!(ask, Ask::Switch(_) | Ask::NewBranch(..));
                self.show_arrived(arrived, cx);
                Some(text).filter(|text| !text.is_empty())
            }
            Err(Error::Stopped) => {
                self.sync.agent = Told::default();
                None
            }
            // The button says so for as long.
            Err(error) if matches!(ask, Ask::Finish) => {
                std::mem::take(&mut self.sync.agent).failed(&super::why(&error));
                None
            }
            // The first thing that needs this Mac's approval.
            Err(error) if error.code() == Some("mac_required") && !std::mem::replace(&mut self.sync.approved, true) => {
                return self.approve_first(ask, cx);
            }
            // It isn't what it was before: what is left has to be done.
            Err(error) if self.unfinished().is_some_and(|(_, there)| there.is_some()) => {
                let why = super::why(&error);
                std::mem::take(&mut self.sync.agent).failed(&why);
                self.left_unfinished(error, cx);
                return self.ask_to_finish(why, cx);
            }
            Err(error) => {
                self.sync.approved = false;
                let told = std::mem::take(&mut self.sync.agent);
                self.sync.answers = Answers::default();
                let not = match ask {
                    Ask::Push { .. } => "Nothing was pushed.",
                    Ask::Pull(_) | Ask::Receive(..) => "Nothing was pulled.",
                    Ask::GoBack(ref to) if to.to.is_some() => super::history::NOT_RESTORED,
                    _ => "Nothing was changed.",
                };
                let window = match in_settings(&ask) {
                    true => self.at_extensions(&told, cx).window,
                    false => self.host.borrow().window.clone(),
                };
                let whose = self.shared_workspace(cx).filter(|_| matches!(ask, Ask::Push { .. }));
                let role = self.sharing_status(cx).and_then(|s| Some(s.state.as_ref()?.role));
                let full = whose.and_then(|whose| no_room(&error, &whose, role == Some(Role::Owner)));
                let why = full.unwrap_or_else(|| super::why(&error));
                told.failed(&why);
                return refused(not, &why, &window);
            }
        };
        std::mem::take(&mut self.sync.agent).done(json!({"said": text}));
        (self.sync.answers, self.sync.approved) = (Answers::default(), false);
        self.sync.conflicts = None;
        match &ask {
            Ask::Merge { from, .. } => self.sync.chosen.forget(Some(from)),
            Ask::Pull(_) => self.sync.chosen.forget(None),
            _ => {}
        }
        self.show_sync(cx);
        match text {
            Some(text) => {
                crate::v4_native::announce(&self.host.borrow().window, &text);
                let shown = if seen { news.join(" ") } else { text };
                if !shown.is_empty() {
                    self.show_said(shown, cx);
                }
            }
            None => {}
        }
        if pushes {
            self.push_project(None, cx);
        }
    }
    pub(crate) fn say(&mut self, text: String, cx: &mut Context<Self>) {
        crate::v4_native::announce(&self.host.borrow().window, &text);
        self.show_said(text, cx);
    }
    fn show_said(&mut self, text: String, cx: &mut Context<Self>) {
        use gpui::AppContext as _;
        self.action_toast = Some(cx.new(|cx| crate::action_toast::ToastView::notice(None, text, cx)));
        cx.notify();
    }
    /// `push` waits for that.
    fn pull_first(&mut self, mut push: Ask, cx: &mut Context<Self>) {
        let told = std::mem::take(&mut self.sync.agent);
        let state = self.sharing_state(cx);
        if state.as_ref().is_some_and(|state| state.ahead == 0) && !self.edited() {
            // Nothing of theirs waits: the button says there is something to
            // pull now, and pulling it is another press.
            return told.failed("There are newer changes to pull first.");
        }
        let by = state.map(|s| from(&s.behind.by));
        let mut words = Words::new(
            "Pull First",
            format!("There are newer changes{}. Pull them, then push yours.", by.unwrap_or_default()),
        );
        words.yes = Some(("Pull", Some(())));
        let (at, this) = (self.at(), cx.entity().downgrade());
        cx.defer(move |cx| {
            ask_sheet::open(words, &at, cx, move |said, cx| {
                if said == Said::Answer(()) {
                    let on = push.answers_mut().and_then(|answers| answers.on.take());
                    let pull = Ask::Pull(Answers { on, ..Default::default() });
                    let _ = this.update(cx, |v, cx| v.telling(told, cx, |v, cx| v.again(pull, cx)));
                }
            });
        });
    }
    /// Puts `asked` to the person, and goes on with what they say.
    fn asked(&mut self, ask: Ask, asked: Asked, cx: &mut Context<Self>) {
        let (at, this, told) = (self.at(), cx.entity().downgrade(), std::mem::take(&mut self.sync.agent));
        if let Question::Conflicts(_) = &asked.question {
            // Only a pull waits for them; anything else is asked for again.
            if matches!(ask, Ask::Pull(_) | Ask::Receive(..)) {
                self.sync.conflicts = Some((ask.clone(), asked.clone()));
            }
            match self.ask_in_panel(&ask, &asked, told, cx) {
                Ok(()) => return self.show_sync(cx),
                Err(told) => return self.ask_in_sheet(ask, asked, told, cx),
            }
        }
        let Some(mut words) = asking::words(&asked.question) else {
            return;
        };
        let at = if in_settings(&ask) { self.at_extensions(&told, cx) } else { at };
        if let Question::GuestChange { extension, .. } = &asked.question {
            let Some(changes) = self.changed(extension) else {
                // Changed again since it was read, or not read yet.
                self.sync.agent = told;
                return self.review_change(extension.cloud_id.clone(), cx);
            };
            words.code = changes;
        }
        cx.defer(move |cx| {
            let asks = at.clone();
            ask_sheet::open(words, &at, cx, move |said, cx| {
                let say = match said {
                    Said::Answer(say) => say,
                    said => {
                        let _ = this.update(cx, |v, cx| {
                            v.sync.answers = Answers::default();
                            if said == Said::AskTheAgent {
                                v.ask_about_push(&asked, cx);
                            }
                        });
                        return;
                    }
                };
                if say == Say::UndoChange {
                    if let Ask::AddGuestChange(id, _) = ask {
                        let undo = |v: &mut Self, cx: &mut Context<Self>| { let _ = v.share(Ask::UseNewest(id), cx); };
                        let _ = this.update(cx, |v, cx| v.telling(told, cx, undo));
                    }
                    return;
                }
                let signs = asking::signs(&asked.question, say);
                let go = move |told: Told, cx: &mut App| {
                    let _ = this.update(cx, |v, cx| {
                        asking::reply(&mut v.sync.answers, &asked, say);
                        v.telling(told, cx, |v, cx| v.again(ask, cx));
                    });
                };
                if !signs {
                    return go(told, cx);
                }
                // The push asks for the yes itself, from a Mac that may.
                let window = asks.window.clone();
                super::person::ready(asks, cx, move |ready, cx| match ready {
                    Ok(()) => go(told, cx),
                    Err(why) => {
                        told.failed(&why);
                        refused("Nothing was changed.", &why, &window)
                    }
                });
            });
        });
    }
    /// The same in a sheet, for what no picture shows.
    pub(super) fn ask_in_sheet(&mut self, ask: Ask, asked: Asked, told: Told, cx: &mut Context<Self>) {
        let Question::Conflicts(conflicts) = &asked.question else { return };
        let (at, this, clashes) = (self.at(), cx.entity().downgrade(), asking::clashes(conflicts));
        let between = self.merges(&ask).map_or_else(
            || {
                let who = self.sharing_state(cx).map(|state| state.behind.by).unwrap_or_default();
                Between::people(&who.into_iter().map(|who| who.name).collect::<Vec<_>>())
            },
            |branches| Between::branches(&branches),
        );
        cx.defer(move |cx| {
            conflict_sheet::open(clashes, &between, &at, cx, move |settled, cx| {
                let _ = this.update(cx, |v, cx| match settled {
                    Settled::Choices(_) => v.telling(told, cx, |v, cx| v.conflicts_settled(ask, settled, cx)),
                    _ => v.conflicts_settled(ask, settled, cx),
                });
            });
        });
    }
    /// Does `ask` again once the person approved this Mac.
    fn approve_first(&mut self, ask: Ask, cx: &mut Context<Self>) {
        let told = std::mem::take(&mut self.sync.agent);
        let (at, this) = (self.at_extensions(&told, cx), cx.entity().downgrade());
        cx.defer(move |cx| {
            let window = at.window.clone();
            super::person::approve(at, cx, move |approved, cx| {
                let _ = this.update(cx, |v, cx| match approved {
                    Ok(true) => v.telling(told, cx, |v, cx| v.again(ask, cx)),
                    Ok(false) => {
                        (v.sync.answers, v.sync.approved) = (Answers::default(), false);
                        v.show_sync(cx);
                    }
                    Err(why) => {
                        (v.sync.answers, v.sync.approved) = (Answers::default(), false);
                        told.failed(&why);
                        refused("Nothing was changed.", &why, &window)
                    }
                });
            });
        });
    }
    /// `ask` once more, with everything the person said to it so far.
    fn again(&mut self, mut ask: Ask, cx: &mut Context<Self>) {
        if let Some(answers) = ask.answers_mut() {
            *answers = Answers { on: answers.on.take(), ..self.sync.answers.clone() };
        }
        self.share(ask, cx);
        self.show_sync(cx);
    }
    pub(super) fn conflicts_settled(&mut self, ask: Ask, settled: Settled, cx: &mut Context<Self>) {
        self.sync.then_push &= matches!(settled, Settled::Choices(_));
        let choices = match settled {
            Settled::Choices(choices) => choices,
            Settled::NotNow => return self.show_sync(cx),
            Settled::AskTheAgent => {
                self.show_sync(cx);
                return self.ask_later(
                    "The last pull of this project stopped at conflicts. Read them, and keep whichever side fits the edit best. Ask me when it isn’t clear.",
                    cx,
                );
            }
        };
        asking::answer(&mut self.sync.answers, choices);
        self.again(ask, cx);
    }
    fn ask_about_push(&mut self, asked: &Asked, cx: &mut Context<Self>) {
        if let Question::Secrets(found) = &asked.question {
            self.ask_later(&asking::take_out("Pushing this project stopped because", found), cx);
        }
    }
    /// Asks the agent once this update is over.
    pub(super) fn ask_later(&mut self, prompt: &str, cx: &mut Context<Self>) {
        self.host.borrow().send_command("agent.ask", vec![prompt.into()]);
        cx.notify();
    }
    /// What the pull couldn't bring, once.
    fn show_arrived(&mut self, arrived: Arrived, cx: &mut Context<Self>) {
        // What the pull wrote names its own fonts.
        self.refresh(cx);
        let session = self.session.clone();
        let fonts = self.new_missing_fonts(cx);
        cx.spawn(async move |this, cx| {
            let fonts = fonts.await;
            let Some(words) = missing(&arrived, &fonts) else { return };
            let _ = this.update(cx, |v, cx| {
                // The window shows another project by now: not its report.
                if v.session == session {
                    let at = v.at();
                    cx.defer(move |cx| ask_sheet::open::<()>(words, &at, cx, |_, _| {}));
                }
            });
        })
        .detach();
    }
}
/// Whose storage or plan has no room for a push, and who can do what about it.
fn no_room(error: &Error, whose: &str, owner: bool) -> Option<String> {
    let (what, own, ask) = match error.code()? {
        "storage_full" => (
            "is out of cloud storage.",
            "Make room or allow extra storage in Settings › Workspaces, then push again.",
            "Ask one of its owners to make room, then push again.",
        ),
        "plan_required" => (
            "has no plan any more, so nothing new can be pushed. Pulling and exporting still work.",
            "Get one in Settings › Workspaces, then push again.",
            "Ask one of its owners to get one, then push again.",
        ),
        _ => return None,
    };
    Some(format!("{whose} {what} {}", if owner { own } else { ask }))
}
/// Whether `ask` comes from an extension's page: what it asks and says does
/// too.
fn in_settings(ask: &Ask) -> bool {
    matches!(ask, Ask::AddGuestChange(..) | Ask::KeepTogether(..) | Ask::UseNewest(_) | Ask::LetGo(..))
}
/// `first`: nobody else had the branch until now.
fn pushed(sent: &Sent, first: bool) -> String {
    let mut text = if first && sent.changes == 0 { "Shared the branch." } else { "Pushed." }.to_owned();
    for (extension, by) in &sent.brought {
        let who = by.user.as_ref().map_or("someone", |who| who.name.as_str());
        text.push_str(&format!(" Also brought in {} change to {}.", super::whose(who), called(extension.id.as_str())));
    }
    if !sent.withheld.is_empty() {
        text.push_str(" Guests stay on the last version they could read.");
    }
    text
}
/// The extensions that `arrived`: what guests changed and is there to review,
/// or the others. `guest`: the one who pulled is a guest, who can't review
/// what another did.
fn came_with(arrived: &Arrived, guest: bool, to_review: bool) -> Vec<String> {
    let of = arrived.extensions.iter().filter(|(_, by)| to_review == (by.role.is_guest() && !guest));
    of.map(|(e, _)| called(e.id.as_str())).collect::<BTreeSet<_>>().into_iter().collect()
}
fn pulled(arrived: &Arrived, guest: bool) -> String {
    match came_with(arrived, guest, false).as_slice() {
        [] => format!("{}.", arrived.label),
        names if names.len() <= 3 => format!("{}, with {}.", arrived.label, listed(names)),
        names => format!("{}, with {} extensions.", arrived.label, names.len()),
    }
}
fn to_review(arrived: &Arrived, guest: bool) -> Option<String> {
    let theirs = came_with(arrived, guest, true);
    (!theirs.is_empty()).then(|| format!("A guest changed {}. You can review that in Settings › Mods & Extensions.", listed(&theirs)))
}
/// The report after a pull: what this Mac can't draw yet, `fonts` with it.
fn missing(arrived: &Arrived, fonts: &[FontNotice]) -> Option<Words<()>> {
    let files: Vec<Row> = arrived.files.iter().map(|f| Row::new(&f.name, "", asking::not_here(f))).collect();
    let extensions: Vec<Row> = arrived.missing.iter().map(|id| Row::new(called(id.as_str()), "", "")).collect();
    let store: Vec<Row> = arrived.store.iter().map(|s| Row::new(&s.id, "Store", "")).collect();
    let drawn = |f: &FontNotice| match f.problem {
        Problem::Different => "Different version".to_owned(),
        _ if f.drawn == f.family => here!("Can’t be read, drawn in this Mac’s").to_owned(),
        _ => format!("Drawn in {}", f.drawn),
    };
    let fonts: Vec<Row> = fonts.iter().map(|f| Row::new(&f.family, "", drawn(f))).collect();
    if [&files, &fonts, &extensions, &store].iter().all(|rows| rows.is_empty()) {
        return None;
    }
    let words = Words::new(
        "Some of This Can’t Be Drawn Here",
        here!("Everything else is up to date. Until these are here, the picture on this Mac differs from what the others see."),
    );
    Some(words.rows("Files", files).rows("Fonts", fonts).rows("Extensions", extensions).rows("From the Store", store))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::{shared::Behind, wire::{people::Role, sync::Stamp}};
    #[test]
    fn a_switch_that_is_in_the_window_cant_be_left_out() {
        let label = Some("Switched to High Tide");
        let before = didnt_finish("The disk is full.", label, None);
        assert_eq!(before.other, Some(("Leave It Out", Goes::Without)));
        let there = didnt_finish("The disk is full.", label, Some("High Tide"));
        assert_eq!((there.yes, there.other), (Some(("Try Again", Some(Goes::Again))), None));
        assert_eq!(there.title, "“Switched to High Tide” Didn’t Finish");
        assert_eq!(there.text, "This window shows “High Tide” already, but it isn’t saved yet. The disk is full.");
    }
    /// The bar has what came in; a notice only what somebody has to look at.
    #[test]
    fn what_a_guest_changed_is_told_apart_from_the_rest_of_a_pull() {
        let by = |role: &str| -> Stamp {
            serde_json::from_value(json!({"user": {"id": "kit", "name": "Kit", "avatar": null}, "as": role, "at": "2026-12-24T00:00:00.000Z"})).unwrap()
        };
        let one = |n: u32, id: &str| super::super::fake_project::extension(n, id);
        let mut arrived = Arrived { label: "Pulled changes from Kit".into(), extensions: vec![(one(1, "grain"), by("member"))], ..Default::default() };
        assert_eq!((pulled(&arrived, false).as_str(), to_review(&arrived, false)), ("Pulled changes from Kit, with Grain.", None));
        arrived.extensions = vec![(one(2, "warm-haze"), by("guest"))];
        assert_eq!(pulled(&arrived, false), "Pulled changes from Kit.");
        assert_eq!(to_review(&arrived, false).unwrap(), "A guest changed Warm Haze. You can review that in Settings › Mods & Extensions.");
        assert_eq!((pulled(&arrived, true).as_str(), to_review(&arrived, true)), ("Pulled changes from Kit, with Warm Haze.", None));
    }
    #[test]
    fn a_push_whose_bytes_are_up_says_it_finishes() {
        let ask = Ask::Push { workspace: None, answers: Answers::default() };
        let at = |phase, done| {
            let file = pm_cloud_client::transfer::FileProgress {
                sha256: pm_cloud_client::wire::Sha256::new("0".repeat(64)).unwrap(),
                name: "Shot.mov".into(),
                size: 97_000_000,
                done,
            };
            let said = moving(&ask, &Progress { phase, files: vec![file], ..Progress::default() });
            (said.title, said.tooltip, said.moving)
        };
        let said = |title: &str, tooltip: &str, share| (title.to_owned(), tooltip.to_owned(), Some(share));
        assert_eq!(at(Phase::Sending, 96_000_000), said("Pushing 98%", "1 file, 96 MB of 97 MB", Some(98)));
        assert_eq!(at(Phase::Sending, 97_000_000), said("Finishing…", "1 file, 97 MB. Almost done", None));
        assert_eq!(at(Phase::Preparing, 97_000_000), said("Pushing…", "Getting ready", None));
        assert_eq!(at(Phase::Copying, 9_700_000), said("Preparing 10%", "Making small copies of footage", Some(10)));
        assert_eq!(at(Phase::Copying, 97_000_000), said("Preparing 100%", "Making small copies of footage", Some(100)));
    }
    #[test]
    fn sharing_that_was_stopped_comes_back_where_it_was() {
        let id = "00000000-0000-4000-8000-000000000021";
        let one: Shared = serde_json::from_value(json!({
            "id": id, "name": "Launch Film", "place": {"In": "studio"}, "workspace": "Studio",
            "owner": true, "updated_ms": 1, "deleted_ms": 2,
        }))
        .unwrap();
        let words = again_words(&one);
        assert_eq!((words.title.as_str(), words.yes), ("Share “Launch Film” Again", Some(("Share Again", Uuid::new(id)))));
        assert!(words.text.contains("comes back to Studio"));
    }
    #[test]
    fn a_project_is_shared_where_it_belongs_or_where_the_person_says() {
        let one = |n: u32, name: &str, role: &str, plan: Option<&str>| -> Workspace {
            serde_json::from_value(serde_json::json!({
                "id": format!("00000000-0000-4000-8000-{n:012}"), "name": name, "default": n == 1, "role": role,
                "plan": plan, "hosts": plan.is_some(), "takesMembers": plan == Some("aero"), "members": n,
                "createdAt": "2026-12-24T00:00:00.000Z", "suspended": false, "proxiesOnly": false,
                "deletedAt": null, "goneAt": null,
            }))
            .unwrap()
        };
        let both = [one(1, "Ana’s Workspace", "owner", Some("aero")), one(2, "Studio", "member", Some("aero"))];
        // Two can have it: its own is on, and each says who is in it.
        let words = first_words("Launch Film", &both[1], false, &both);
        assert_eq!((words.title.as_str(), words.chosen, words.yes), ("Share “Launch Film”", 0, Some(("Share", None))));
        assert_eq!(words.options.iter().map(|o| o.answer.clone()).collect::<Vec<_>>(), [1, 0].map(|i: usize| First::Share(both[i].id.clone())));
        assert!(words.options[0].note.starts_with("Everyone in Studio") && words.options[1].note.starts_with("Only you"));
        let all = [one(1, "Ana’s Workspace", "owner", None), one(2, "Studio", "member", Some("aero"))];
        let words = first_words("Launch Film", &all[1], false, &all);
        assert_eq!((words.title.as_str(), words.options.len()), ("Share “Launch Film” in Studio", 0));
        assert!(words.text.starts_with("Everyone in Studio can open it"));
        assert_eq!(words.yes, Some(("Share", Some(First::Share(all[1].id.clone())))));
        assert!(first_words("X", &all[1], true, &all).text.starts_with("It moves to Studio."));
        // Moving it there from Home is sharing it; where that can't be, it isn't asked.
        let moves = move_words("Launch Film", &all[1], false).unwrap();
        assert_eq!((moves.title.as_str(), moves.yes), ("Move “Launch Film” to Studio", Some(("Move", Some(all[1].id.clone())))));
        assert!(moves.text.starts_with("Everyone in Studio can open it") && move_words("X", &all[0], false).is_none());
        // One that is shared already goes as it is; no plan there is said.
        let moves = move_words("Launch Film", &all[1], true).unwrap();
        assert!(moves.yes == Some(("Move", Some(all[1].id.clone()))) && moves.text.contains("Guests keep it"));
        assert!(move_words("X", &all[0], true).is_some_and(|words| words.yes.is_none() && words.text.contains("no plan")));
        // Its own has no plan: the plans, or one that has.
        let words = first_words("X", &all[0], false, &all);
        assert!(words.text.contains("Ana’s Workspace, which has no plan"));
        assert_eq!(words.options.iter().map(|o| o.title.as_str()).collect::<Vec<_>>(), ["Studio"]);
        assert_eq!(words.other, Some(("Show Plans", First::Plans(all[0].id.to_string()))));
        let words = first_words("X", &all[0], false, &all[..1]);
        assert_eq!(words.yes, Some(("Show Plans", Some(First::Plans(all[0].id.to_string())))));
        // Only an owner chooses a plan.
        let member = one(3, "Harbour", "member", None);
        let words = first_words("X", &member, false, std::slice::from_ref(&member));
        assert!(words.text.ends_with("Ask an owner to choose one.") && words.yes.is_none());
    }
    #[test]
    fn review_links_go_along_only_when_asked_to() {
        let all = pm_cloud_client::Cloud::new(std::sync::Arc::new(crate::collab::fake::Fake::studio())).workspaces().unwrap();
        let (own, studio) = (&all[0], &all[1]);
        assert!(links_too(studio, 0).is_none());
        let one = links_too(studio, 1).unwrap();
        assert_eq!((&*one.title, &*one.note), ("Include Its Review Link", "Everyone in Studio can read its comments and send to it."));
        assert_eq!((one.to, one.answer), (First::Share(studio.id.clone()), First::WithLinks(studio.id.clone())));
        let own = links_too(own, 3).unwrap();
        assert_eq!((&*own.title, &*own.note), ("Include Its 3 Review Links", "Whoever joins can read their comments and send to them."));
    }
    fn state(ahead: usize, changes: usize, by: &[&str]) -> State {
        let who = |s: &&str| serde_json::from_value(json!({"id": s, "name": s})).unwrap();
        let behind = Behind { changes, extensions: vec![], by: by.iter().map(who).collect(), mine: false };
        State {
            role: Role::Member,
            branch: Default::default(),
            presence: Presence::Shared,
            newest: None,
            arriving: false,
            ahead,
            behind: behind.clone(),
            newer: behind,
            pulls: vec![],
            waiting: false,
            going: vec![],
            guests_changes: vec![],
            blocked: vec![],
        }
    }
    #[test]
    fn the_titlebar_says_what_a_press_does() {
        let title = |state: &State, offline, conflicts, edited| {
            status(Some(state), offline, conflicts, edited).unwrap().title
        };
        assert_eq!(title(&state(2, 0, &[]), false, false, false), "Push");
        // What isn't saved yet goes too.
        assert_eq!(title(&state(0, 0, &[]), false, false, true), "Push");
        assert_eq!(title(&state(0, 3, &["Kit"]), false, false, false), "Pull from Kit");
        // Pull comes first.
        assert_eq!(title(&state(2, 3, &["Kit", "Sam"]), false, false, true), "Pull from 2 People");
        assert_eq!(title(&state(0, 4, &["A", "B", "C"]), false, false, false), "Pull from 3 People");
        assert_eq!(title(&state(0, 1, &[]), false, false, false), "Pull");
        assert_eq!(title(&state(0, 0, &[]), false, false, false), "Up to Date");
        assert_eq!(title(&state(2, 3, &["Kit"]), true, false, true), "Offline");
        // A branch made here can go before anything on it changed.
        assert_eq!(title(&State { presence: Presence::OnlyHere, ..state(0, 0, &[]) }, false, false, false), "Push");
        // One that was taken away comes back first, whatever there is to push.
        let gone = pm_cloud_client::shared::Removed {
            id: Default::default(),
            name: "Short".into(),
            newest: None,
            by: Some(("Ana".into(), pm_cloud_client::wire::Time(0))),
        };
        let gone = State { presence: Presence::Removed(gone), ..state(2, 0, &[]) };
        assert_eq!(title(&gone, false, false, true), "Bring Back");
        assert_eq!(title(&gone, true, false, true), "Offline");
        assert_eq!(title(&state(0, 3, &["Kit"]), true, true, false), "Conflicts");
        assert_eq!(status(None, false, false, true), None);
        // Opened without the cloud: only a shared project needs it.
        assert_eq!(status(None, true, false, true).unwrap().title, "Offline");
    }
    #[test]
    fn a_pull_that_was_undone_is_offered_again() {
        let id = |n: &str| pm_ext_history::ObjectId::from_hex(n.repeat(40).as_bytes()).unwrap();
        let mut state = state(0, 1, &["Ada"]);
        state.pulls = serde_json::from_value(json!([
            {"from": id("a").to_string(), "to": id("b").to_string(), "before": null, "changes": 3, "by": [{"id": "sam", "name": "Sam"}]},
        ]))
        .unwrap();
        let shown = |held| status(Some(&state.clone().at(held)), false, false, true).unwrap();
        assert_eq!((shown(Some(id("b"))).title, shown(None).title), ("Pull from Ada".into(), "Pull from 2 People".into()));
        // The undo itself is nothing to push.
        assert_eq!(shown(None).tooltip, "See what’s new from Ada and Sam");
    }
    #[test]
    fn a_project_the_person_was_removed_from_isnt_called_up_to_date() {
        let title = |status: &Status| shown(status, status.state.as_ref(), false, false, false).unwrap().title;
        let gone = pm_cloud_client::Refusal { status: 404, code: "not_found".into(), reason: None, retry_after: None, sync: None };
        let mut seen = Status::default();
        seen.saw(Ok(Some(state(0, 0, &[]))));
        assert_eq!(title(&seen), "Up to Date");
        seen.saw(Err(Error::Refused(gone)));
        assert_eq!(title(&seen), "Not Shared");
        // No network says nothing of it; being let in again does.
        seen.saw(Err(Error::Offline));
        assert_eq!(title(&seen), "Not Shared");
        seen.saw(Ok(Some(state(0, 0, &[]))));
        assert_eq!(title(&seen), "Up to Date");
    }
}
