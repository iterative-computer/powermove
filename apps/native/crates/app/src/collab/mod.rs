//! Workspaces and shared projects, as everything in the app shows them: what
//! the cloud last said of who is signed in, read again when it may have
//! changed, and kept on this Mac so Home lists their projects offline.
//!
//! Calls go through [`run`]: on a thread of their own, one answer back on the
//! main one. Views read [`Collab`] and say what they need in words from the
//! cloud's own errors.
use crate::library_surface::places::{Place, Scope, Shared};
use gpui::{App, Global};
use pm_cloud_client::{
    Cloud, Error,
    wire::{
        Uuid,
        people::{Notice, Notices, Project, ReceivedInvite, Role, Workspace, WorkspaceRole},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

pub mod agent;
mod ahead;
pub mod ask_render;
pub mod ask_sheet;
mod asking;
pub mod avatars;
mod branches;
mod changes_panel;
#[cfg(target_os = "macos")]
mod choices;
mod clashes;
pub(crate) mod compared;
pub mod conflict_sheet;
pub mod extensions;
#[cfg(debug_assertions)]
pub mod fake;
#[cfg(debug_assertions)]
mod fake_links;
#[cfg(debug_assertions)]
pub mod fake_project;
#[cfg(debug_assertions)]
mod fake_renders;
#[cfg(debug_assertions)]
pub mod fake_reviews;
mod finds;
pub(crate) mod form;
mod held;
pub(crate) mod history;
mod history_panel;
pub mod history_sheet;
pub mod invite_sheet;
pub mod library;
pub mod notices;
pub mod payer;
mod paying;
pub mod person;
pub(crate) mod picture;
#[cfg(target_os = "macos")]
pub mod picture_sheet;
#[cfg_attr(not(target_os = "macos"), path = "playing_absent.rs")]
mod playing;
pub mod render_sheet;
pub mod renders;
pub mod report_sheet;
mod review_links;
pub mod settings;
pub mod share_sheet;
mod small_sheet;
pub mod sync;
pub mod team_sheet;
pub mod told;
#[cfg(test)]
mod words_tests;

/// `path` as a row says it: from `~` when it is in the person's home.
pub(crate) fn shown_path(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_deref().and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}
/// In the profile.
const FILE: &str = "workspaces.json";
/// How long what was read stands before Home or the app coming forward asks
/// again.
const FRESH: Duration = Duration::from_secs(30);

/// What the cloud says of the person's workspaces, all at once.
#[derive(Clone, Debug, Default)]
pub struct Lists {
    pub workspaces: Vec<Workspace>,
    pub shared: Vec<Shared>,
    pub invites: Vec<ReceivedInvite>,
    pub notices: Vec<Notice>,
}
impl Lists {
    /// How many invites and notices, of those Notices lists, are new to the
    /// person.
    pub fn waiting(&self) -> usize {
        let known = notices::known(&self.notices).into_iter();
        known.filter(|(notice, _)| notice.read_at.is_none()).count() + self.invites.len()
    }
}
/// What is kept of it on this Mac, for the account it was read for.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    account: String,
    #[serde(default)]
    workspaces: Vec<(String, String)>,
    shared: Vec<Shared>,
}
pub struct Collab {
    /// `None` signed out.
    account: Option<String>,
    lists: Option<Lists>,
    scope: Scope,
    reading: bool,
    again: bool,
    read_at: Option<Instant>,
    /// The notices there were at the last read: a newer one is news.
    seen: Option<BTreeSet<String>>,
    /// Those the cloud was told the person has read.
    looked: BTreeSet<Uuid>,
    error: Option<Error>,
    profile: PathBuf,
    page: settings::Page,
    /// The Library's part of Settings.
    library: library::Page,
    #[cfg(test)]
    cloud: Option<Cloud>,
}
impl Global for Collab {}

fn signed_out(profile: &std::path::Path) -> Collab {
    Collab {
        account: None,
        lists: None,
        scope: Scope::default(),
        reading: false,
        again: false,
        read_at: None,
        seen: None,
        looked: BTreeSet::new(),
        error: None,
        profile: profile.to_owned(),
        page: Default::default(),
        library: Default::default(),
        #[cfg(test)]
        cloud: None,
    }
}
/// Someone is signed in, to `cloud`.
#[cfg(test)]
pub fn signed_in_to(cloud: Cloud, cx: &mut App) {
    let account = Some(fake::ME.to_owned());
    cx.set_global(Collab { account, cloud: Some(cloud), ..signed_out(std::path::Path::new("")) });
}
#[cfg(test)]
fn stand_in(workspaces: Vec<Workspace>, page: settings::Page, cx: &mut App) {
    let lists = Lists { workspaces, shared: vec![], invites: vec![], notices: vec![] };
    cx.set_global(Collab { lists: Some(lists), page, ..signed_out(std::path::Path::new("")) });
}
/// Starts following who is signed in. Once, at launch.
pub fn init(profile: &std::path::Path, cx: &mut App) {
    extensions::read_names(profile);
    cx.set_global(signed_out(profile));
    crate::cloud::on_change(cx, account_changed);
    let who = crate::cloud::identity(cx);
    account_changed(who, cx);
}
fn account_changed(who: Option<String>, cx: &mut App) {
    let collab = cx.global_mut::<Collab>();
    if collab.account == who {
        return;
    }
    let kept: Kept = (std::fs::read(collab.profile.join(FILE)).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    collab.scope = match &who {
        Some(who) if *who == kept.account => {
            Scope { workspaces: kept.workspaces, shared: kept.shared, ..Default::default() }
        }
        _ => Default::default(),
    };
    collab.account = who.clone();
    collab.lists = None;
    collab.read_at = None;
    collab.seen = None;
    collab.error = None;
    cx.global_mut::<Collab>().library = Default::default();
    settings::forget(cx);
    let profile = cx.global::<Collab>().profile.clone();
    crate::review::links::signed_in(who, &profile, cx);
    refresh(cx);
    changed(cx);
}
/// The cloud's calls for who is signed in.
pub fn cloud(cx: &App) -> Option<Cloud> {
    let collab = cx.try_global::<Collab>()?;
    collab.account.as_ref()?;
    #[cfg(test)]
    if collab.cloud.is_some() {
        return collab.cloud.clone();
    }
    #[cfg(debug_assertions)]
    if let Some(fake) = fake::cloud() {
        return Some(fake);
    }
    crate::cloud::shared_projects(cx)
}
pub fn lists(cx: &App) -> Option<&Lists> {
    cx.try_global::<Collab>()?.lists.as_ref()
}
/// What Home needs to list the projects of `place`. `None` signed out.
pub fn scope(place: &Place, cx: &App) -> Option<Arc<Scope>> {
    let collab = cx.try_global::<Collab>()?;
    collab.account.as_ref()?;
    // One left or deleted is no place to stand in.
    let all = collab.lists.as_ref().map(|l| l.workspaces.as_slice()).unwrap_or_default();
    let with_others = all.iter().filter(|w| w.members > 1).map(|w| w.id.to_string()).collect();
    Some(Arc::new(Scope { place: collab.scope.at(place), with_others, ..collab.scope.clone() }))
}
/// Why nothing is known of the account's workspaces, when a read said so.
pub(crate) fn unread(cx: &App) -> Option<String> {
    let collab = cx.try_global::<Collab>()?;
    collab.error.as_ref().filter(|_| collab.lists.is_none()).map(why)
}
pub fn workspace<'a>(id: &str, cx: &'a App) -> Option<&'a Workspace> {
    lists(cx)?.workspaces.iter().find(|w| w.id.as_str() == id)
}
/// What is deleted along with the person's account, when that is more than an
/// empty workspace nobody else is in.
pub fn goes_with_account(cx: &App) -> Option<String> {
    let lists = lists(cx)?;
    let mut alone = lists.workspaces.iter().filter(|w| {
        w.deleted_at.is_none() && w.role == WorkspaceRole::Owner && w.members == 1
    });
    let (first, more) = (alone.next()?, alone.next().is_some());
    if more {
        return Some("The workspaces only you are in go with it, along with their projects and extensions in the cloud.".into());
    }
    let place = Place::In(first.id.to_string());
    let holds = lists.shared.iter().any(|p| p.place == place);
    holds.then(|| format!("“{}” goes with it, along with its projects and extensions in the cloud.", first.name))
}

/// Asks how many review links end with the person's account, and does `then`:
/// theirs of projects nobody shared, and all in the workspaces that go too.
pub fn links_that_go(cx: &mut App, then: impl FnOnce(usize, &mut App) + 'static) {
    let me = person::account(cx).unwrap_or_default();
    let mut all = lists(cx).map(|l| l.workspaces.clone()).unwrap_or_default();
    all.retain(|w| w.deleted_at.is_none());
    if all.is_empty() {
        return then(0, cx);
    }
    let count = move |cloud: &Cloud| {
        let of = |w: &Workspace| {
            let links = review_links::read(cloud, &w.id).unwrap_or_default();
            match w.role == WorkspaceRole::Owner && w.members == 1 {
                true => links.len(),
                false => review_links::only_theirs(&links, &me),
            }
        };
        Ok(std::thread::scope(|s| {
            let asked: Vec<_> = all.iter().map(|w| s.spawn(move || of(w))).collect();
            asked.into_iter().map(|one| one.join().unwrap_or_default()).sum()
        }))
    };
    run(cx, count, move |links: Result<usize, Error>, cx| then(links.unwrap_or_default(), cx));
}
/// What closing the account says of them; empty for none.
pub fn links_that_end(links: usize) -> String {
    review_links::that_end(links, "")
}

/// `call` on a thread of its own; `done` with its answer on the main one.
/// Signed out, nothing is called.
pub fn run<T: Send + 'static>(
    cx: &mut App,
    call: impl FnOnce(&Cloud) -> Result<T, Error> + Send + 'static,
    done: impl FnOnce(Result<T, Error>, &mut App) + 'static,
) {
    let Some(cloud) = cloud(cx) else {
        return done(Err(Error::SignedOut), cx);
    };
    let (tx, rx) = async_channel::bounded(1);
    let spawned = std::thread::Builder::new().name("pm-shared".into()).spawn(move || {
        let _ = tx.send_blocking(call(&cloud));
    });
    if let Err(e) = spawned {
        return done(Err(Error::Here(e.to_string())), cx);
    }
    cx.spawn(async move |cx| {
        let answer = rx.recv().await.unwrap_or(Err(Error::Unexpected));
        cx.update(|cx| done(answer, cx));
    })
    .detach();
}

/// Reads it all again, unless it was just read.
pub fn refresh_if_old(cx: &mut App) {
    let old = |c: &Collab| c.read_at.is_none_or(|at| at.elapsed() > FRESH);
    if cx.try_global::<Collab>().is_some_and(old) {
        refresh(cx);
    }
}
#[cfg(test)]
pub fn read_long_ago(cx: &mut App) {
    cx.global_mut::<Collab>().read_at = Instant::now().checked_sub(FRESH * 2);
}
/// Reads it all again. Asked for while reading, it reads once more after.
pub fn refresh(cx: &mut App) {
    let Some(account) = cx.try_global::<Collab>().and_then(|c| c.account.clone()) else {
        return;
    };
    let collab = cx.global_mut::<Collab>();
    if collab.reading {
        collab.again = true;
        return;
    }
    collab.reading = true;
    run(cx, read, move |answer, cx| {
        let collab = cx.global_mut::<Collab>();
        collab.reading = false;
        let again = std::mem::take(&mut collab.again);
        // Someone else signed in meanwhile: theirs is still to be read.
        if collab.account.as_ref() != Some(&account) {
            return refresh(cx);
        }
        collab.read_at = Some(Instant::now());
        let mut moved = false;
        match answer {
            Ok(lists) => {
                collab.error = None;
                // Let in somewhere, or not any more.
                let places = |lists: &Lists| -> BTreeMap<_, _> {
                    lists.shared.iter().map(|p| (p.id.clone(), p.place.clone())).collect()
                };
                moved = collab.lists.as_ref().is_some_and(|before| places(before) != places(&lists));
                collab.scope.workspaces = names(&lists.workspaces);
                collab.scope.shared = lists.shared.clone();
                keep(collab, account);
                let now = lists.notices.iter().map(|notice| notice.id.to_string()).collect();
                let seen = collab.seen.replace(now);
                let news: Vec<_> = (lists.notices.iter())
                    .filter(|notice| seen.as_ref().is_some_and(|seen| !seen.contains(notice.id.as_str())))
                    .filter_map(|notice| {
                        let title = notices::aloud(&notice.kind, &notice.detail)?;
                        Some((notice.id.to_string(), title, notices::text(&notice.kind, &notice.detail)?))
                    })
                    .collect();
                collab.lists = Some(lists);
                settings::follow(cx);
                for (id, title, body) in news {
                    crate::notifications::from_others(&id, title, &body, cx);
                }
            }
            Err(error) => collab.error = Some(error),
        }
        changed(cx);
        if moved {
            cx.defer(|cx| {
                for editor in crate::entry::editors(cx) {
                    editor.update(cx, |editor, cx| editor.look_again(cx));
                }
            });
        }
        if again {
            refresh(cx);
        }
    });
}
fn keep(collab: &Collab, account: String) {
    let kept = Kept {
        account,
        workspaces: collab.scope.workspaces.clone(),
        shared: collab.scope.shared.clone(),
    };
    let written = serde_json::to_vec(&kept)
        .map_err(std::io::Error::other)
        .and_then(|bytes| pm_agents::runtime::atomic_write(&collab.profile.join(FILE), &bytes));
    if let Err(e) = written {
        eprintln!("workspaces.json: {e}");
    }
}
/// The one made with the account, then by name.
fn sort(all: &mut [Workspace]) {
    all.sort_by_key(|w| (!w.default, w.name.to_lowercase()));
}
/// Those the person is in.
fn names(all: &[Workspace]) -> Vec<(String, String)> {
    let there = all.iter().filter(|w| w.deleted_at.is_none());
    there.map(|w| (w.id.to_string(), w.name.clone())).collect()
}
fn read(cloud: &Cloud) -> Result<Lists, Error> {
    let mut workspaces = cloud.workspaces()?;
    sort(&mut workspaces);
    let mut shared = vec![];
    for workspace in workspaces.iter().filter(|w| w.deleted_at.is_none()) {
        shared.extend(cloud.workspace_projects(&workspace.id, false)?);
        if workspace.role == WorkspaceRole::Owner {
            shared.extend(cloud.workspace_projects(&workspace.id, true)?);
        }
    }
    let with_me = cloud.shared_projects()?;
    shared.extend(with_me.into_iter().map(|found| found.project));
    let Notices { items, .. } = cloud.notices()?;
    Ok(Lists {
        shared: shared.iter().map(listed).collect(),
        invites: cloud.invites()?,
        notices: items,
        workspaces,
    })
}
fn listed(project: &Project) -> Shared {
    Shared {
        id: project.id.to_string(),
        name: project.name.clone(),
        place: match project.role {
            Role::Guest => Place::WithMe,
            _ => Place::In(project.workspace.id.to_string()),
        },
        workspace: project.workspace.name.clone(),
        owner: project.role == Role::Owner,
        updated_ms: project.updated_at.0,
        deleted_ms: project.deleted_at.map(|at| at.0),
        picture: project.picture.as_ref().map(Uuid::to_string),
    }
}
/// What was read, or the person, changed: every Home and Settings follow.
fn changed(cx: &mut App) {
    // Deferred: it may come from inside one of theirs.
    cx.defer(|cx| {
        for editor in crate::entry::editors(cx) {
            let (library, shown) = (editor.read(cx).library.clone(), editor.read(cx).home_visible);
            if let Some(library) = library {
                library.update(cx, |library, cx| library.workspaces_changed(shown, cx));
            }
            editor.update(cx, |editor, cx| {
                editor.tell_payer(cx);
                editor.send_first_picture(cx);
                editor.update_builtins(cx);
            });
        }
    });
}

/// The person looks at their notices: at those known now, and, for as long as
/// they do, at what each read brings.
pub fn read_notices(cx: &mut App) {
    let Some(collab) = cx.try_global::<Collab>() else {
        return;
    };
    let new = |n: &&Notice| n.read_at.is_none() && !collab.looked.contains(&n.id);
    let ids: Vec<Uuid> = (collab.lists.iter())
        .flat_map(|l| l.notices.iter().filter(new))
        .map(|n| n.id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    let told = ids.clone();
    run(cx, move |cloud| cloud.read_notices(&told), |answer, cx| {
        // Not told, they stay new: the next look tells it again.
        if answer.is_ok() {
            cx.global_mut::<Collab>().looked.extend(ids);
            refresh(cx);
        }
    });
}
/// A project was moved to another workspace: that one pays from now on.
pub fn moved(cx: &mut App) {
    changed(cx);
}
/// A workspace just made or joined, before the next read says so.
pub fn joined(workspace: &Workspace, cx: &mut App) {
    let collab = cx.global_mut::<Collab>();
    if let Some(lists) = collab.lists.as_mut()
        && !lists.workspaces.iter().any(|w| w.id == workspace.id)
    {
        lists.workspaces.push(workspace.clone());
        sort(&mut lists.workspaces);
        collab.scope.workspaces = names(&lists.workspaces);
    }
    changed(cx);
    refresh(cx);
}
/// Why something wasn't done, for the person who asked.
pub fn why(error: &Error) -> String {
    let Error::Refused(refusal) = error else {
        return error.to_string();
    };
    let limit = |what: &str| format!("That’s as many {what} as an account or workspace can have.");
    match (refusal.code.as_str(), refusal.reason.as_deref()) {
        ("no_such_handle", _) => "Nobody has this handle. Try their email address.".into(),
        ("already_in", _) => "They’re already here.".into(),
        ("last_owner", _) => "A workspace needs an owner. Make someone else an owner first.".into(),
        ("last_workspace", _) => LAST.into(),
        ("has_members", _) => "Aerolite is for one person, and others are in this workspace or invited to it.".into(),
        ("invite_closed", _) => "This invite isn’t open any more. Ask for a new one.".into(),
        ("project_exists", _) => "This project was shared again since. Open that one.".into(),
        ("has_extensions", _) => "It uses extensions that belong to the workspace it’s in. Duplicate it, and share the copy there.".into(),
        ("bad_code", _) => "That code isn’t right, or it’s too old. Ask for a new one.".into(),
        ("email_blocked", _) => "We can’t email you a code: an earlier email came back or was marked as spam. Write to hello@iterative.computer.".into(),
        ("in_use", _) => "A project still uses this.".into(),
        ("not_cardholder", _) => "Another owner’s card pays for this workspace, so only they can change that.".into(),
        ("payment_disputed", _) => "A payment for storage is disputed. Nothing can be added until that is settled.".into(),
        ("limit_too_high", _) => "That’s more than this workspace can have yet. Choose less.".into(),
        ("limit_reached", Some("workspaces")) => "That’s as many workspaces as an account can have.".into(),
        ("limit_reached", Some("members")) => limit("people"),
        ("limit_reached", Some("guests")) => limit("guests"),
        ("limit_reached", Some("projects")) => limit("projects"),
        ("limit_reached", _) => "This is as many as there can be.".into(),
        _ => error.to_string(),
    }
}
/// Why the only one can't go.
pub const LAST: &str = "You always keep a workspace of your own, and this is the only one.";
/// Whether another workspace can be made that could ever have others in it:
/// that needs Aero, and it has to be on sale.
pub fn can_make_another(cx: &App) -> bool {
    let account = crate::cloud::fact(cx);
    let plans = account["billing"]["plans"].as_array();
    plans.is_some_and(|plans| plans.iter().any(|plan| plan["id"] == AERO))
}
/// “Kit’s”, and “Harbour Films’”.
pub fn whose(name: &str) -> String {
    let s = if name.ends_with(['s', 'S']) { "" } else { "s" };
    format!("{name}’{s}")
}
/// The plan that lets others in.
const AERO: &str = "aero";

/// `Jan 7`, or `Jan 7, 2028` in another year.
pub fn day(at: pm_cloud_client::wire::Time) -> String {
    let year = |ms: i64| ms.div_euclid(31_556_952_000);
    let now = pm_kernel::locks::now_ms() as i64;
    dated(at, if year(at.0) == year(now) { "MMMd" } else { "MMMdyyyy" })
}
/// `January 7, 2028`.
pub fn full_day(at: pm_cloud_client::wire::Time) -> String {
    dated(at, "MMMMdyyyy")
}
#[cfg(target_os = "macos")]
fn dated(at: pm_cloud_client::wire::Time, template: &str) -> String {
    use objc2_foundation::{NSDate, NSDateFormatter, NSString};
    let formatter = NSDateFormatter::new();
    formatter.setLocalizedDateFormatFromTemplate(&NSString::from_str(template));
    let date = NSDate::dateWithTimeIntervalSince1970(at.0 as f64 / 1000.);
    formatter.stringFromDate(&date).to_string()
}
#[cfg(target_os = "linux")]
fn dated(at: pm_cloud_client::wire::Time, template: &str) -> String {
    use crate::platform::{Date, date};
    let kind = match template {
        "MMMd" => Date::MonthDay,
        "MMMMdyyyy" => Date::FullDay,
        _ => Date::Day,
    };
    date(kind, at.0.div_euclid(1000))
}
/// Development review link `powermove://review/collab/<sheet>`: one of the
/// sheets, on the front window, with what the made-up cloud has.
#[cfg(debug_assertions)]
pub fn review(sheet: &str, cx: &mut App) {
    let editor = crate::entry::editors(cx).into_iter().next();
    let (Some(editor), Some(lists)) = (editor, lists(cx).cloned()) else {
        return;
    };
    let at = editor.read(cx).at();
    if let Some(state) = sheet.strip_prefix("library/") {
        return crate::library_sync::review(state, cx);
    }
    if let Some(state) = sheet.strip_prefix("project/") {
        fake_project::show(state);
        return editor.update(cx, |v, cx| {
            v.sync = Default::default();
            if state == "small" {
                v.review_small(cx);
            }
            crate::sharing::look_afresh(v, cx)
        });
    }
    if let Some(state) = sheet.strip_prefix("render/") {
        fake::show_render(state);
        if state.starts_with("to-me")
            && let (Ok(project), Ok(render)) = (id(&fake::id(fake_renders::PROJECT)), id(&fake::id(fake_renders::THEIRS)))
        {
            render_sheet::open(&project, &render, at, cx);
        }
        return;
    }
    match sheet {
        "team" => team_sheet::open("", Default::default(), &at.window, &at.tokens, cx, |_, _| {}),
        "invite" => {
            if let Some(invite) = lists.invites.first() {
                invite_sheet::open(invite.id.as_str(), &at.window, &at.tokens, cx, |_, _| {});
            }
        }
        "invite-to-team" => {
            if let Some(team) = lists.workspaces.into_iter().find(|w| w.members > 1) {
                share_sheet::invite_to_workspace(team, Default::default(), at, cx);
            }
        }
        // The project whose name starts so.
        name => {
            let named = lists.shared.iter().find(|p| p.name.starts_with(name));
            if let Some(Ok(project)) = named.map(|p| id(&p.id)) {
                share_sheet::open(&project, Default::default(), at, cx);
            }
        }
    }
}
/// An id the cloud gave, kept as text.
pub fn id(text: &str) -> Result<Uuid, Error> {
    Uuid::new(text).ok_or(Error::Unexpected)
}
