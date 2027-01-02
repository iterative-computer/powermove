//! Settings › Workspaces and Settings › Account › Approved Computers: what the
//! cloud says of one workspace, as rows, and what pressing them does.
use pm_environment::{here, words::HERE};
use super::{
    extensions::{called, made},
    notices::verified,
    paying,
    person::{self, At, agreed},
    review_links, share_sheet,
    told::Told,
};
use crate::{
    alert::{Alert, Button},
    library_surface::places::Place,
};
use gpui::App;
use pm_agents::inference::{Billing, BillingAnswer, Status, parse_billing};
use pm_cloud_client::{
    Cloud, Error,
    person::Action,
    wire::{
        Sha256, Time, Uuid,
        people::{Activity, Mac, MacState, Macs, Person, Project, Role, Workspace, WorkspaceDetail, WorkspaceMember, WorkspaceRole},
        reviews::ReviewRow,
        sync::{EndingWhy, ExtensionTree, OldMedia, Storage},
    },
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};

/// Activity shown before Show More.
const LINES: usize = 12;

/// All of one workspace.
#[derive(Clone, Debug)]
pub struct Read {
    pub detail: WorkspaceDetail,
    /// Each shared project's guests.
    pub guests: Vec<(Project, Vec<Person>)>,
    /// The review links the person may know of.
    pub reviews: Vec<ReviewRow>,
    pub storage: Option<Storage>,
    pub old: Vec<OldMedia>,
    pub activity: Vec<Activity>,
    pub before: Option<String>,
    pub billing: Option<Billing>,
    /// The plan it moves to when this month ends.
    pub next_plan: Option<String>,
    pub blocked: Vec<Blocked>,
}
/// A version that isn't loaded for anyone in the workspace.
#[derive(Clone, Debug)]
pub struct Blocked {
    pub version: ExtensionTree,
    /// What the project's files call it, and its name.
    pub extension: String,
    pub name: String,
    /// When it was made, where that is known.
    made: Option<Time>,
    /// No owner blocked it, but one it was made from.
    derived: bool,
}
/// What the page shows and what it waits for.
#[derive(Default)]
pub struct Page {
    /// The workspace chosen on the page; the first until they choose.
    at: Option<String>,
    /// Where the person was in the app when the page last followed them.
    from: Option<Place>,
    /// Something opens Settings for the workspace in `at`.
    asked: bool,
    /// The one last read, or being read.
    about: Option<String>,
    read: Option<Read>,
    /// The other workspaces as last read, by id: shown at once when chosen,
    /// while they are read again.
    kept: BTreeMap<String, Read>,
    macs: Option<Macs>,
    /// This Mac's key, to say which row it is.
    here: Option<String>,
    /// The workspaces being read, and whether to read each once more after.
    reading: BTreeMap<String, bool>,
    read_at: Option<Instant>,
    error: Option<String>,
    /// The row something is being done for, and what went wrong with one.
    busy: Option<String>,
    failed: Option<(String, String)>,
    /// The payment page open in the browser: whose, and whether it is a checkout.
    paying: Option<(String, bool)>,
    more: bool,
    more_links: bool,
}
fn page(cx: &mut App) -> &mut Page {
    &mut cx.global_mut::<super::Collab>().page
}
/// The workspace the page is about.
fn chosen(cx: &App) -> Option<Workspace> {
    let lists = super::lists(cx)?;
    let at = cx.global::<super::Collab>().page.at.as_deref();
    let named = lists.workspaces.iter().find(|w| Some(w.id.as_str()) == at);
    named.or_else(|| lists.workspaces.first()).cloned()
}
/// Stands the page on the workspace Home lists.
pub fn stand_on(place: &Place, cx: &mut App) {
    if !cx.has_global::<super::Collab>() {
        return;
    }
    let at = match place {
        Place::In(id) if !id.is_empty() => Some(id.clone()),
        _ => None,
    };
    choose(at, cx);
}
/// Settings is opened, or comes forward, by someone who is in `place`: the page
/// is about that workspace. In a window that was open (`new` is false) one
/// chosen there stays, until they are somewhere else.
pub fn opened(place: Place, new: bool, cx: &mut App) {
    if !cx.has_global::<super::Collab>() {
        return;
    }
    let page = page(cx);
    let moved = page.from.as_ref() != Some(&place) && matches!(place, Place::In(_));
    page.from = Some(place.clone());
    if !std::mem::take(&mut page.asked) && (new || moved) {
        stand_on(&place, cx);
    } else {
        refresh_if_old(cx);
    }
}
pub(super) fn choose(at: Option<String>, cx: &mut App) {
    let page = page(cx);
    if page.at != at {
        page.at = at;
        if let Some(read) = page.read.take() {
            page.kept.insert(read.detail.workspace.id.to_string(), read);
        }
        (page.error, page.failed) = (None, None);
        (page.more, page.more_links) = (false, false);
    }
    page.read_at = None;
    let now = chosen(cx).map(|w| w.id.to_string());
    let page = self::page(cx);
    if page.read.is_none() {
        page.read = now.and_then(|id| page.kept.remove(&id));
    }
    refresh(cx);
}
/// The workspaces were read: the page goes on with the first when the one it
/// was about was left or deleted.
pub(super) fn follow(cx: &mut App) {
    let now = chosen(cx).map(|w| w.id.to_string());
    let about = &page(cx).about;
    if now.is_some() && about.is_some() && *about != now {
        choose(now, cx);
    }
}
pub(super) fn forget(cx: &mut App) {
    *page(cx) = Page::default();
}
/// Reads the page again, unless it was just read.
pub fn refresh_if_old(cx: &mut App) {
    let old = |c: &super::Collab| c.page.read_at.is_none_or(|at| at.elapsed() > super::FRESH);
    if cx.try_global::<super::Collab>().is_some_and(old) {
        refresh(cx);
    }
}
/// Reads the page's workspace and the account's Macs again.
pub fn refresh(cx: &mut App) {
    let Some(workspace) = chosen(cx) else {
        return;
    };
    page(cx).about = Some(workspace.id.to_string());
    look(workspace, true, cx);
}
/// Reads the next workspace nothing is known of, so that choosing it shows it.
fn look_ahead(cx: &mut App) {
    /// Of somebody in very many, the rest are read when chosen.
    const AHEAD: usize = 12;
    let Some(all) = super::lists(cx).map(|l| l.workspaces.clone()) else {
        return;
    };
    let page = page(cx);
    let known = |id: &str| page.about.as_deref() == Some(id) || page.kept.contains_key(id) || page.reading.contains_key(id);
    if let Some(next) = all.into_iter().take(AHEAD).find(|w| w.deleted_at.is_none() && !known(w.id.as_str())) {
        look(next, false, cx);
    }
}
/// Reads `workspace`, and with `macs` the account's Macs.
fn look(workspace: Workspace, macs: bool, cx: &mut App) {
    let about = workspace.id.clone();
    if let Some(again) = page(cx).reading.get_mut(about.as_str()) {
        *again = true;
        return;
    }
    page(cx).reading.insert(about.to_string(), false);
    let keys = person::person(cx);
    super::run(
        cx,
        move |cloud| {
            // Here too: a keyring may take its time.
            let here = keys.and_then(|(_, keys)| keys.fingerprint().ok().flatten());
            // Either is shown without the other.
            Ok(std::thread::scope(|s| {
                let macs = macs.then(|| s.spawn(|| cloud.macs()));
                (read(cloud, &workspace), macs.map(joined), here)
            }))
        },
        move |answer, cx| {
            let now = chosen(cx).is_some_and(|w| w.id == about);
            // Its plan ended, someone was made an owner, they were removed: the
            // rest of the app is behind too. One not listed is of an account
            // that signed out, or was left meanwhile.
            let listed = super::lists(cx).and_then(|l| l.workspaces.iter().find(|w| w.id == about)).cloned();
            let page = page(cx);
            let again = page.reading.remove(about.as_str()) == Some(true);
            let (read, macs, here) = match answer {
                Ok(all) => all,
                Err(error) => (Err(error.clone()), Some(Err(error)), None),
            };
            if now {
                page.read_at = Some(Instant::now());
            }
            if let Some(Ok(macs)) = macs && listed.is_some() {
                page.here = here;
                page.macs = Some(macs);
            }
            let behind = match &read {
                Ok(read) => listed.as_ref().is_some_and(|w| *w != read.detail.workspace),
                Err(error) => listed.is_some() && error.code() == Some("not_found"),
            };
            let known = read.is_ok();
            match read {
                Ok(read) if now => {
                    // The plan it was waiting for.
                    let subscribed = read.billing.as_ref().is_some_and(Billing::subscribed);
                    let paid = subscribed && page.paying.take_if(|(id, buying)| *buying && *id == about.as_str()).is_some();
                    (page.read, page.error) = (Some(read), None);
                    if paid {
                        crate::library_sync::sync(cx);
                    }
                }
                Ok(read) if listed.is_some() => {
                    page.kept.insert(about.to_string(), read);
                }
                Err(error) if now => page.error = Some(super::why(&error)),
                _ => {}
            }
            if behind {
                super::refresh(cx);
            }
            super::changed(cx);
            if again && now {
                refresh(cx);
            } else if known {
                look_ahead(cx);
            }
        },
    );
}
/// What a workspace pays, and the plan it moves to when this month ends.
pub fn billing(cloud: &Cloud, id: &Uuid) -> Result<(Option<Billing>, Option<String>), Error> {
    let billing = cloud.billing_now(id)?;
    let next = billing["nextPlan"].as_str().map(str::to_owned);
    Ok(match parse_billing(200, billing.to_string().as_bytes()) {
        Ok(BillingAnswer::Billing(billing)) => (Some(billing), next),
        _ => (None, None),
    })
}
pub fn read(cloud: &Cloud, workspace: &Workspace) -> Result<Read, Error> {
    let id = &workspace.id;
    // The cloud answers nothing about a deleted one but that it can be
    // restored, and of a suspended one only what it pays.
    if workspace.deleted_at.is_some() || workspace.suspended {
        let (billing, next_plan) = if workspace.suspended { billing(cloud, id)? } else { (None, None) };
        return Ok(Read {
            detail: WorkspaceDetail { workspace: workspace.clone(), people: vec![], invites: vec![], extensions: vec![] },
            guests: vec![],
            reviews: vec![],
            storage: None,
            old: vec![],
            activity: vec![],
            before: None,
            billing,
            next_plan,
            blocked: vec![],
        });
    }
    let owner = workspace.role == WorkspaceRole::Owner;
    // Each is a trip to the cloud and back, so they all go at once.
    std::thread::scope(|s| {
        let detail = s.spawn(|| cloud.workspace(id));
        let projects = s.spawn(|| of_projects(cloud, id));
        // What everyone did is for its owners.
        let activity = owner.then(|| s.spawn(|| cloud.activity(id, None)));
        let old = owner.then(|| s.spawn(|| cloud.old_media(id)));
        let storage = s.spawn(|| cloud.storage(id));
        let reviews = s.spawn(|| review_links::read(cloud, id));
        let (billing, next_plan) = billing(cloud, id)?;
        let (guests, blocked) = joined(projects)?;
        let (activity, before) = match activity {
            Some(page) => joined(page).map(|page| (page.items, page.before))?,
            None => (vec![], None),
        };
        Ok(Read {
            detail: joined(detail)?,
            guests,
            reviews: joined(reviews)?,
            storage: Some(joined(storage)?),
            old: old.map_or(Ok(vec![]), joined)?,
            activity,
            before,
            billing,
            next_plan,
            blocked,
        })
    })
}
fn joined<T>(thread: std::thread::ScopedJoinHandle<'_, Result<T, Error>>) -> Result<T, Error> {
    thread.join().unwrap_or(Err(Error::Unexpected))
}
/// What only a workspace's projects tell: their guests, and the versions it blocks.
fn of_projects(cloud: &Cloud, id: &Uuid) -> Result<(Vec<(Project, Vec<Person>)>, Vec<Blocked>), Error> {
    let projects = cloud.workspace_projects(id, false)?;
    std::thread::scope(|s| {
        // A block is the whole workspace's: any one project tells them all.
        let blocked = projects.first().map(|project| s.spawn(|| blocked(cloud, id, &project.id)));
        let mut guests = vec![];
        for project in projects.iter().filter(|p| p.guests > 0) {
            let people = cloud.project_people(&project.id)?.people;
            let those = people.into_iter().filter(|p| p.role == Role::Guest);
            guests.push((project.clone(), those.map(|p| p.person).collect()));
        }
        Ok((guests, blocked.map_or(Ok(vec![]), joined)?))
    })
}
fn blocked(cloud: &Cloud, id: &Uuid, project: &Uuid) -> Result<Vec<Blocked>, Error> {
    let refs = cloud.refs(project)?;
    let all = refs.blocked.iter().map(|version| {
        let line = refs.extensions.iter().find(|line| line.id == version.id);
        let extension = line.map(|line| line.extension_id.to_string());
        let name = extension.as_deref().map(called);
        let newest = line.filter(|line| line.tree == version.tree).and_then(|line| line.by.at);
        let made = newest.or_else(|| made(id.as_str(), version.id.as_str(), &version.tree.to_string()));
        Blocked {
            version: ExtensionTree::new(&version.id, version.tree),
            extension: extension.unwrap_or_default(),
            name: name.unwrap_or_else(|| "An extension".into()),
            made,
            derived: version.derived,
        }
    });
    Ok(all.collect())
}

/// A guest's name and their project's, as the page has them.
fn guest(project: &Uuid, user: &str, cx: &App) -> Option<(String, String)> {
    let read = cx.global::<super::Collab>().page.read.as_ref()?;
    let (project, people) = read.guests.iter().find(|(p, _)| p.id == *project)?;
    let guest = people.iter().find(|g| g.id == user)?;
    Some((guest.name.clone(), project.name.clone()))
}

// ── What the rows say ───────────────────────────────────────────────────────

pub(super) fn row(id: &str, group: &str, label: &str, control: &str) -> Value {
    json!({"id": format!("workspaces.{id}"), "section": "workspaces", "group": group,
        "label": label, "control": control})
}
/// Somebody's picture, for the page to stand before a row's name.
fn picture(of: Option<&pm_cloud_client::wire::avatar::Avatar>) -> Value {
    json!(json!(super::avatars::of(of)).to_string())
}
/// `row` with a button. Its target keeps a press on an older page from
/// landing on something else.
pub(super) fn button(mut row: Value, action: &str, label: &str, target: impl Into<Value>) -> Value {
    row["control"] = json!("action");
    row["action"] = json!(format!("workspaces.{action}"));
    row["actionLabel"] = json!(label);
    row["target"] = target.into();
    row
}
pub(super) fn said(mut row: Value, detail: impl Into<String>) -> Value {
    row["detail"] = json!(detail.into());
    row["reading"] = json!(true);
    row
}
pub fn bytes(n: u64) -> String {
    let text = |value: f64, unit: &str| {
        if value < 10. && unit != "MB" {
            format!("{} {unit}", (value * 10.).round() / 10.)
        } else {
            format!("{} {unit}", value.round())
        }
    };
    match n {
        0 => "Nothing".into(),
        1..1_000_000 => "Less than 1 MB".into(),
        ..1_000_000_000 => text(n as f64 / 1e6, "MB"),
        ..1_000_000_000_000 => text(n as f64 / 1e9, "GB"),
        _ => text(n as f64 / 1e12, "TB"),
    }
}
pub(super) fn dollars(cents: u64) -> String {
    match cents % 100 {
        0 => format!("${}", cents / 100),
        rest => format!("${}.{rest:02}", cents / 100),
    }
}
fn roles() -> Vec<Value> {
    vec![
        json!({"v": "owner", "label": "Owner"}),
        json!({"v": "member", "label": "Member"}),
        json!({"v": "remove", "label": "Remove…"}),
    ]
}
pub fn role(role: WorkspaceRole) -> &'static str {
    match role {
        WorkspaceRole::Owner => "Owner",
        WorkspaceRole::Member => "Member",
    }
}
/// What tells someone apart from others of their name.
fn who(person: &Person) -> String {
    match (&person.email, &person.handle) {
        (Some(email), Some(handle)) => format!("{email} · @{handle}"),
        _ => verified(person),
    }
}

/// What the rows are made from.
struct Shown<'a> {
    workspaces: &'a [Workspace],
    at: &'a Workspace,
    page: &'a Page,
    me: Option<&'a str>,
    day: &'a dyn Fn(pm_cloud_client::wire::Time) -> String,
    library: Option<super::library::Shown<'a>>,
}
/// Every row of the page and the account's Macs. Empty signed out.
pub fn fact(cx: &App) -> Value {
    let (Some(at), Some(lists)) = (chosen(cx), super::lists(cx)) else {
        let why = super::unread(cx);
        return json!({"rows": why.map(|why| unread("Couldn’t read your workspaces", &why)).as_slice()});
    };
    let me = person::account(cx);
    let shown = Shown {
        workspaces: &lists.workspaces,
        at: &at,
        page: &cx.global::<super::Collab>().page,
        me: me.as_deref(),
        day: &super::day,
        library: super::library::of(&at, cx),
    };
    let mut rows = shown.rows();
    rows.extend(crate::cloud::shared_account(cx).map(|account| you(&account.name)));
    rows.extend(shown.macs());
    for row in &mut rows {
        let id = row["id"].as_str().unwrap_or_default().to_owned();
        if shown.page.busy.is_some() {
            row["disabled"] = json!(true);
        }
        if let Some((failed, why)) = &shown.page.failed
            && *failed == id
        {
            row["error"] = json!(why);
        }
        super::library::noted(row, cx);
        #[cfg(not(target_os = "macos"))]
        for says in ["label", "detail", "error", "group", "actionLabel"] {
            if let Some(words) = row[says].as_str().map(|words| pm_kernel::error::local(words).into_owned()) {
                row[says] = json!(words);
            }
        }
    }
    json!({"rows": rows})
}
const WORKSPACE: &str = "Workspace";
const SMALL_ONLY: &str = "small-only";
fn unread(what: &str, why: &str) -> Value {
    said(button(row("again", WORKSPACE, what, "action"), "again", "Try Again", Value::Null), why)
}
impl Shown<'_> {
    fn owner(&self) -> bool {
        self.at.role == WorkspaceRole::Owner
    }
    fn rows(&self) -> Vec<Value> {
        let mut rows = vec![];
        if self.workspaces.len() > 1 {
            let mut which = row("which", WORKSPACE, "Workspace", "choice");
            which["value"] = json!(self.at.id.as_str());
            which["options"] = (self.workspaces.iter())
                .map(|w| {
                    let deleted = if w.deleted_at.is_some() { " (Deleted)" } else { "" };
                    json!({"v": w.id.as_str(), "label": format!("{}{deleted}", w.name)})
                })
                .collect();
            rows.push(which);
        }
        if let Some(gone) = self.at.deleted_at {
            let until = self.at.gone_at.unwrap_or(gone);
            let line = format!("Its projects leave the cloud on {}.", (self.day)(until));
            let deleted = row("restore", WORKSPACE, "This workspace was deleted", "action");
            rows.push(said(button(deleted, "restore", "Restore", self.at.id.as_str()), line));
            return rows;
        }
        if self.owner() && !self.at.suspended {
            let mut name = row("name", WORKSPACE, "Name", "text");
            name["value"] = json!(self.at.name);
            rows.push(name);
        } else if self.workspaces.len() < 2 {
            let mut name = row("name", WORKSPACE, "Name", "status");
            name["value"] = json!(self.at.name);
            rows.push(name);
        }
        if self.at.suspended {
            let line = "Its projects can’t be pushed or pulled. Contact support to find out why.";
            rows.push(said(row("suspended", WORKSPACE, "This workspace is suspended", "status"), line));
        }
        let Some(read) = &self.page.read else {
            if let Some(error) = &self.page.error {
                rows.push(unread("Couldn’t read this workspace", error));
            }
            return rows;
        };
        if self.at.suspended {
            rows.extend(self.plan(read));
            return rows;
        }
        rows.extend(self.people(read));
        rows.extend(self.guests(read));
        rows.extend(self.invites(read));
        rows.extend(self.links(read));
        rows.extend(self.storage(read));
        rows.extend(self.plan(read));
        if let Some(billing) = &read.billing {
            rows.extend(paying::credit_rows(billing, self.owner()));
        }
        rows.extend(self.extensions(read));
        rows.extend(self.blocked(read));
        rows.extend(self.activity(read));
        rows.extend(self.leaving(read));
        rows
    }
    fn people(&self, read: &Read) -> Vec<Value> {
        const PEOPLE: &str = "People";
        let mut rows: Vec<Value> = (read.detail.people.iter())
            .map(|member| {
                let id = format!("person.{}", member.person.id);
                let me = self.me == Some(&member.person.id);
                let name = if me { format!("{} (you)", member.person.name) } else { member.person.name.clone() };
                let mut one = said(row(&id, PEOPLE, &name, "status"), who(&member.person));
                one["value"] = json!(role(member.role));
                one["avatar"] = picture(member.person.avatar.as_ref());
                if self.owner() && !me {
                    one["control"] = json!("choice");
                    one["value"] = json!(member.role.as_str());
                    one["options"] = json!(roles());
                }
                one
            })
            .collect();
        if self.owner() {
            rows.push(self.inviting(read));
        }
        rows
    }
    /// Invite…, or the plan it takes.
    fn inviting(&self, read: &Read) -> Value {
        let invite = row("invite", "People", "Invite Someone", "action");
        if self.at.takes_members {
            return button(invite, "invite", "Invite…", self.at.id.as_str());
        }
        let invite = said(invite, "That takes Aero, which is for everyone in the workspace.");
        let sold = |b: &&Billing| b.plans.iter().any(|plan| plan.id == super::AERO);
        match read.billing.as_ref().filter(sold) {
            Some(billing) if billing.subscribed() => button(invite, "plan", "Change Plan…", self.at.id.as_str()),
            Some(_) => button(invite, "buy", "Get Aero", super::AERO),
            None => {
                let mut invite = button(invite, "invite", "Invite…", self.at.id.as_str());
                invite["disabled"] = json!(true);
                invite
            }
        }
    }
    /// What everyone in it can use: they are in the one list of extensions,
    /// and here is how many.
    fn extensions(&self, read: &Read) -> Vec<Value> {
        const EXTENSIONS: &str = super::library::EXTENSIONS;
        let all = read.detail.extensions.len();
        let mut rows = self.library.as_ref().map_or(vec![], |library| library.over());
        if let Some(library) = &self.library {
            if all == 0 {
                rows.extend(library.none());
            } else {
                rows.push(library.listed(all));
            }
            rows.extend(library.under());
        } else if all > 0 {
            rows.push(row("extensions", EXTENSIONS, &super::conflict_sheet::counted(all, "Extension"), "status"));
        }
        rows
    }
    fn guests(&self, read: &Read) -> Vec<Value> {
        let guests = read.guests.iter().flat_map(|(p, people)| people.iter().map(move |g| (p, g)));
        guests
            .map(|(project, guest)| {
                let id = format!("guest.{}.{}", project.id, guest.id);
                let line = format!("{} · {}", project.name, verified(guest));
                let mut one = said(row(&id, "Guests", &guest.name, "status"), line);
                one["avatar"] = picture(guest.avatar.as_ref());
                if !self.owner() {
                    return one;
                }
                button(one, "remove-guest", "Remove…", json!([project.id.as_str(), guest.id]))
            })
            .collect()
    }
    fn invites(&self, read: &Read) -> Vec<Value> {
        (read.detail.invites.iter())
            .map(|invite| {
                let to = match (&invite.project, invite.role) {
                    (Some(project), _) => format!("Guest of {}", project.name),
                    (None, Some(as_)) => role(as_).to_owned(),
                    (None, None) => "Member".into(),
                };
                let line = format!("{to} · Open until {}", (self.day)(invite.expires_at));
                let one = said(row(&format!("sent.{}", invite.id), "Open Invites", &invite.to, "action"), line);
                button(one, "cancel-invite", "Cancel Invite", invite.id.as_str())
            })
            .collect()
    }
    fn links(&self, read: &Read) -> Vec<Value> {
        let ending = read.storage.as_ref().and_then(|storage| storage.ending.as_ref());
        let stop = ending.filter(|ending| ending.why == EndingWhy::Plan && ending.at.0 > pm_kernel::locks::now_ms() as i64);
        review_links::rows(&read.reviews, stop.map(|ending| ending.at), self.page.more_links, self.day)
    }
    fn storage(&self, read: &Read) -> Vec<Value> {
        const STORAGE: &str = "Cloud Storage";
        let Some(storage) = &read.storage else {
            return vec![];
        };
        let mut used = row("used", STORAGE, "In Use", "status");
        let past = storage.extra.as_ref().map_or(0, |extra| extra.limit);
        used["value"] = json!(match storage.limit + past {
            0 => bytes(storage.used),
            limit => format!("{} of {}", bytes(storage.used), bytes(limit)),
        });
        let mut rows = vec![used];
        // Without a plan nothing goes up that this could keep out.
        if self.at.hosts || storage.used > 0 {
            rows.extend(self.small_only(STORAGE));
        }
        let links = read.reviews.iter().map(|link| link.bytes).sum();
        rows.extend(paying::storage_rows(storage, self.at, self.day));
        // Only an owner knows of them all.
        if self.owner() && links > 0 {
            let mut only = row("links", STORAGE, "In Review Links", "status");
            only["value"] = json!(bytes(links));
            rows.push(only);
        }
        let old: u64 = read.old.iter().map(|m| m.size).sum();
        if old > 0 {
            let mut only = row("old", STORAGE, "Only in Old Versions", "action");
            only["value"] = json!(bytes(old));
            rows.push(said(
                button(only, "old", "Remove…", old_target(&read.old)),
                "Clips no project uses any more, except in its history.",
            ));
        }
        rows
    }
    /// Whether full-size footage stays out of the cloud. Members are told when
    /// it does.
    fn small_only(&self, group: &str) -> Option<Value> {
        let on = self.at.proxies_only;
        if !self.owner() && !on {
            return None;
        }
        let mut one = row(SMALL_ONLY, group, "Keep Full-Size Footage Out", "status");
        one["value"] = json!("On");
        if self.owner() {
            one["control"] = json!("switch");
            // Over from the press on, and back if it comes to nothing.
            let turning = self.page.busy.as_deref() == one["id"].as_str();
            one["value"] = json!(on != turning);
        }
        Some(said(one, "New video and sound go up as small copies. The originals stay with whoever added them, and what is in the cloud already stays."))
    }
    /// What becomes of the plan when its month ends, if anything does.
    fn coming(&self, read: &Read) -> Option<String> {
        let billing = read.billing.as_ref()?;
        let ends = billing.period.map(|(_, end)| pm_agents::inference::short_day(end)).unwrap_or_default();
        if billing.cancel_at_period_end {
            return Some(format!("Ends {ends}"));
        }
        let next = read.next_plan.as_deref()?;
        let name = billing.plans.iter().find(|p| p.id == next).map_or(next, |p| p.name.as_str());
        Some(format!("{name} from {ends}"))
    }
    fn plan(&self, read: &Read) -> Vec<Value> {
        const PLAN: &str = "Plan";
        let Some(billing) = &read.billing else {
            return vec![];
        };
        if let Some(plan) = billing.plan.as_ref().filter(|_| billing.subscribed()) {
            let mut one = row("plan", PLAN, &plan.name, "status");
            one["value"] = json!(match billing.status {
                Some(Status::PastDue) => "Payment failed".to_owned(),
                _ => self.coming(read).unwrap_or_else(|| format!("{} a month", dollars(plan.price_cents))),
            });
            if self.owner() && billing.status == Some(Status::PastDue) {
                one["error"] = json!("Update how it is paid to keep the plan.");
            }
            if !self.owner() {
                return vec![one];
            }
            one["secondaryAction"] = json!("workspaces.portal");
            one["secondaryActionLabel"] = json!("Manage Billing…");
            return vec![button(one, "plan", "Change…", self.at.id.as_str())];
        }
        if self.page.paying.as_ref().is_some_and(|(id, buying)| *buying && *id == self.at.id.as_str()) {
            let waiting = row("waiting", PLAN, "Waiting for checkout in your browser…", "action");
            return vec![button(waiting, "stop-paying", "Cancel", Value::Null)];
        }
        let line = match self.owner() {
            // What the cloud sells, at the price it says; to more than one
            // person only what is for that many.
            true => {
                let alone = read.detail.people.len() < 2;
                let sold = billing.plans.iter().filter(|plan| alone || plan.id == super::AERO);
                let rows: Vec<Value> = sold.map(paying::offer).collect();
                if !rows.is_empty() {
                    return rows;
                }
                here!("There is no plan for this workspace yet. Its projects stay on this Mac.")
            }
            false => "An owner has to choose one before projects can be shared.",
        };
        vec![said(row("plan", PLAN, "No Plan", "status"), line)]
    }
    fn blocked(&self, read: &Read) -> Vec<Value> {
        (read.blocked.iter())
            .map(|Blocked { version, name, made, derived, .. }| {
                let tree = version.tree.to_string();
                let id = format!("blocked.{}.{tree}", version.id);
                let which = match made {
                    Some(at) => format!("The version from {}", (self.day)(*at)),
                    None => "One of its versions".into(),
                };
                let why = if *derived { " was made from a blocked one, so it" } else { "" };
                let line = format!("{which}{why} doesn’t run for anyone in {}.", self.at.name);
                let one = said(row(&id, "Blocked Extensions", name, "status"), line);
                if !self.owner() {
                    return one;
                }
                button(one, "unblock", "Unblock…", json!([version.id.to_string(), tree]))
            })
            .collect()
    }
    fn activity(&self, read: &Read) -> Vec<Value> {
        const ACTIVITY: &str = "Activity";
        let known: Vec<_> = (read.activity.iter())
            .filter_map(|line| Some((line, super::notices::activity(line, &read.detail.extensions)?)))
            .collect();
        let shown = if self.page.more { known.len() } else { LINES.min(known.len()) };
        let mut rows: Vec<Value> = (known[..shown].iter())
            .map(|(line, text)| {
                let mut one = row(&format!("did.{}", line.id), ACTIVITY, text, "status");
                one["value"] = json!((self.day)(line.created_at));
                one
            })
            .collect();
        if shown < known.len() || read.before.is_some() {
            let more = row("more", ACTIVITY, "Earlier Activity", "action");
            rows.push(button(more, "more", "Show More", Value::Null));
        }
        rows
    }
    fn leaving(&self, read: &Read) -> Vec<Value> {
        let owners = read.detail.people.iter().filter(|p| p.role == WorkspaceRole::Owner).count();
        let leave = (!self.owner() || owners > 1).then_some(("leave", "Leave Workspace", "Leave…"));
        let delete = self.owner().then_some(("delete", "Delete Workspace", "Delete…"));
        let both: Vec<_> = leave.into_iter().chain(delete).collect();
        // One card, which needs no title over its first row.
        let first = both.first().map_or("", |(_, label, _)| *label);
        let mut rows: Vec<Value> = (both.iter())
            .map(|(id, label, says)| button(row(id, first, label, "action"), id, says, self.at.id.as_str()))
            .collect();
        // Everyone keeps one of their own.
        let own = self.workspaces.iter().filter(|w| w.role == WorkspaceRole::Owner && w.deleted_at.is_none());
        if self.owner() && own.count() < 2 {
            for row in &mut rows {
                row["disabled"] = json!(true);
            }
            rows[0] = said(rows[0].take(), super::LAST);
        }
        rows
    }
    /// Settings › Account › Approved Computers.
    fn macs(&self) -> Vec<Value> {
        let Some(macs) = &self.page.macs else {
            return vec![];
        };
        (macs.items.iter())
            .map(|mac| {
                let here = self.page.here.as_deref() == Some(mac.fingerprint.as_str());
                let name = if here { format!("{} ({HERE})", mac.name) } else { mac.name.clone() };
                let code = person::fingerprint(&mac.fingerprint);
                let state = match (mac.state, mac.usable_at) {
                    (MacState::Approved, _) => match mac.last_used_at {
                        Some(at) => format!("Last used {}", (self.day)(at)),
                        None => format!("Added {}", (self.day)(mac.created_at)),
                    },
                    (MacState::Waiting, Some(at)) => format!("Let in by email from {}", (self.day)(at)),
                    _ => "Asks to be approved".into(),
                };
                let id = format!("mac.{}", mac.id);
                let mut one = said(row(&id, "Approved Computers", &name, "action"), format!("{state} · {code}"));
                one["section"] = json!("account");
                let target = json!([mac.id.as_str(), mac.fingerprint]);
                if mac.state == MacState::Approved {
                    return button(one, "remove-mac", "Remove…", target);
                }
                // Only another Mac can let this one in.
                if here {
                    return button(one, "remove-mac", "Stop Asking", target);
                }
                one["secondaryAction"] = json!("workspaces.remove-mac");
                one["secondaryActionLabel"] = json!("Refuse…");
                button(one, "approve-mac", "Approve…", target)
            })
            .collect()
    }
}
/// Settings › Account: what others see this person as.
fn you(name: &str) -> Value {
    let mut you = said(row("you", "Powermove Account", "Name", "text"), "Everyone you work with sees it.");
    (you["section"], you["value"]) = (json!("account"), json!(name));
    you
}
/// The clips the button removes, so a press on an older page can't remove
/// others.
fn old_target(old: &[OldMedia]) -> Value {
    let mut all: Vec<String> = old.iter().map(|m| m.sha256.to_string()).collect();
    all.sort();
    json!(all)
}

// ── What pressing them does ─────────────────────────────────────────────────

/// Who something is done for: the row that waits meanwhile and says why it
/// couldn't, or an agent.
#[derive(Clone, Default)]
pub struct For {
    row: String,
    told: Told,
    /// Where it is said why it couldn't, with no row to say it under.
    window: Option<pm_shell::OsWindow>,
    more: bool,
}
impl For {
    pub fn agent(told: Told, window: pm_shell::OsWindow) -> Self {
        Self { told, window: Some(window), ..Self::default() }
    }
    pub fn told(&self) -> &Told {
        &self.told
    }
    /// Tells an agent why it couldn't; for a row, what goes under it.
    pub fn failed(&self, why: &str) -> Option<(String, String)> {
        self.told.failed(why);
        match &self.window {
            Some(window) => super::invite_sheet::refused("Nothing was changed.", why, window),
            None => return Some((self.row.clone(), why.to_owned())),
        }
        None
    }
    pub fn row(&self) -> &str {
        &self.row
    }
    /// The same for a step on the way: that it worked is no answer yet.
    pub fn step(&self) -> Self {
        Self { more: true, ..self.clone() }
    }
}
impl From<&str> for For {
    fn from(row: &str) -> Self {
        Self { row: row.to_owned(), ..Self::default() }
    }
}

/// Does `call` for `who`, who waits meanwhile and hears why it couldn't.
pub(super) fn doing<T: Send + 'static>(
    who: impl Into<For>,
    cx: &mut App,
    call: impl FnOnce(&Cloud) -> Result<T, Error> + Send + 'static,
    done: impl FnOnce(T, &mut App) + 'static,
) {
    let who = who.into();
    begin(&who, cx);
    super::run(cx, call, move |answer, cx| {
        let answer = answer.map_err(|error| super::why(&error));
        finished(&who, answer, cx, done)
    });
}
pub(super) fn begin(who: &For, cx: &mut App) {
    let page = page(cx);
    page.busy = Some(who.row.clone());
    page.failed = None;
    super::changed(cx);
}
pub(super) fn finished<T>(who: &For, answer: Result<T, String>, cx: &mut App, done: impl FnOnce(T, &mut App)) {
    page(cx).busy = None;
    match answer {
        Ok(answer) => {
            done(answer, cx);
            if !who.more {
                who.told.done(Value::Null);
            }
        }
        Err(why) => show_failure(who, &why, cx),
    }
    super::changed(cx);
    super::refresh(cx);
    refresh(cx);
}
/// Says to `who` that it didn't work.
pub(super) fn show_failure(who: &For, why: &str, cx: &mut App) {
    page(cx).failed = who.failed(why);
    super::changed(cx);
}
/// `doing`, for what only the person can agree to.
fn agreeing(
    who: impl Into<For>,
    at: At,
    action: Action,
    reason: &str,
    cx: &mut App,
    call: impl Fn(&Cloud, pm_cloud_client::person::Proof) -> Result<(), Error> + Send + Sync + 'static,
) {
    let who = who.into();
    begin(&who, cx);
    agreed(at, action, reason, cx, call, move |answer, cx| finished(&who, answer, cx, |(), _| {}));
}
/// `message`, and `then` if the person says yes.
pub(super) fn confirm(
    window: &pm_shell::OsWindowRef,
    message: String,
    informative: impl Into<String>,
    yes: &'static str,
    cx: &mut App,
    then: impl FnOnce(&mut App) + 'static,
) {
    sure(window, message, informative, Button::new(yes, true).destructive(), cx, then)
}
/// The same with `yes` for a button.
pub(super) fn sure(
    window: &pm_shell::OsWindowRef,
    message: String,
    informative: impl Into<String>,
    yes: Button<bool>,
    cx: &mut App,
    then: impl FnOnce(&mut App) + 'static,
) {
    let buttons = vec![yes, Button::new("Cancel", false).cancel()];
    let answer = Alert::new(message, informative, buttons).sheet(window);
    cx.spawn(async move |cx| {
        if answer.recv().await.ok().flatten() == Some(true) {
            cx.update(then);
        }
    })
    .detach();
}
/// A row's button (`action`) or its new value (`value`).
pub fn act(input: &Value, at: At, cx: &mut App) {
    if super::library::act(input, &at, cx) {
        return;
    }
    let id = input["id"].as_str().unwrap_or_default().to_owned();
    let Some(workspace) = chosen(cx) else {
        // Nothing was read yet: the one button there is asks again.
        return super::refresh(cx);
    };
    if let Some(action) = input["action"].as_str() {
        let action = action.trim_start_matches("workspaces.");
        press(&id, action, &input["target"], workspace, at, cx);
    } else {
        set(&id, &input["value"], workspace, at, cx);
    }
}
fn set(id: &str, value: &Value, workspace: Workspace, at: At, cx: &mut App) {
    if let (Some(only), Some(SMALL_ONLY)) = (value.as_bool(), id.strip_prefix("workspaces.")) {
        let of = workspace.id.clone();
        return doing(id, cx, move |c| c.set_proxies_only(&of, only), |now, cx| {
            let lists = cx.global_mut::<super::Collab>().lists.as_mut();
            if let Some(one) = lists.and_then(|l| l.workspaces.iter_mut().find(|w| w.id == now.id)) {
                *one = now;
            }
        });
    }
    let Some(value) = value.as_str() else {
        return;
    };
    match id.trim_start_matches("workspaces.") {
        "which" => {
            choose(Some(value.to_owned()), cx);
            super::changed(cx);
        }
        "you" => {
            let name = value.trim().to_owned();
            if !name.is_empty() && crate::cloud::shared_account(cx).is_some_and(|account| account.name != name) {
                doing(id, cx, move |c| c.set_name(&name), crate::cloud::has_name);
            }
        }
        "name" => {
            let name = value.trim().to_owned();
            if !name.is_empty() && name != workspace.name {
                doing(id, cx, move |c| c.rename_workspace(&workspace.id, &name), |_, _| {});
            }
        }
        person => {
            let Some(user) = person.strip_prefix("person.").map(str::to_owned) else {
                return;
            };
            let read = cx.global::<super::Collab>().page.read.as_ref();
            let people = read.map(|r| r.detail.people.as_slice()).unwrap_or_default();
            if let Some(member) = people.iter().find(|m| m.person.id == user).cloned() {
                change_person(id.into(), member, value, workspace, at, cx);
            }
        }
    }
}
/// Makes `member` what `to` says, or removes them.
pub(super) fn change_person(who: For, member: WorkspaceMember, to: &str, workspace: Workspace, at: At, cx: &mut App) {
    let (name, user) = (member.person.name.clone(), member.person.id.clone());
    let set = |cloud: &Cloud, w: &Uuid, user: &str, role, yes| cloud.set_member_role(w, user, role, yes);
    match to {
        "owner" if member.role != WorkspaceRole::Owner => {
            let reason = format!("make {} an owner of {}", verified(&member.person), workspace.name);
            let action = Action::MakeOwner { workspace: workspace.id.clone(), user: user.clone() };
            agreeing(who, at, action, &reason, cx, move |cloud, yes| {
                set(cloud, &workspace.id, &user, WorkspaceRole::Owner, Some(yes))
            });
        }
        "member" if member.role != WorkspaceRole::Member => {
            doing(who, cx, move |c| set(c, &workspace.id, &user, WorkspaceRole::Member, None), |_, _| {});
        }
        "remove" => review_links::before_going(&who.clone(), &workspace.id.clone(), user.clone(), cx, move |links, cx| {
            let ending = review_links::that_end(links, " of projects only they have");
            let says = here!("They can’t open its projects in the cloud any more. What is already on their Mac stays there.");
            confirm(
                &at.window,
                format!("Remove {name} from {}?", workspace.name),
                format!("{says} {ending}").trim_end(),
                "Remove",
                cx,
                move |cx| doing(who, cx, move |c| c.remove_member(&workspace.id, &user), |_, _| {}),
            )
        }),
        _ => {}
    }
}
fn press(id: &str, action: &str, target: &Value, workspace: Workspace, at: At, cx: &mut App) {
    let row = For::from(id);
    let part = |n: usize| target[n].as_str().unwrap_or_default().to_owned();
    match action {
        "again" => refresh(cx),
        "invite" => share_sheet::invite_to_workspace(workspace, Default::default(), at, cx),
        "restore" => doing(id, cx, move |c| c.restore_workspace(&workspace.id), |_, _| {}),
        "cancel-invite" => {
            if let Ok(invite) = super::id(target.as_str().unwrap_or_default()) {
                doing(id, cx, move |c| c.cancel_invite(&invite), |_, _| {});
            }
        }
        "remove-guest" => {
            let (Ok(project), user) = (super::id(&part(0)), part(1)) else {
                return;
            };
            let Some((name, from)) = guest(&project, &user, cx) else {
                return;
            };
            share_sheet::remove_guest(&name, &from, &at.window, cx, move |cx| {
                doing(row, cx, move |c| c.remove_guest(&project, &user), |_, _| {})
            });
        }
        "old" => {
            if let Some(old) = page_read(cx).map(|read| read.old.clone()) {
                remove_old(row, old, workspace, at, cx);
            }
        }
        "buy" => {
            let plan = target.as_str().unwrap_or_default().to_owned();
            pay(row, workspace, Buying::Plan(plan), cx)
        }
        "plan" => {
            let read = cx.global::<super::Collab>().page.read.as_ref();
            if let Some((billing, next)) = read.and_then(|r| Some((r.billing.clone()?, r.next_plan.clone()))) {
                paying::ask_plan(row, billing, next, None, workspace, at, cx);
            }
        }
        "extra" => {
            let read = cx.global::<super::Collab>().page.read.as_ref();
            if let Some(extra) = read.and_then(|r| r.storage.as_ref()?.extra.clone()) {
                paying::ask_limit(row, extra, None, workspace, at, cx);
            }
        }
        "pay-storage" => {
            paying::visit(&row, target.as_str().unwrap_or_default(), cx);
        }
        "portal" => pay(row, workspace, Buying::Portal, cx),
        "extra-usage" => pay(row, workspace, Buying::Credits, cx),
        "stop-paying" => {
            stop_waiting(cx);
            crate::cloud::forget_checkout(cx);
            super::changed(cx);
        }
        "unblock" => {
            let read = cx.global::<super::Collab>().page.read.as_ref();
            let all = read.map(|r| r.blocked.as_slice()).unwrap_or_default();
            let named = |v: &ExtensionTree| v.id.to_string() == part(0) && v.tree.to_string() == part(1);
            if let Some(one) = all.iter().find(|b| named(&b.version)).cloned() {
                unblock(row, one, workspace, at, cx);
            }
        }
        "more" => {
            let page = page(cx);
            // Those read already come first.
            let hidden = !page.more
                && page.read.as_ref().is_some_and(|r| r.activity.len() > LINES);
            page.more = true;
            let before = page.read.as_ref().and_then(|r| r.before.clone()).filter(|_| !hidden);
            super::changed(cx);
            if let Some(before) = before {
                super::run(cx, move |c| c.activity(&workspace.id, Some(&before)), |answer, cx| {
                    if let (Ok(earlier), Some(read)) = (answer, page_read(cx)) {
                        read.activity.extend(earlier.items);
                        read.before = earlier.before;
                    }
                    super::changed(cx);
                });
            }
        }
        "more-links" => {
            page(cx).more_links = true;
            super::changed(cx);
        }
        "link" | "end-link" => {
            let link = page_read(cx).and_then(|read| read.reviews.iter().find(|link| target.as_str() == Some(link.id.as_str()))).cloned();
            match link {
                Some(link) if action == "link" => review_links::manage(row, link, at, cx),
                Some(link) => review_links::end(row, link.id, &link.title, &at.window, cx),
                None => {}
            }
        }
        "leave" => leave(row, workspace, &at, cx),
        "delete" => delete(row, workspace, &at, cx),
        "approve-mac" | "remove-mac" => {
            let macs = cx.global::<super::Collab>().page.macs.as_ref();
            let mac = macs.and_then(|m| m.items.iter().find(|m| m.id.as_str() == part(0) && m.fingerprint == part(1)));
            if let Some(mac) = mac.cloned() {
                change_mac(row, mac, action == "approve-mac", at, cx);
            }
        }
        _ => {}
    }
}
pub(super) fn leave(who: For, workspace: Workspace, at: &At, cx: &mut App) {
    let (me, window) = (person::account(cx).unwrap_or_default(), at.window.clone());
    review_links::before_going(&who.clone(), &workspace.id.clone(), me, cx, move |links, cx| {
        let ending = review_links::that_end(links, " of projects only you have");
        let says = here!("You can’t open its projects in the cloud any more. What is on this Mac stays here.");
        confirm(
            &window,
            format!("Leave {}?", workspace.name),
            format!("{says} {ending}").trim_end(),
            "Leave",
            cx,
            move |cx| doing(who, cx, move |c| c.leave_workspace(&workspace.id), |_, cx| gone(cx)),
        )
    });
}
pub(super) fn delete(who: For, workspace: Workspace, at: &At, cx: &mut App) {
    confirm(
        &at.window,
        format!("Delete {}?", workspace.name),
        here!("Its projects leave the cloud for everyone. What is on people’s Macs stays there. An owner can restore it for 30 days."),
        "Delete",
        cx,
        move |cx| doing(who, cx, move |c| c.delete_workspace(&workspace.id), |_, cx| gone(cx)),
    )
}
pub(super) fn unblock(who: For, blocked: Blocked, workspace: Workspace, at: At, cx: &mut App) {
    let version = blocked.version;
    let action = Action::UnblockExtension { workspace: workspace.id.clone(), version: version.clone() };
    let reason = format!("let the blocked version of {} run in {} again", blocked.name, workspace.name);
    agreeing(who, at, action, &reason, cx, move |c, yes| c.unblock(&workspace.id, &version, yes));
}
fn page_read(cx: &mut App) -> Option<&mut Read> {
    page(cx).read.as_mut()
}
/// The workspace the page was about isn't there any more.
fn gone(cx: &mut App) {
    let page = page(cx);
    page.at = None;
    page.read = None;
}
fn change_mac(row: For, mac: Mac, approve: bool, at: At, cx: &mut App) {
    let (key, code) = (mac.id.clone(), mac.fingerprint.clone());
    let shown = person::fingerprint(&code);
    if approve {
        let action = Action::ApproveMac { key: key.clone(), fingerprint: code };
        let buttons = vec![Button::new("Approve", true).default(), Button::new("Cancel", false).cancel()];
        let answer = Alert::new(
            format!("Does “{}” show {shown}?", mac.name),
            "Approve it only if it is yours and shows the same code. It can then invite, join and share code as you, and keeps your extensions.",
            buttons,
        )
        .sheet(&at.window);
        let reason = format!("let “{}” approve things for your account", mac.name);
        cx.spawn(async move |cx| {
            if answer.recv().await.ok().flatten() == Some(true) {
                cx.update(|cx| {
                    agreeing(row, at, action, &reason, cx, move |c, yes| c.approve_mac(&key, yes).map(drop))
                });
            }
        })
        .detach();
        return;
    }
    let asking = mac.state != MacState::Approved;
    let here = cx.global::<super::Collab>().page.here.as_ref() == Some(&mac.fingerprint);
    // Only the one it is done on stays signed in.
    let says = match here {
        true => "It can’t invite, join or share code for your account. It stays signed in, and can ask again.",
        false => "It can’t invite, join or share code for your account. This also signs it out.",
    };
    let (message, yes) = match asking {
        true => (format!("Refuse “{}”?", mac.name), "Refuse"),
        false => (format!("Remove “{}”?", mac.name), "Remove"),
    };
    let window = at.window.clone();
    confirm(
        &window,
        message,
        says,
        yes,
        cx,
        move |cx| {
            let action = Action::RemoveMac { key: key.clone(), fingerprint: code };
            let reason = format!("stop “{}” approving things for your account", mac.name);
            agreeing(row, at, action, &reason, cx, move |c, yes| c.remove_mac(&key, yes));
        },
    );
}
pub(super) fn remove_old(who: For, old: Vec<OldMedia>, workspace: Workspace, at: At, cx: &mut App) {
    let size: u64 = old.iter().map(|m| m.size).sum();
    let mut projects: BTreeMap<&str, ()> = BTreeMap::new();
    for of in old.iter().flat_map(|m| &m.projects) {
        projects.insert(&of.name, ());
    }
    let named = projects.keys().take(3).map(|p| format!("“{p}”")).collect::<Vec<_>>().join(", ");
    let of = match projects.len() {
        0 => String::new(),
        1..=3 => format!(" of {named}"),
        more => format!(" of {named} and {} more", more - 3),
    };
    let clips = if old.len() == 1 { "1 clip".to_owned() } else { format!("{} clips", old.len()) };
    let media: Vec<Sha256> = old.iter().map(|m| m.sha256.clone()).collect();
    let window = at.window.clone();
    confirm(
        &window,
        format!("Remove {clips} only old versions use?"),
        format!(
            "This frees {}. Old versions{of} open without them. You can put them back for a few days.",
            bytes(size)
        ),
        "Remove",
        cx,
        move |cx| {
            let id = workspace.id.clone();
            let window = at.window.clone();
            doing(who, cx, move |c| c.remove_media(&workspace.id, &media), move |removed, cx| {
                offer_back(removed, id, window, cx)
            });
        },
    );
}
/// What was removed, and the way back while there is one.
fn offer_back(
    removed: pm_cloud_client::wire::sync::RemovedMedia,
    workspace: Uuid,
    window: pm_shell::OsWindow,
    cx: &mut App,
) {
    let buttons = vec![Button::new("OK", false).default(), Button::new("Put Back", true)];
    let answer = Alert::new(
        format!("Removed {}", bytes(removed.bytes)),
        format!("Until {} you can put it back.", super::day(removed.freed_at)),
        buttons,
    )
    .notice()
    .sheet(&window);
    cx.spawn(async move |cx| {
        if answer.recv().await.ok().flatten() == Some(true) {
            cx.update(|cx| {
                doing("workspaces.used", cx, move |c| c.restore_media(&workspace, &removed.removed), |_, _| {})
            });
        }
    })
    .detach();
}
/// What an agent hears of a page the person goes on with.
pub(super) const PAYMENT_PAGE: &str = "The payment page is open in the browser. Nothing is paid until the person pays there.";
/// What a payment page in the browser is for.
pub(super) enum Buying {
    Plan(String),
    Credits,
    /// How it is paid.
    Portal,
}
/// Opens the workspace's checkout or billing page in the browser.
pub(super) fn pay(who: For, workspace: Workspace, what: Buying, cx: &mut App) {
    let id = workspace.id.to_string();
    let plan = matches!(what, Buying::Plan(_));
    let call = move |cloud: &Cloud| {
        let url = match &what {
            Buying::Plan(plan) => cloud.billing_page(&workspace.id, Some(plan))?,
            Buying::Credits => cloud.extra_usage_page(&workspace.id)?,
            Buying::Portal => cloud.billing_page(&workspace.id, None)?,
        };
        crate::cloud::billing_url(&url).ok_or(Error::Unexpected)
    };
    doing(who.step(), cx, call, move |url, cx| {
        if crate::platform::open_url(&url) {
            page(cx).paying = Some((id, plan));
            who.told.done(json!({"opened": PAYMENT_PAGE}));
        } else {
            show_failure(&who, "Powermove couldn’t open your browser. Try again.", cx);
        }
    });
}
/// Reads the page and the lists again while a checkout is open; false when none is.
pub(crate) fn look_for_plan(cx: &mut App) -> bool {
    let waiting = cx.try_global::<super::Collab>().is_some_and(|c| c.page.paying.is_some());
    if waiting {
        refresh(cx);
        super::refresh(cx);
    }
    waiting
}
/// Development review link `powermove://review/links/<story>`: the made-up
/// cloud's Studio has the review links of `fake_links`.
#[cfg(debug_assertions)]
pub fn links_story(story: &str, cx: &mut App) {
    super::fake::tell_links(story);
    refresh(cx);
}
/// Settings › Workspaces at workspace `id`.
pub(crate) fn show(id: String, cx: &mut App) {
    choose(Some(id), cx);
    page(cx).asked = true;
    crate::settings_window::show_page("workspaces", cx);
}
/// Somebody in several workspaces sees the page of the first, before they buy
/// anything for it; false for anybody else.
pub(crate) fn show_first(cx: &mut App) -> bool {
    let Some(lists) = super::lists(cx).filter(|l| l.workspaces.len() > 1) else {
        return false;
    };
    let first = lists.workspaces.iter().find(|w| w.default).map(|w| w.id.to_string());
    first.map(|id| show(id, cx)).is_some()
}
/// A checkout for the account's first workspace was opened from outside the
/// page (Home's offer, onboarding): the page waits for it, or says `failed`,
/// why it couldn't open.
pub(crate) fn checkout(plan: &str, failed: Option<&str>, cx: &mut App) {
    let first = super::lists(cx).and_then(|l| l.workspaces.iter().find(|w| w.default));
    match (first.map(|w| w.id.to_string()), failed) {
        (Some(id), None) => page(cx).paying = Some((id, true)),
        (Some(id), Some(why)) => {
            show(id, cx);
            page(cx).failed = Some((format!("workspaces.buy.{plan}"), why.into()));
        }
        (None, Some(_)) => return crate::settings_window::show_page("workspaces", cx),
        (None, None) => return,
    }
    super::changed(cx);
}
/// The checkout isn't waited for any more.
pub(crate) fn stop_waiting(cx: &mut App) {
    if cx.has_global::<super::Collab>() {
        page(cx).paying = None;
    }
}
/// The browser came back from a payment page this page opened: the workspace it was for comes forward, read again.
/// False when it was the account's own page. A plan is known to the cloud a moment after the browser is back, so it is
/// waited for, and what was just paid for is never offered again meanwhile.
pub(crate) fn paid(status: &str, cx: &mut App) -> bool {
    let Some((id, buying)) = cx.try_global::<super::Collab>().and_then(|c| c.page.paying.clone()) else {
        return false;
    };
    // Credits show themselves, with nothing said to be waited for.
    let wait = (buying && status == "success") || status == "extra";
    if !wait {
        page(cx).paying = None;
    }
    choose(Some(id.clone()), cx);
    super::refresh(cx);
    crate::settings_window::show_page("workspaces", cx);
    if wait {
        cx.spawn(async move |cx| {
            for seconds in [2, 5, 10, 20] {
                cx.background_executor().timer(std::time::Duration::from_secs(seconds)).await;
                if cx.update(|cx| !look_for_plan(cx)) {
                    break;
                }
            }
            cx.update(|cx| {
                page(cx).paying.take_if(|(paid, _)| *paid == id);
                super::changed(cx);
            });
        })
        .detach();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collab::fake::{self, Fake, ME, OWN, STUDIO};
    use std::sync::Arc;

    /// The page's rows for one workspace of the made-up cloud.
    fn rows(n: u32, change: impl FnOnce(&Fake, &mut Page, &mut Workspace)) -> Vec<Value> {
        let fake = Arc::new(Fake::studio());
        let cloud = Cloud::new(fake.clone());
        let mut at = cloud.workspaces().unwrap().iter().find(|w| w.id.as_str() == fake::id(n)).unwrap().clone();
        let mut page = Page { macs: Some(cloud.macs().unwrap()), here: Some("4f09c2a71be3".into()), ..Page::default() };
        change(&fake, &mut page, &mut at);
        page.read = Some(read(&cloud, &at).unwrap());
        let workspaces = cloud.workspaces().unwrap();
        let day = |t: pm_cloud_client::wire::Time| format!("day {}", t.0 / 86_400_000);
        let shown = Shown { workspaces: &workspaces, at: &at, page: &page, me: Some(ME), day: &day, library: None };
        let mut rows = shown.rows();
        rows.extend(shown.macs());
        rows
    }
    fn find<'a>(rows: &'a [Value], id: &str) -> Option<&'a Value> {
        rows.iter().find(|r| r["id"] == format!("workspaces.{id}"))
    }
    #[test]
    fn an_owner_runs_a_workspace_from_its_page() {
        let rows = rows(STUDIO, |_, _, _| {});
        assert_eq!(find(&rows, "name").unwrap()["control"], "text");
        let me = find(&rows, &format!("person.{ME}")).unwrap();
        assert_eq!((&me["control"], me["label"].as_str().unwrap().ends_with("(you)")), (&json!("status"), true));
        assert_eq!(find(&rows, "person.sam").unwrap()["options"].as_array().unwrap().len(), 3);
        for id in ["invite", "used", "old", "credits", "daily", "extra-usage", "leave", "delete"] {
            assert!(find(&rows, id).is_some(), "{id}");
        }
        let plan = find(&rows, "plan").unwrap();
        assert_eq!((&plan["actionLabel"], &plan["secondaryActionLabel"]), (&json!("Change…"), &json!("Manage Billing…")));
        // No row is there twice: the page keeps them by their id.
        let mut ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
        let all = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all);
    }
    #[test]
    fn the_page_goes_on_with_another_when_its_workspace_is_gone() {
        let all = Cloud::new(Arc::new(Fake::studio())).workspaces().unwrap();
        let id = |w: &Workspace| Some(w.id.to_string());
        let gone = all.iter().find(|w| w.id.as_str() == fake::id(STUDIO)).unwrap().clone();
        let cx = gpui::TestAppContext::single();
        cx.update(|cx| {
            let page = Page { at: id(&gone), about: id(&gone), error: Some("Not shared.".into()), more: true, ..Page::default() };
            crate::collab::stand_in(all.clone(), page, cx);
            follow(cx);
            assert!(self::page(cx).more, "it is still there");
            let left: Vec<_> = all.iter().filter(|w| w.id != gone.id).cloned().collect();
            let first = id(&left[0]);
            crate::collab::stand_in(left, std::mem::take(self::page(cx)), cx);
            follow(cx);
            let page = self::page(cx);
            assert_eq!((&page.at, &page.about, page.more), (&first, &first, false));
            assert_ne!(page.error.as_deref(), Some("Not shared."));
        });
    }
    #[test]
    fn the_page_is_about_the_workspace_the_person_is_in() {
        let all = Cloud::new(Arc::new(Fake::studio())).workspaces().unwrap();
        let of = |n: u32| fake::id(n).to_string();
        let place = |n: u32| Place::In(of(n));
        let cx = gpui::TestAppContext::single();
        cx.update(|cx| {
            crate::collab::stand_in(all, Page::default(), cx);
            let about = |cx: &mut App| chosen(cx).map(|w| w.id.to_string());
            opened(place(STUDIO), true, cx);
            assert_eq!(about(cx), Some(of(STUDIO)));
            // Another chosen on the page stays while it is open.
            choose(Some(of(OWN)), cx);
            opened(place(STUDIO), false, cx);
            assert_eq!(about(cx), Some(of(OWN)));
            opened(place(STUDIO), true, cx);
            assert_eq!(about(cx), Some(of(STUDIO)));
            // They went to another workspace, with Settings open.
            opened(place(OWN), false, cx);
            assert_eq!(about(cx), Some(of(OWN)));
            // Opened for one: that one, this once.
            choose(Some(of(STUDIO)), cx);
            self::page(cx).asked = true;
            opened(place(OWN), true, cx);
            assert_eq!(about(cx), Some(of(STUDIO)));
            opened(place(OWN), true, cx);
            assert_eq!(about(cx), Some(of(OWN)));
        });
    }
    #[test]
    fn a_workspace_read_before_is_shown_as_soon_as_it_is_chosen() {
        let cloud = Cloud::new(Arc::new(Fake::studio()));
        let all = cloud.workspaces().unwrap();
        let of = |n: u32| all.iter().find(|w| w.id.as_str() == fake::id(n)).unwrap();
        let (own, studio) = (of(OWN), of(STUDIO));
        let id = |w: &Workspace| Some(w.id.to_string());
        let cx = gpui::TestAppContext::single();
        cx.update(|cx| {
            let mut page = Page { at: id(own), about: id(own), read: read(&cloud, own).ok(), ..Page::default() };
            page.kept.insert(studio.id.to_string(), read(&cloud, studio).unwrap());
            crate::collab::stand_in(all.clone(), page, cx);
            let shown = |cx: &mut App| self::page(cx).read.as_ref().map(|r| r.detail.workspace.id.to_string());
            for w in [studio, own, studio] {
                choose(id(w), cx);
                assert_eq!((shown(cx), self::page(cx).kept.len()), (id(w), 1));
            }
        });
    }
    #[test]
    fn a_member_sees_the_workspace_and_changes_nothing_of_it() {
        let rows = rows(STUDIO, |fake, _, at| {
            fake.set("workspaces", STUDIO, "role", json!("member"));
            at.role = WorkspaceRole::Member;
        });
        assert!(find(&rows, "person.sam").is_some() && find(&rows, "used").is_some());
        // The cloud tells a member nothing of these.
        assert!(rows.iter().all(|r| r["group"] != "Activity" && r["id"] != "workspaces.old"));
        let can: Vec<&str> = (rows.iter())
            .filter(|r| r["section"] == "workspaces" && r["action"].is_string())
            .map(|r| r["action"].as_str().unwrap())
            .collect();
        assert_eq!(can, ["workspaces.leave"]);
        assert!(rows.iter().all(|r| r["control"] != "text"));
        assert!(find(&rows, "delete").is_none());
    }
    #[test]
    fn an_owner_sees_every_review_link_and_what_they_take_up() {
        let links = |member: bool, more: bool| {
            let rows = rows(STUDIO, |fake, page, at| {
                fake.links("forty");
                page.more_links = more;
                if member {
                    fake.set("workspaces", STUDIO, "role", json!("member"));
                    at.role = WorkspaceRole::Member;
                }
            });
            let count = rows.iter().filter(|r| r["group"] == "Review Links").count();
            (count, find(&rows, "links").map(|r| r["value"].clone()))
        };
        assert_eq!(links(false, false), (13, Some(json!("4.8 GB"))));
        assert_eq!(links(false, true).0, 40);
        // A member may not know of them all.
        assert_eq!(links(true, false).1, None);
        assert!(find(&rows(STUDIO, |_, _, _| {}), "links").is_none(), "no links, no row");
        // They are the Studio's.
        assert!(rows(OWN, |fake, _, _| fake.links("forty")).iter().all(|r| r["group"] != "Review Links"));
    }
    #[test]
    fn an_owner_keeps_full_size_footage_out_and_members_are_told() {
        let shown = |only: bool, member: bool, busy: Option<&str>| {
            let rows = rows(STUDIO, |fake, page, at| {
                if member {
                    fake.set("workspaces", STUDIO, "role", json!("member"));
                    at.role = WorkspaceRole::Member;
                }
                at.proxies_only = only;
                page.busy = busy.map(str::to_owned);
            });
            find(&rows, SMALL_ONLY).map(|row| (row["control"].clone(), row["value"].clone()))
        };
        let switch = |on: bool| Some((json!("switch"), json!(on)));
        assert_eq!((shown(false, false, None), shown(true, false, None)), (switch(false), switch(true)));
        assert_eq!(shown(false, false, Some("workspaces.small-only")), switch(true));
        assert_eq!(shown(false, true, None), None);
        assert_eq!(shown(true, true, None), Some((json!("status"), json!("On"))));
        // Changing one thing of a workspace leaves the other.
        let cloud = Cloud::new(Arc::new(Fake::studio()));
        let id = Uuid::new(&fake::id(STUDIO)).unwrap();
        let now = cloud.set_proxies_only(&id, true).unwrap();
        assert!(now.proxies_only && now.name == "Studio");
        assert!(cloud.rename_workspace(&id, "Atelier").unwrap().proxies_only);
    }
    #[test]
    fn the_one_made_with_the_account_is_run_as_any_other() {
        let ids = |rows: &[Value]| -> Vec<String> {
            let all = rows.iter().filter(|r| r["section"] == "workspaces").map(|r| r["id"].as_str().unwrap());
            // Which people, guests and extensions differ.
            all.map(|id| id.split('.').take(2).collect::<Vec<_>>().join(".")).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
        };
        assert_eq!(ids(&rows(OWN, |_, _, _| {})), {
            let mut studio = ids(&rows(STUDIO, |_, _, _| {}));
            // Another owner is there, and an invite is open.
            studio.retain(|id| !["workspaces.leave", "workspaces.sent"].contains(&id.as_str()));
            studio
        });
        assert!(find(&rows(OWN, |_, _, _| {}), "delete").unwrap()["disabled"].is_null());
        // Its last can't go, and says why.
        let rows = rows(OWN, |fake, _, _| fake.set("workspaces", STUDIO, "role", json!("member")));
        let delete = find(&rows, "delete").unwrap();
        assert_eq!((&delete["disabled"], &delete["detail"]), (&json!(true), &json!(super::super::LAST)));
    }
    #[test]
    fn inviting_someone_offers_the_plan_it_takes() {
        let invite = |lite: bool| {
            let rows = rows(OWN, |fake, _, at| {
                fake.set("workspaces", OWN, "takesMembers", json!(false));
                at.takes_members = false;
                if !lite {
                    fake.no_plan();
                }
            });
            let one = find(&rows, "invite").unwrap();
            assert!(one["detail"].as_str().unwrap().contains("Aero"));
            (one["action"].clone(), one["actionLabel"].clone())
        };
        assert_eq!(invite(true), (json!("workspaces.plan"), json!("Change Plan…")));
        assert_eq!(invite(false), (json!("workspaces.buy"), json!("Get Aero")));
    }
    #[test]
    fn plans_are_rows_with_a_button_each() {
        let free = |alone: bool| {
            rows(OWN, |fake, _, at| {
                at.plan = None;
                fake.no_plan();
                if !alone {
                    *at = Cloud::new(Arc::new(Fake::studio())).workspaces().unwrap().iter().find(|w| w.id.as_str() == fake::id(STUDIO)).unwrap().clone();
                }
            })
        };
        let all = free(true);
        let lite = find(&all, "buy.aerolite").unwrap();
        assert_eq!((&lite["control"], &lite["value"], &lite["actionLabel"]), (&json!("action"), &json!("$9.99 a month"), &json!("Get Aerolite")));
        assert_eq!(lite["detail"], "1,000 credits a month for the agent.");
        assert!(find(&all, "buy.aero").is_some() && find(&all, "credits").is_none());
        // What Aerolite is for is one person.
        let several = free(false);
        assert!(find(&several, "buy.aero").is_some() && find(&several, "buy.aerolite").is_none());
    }
    #[test]
    fn a_deleted_workspace_only_says_so() {
        let rows = rows(STUDIO, |fake, _, at| {
            let id = fake::id(STUDIO);
            fake.answer("DELETE", &format!("/v2/workspaces/{id}"), &Value::Null).unwrap();
            let workspaces = Cloud::new(Arc::new(Fake::studio())).workspaces().unwrap();
            at.deleted_at = Some(workspaces[0].created_at);
        });
        let shown: Vec<&str> = (rows.iter())
            .filter(|r| r["section"] == "workspaces")
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        assert_eq!(shown, ["workspaces.which", "workspaces.restore"]);
        let all = find(&rows, "which").unwrap()["options"].as_array().unwrap();
        let deleted: Vec<&str> = (all.iter().filter_map(|o| o["label"].as_str())).filter(|l| l.ends_with(" (Deleted)")).collect();
        assert_eq!((deleted.len(), all.len() > 1), (1, true));
    }
    #[test]
    fn a_suspended_workspace_only_says_so_and_what_it_pays() {
        let rows = rows(STUDIO, |fake, _, at| {
            fake.set("workspaces", STUDIO, "suspended", json!(true));
            at.suspended = true;
        });
        let shown: Vec<&str> = (rows.iter())
            .filter(|r| r["section"] == "workspaces")
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        assert_eq!(shown, ["workspaces.which", "workspaces.suspended", "workspaces.plan"]);
    }
    #[test]
    fn a_mac_that_asks_can_be_approved_and_this_one_is_named() {
        let rows = rows(OWN, |_, _, _| {});
        let macs: Vec<&Value> = rows.iter().filter(|r| r["section"] == "account").collect();
        assert!(macs[0]["label"].as_str().unwrap().ends_with(pm_environment::here!("(this Mac)")));
        assert_eq!(macs[0]["actionLabel"], "Remove…");
        assert_eq!((&macs[1]["actionLabel"], &macs[1]["secondaryActionLabel"]), (&json!("Approve…"), &json!("Refuse…")));
    }
    #[test]
    fn sizes_read_as_space_does_on_a_mac() {
        for (n, text) in [
            (0, "Nothing"),
            (900, "Less than 1 MB"),
            (12_400_000, "12 MB"),
            (2_400_000_000, "2.4 GB"),
            (96_400_000_000, "96 GB"),
            (1_200_000_000_000, "1.2 TB"),
        ] {
            assert_eq!(bytes(n), text);
        }
    }
}
