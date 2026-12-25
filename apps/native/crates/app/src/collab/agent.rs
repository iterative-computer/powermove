//! Workspaces and sharing through an agent (`pm_mcp::sharing`): what it may
//! read, and what it may only prepare. [`ask`] opens the sheet the person
//! would open themselves, filled in, and hears through [`Told`] what they did
//! with it: nothing here answers one.
use super::{
    ask_sheet::{self, Said, Words},
    extensions::called,
    invite_sheet, notices, paying,
    person::{self, At},
    settings::{self, For, dollars, role},
    share_sheet::{self, Fill, addressed},
    team_sheet,
    told::Told,
};
use crate::session::Controller;
use gpui::{App, WeakEntity};
use pm_agents::inference::Billing;
use pm_cloud_client::{
    Cloud, Error,
    wire::{
        Time, Uuid,
        people::{Person, Project, ReceivedInvite, Role, Workspace, WorkspaceMember, WorkspaceRole},
        sync::ExtensionTree,
    },
};
use serde_json::{Value, json};
use std::time::Duration;

/// How often a window that can't show a sheet yet is looked at.
const LOOK: Duration = Duration::from_millis(250);

/// The open project in the cloud, and the workspace it is listed in.
#[derive(Clone, Debug, Default)]
pub struct Link {
    pub project: Option<Uuid>,
    pub workspace: Option<Uuid>,
}
type Prepares<T> = Result<T, String>;
fn why(error: Error) -> String {
    super::why(&error)
}

// ── Reading ─────────────────────────────────────────────────────────────────

fn at(time: Time) -> String {
    pm_mcp::utc((time.0 / 1000).max(0) as u64)
}
fn gb(bytes: u64) -> f64 {
    (bytes as f64 / 1e7).round() / 100.
}
fn usd(cents: u64) -> f64 {
    cents as f64 / 100.
}
fn shown(person: &Person, me: &str) -> Value {
    let mut shown = json!({"id": person.id, "name": person.name, "email": person.email, "handle": person.handle});
    if person.id == me {
        shown["you"] = json!(true);
    }
    shown
}
fn workspace(of: &Workspace) -> Value {
    let mut shown = json!({
        "id": of.id, "name": of.name, "own": of.personal, "role": of.role, "plan": of.plan,
        "canShare": of.hosts && !of.suspended && of.deleted_at.is_none(), "people": of.members,
    });
    if of.deleted_at.is_some() {
        shown["deleted"] = json!(true);
    }
    shown
}
fn joins_as(role: Option<WorkspaceRole>) -> &'static str {
    role.map_or("guest", WorkspaceRole::as_str)
}
/// What `list_workspaces` says: all of them, or all of the one `which` names.
pub fn read(cloud: &Cloud, me: &str, link: &Link, which: Option<&str>) -> Prepares<Value> {
    let Some(which) = which else {
        let lists = super::read(cloud).map_err(why)?;
        let shared = lists.shared.iter().filter(|p| p.place == crate::library_surface::places::Place::WithMe);
        return Ok(json!({
            "workspaces": lists.workspaces.iter().map(workspace).collect::<Vec<_>>(),
            "sharedWithYou": shared
                .map(|p| json!({"id": p.id, "name": p.name, "workspace": p.workspace}))
                .collect::<Vec<_>>(),
            "invites": lists.invites.iter()
                .map(|invite| json!({
                    "id": invite.id, "from": shown(&invite.from, me), "to": to(invite),
                    "as": joins_as(invite.role), "until": at(invite.expires_at),
                }))
                .collect::<Vec<_>>(),
            "notices": lists.notices.iter()
                .filter_map(|notice| Some(json!({
                    "text": notices::text(&notice.kind, &notice.detail)?,
                    "at": at(notice.created_at), "unread": notice.read_at.is_none(),
                })))
                .collect::<Vec<_>>(),
        }));
    };
    let of = named_workspace(&cloud.workspaces().map_err(why)?, which, link)?;
    let read = settings::read(cloud, &of).map_err(why)?;
    let mut projects = vec![];
    if of.deleted_at.is_none() && !of.suspended {
        projects = cloud.workspace_projects(&of.id, false).map_err(why)?;
        if of.role == WorkspaceRole::Owner {
            projects.extend(cloud.workspace_projects(&of.id, true).map_err(why)?);
        }
    }
    let mut said = workspace(&of);
    let more = json!({
        "members": read.detail.people.iter()
            .map(|member| {
                let mut one = shown(&member.person, me);
                one["role"] = json!(member.role);
                one
            })
            .collect::<Vec<_>>(),
        "guests": read.guests.iter()
            .flat_map(|(project, guests)| guests.iter().map(move |guest| {
                let mut one = shown(guest, me);
                one["project"] = json!(project.name);
                one
            }))
            .collect::<Vec<_>>(),
        "invited": read.detail.invites.iter()
            .map(|invite| json!({
                "to": invite.to, "as": if invite.project.is_some() { "guest" } else { joins_as(invite.role) },
                "project": invite.project.as_ref().map(|p| &p.name), "until": at(invite.expires_at),
            }))
            .collect::<Vec<_>>(),
        "projects": projects.iter()
            .map(|project| {
                let mut one = json!({
                    "id": project.id, "name": project.name, "guests": project.guests,
                    "updated": at(project.updated_at),
                });
                if project.deleted_at.is_some() {
                    one["stopped"] = json!(true);
                }
                one
            })
            .collect::<Vec<_>>(),
        "storage": read.storage.as_ref().map(|storage| json!({
            "used": gb(storage.used), "included": gb(storage.limit),
            "extra": storage.extra.as_ref().map(|extra| json!({
                "limit": gb(extra.limit), "price": usd(extra.limit_cents),
                "limits": paying::limits(extra).iter()
                    .map(|(bytes, cents)| json!({"gb": gb(*bytes), "price": usd(*cents)}))
                    .collect::<Vec<_>>(),
            })),
            "onlyInOldVersions": gb(read.old.iter().map(|m| m.size).sum()),
        })),
        "billing": read.billing.as_ref().map(|billing| self::billing(billing, read.next_plan.as_deref())),
        "activity": read.activity.iter()
            .filter_map(|line| Some(json!({"text": notices::activity(line)?, "at": at(line.created_at)})))
            .collect::<Vec<_>>(),
        "blocked": read.blocked.iter()
            .map(|blocked| json!({"extension": blocked.name, "version": blocked.version.tree.to_string()}))
            .collect::<Vec<_>>(),
    });
    said.as_object_mut().expect("an object").extend(more.as_object().cloned().unwrap_or_default());
    Ok(said)
}
fn billing(billing: &Billing, next: Option<&str>) -> Value {
    let day = |(year, month, day)| format!("{year:04}-{month:02}-{day:02}");
    let plan = billing.plan.as_ref().filter(|_| billing.subscribed());
    json!({
        "plan": plan.map(|plan| &plan.id), "price": plan.map(|plan| usd(plan.price_cents)),
        "next": if billing.cancel_at_period_end { Some("none") } else { next },
        "credits": {"used": billing.used, "left": billing.remaining, "reset": billing.period.map(|(_, end)| day(end))},
        "plans": billing.plans.iter()
            .map(|p| json!({"id": p.id, "name": p.name, "price": usd(p.price_cents), "credits": p.credits}))
            .collect::<Vec<_>>(),
    })
}

// ── Naming ──────────────────────────────────────────────────────────────────

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}
/// The only one of `all` that `is` true of; `what` in the words of why not.
fn only<T: Clone>(all: &[T], what: &str, names: impl Fn(&T) -> String, is: impl Fn(&T) -> bool) -> Prepares<T> {
    let found: Vec<&T> = all.iter().filter(|one| is(one)).collect();
    let listed = |all: &[&T]| all.iter().map(|one| names(one)).collect::<Vec<_>>().join(", ");
    match found.as_slice() {
        [one] => Ok((*one).clone()),
        [] if all.is_empty() => Err(format!("There is no {what} to choose.")),
        [] => Err(format!("There is no such {what}. There is: {}.", listed(&all.iter().collect::<Vec<_>>()))),
        some => Err(format!("More than one {what} is called that. Use an id: {}.", listed(some))),
    }
}
fn named_workspace(all: &[Workspace], which: &str, link: &Link) -> Prepares<Workspace> {
    let name = |w: &Workspace| format!("{} ({})", w.name, w.id);
    if let Some(one) = all.iter().find(|w| w.id.as_str() == which) {
        return Ok(one.clone());
    }
    if !which.trim().is_empty() {
        return only(all, "workspace", name, |w| same(&w.name, which));
    }
    let this = link.workspace.as_ref().and_then(|id| all.iter().find(|w| w.id == *id));
    this.or_else(|| all.iter().find(|w| w.personal)).cloned().ok_or_else(|| "There is no workspace.".into())
}
fn is(person: &Person, who: &str) -> bool {
    let handle = person.handle.as_deref().is_some_and(|handle| same(handle, who.trim().trim_start_matches('@')));
    let email = person.email.as_deref().is_some_and(|email| same(email, who));
    person.id == who || email || handle || same(&person.name, who)
}
fn names(person: &Person) -> String {
    format!("{} ({})", person.name, notices::verified(person))
}
fn to(invite: &ReceivedInvite) -> String {
    invite.project.as_ref().map_or(&invite.workspace.name, |project| &project.name).clone()
}

// ── Preparing ───────────────────────────────────────────────────────────────

/// Where a sheet opens, and who hears of it.
pub struct Open {
    pub at: At,
    pub told: Told,
    pub window: WeakEntity<Controller>,
}
impl Open {
    fn row(&self) -> For {
        For::agent(self.told.clone(), self.at.window.clone())
    }
    /// `ask` of the open project's window.
    fn project(self, cx: &mut App, ask: impl FnOnce(&mut Controller, Told, &mut gpui::Context<Controller>)) {
        let _ = self.window.update(cx, |v, cx| ask(v, self.told, cx));
    }
}
type Opens = Box<dyn FnOnce(Open, &mut App) + Send>;
/// A sheet ready to open, and what it asks, in words.
pub struct Prepared {
    pub asks: String,
    pub open: Opens,
}
fn prepared(asks: String, open: impl FnOnce(Open, &mut App) + Send + 'static) -> Prepares<Prepared> {
    Ok(Prepared { asks, open: Box::new(open) })
}
struct Request<'a> {
    cloud: &'a Cloud,
    request: &'a Value,
    link: &'a Link,
    me: &'a str,
}
impl Request<'_> {
    fn text(&self, name: &str) -> Prepares<String> {
        let text = self.request[name].as_str().unwrap_or_default().trim();
        match text.is_empty() {
            true => Err(format!("“{}” needs {name}.", self.request["do"].as_str().unwrap_or_default())),
            false => Ok(text.to_owned()),
        }
    }
    fn workspace(&self) -> Prepares<Workspace> {
        let which = self.request["workspace"].as_str().unwrap_or_default();
        named_workspace(&self.cloud.workspaces().map_err(why)?, which, self.link)
    }
    /// One the person runs, that works.
    fn owned(&self) -> Prepares<Workspace> {
        let workspace = self.workspace()?;
        let name = &workspace.name;
        if workspace.role != WorkspaceRole::Owner {
            return Err(format!("Only an owner of {name} can do this."));
        }
        if workspace.deleted_at.is_some() {
            return Err(format!("{name} was deleted. An owner can restore it."));
        }
        Ok(workspace)
    }
    fn team(&self) -> Prepares<Workspace> {
        match self.owned()? {
            own if own.personal => Err(format!("{} is only the person’s own. Name a team.", own.name)),
            team => Ok(team),
        }
    }
    fn project(&self) -> Prepares<Project> {
        let id = self.link.project.as_ref().ok_or("This project isn’t shared yet: ask to “share” it first.")?;
        self.cloud.project(id).map_err(why)
    }
    fn member(&self, workspace: &Workspace, who: &str) -> Prepares<WorkspaceMember> {
        let people = self.cloud.workspace(&workspace.id).map_err(why)?.people;
        only(&people, "person", |m| names(&m.person), |m| is(&m.person, who))
    }
    fn invite(&self) -> Prepares<ReceivedInvite> {
        let id = self.text("invite")?;
        let all = self.cloud.invites().map_err(why)?;
        only(&all, "invite", |i| format!("{} ({})", to(i), i.id), |i| i.id.as_str() == id)
    }
    /// The version of an extension everyone in the open project gets.
    fn extension(&self) -> Prepares<(Workspace, String, ExtensionTree)> {
        let (id, project) = (self.text("extension")?, self.project()?);
        let all = self.cloud.workspaces().map_err(why)?;
        let workspace = all.into_iter().find(|w| w.id == project.workspace.id);
        let workspace = workspace.filter(|w| w.role == WorkspaceRole::Owner);
        let workspace = workspace.ok_or(format!("Only an owner of {} can do this.", project.workspace.name))?;
        let refs = self.cloud.refs(&project.id).map_err(why)?;
        let line = refs.extensions.into_iter().find(|line| line.extension_id.as_str() == id);
        let line = line.ok_or("This project has no extension with that id in the cloud.")?;
        Ok((workspace, called(&id), ExtensionTree::new(&line.id, line.tree)))
    }

    fn prepare(&self) -> Prepares<Prepared> {
        match self.request["do"].as_str().unwrap_or_default() {
            "newTeam" => {
                let name = self.text("name")?;
                prepared(format!("Make a team called “{name}”"), move |to, cx| {
                    team_sheet::open(&name, to.told, &to.at.window, &to.at.tokens, cx, |place, cx| {
                        settings::stand_on(&place, cx)
                    })
                })
            }
            "rename" => {
                let (workspace, name) = (self.owned()?, self.text("name")?);
                let title = format!("Rename {} to “{name}”?", workspace.name);
                prepared(title.clone(), move |to, cx| {
                    let row = to.row();
                    settings::sure(&to.at.window, title, "Everyone in it sees the new name.", "Rename", false, cx, move |cx| {
                        settings::doing(&row, cx, move |c| c.rename_workspace(&workspace.id, &name), |_, _| {})
                    })
                })
            }
            "leaveTeam" => {
                let workspace = self.workspace()?;
                if workspace.personal {
                    return Err("The person’s own workspace can’t be left. Name a team.".into());
                }
                prepared(format!("Leave {}", workspace.name), move |to, cx| {
                    settings::leave(to.row(), workspace, &to.at, cx)
                })
            }
            "deleteTeam" => {
                let workspace = self.team()?;
                prepared(format!("Delete {}", workspace.name), move |to, cx| {
                    settings::delete(to.row(), workspace, &to.at, cx)
                })
            }
            "restoreTeam" => {
                let workspace = self.workspace()?;
                if workspace.deleted_at.is_none() {
                    return Err(format!("{} isn’t deleted.", workspace.name));
                }
                let title = format!("Restore {}?", workspace.name);
                prepared(title.clone(), move |to, cx| {
                    let row = to.row();
                    let says = "Its people can open its projects in the cloud again.";
                    settings::sure(&to.at.window, title, says, "Restore", false, cx, move |cx| {
                        settings::doing(&row, cx, move |c| c.restore_workspace(&workspace.id), |_, _| {})
                    })
                })
            }
            "share" => {
                if let Some(id) = &self.link.project {
                    let project = self.cloud.project(id).map_err(why)?;
                    return Err(format!("This project is shared already, in {}.", project.workspace.name));
                }
                let into = match self.request["workspace"].as_str() {
                    Some(_) => Some(self.workspace()?),
                    None => None,
                };
                if let Some(workspace) = into.as_ref().filter(|w| !w.hosts) {
                    return Err(format!("{} has no plan that takes projects yet.", workspace.name));
                }
                let asks = match &into {
                    Some(workspace) => format!("Share this project in {}", workspace.name),
                    None => "Share this project".into(),
                };
                prepared(asks, move |to, cx| {
                    to.project(cx, |v, told, cx| v.agent_shares(into.map(|w| w.id), told, cx))
                })
            }
            "inviteGuest" => {
                let (who, project) = (self.who()?, self.project()?);
                if project.role != Role::Owner {
                    return Err("Only an owner can invite guests to this project.".into());
                }
                prepared(format!("Invite {who} to “{}” as a guest", project.name), move |to, cx| {
                    let fill = Fill { to: who, told: to.told, ..Fill::default() };
                    share_sheet::open(&project.id, fill, to.at, cx)
                })
            }
            "invite" => {
                let (who, workspace, as_) = (self.who()?, self.team()?, self.role()?);
                if !workspace.hosts {
                    return Err(format!("{} needs a plan before anyone can be invited to it.", workspace.name));
                }
                let asks = format!("Invite {who} to {} as {}", workspace.name, role(as_));
                prepared(asks, move |to, cx| {
                    share_sheet::invite_to_workspace(workspace, Fill { to: who, role: as_, told: to.told }, to.at, cx)
                })
            }
            "cancelInvite" => {
                let (who, workspace) = (self.text("who")?, self.owned()?);
                let sent = self.cloud.workspace(&workspace.id).map_err(why)?.invites;
                let invite = only(&sent, "open invite", |i| i.to.clone(), |i| same(&i.to, &who))?;
                let title = format!("Cancel the invite to {}?", invite.to);
                prepared(title.clone(), move |to, cx| {
                    let row = to.row();
                    settings::sure(&to.at.window, title, "They can’t join with it any more.", "Cancel Invite", true, cx, move |cx| {
                        settings::doing(&row, cx, move |c| c.cancel_invite(&invite.id), |_, _| {})
                    })
                })
            }
            "changeRole" => {
                let (who, workspace, as_) = (self.text("who")?, self.team()?, self.role()?);
                let member = self.member(&workspace, &who)?;
                if member.role == as_ {
                    return Err(format!("{} is that already.", member.person.name));
                }
                let title = format!("Make {} {} of {}?", member.person.name, a(as_), workspace.name);
                prepared(title.clone(), move |to, cx| {
                    let (row, at) = (to.row(), to.at.clone());
                    if as_ == WorkspaceRole::Owner {
                        return settings::change_person(row, member, as_.as_str(), workspace, at, cx);
                    }
                    let says = "They can still work on every project, and no longer manage its people, plan and deletion.";
                    settings::sure(&to.at.window, title, says, "Make Member", false, cx, move |cx| {
                        settings::change_person(row, member, as_.as_str(), workspace, at, cx)
                    })
                })
            }
            "remove" => self.remove(),
            "join" => {
                let invite = self.invite()?;
                prepared(format!("Join “{}”, invited by {}", to(&invite), notices::verified(&invite.from)), move |to, cx| {
                    invite_sheet::show(invite, to.told, to.at, cx, |_, _| {})
                })
            }
            "decline" => {
                let invite = self.invite()?;
                prepared(format!("Decline the invite to “{}”", to(&invite)), move |to, cx| {
                    invite_sheet::decline(invite, to.told, to.at, cx)
                })
            }
            "leaveProject" => {
                let project = self.project()?;
                if project.role != Role::Guest {
                    return Err("Only a guest leaves a project. Someone in its team leaves the team.".into());
                }
                prepared(format!("Leave “{}”", project.name), move |to, cx| share_sheet::leave(project, to.told, to.at, cx))
            }
            "stopSharing" => {
                let project = self.project()?;
                if project.role != Role::Owner {
                    return Err("Only an owner can stop sharing this project.".into());
                }
                prepared(format!("Stop sharing “{}”", project.name), move |to, cx| share_sheet::delete(project, to.told, to.at, cx))
            }
            "push" => {
                self.project()?;
                prepared("Push this project".into(), |to, cx| to.project(cx, Controller::agent_pushes))
            }
            "pull" => {
                self.project()?;
                prepared("Pull this project".into(), |to, cx| to.project(cx, Controller::agent_pulls))
            }
            what @ ("reviewChange" | "useNewest" | "addToLibrary" | "keepTogether") => {
                let (what, id) = (what.to_owned(), self.text("extension")?);
                let together = self.request["together"] == true;
                let asks = match what.as_str() {
                    "reviewChange" => format!("Add or undo the guest’s change to “{}”", called(&id)),
                    "useNewest" => format!("Use the newest “{}”", called(&id)),
                    "addToLibrary" => format!("Add “{}” to your Library", called(&id)),
                    _ => format!("Keep your “{}” and the workspace’s together", called(&id)),
                };
                prepared(asks, move |to, cx| {
                    to.project(cx, |v, told, cx| match what.as_str() {
                        "reviewChange" => v.agent_reviews(&id, told, cx),
                        "useNewest" => v.agent_uses_newest(&id, told, cx),
                        "addToLibrary" => v.agent_adds(&id, together, told, cx),
                        _ => v.agent_keeps_together(&id, told, cx),
                    })
                })
            }
            "keepSeparate" => {
                let id = self.text("extension")?;
                prepared(format!("Keep your “{}” and the workspace’s separate", called(&id)), move |to, cx| {
                    let row = to.row();
                    super::library::keep_separate(row, &id, to.at, cx)
                })
            }
            "library" => {
                let on = self.request["on"].as_bool();
                let asks = match on {
                    Some(true) => "Keep your Library the same on all your Macs",
                    Some(false) => "Stop syncing your Library",
                    None => "Answer what your Library waits for",
                };
                prepared(asks.into(), move |to, cx| super::library::for_agent(on, to.row(), to.at, cx))
            }
            "block" => {
                let (workspace, name, version) = self.extension()?;
                let title = format!("Block This Version of “{name}”?");
                prepared(title.clone(), move |to, cx| {
                    let mut words = Words::new(
                        title,
                        format!("It stops running for everyone in {}, and so does anything made from it. An owner can let it run again.", workspace.name),
                    );
                    words.yes = Some(("Block", Some(())));
                    let row = to.row();
                    ask_sheet::open(words, &to.at, cx, move |said, cx| {
                        if said == Said::Answer(()) {
                            settings::doing(&row, cx, move |c| c.block(&workspace.id, &version), |_, _| {});
                        }
                    });
                })
            }
            "unblock" => {
                let (id, workspace) = (self.text("extension")?, self.owned()?);
                let blocked = settings::read(self.cloud, &workspace).map_err(why)?.blocked;
                let is = |b: &settings::Blocked| b.extension == id || same(&b.name, &id) || b.version.tree.to_string() == id;
                let one = only(&blocked, "blocked extension", |b| format!("{} ({})", b.name, b.version.tree), is)?;
                prepared(format!("Let the blocked version of “{}” run again", one.name), move |to, cx| {
                    settings::unblock(to.row(), one, workspace, to.at, cx)
                })
            }
            "plan" => self.plan(),
            "storage" => {
                let workspace = self.owned()?;
                let gigabytes = self.request["gb"].as_u64().ok_or("“storage” needs gb.")?;
                let extra = self.cloud.storage(&workspace.id).map_err(why)?.extra;
                let extra = extra.filter(|extra| extra.cents_per_gb.is_some() && !extra.disputed);
                let extra = extra.ok_or(format!("{} can’t have extra storage now.", workspace.name))?;
                let limits = paying::limits(&extra);
                let bytes = gigabytes * paying::GB;
                let Some((_, cents)) = limits.iter().find(|(limit, _)| *limit == bytes) else {
                    let all: Vec<String> = limits.iter().map(|(limit, _)| gb(*limit).to_string()).collect();
                    return Err(format!("gb has to be one of {}.", all.join(", ")));
                };
                let asks = format!("Let {} store up to {gigabytes} GB past its plan, for up to {} a month", workspace.name, dollars(*cents));
                prepared(asks, move |to, cx| paying::ask_limit(to.row(), extra, Some(bytes), workspace, to.at, cx))
            }
            "removeOldFootage" => {
                let workspace = self.owned()?;
                let old = self.cloud.old_media(&workspace.id).map_err(why)?;
                if old.is_empty() {
                    return Err(format!("{} has no footage only old versions use.", workspace.name));
                }
                prepared(format!("Remove footage only old versions use from {}", workspace.name), move |to, cx| {
                    settings::remove_old(to.row(), old, workspace, to.at, cx)
                })
            }
            "show" => {
                let workspace = self.workspace()?;
                prepared(format!("Show {}", workspace.name), move |to, cx| {
                    settings::choose(Some(workspace.id.to_string()), cx);
                    crate::settings_window::show_page("workspaces", cx);
                    to.told.done(json!({"shown": workspace.name}));
                })
            }
            other => Err(format!("“{other}” isn’t something to ask for.")),
        }
    }
    fn who(&self) -> Prepares<String> {
        let who = self.text("who")?;
        addressed(&who).ok_or_else(|| "who has to be an email address or a @handle.".into())
    }
    fn role(&self) -> Prepares<WorkspaceRole> {
        Ok(match self.request["role"].as_str() {
            Some("owner") => WorkspaceRole::Owner,
            Some(_) => WorkspaceRole::Member,
            None if self.request["do"] == "changeRole" => return Err("“changeRole” needs role.".into()),
            None => WorkspaceRole::Member,
        })
    }
    /// Someone of the workspace, or a guest of one of its projects.
    fn remove(&self) -> Prepares<Prepared> {
        let (who, workspace) = (self.text("who")?, self.owned()?);
        let read = settings::read(self.cloud, &workspace).map_err(why)?;
        let mut all: Vec<(Person, Option<Project>)> = vec![];
        all.extend(read.detail.people.iter().filter(|m| m.person.id != self.me).map(|m| (m.person.clone(), None)));
        for (project, guests) in &read.guests {
            all.extend(guests.iter().map(|guest| (guest.clone(), Some(project.clone()))));
        }
        let mut found: Vec<_> = all.iter().filter(|(person, _)| is(person, &who)).cloned().collect();
        // A guest of several projects: the open one is meant.
        if found.len() > 1 {
            let here = |(_, project): &&(Person, Option<Project>)| {
                project.as_ref().is_some_and(|p| Some(&p.id) == self.link.project.as_ref())
            };
            found = found.iter().find(here).map_or(found.clone(), |one| vec![one.clone()]);
        }
        let named = |(person, project): &(Person, Option<Project>)| match project {
            Some(project) => format!("{}, guest of “{}”", names(person), project.name),
            None => names(person),
        };
        let (person, project) = match found.as_slice() {
            [] => only(&all, "person", named, |_| false)?,
            found => only(found, "person", named, |_| true)?,
        };
        let from = project.as_ref().map_or(workspace.name.clone(), |p| format!("“{}”", p.name));
        prepared(format!("Remove {} from {from}", person.name), move |to, cx| {
            let row = to.row();
            let Some(project) = project else {
                let member = read.detail.people.into_iter().find(|m| m.person.id == person.id);
                let member = member.expect("one of them");
                return settings::change_person(row, member, "remove", workspace, to.at, cx);
            };
            share_sheet::remove_guest(&person.name, &project.name, &to.at.window, cx, move |cx| {
                settings::doing(&row, cx, move |c| c.remove_guest(&project.id, &person.id), |_, _| {})
            });
        })
    }
    fn plan(&self) -> Prepares<Prepared> {
        let workspace = self.owned()?;
        let read = settings::billing(self.cloud, &workspace.id).map_err(why)?;
        let (Some(billing), next) = read else {
            return Err("What plans cost can’t be read now.".into());
        };
        let sold = |id: &&pm_agents::inference::PlanOffer| workspace.personal || id.id == super::TEAM_PLAN;
        let wanted = self.request["plan"].as_str();
        let plan = match wanted {
            None | Some("none") => None,
            Some(id) => {
                let known = billing.plans.iter().filter(sold).find(|p| p.id == id || same(&p.name, id));
                let ids: Vec<&str> = billing.plans.iter().filter(sold).map(|p| p.id.as_str()).collect();
                Some(known.cloned().ok_or(format!("plan has to be one of {}, or none.", ids.join(", ")))?)
            }
        };
        if billing.subscribed() {
            let asks = match (&plan, wanted) {
                (Some(plan), _) => format!("Change {}’s plan to {}", workspace.name, plan.name),
                (None, Some(_)) => format!("End {}’s plan", workspace.name),
                (None, None) => format!("Change {}’s plan", workspace.name),
            };
            let chosen = wanted.map(|_| plan.map(|p| p.id));
            return prepared(asks, move |to, cx| {
                paying::ask_plan(to.row(), billing, next, chosen, workspace, to.at, cx)
            });
        }
        let Some(plan) = plan else {
            return Err(format!("{} has no plan. Name the one to get.", workspace.name));
        };
        let title = format!("Get {} for {}?", plan.name, workspace.name);
        prepared(title.clone(), move |to, cx| {
            let says = format!("{} a month plus tax. You pay on the page that opens in your browser.", dollars(plan.price_cents));
            let row = to.row();
            settings::sure(&to.at.window, title, &says, "Continue", false, cx, move |cx| {
                if workspace.personal {
                    crate::cloud::subscribe(plan.id, cx);
                    return row.told().done(json!({"opened": "the payment page in the browser"}));
                }
                settings::pay(row, workspace, "checkout", Some(plan.id), cx)
            })
        })
    }
}
fn a(role: WorkspaceRole) -> &'static str {
    match role {
        WorkspaceRole::Owner => "an owner",
        WorkspaceRole::Member => "a member",
    }
}
/// The sheet for `request`, with all it says read from the cloud.
pub fn prepare(cloud: &Cloud, request: &Value, link: &Link, me: &str) -> Prepares<Prepared> {
    Request { cloud, request, link, me }.prepare()
}

// ── Opening ─────────────────────────────────────────────────────────────────

/// Prepares `request` and shows it on the window `project` is open in, once
/// the person is there to see it.
pub fn ask(project: &str, request: Value, told: Told, cx: &mut App) {
    let Some(editor) = editor(project, cx) else {
        return told.failed("This project isn’t open in a window.");
    };
    let (link, window) = (editor.read(cx).cloud_link(), editor.downgrade());
    let Some(me) = person::account(cx) else {
        return told.failed("Workspaces and sharing need a signed-in Powermove account.");
    };
    let project = project.to_owned();
    super::run(cx, move |cloud| Ok(prepare(cloud, &request, &link, &me)), move |prepared, cx| {
        match prepared.map_err(why).and_then(|prepared| prepared) {
            Ok(prepared) => {
                told.asks(prepared.asks);
                show(project, window, told, prepared.open, cx);
            }
            Err(why) => told.failed(&why),
        }
    });
}
/// The window `project` is open in; without one, the front one.
pub fn editor(project: &str, cx: &mut App) -> Option<gpui::Entity<Controller>> {
    let mut editors = crate::entry::editors(cx).into_iter();
    editors.find(|editor| project.is_empty() || editor.read(cx).sharing_name().as_deref() == Some(project))
}
/// A sheet never takes the person's window from them, or another sheet's
/// place: it waits until they are there.
fn show(project: String, window: WeakEntity<Controller>, told: Told, open: Opens, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut asked = false;
        let mark = |on: bool, cx: &mut gpui::AsyncApp| {
            let _ = window.update(cx, |v, _| v.host.borrow().set_attention(on));
        };
        loop {
            if told.replaced() {
                break;
            }
            let there = window.read_with(cx, |v, _| {
                let same = project.is_empty() || v.sharing_name().as_deref() == Some(&*project);
                same.then(|| v.at())
            });
            let Ok(Some(at)) = there else {
                told.failed("The project was closed.");
                break;
            };
            if crate::alert::can_attach_background_sheet(&at.window) {
                told.shown();
                let window = window.clone();
                cx.update(|cx| open(Open { at, told, window }, cx));
                break;
            }
            told.waits(match at.window.attachedSheet().is_some() {
                true => "Another sheet is open in that window. This one opens when it is closed.",
                false => "Powermove isn’t in front. The sheet opens when the person comes to it.",
            });
            if !std::mem::replace(&mut asked, true) {
                mark(true, cx);
                crate::platform::request_attention();
            }
            cx.background_executor().timer(LOOK).await;
        }
        if asked {
            mark(false, cx);
        }
    })
    .detach();
}
