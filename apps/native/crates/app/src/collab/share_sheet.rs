//! Share…: who has a project, and inviting more; and inviting someone to a
//! team. An invite needs the person's own yes, so nothing else can let
//! anyone in.
use super::{
    ask_sheet::{self, Row, Said, Words},
    extensions::called,
    form::Form,
    notices::verified,
    person::{At, agreed},
    settings,
    told::Told,
};
use crate::{
    alert::{Alert, Button},
    dialogs::sheet_layout::native::Sheet,
};
use gpui::App;
#[cfg(target_os = "macos")]
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSButton, NSPopUpButton};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSRect, NSString};
use pm_cloud_client::{
    Cloud, Error,
    person::Action,
    wire::{
        Uuid,
        people::{Project, ProjectPeople, Role, Sent, Workspace, WorkspaceDetail, WorkspaceRole},
        sync::{Exposure, ExtensionTree, OpenExtension},
    },
};
use pm_design::Tokens;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

/// The field that says who.
const TO: &str = "to";
const HOW: &str = "name@example.com or @handle";

/// `jo@studio.example` or `@jo`; `None` while it is neither.
pub fn addressed(text: &str) -> Option<String> {
    let to = text.trim().to_lowercase();
    // As the cloud takes them (`InviteTo`): what it wouldn't isn't sent.
    let label = |part: &str| {
        !part.is_empty() && !part.starts_with('-') && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let handle = to.strip_prefix('@').is_some_and(|h| label(h) && (2..=39).contains(&h.len()));
    let email = to.split_once('@').is_some_and(|(name, host)| {
        let known = |c: char| c.is_ascii_alphanumeric() || "_'+-.".contains(c);
        let named = name.chars().all(known) && name.split('.').all(|p| !p.is_empty()) && !name.ends_with('\'');
        let last = host.rsplit_once('.').is_some_and(|(_, last)| last.len() > 1 && last.chars().all(|c| c.is_ascii_alphabetic()));
        named && last && host.split('.').all(label) && to.len() <= 254
    });
    (handle || email).then_some(to)
}
/// What an invite to the project lets its guest do, naming the code they get
/// to read, and what those already in it get to read with them.
fn opens(project: &Project, exposure: &Exposure) -> String {
    let new: BTreeSet<_> = exposure.extensions.iter().map(|e| called(e.extension_id.as_str())).collect();
    let mut all: BTreeSet<_> = exposure.open.iter().map(|e| called(e.extension_id.as_str())).collect();
    all.extend(new.iter().cloned());
    let names = |of: &BTreeSet<String>| listed(&of.iter().collect::<Vec<_>>());
    let mut code = match all.is_empty() {
        true => String::new(),
        false => format!(" That includes the code of {}.", names(&all)),
    };
    if !new.is_empty() && !exposure.guests.is_empty() {
        code += &format!(" The guests it has get to read {} too.", names(&new));
    }
    format!(
        "A guest can work on this project, read its whole history and use its extensions.{code} They see nothing else in {}, and use their own account for AI.",
        project.workspace.name
    )
}
/// `a, b and c`.
pub fn listed<S: AsRef<str>>(names: &[S]) -> String {
    match names {
        [] => String::new(),
        [one] => one.as_ref().to_owned(),
        [rest @ .., last] => {
            let rest: Vec<&str> = rest.iter().map(AsRef::as_ref).collect();
            format!("{} and {}", rest.join(", "), last.as_ref())
        }
    }
}
/// `its 12 extensions`, for however many; `None` for none.
fn its(extensions: usize) -> Option<String> {
    match extensions {
        0 => None,
        1 => Some("its extension".into()),
        n => Some(format!("its {n} extensions")),
    }
}
/// What an invite to the workspace lets `who` do.
fn gives(who: &str, role: WorkspaceRole, workspace: &str, extensions: usize) -> String {
    let uses = its(extensions).map(|its| format!(" and use {its}")).unwrap_or_default();
    let owns = match role {
        WorkspaceRole::Owner => " They can also manage its people, plan and deletion.",
        WorkspaceRole::Member => "",
    };
    format!("{who} can work on every project in {workspace}{uses}.{owns}")
}
/// Whom the line above the field is about, once it is known.
fn invited(to: &str) -> String {
    addressed(to).unwrap_or_else(|| "Whoever you invite".into())
}
/// What the sheet says once an invite is on its way.
fn went(sent: &Sent) -> String {
    match sent.emailed {
        true => format!("Invited {}.", sent.invite.to),
        // It waits in their app either way.
        false => format!("Invited {}. The email didn’t go out, so tell them to look in Powermove.", sent.invite.to),
    }
}
#[cfg(target_os = "macos")]
pub(super) fn small(title: &str, mtm: MainThreadMarker) -> Retained<NSButton> {
    let title = NSString::from_str(title);
    unsafe { NSButton::buttonWithTitle_target_action(&title, None, None, mtm) }
}
#[cfg(target_os = "macos")]
fn to_field(sheet: &mut Sheet, label: &str, to: &str) {
    sheet.text(TO, label, to, false, true);
    if let Some(field) = sheet.fields.get(TO) {
        field.setPlaceholderString(Some(&NSString::from_str(HOW)));
    }
}

/// What an invite sheet starts with, and who hears how it went.
#[derive(Default)]
pub struct Fill {
    pub to: String,
    pub owner: bool,
    pub told: Told,
}

// ── A workspace ─────────────────────────────────────────────────────────────

/// Invite… on a workspace's page: with what everyone in it reads as it is now.
pub fn invite_to_workspace(workspace: Workspace, fill: Fill, at: At, cx: &mut App) {
    let id = workspace.id.clone();
    super::run(cx, move |cloud| cloud.workspace(&id), move |answer, cx| match answer {
        Ok(detail) => show_invite(detail, fill, at, cx),
        Err(error) => {
            fill.told.failed(&super::why(&error));
            super::invite_sheet::refused("Nobody can be invited now.", &super::why(&error), &at.window)
        }
    });
}
#[cfg(target_os = "macos")]
fn show_invite(detail: WorkspaceDetail, fill: Fill, at: At, cx: &mut App) {
    let WorkspaceDetail { workspace, extensions, .. } = detail;
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let (t, name) = (&at.tokens, workspace.name.clone());
    let (body, secondary) = (t.typography.body.into(), t.colors.secondary);
    let mut sheet = Sheet::new(&format!("Invite to {name}"), t, false, mtm);
    let count = extensions.len();
    let says = move |who: &str, role| gives(&invited(who), role, &name, count);
    // Room for the longest address there is likely to be.
    let longest = says("someone.with.a.long.name@productions.example", WorkspaceRole::Owner);
    let as_ = if fill.owner { WorkspaceRole::Owner } else { WorkspaceRole::Member };
    let line = sheet.line_reserving(&says(&fill.to, as_), &longest, body, secondary);
    to_field(&mut sheet, "Invite", &fill.to);
    let roles = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), NSRect::ZERO, false);
    for role in [WorkspaceRole::Member, WorkspaceRole::Owner] {
        roles.addItemWithTitle(&NSString::from_str(settings::role(role)));
    }
    roles.selectItemAtIndex(fill.owner.into());
    sheet.control("role", "They Join As", roles.into_super().into_super());
    if count > 0 {
        sheet.control("extensions", "Extensions They Can Use", small("Show…", mtm).into_super());
    }
    sheet.button("cancel", "Done", true, false, true);
    sheet.button("apply", "Invite", addressed(&fill.to).is_some(), true, false);
    sheet.footer(&["cancel", "apply"], None);
    let window = at.window.clone();
    Form::present((sheet, Default::default()), &window, Some(TO), &at.tokens, cx, move |form, action, cx| {
        let role = match form.open.popup("role") {
            Some(1) => WorkspaceRole::Owner,
            _ => WorkspaceRole::Member,
        };
        let typed = form.open.text(TO);
        let to = addressed(&typed);
        if matches!(action, "changed:to" | "role") {
            line.setStringValue(&NSString::from_str(&says(&typed, role)));
        }
        match (action, to) {
            ("changed:to", to) => form.open.enable("apply", to.is_some()),
            ("extensions", _) => {
                let on = At { window: form.open.sheet.window.clone(), tokens: form.tokens.clone() };
                ask_sheet::open(listing(&workspace.name, &extensions), &on, cx, |_: Said<()>, _| {});
            }
            ("apply", Some(to)) => {
                let (id, name) = (workspace.id.clone(), &workspace.name);
                let extensions: Vec<_> = extensions.iter().map(|e| e.id.clone()).collect();
                let yes = Action::InviteToWorkspace {
                    workspace: id.clone(),
                    to: to.clone(),
                    role,
                    extensions: extensions.clone(),
                };
                let uses = its(count).map(|its| format!(" and let them use {its}")).unwrap_or_default();
                let reason = format!("invite {to} to {name}{uses}");
                invite(form, yes, &reason, &fill.told, cx, move |cloud, yes| {
                    let sent = cloud.invite_to_workspace(&id, &to, role, &extensions, yes);
                    sent.map_err(|error| match error.code() {
                        Some("changed") => Error::Here(ANOTHER.into()),
                        _ => error,
                    })
                }, |form, sent, _| {
                    form.open.set_text(TO, "");
                    form.said(&went(&sent));
                });
            }
            _ => {}
        }
    });
}
#[cfg(not(target_os = "macos"))]
fn show_invite(_: WorkspaceDetail, _: Fill, _: At, _: &mut App) {}
/// The yes was to a list that is another by now.
const ANOTHER: &str = "Its extensions changed since you looked. Press Done, then Invite… again to see them.";
/// The extensions of a workspace, to read before inviting someone.
fn listing(workspace: &str, extensions: &[OpenExtension]) -> Words<()> {
    let mut names: Vec<_> = extensions.iter().map(|e| called(e.extension_id.as_str())).collect();
    names.sort_by_key(|name| name.to_lowercase());
    let text = "Every member can use these, read their code and change them.";
    Words::new(format!("{} Extensions", super::whose(workspace)), text)
        .rows("", names.into_iter().map(|name| Row::new(name, "", "")).collect())
}
/// Asks for the yes on the sheet itself, sends the invite, and does `sent`
/// with the sheet; the one an agent asked for was all there was.
fn invite(
    form: &Rc<Form>,
    action: Action,
    reason: &str,
    told: &Told,
    cx: &mut App,
    call: impl Fn(&Cloud, pm_cloud_client::person::Proof) -> Result<Sent, Error> + Send + Sync + 'static,
    sent: impl FnOnce(&Rc<Form>, Sent, &mut App) + 'static,
) {
    form.wait("apply");
    let (form, told) = (form.clone(), told.clone());
    let at = At { window: form.open.sheet.window.clone(), tokens: form.tokens.clone() };
    agreed(at, action, reason, cx, call, move |answer, cx| match answer {
        Ok(it) => {
            crate::notifications::others_wait(cx);
            if told.agent() {
                told.done(json!({"to": it.invite.to, "emailed": it.emailed}));
                form.close();
            } else {
                sent(&form, it, cx);
            }
            super::refresh(cx);
            settings::refresh(cx);
        }
        Err(why) => {
            told.failed(&why);
            form.failed("apply", &why);
        }
    });
}

// ── A project ───────────────────────────────────────────────────────────────

/// Share… on a project in the cloud.
pub fn open(project: &Uuid, fill: Fill, at: At, cx: &mut App) {
    let id = project.clone();
    let read = move |cloud: &Cloud| {
        let project = cloud.project(&id)?;
        let people = cloud.project_people(&id)?;
        let exposure = match project.role {
            Role::Owner => Some(cloud.exposure(&id)?),
            _ => None,
        };
        Ok((project, people, exposure))
    };
    super::run(cx, read, move |answer, cx| match answer {
        Ok((project, people, exposure)) => _ = show(project, people, exposure, fill, at, cx),
        Err(error) => {
            fill.told.failed(&super::why(&error));
            super::invite_sheet::refused("Who has this project can’t be shown.", &super::why(&error), &at.window)
        }
    });
}
#[cfg(target_os = "macos")]
fn show(project: Project, people: ProjectPeople, exposure: Option<Exposure>, fill: Fill, at: At, cx: &mut App) -> Rc<Form> {
    let sheet = sheet(&project, &people, exposure.as_ref(), &fill.to, &at.tokens);
    let first = exposure.is_some().then_some(TO);
    let exposure = exposure.map(|exposure| Rc::new(RefCell::new(exposure)));
    let (window, tokens) = (at.window.clone(), at.tokens.clone());
    Form::present((sheet, Default::default()), &window, first, &tokens, cx, move |form, action, cx| {
        let to = addressed(&form.open.text(TO));
        match action {
            "changed:to" => form.open.enable("apply", to.is_some()),
            "apply" => {
                let (Some(to), Some(exposure)) = (to, &exposure) else {
                    return;
                };
                let (project, open, told) = (project.clone(), exposure.clone(), fill.told.clone());
                let (mut people, at) = (people.clone(), at.clone());
                let send = move |form: &Rc<Form>, cx: &mut App| {
                    let id = project.id.clone();
                    let extensions: Vec<_> = open.borrow().open.iter().map(|e| e.id.clone()).collect();
                    let yes = Action::InviteToProject {
                        project: id.clone(),
                        to: to.clone(),
                        extensions: extensions.clone(),
                    };
                    let reason = format!("invite {to} to “{}”", project.name);
                    invite(form, yes, &reason, &told, cx, move |cloud, yes| {
                        cloud.invite_to_project(&id, &to, &extensions, yes)
                    }, move |form, sent, cx| {
                        // The same sheet, with who was just invited in it.
                        let line = went(&sent);
                        people.invites.retain(|one| one.id != sent.invite.id);
                        people.invites.push(sent.invite);
                        form.close();
                        let exposure = open.borrow().clone();
                        show(project, people, Some(exposure), Fill::default(), at, cx).said(&line);
                    });
                };
                open_to_guests(form, exposure, &fill.told, cx, send);
            }
            "leave" => {
                form.close();
                leave(project.clone(), Told::default(), at.clone(), cx);
            }
            "delete" => {
                form.close();
                delete(project.clone(), Told::default(), at.clone(), cx);
            }
            _ => {
                // What a row's button did shows once the sheet is read again.
                let again = {
                    let (id, at) = (project.id.clone(), at.clone());
                    move |cx: &mut App| open(&id, Fill::default(), at, cx)
                };
                if let Some(user) = action.strip_prefix("guest:").map(str::to_owned) {
                    let Some(guest) = people.people.iter().find(|p| p.person.id == user) else {
                        return;
                    };
                    let (id, window) = (project.id.clone(), form.open.sheet.window.clone());
                    let form = form.clone();
                    remove_guest(&guest.person.name, &project.name, &window, cx, move |cx| {
                        let call = move |cloud: &Cloud| cloud.remove_guest(&id, &user);
                        change(form, cx, call, again);
                    });
                } else if let Some(Ok(invite)) = action.strip_prefix("sent:").map(super::id) {
                    change(form.clone(), cx, move |cloud| cloud.cancel_invite(&invite), again);
                }
            }
        }
    })
}
#[cfg(not(target_os = "macos"))]
fn show(_: Project, _: ProjectPeople, _: Option<Exposure>, _: Fill, _: At, _: &mut App) {}
/// Lets guests read the extensions none of them could yet, then does `then`:
/// without them the project has nothing for whoever joins.
fn open_to_guests(
    form: &Rc<Form>,
    exposure: &Rc<RefCell<Exposure>>,
    told: &Told,
    cx: &mut App,
    then: impl FnOnce(&Rc<Form>, &mut App) + 'static,
) {
    let shown = exposure.borrow().clone();
    if shown.extensions.is_empty() {
        return then(form, cx);
    }
    let project = shown.project_id.clone();
    let guests: Vec<String> = shown.guests.iter().map(|who| who.id.clone()).collect();
    let extensions: Vec<ExtensionTree> = shown.extensions.iter().map(Into::into).collect();
    let yes = Action::WidenGuestReading {
        project: project.clone(),
        guests: guests.clone(),
        extensions: extensions.clone(),
    };
    let names: BTreeSet<_> = shown.extensions.iter().map(|e| called(e.extension_id.as_str())).collect();
    let reason = format!("let guests of “{}” read {}", shown.name, listed(&names.iter().collect::<Vec<_>>()));
    form.wait("apply");
    let (form, exposure, told) = (form.clone(), exposure.clone(), told.clone());
    let at = At { window: form.open.sheet.window.clone(), tokens: form.tokens.clone() };
    let call = move |cloud: &Cloud, yes| cloud.expose(&project, &guests, &extensions, yes);
    agreed(at, yes, &reason, cx, call, move |answer, cx| match answer {
        Ok(_) => {
            {
                let mut now = exposure.borrow_mut();
                for one in std::mem::take(&mut now.extensions) {
                    if now.open.iter().all(|open| open.id != one.id) {
                        now.open.push(OpenExtension { id: one.id, extension_id: one.extension_id });
                    }
                }
            }
            then(&form, cx);
        }
        Err(why) => {
            told.failed(&why);
            form.failed("apply", &why);
        }
    });
}
fn change(
    form: Rc<Form>,
    cx: &mut App,
    call: impl FnOnce(&Cloud) -> Result<(), Error> + Send + 'static,
    again: impl FnOnce(&mut App) + 'static,
) {
    super::run(cx, call, move |answer, cx| match answer {
        Ok(()) => {
            form.close();
            again(cx);
            super::refresh(cx);
        }
        Err(error) => form.failed("", &super::why(&error)),
    });
}
#[cfg(target_os = "macos")]
fn sheet(project: &Project, people: &ProjectPeople, exposure: Option<&Exposure>, to: &str, tokens: &Tokens) -> Sheet {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let (body, c) = (tokens.typography.body.into(), &tokens.colors);
    let mut sheet = Sheet::new(&format!("Share “{}”", project.name), tokens, false, mtm);
    if let Some(exposure) = exposure {
        sheet.line(&opens(project, exposure), body, c.secondary);
        to_field(&mut sheet, "Invite", to);
    }
    sheet.heading("Who Has Access");
    let own = people.people.iter().filter(|p| p.role != Role::Guest).count() < 2;
    if !own {
        sheet.fact(&format!("Everyone in {}", project.workspace.name), "Members");
    }
    // Members are the line above; owners and guests are named.
    for one in people.people.iter().filter(|p| p.role != Role::Member) {
        let removable = exposure.is_some() && one.role == Role::Guest;
        if removable {
            let remove = small("Remove…", mtm).into_super();
            sheet.control(&format!("guest:{}", one.person.id), &one.person.name, remove);
        } else {
            let role = match one.role {
                Role::Owner => "Owner",
                Role::Member => "Member",
                Role::Guest => "Guest",
            };
            sheet.fact(&one.person.name, role);
        }
        sheet.picture(&super::avatars::of(one.person.avatar.as_ref()));
        let line = match removable {
            true => format!("Guest · {}", verified(&one.person)),
            false => verified(&one.person),
        };
        sheet.note(&line, &line, c.muted);
    }
    if people.others > 0 {
        let more = if people.others == 1 { "1 more person".into() } else { format!("{} more people", people.others) };
        sheet.fact(&more, "");
    }
    for invite in &people.invites {
        if exposure.is_some() {
            sheet.control(&format!("sent:{}", invite.id), &invite.to, small("Cancel Invite", mtm).into_super());
        } else {
            sheet.fact(&invite.to, "Invited");
        }
        let line = format!("Invited · open until {}", super::day(invite.expires_at));
        sheet.note(&line, &line, c.muted);
    }
    if exposure.is_none() && project.role != Role::Guest {
        sheet.line("Only an owner can invite guests to a project.", tokens.typography.label.into(), c.muted);
    }
    let leading = match project.role {
        Role::Owner => {
            sheet.button("delete", "Stop Sharing…", true, false, false);
            Some("delete")
        }
        Role::Guest => {
            sheet.button("leave", "Leave Project…", true, false, false);
            Some("leave")
        }
        Role::Member => None,
    };
    if exposure.is_some() {
        sheet.button("cancel", "Done", true, false, true);
        sheet.button("apply", "Invite", addressed(to).is_some(), true, false);
        sheet.footer(&["cancel", "apply"], leading);
    } else {
        sheet.button("cancel", "Done", true, true, true);
        sheet.footer(&["cancel"], leading);
    }
    sheet
}
fn ask(window: &pm_shell::OsWindowRef, alert: Alert<bool>, cx: &mut App, then: impl FnOnce(&mut App) + 'static) {
    let answer = alert.sheet(window);
    cx.spawn(async move |cx| {
        if answer.recv().await.ok().flatten() == Some(true) {
            cx.update(then);
        }
    })
    .detach();
}
fn sure(message: String, informative: &str, yes: &'static str) -> Alert<bool> {
    let buttons = vec![
        Button::new(yes, true).destructive(),
        Button::new("Cancel", false).cancel(),
    ];
    Alert::new(message, informative, buttons)
}
/// Asks before `then` removes a guest.
pub fn remove_guest(
    name: &str,
    project: &str,
    window: &pm_shell::OsWindowRef,
    cx: &mut App,
    then: impl FnOnce(&mut App) + 'static,
) {
    let alert = sure(
        format!("Remove {name} from “{project}”?"),
        "They can’t open it in the cloud any more. What is already on their Mac stays there.",
        "Remove",
    );
    ask(window, alert, cx, then);
}
pub(super) fn leave(project: Project, told: Told, at: At, cx: &mut App) {
    let alert = sure(
        format!("Leave “{}”?", project.name),
        "You can’t get its new versions any more. What is on this Mac stays here, among your own projects.",
        "Leave",
    );
    let window = at.window.clone();
    ask(&window, alert, cx, move |cx| {
        super::run(cx, move |cloud| cloud.leave_project(&project.id), move |answer, cx| {
            done("You’re still in this project.", answer, &told, &at, cx)
        });
    });
}
pub(super) fn delete(project: Project, told: Told, at: At, cx: &mut App) {
    let alert = sure(
        format!("Stop sharing “{}”?", project.name),
        "It leaves the cloud, and nobody can push or pull it. Every Mac that has it keeps its copy. You can restore it from the Trash for 30 days.",
        "Stop Sharing",
    );
    let window = at.window.clone();
    ask(&window, alert, cx, move |cx| {
        super::run(cx, move |cloud| cloud.delete_project(&project.id), move |answer, cx| {
            done("The project is still shared.", answer, &told, &at, cx)
        });
    });
}
fn done(not: &str, answer: Result<(), Error>, told: &Told, at: &At, cx: &mut App) {
    match answer {
        Ok(()) => told.done(Value::Null),
        Err(error) => {
            told.failed(&super::why(&error));
            super::invite_sheet::refused(not, &super::why(&error), &at.window);
        }
    }
    super::refresh(cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_invite_goes_to_an_address_or_a_handle() {
        for good in ["jo@studio.example", " @jo ", "a.b+c@mail.studio.example"] {
            assert_eq!(addressed(good).as_deref(), Some(good.trim()));
        }
        assert_eq!(addressed("Jo@Studio.example").as_deref(), Some("jo@studio.example"));
        let long = format!("@{}", "j".repeat(40));
        for bad in ["", "jo", "@", "@j", "@-jo", "@jo.b", &long, "jo@", "@jo@x", "jo@studio", "jo@studio.x", "jo..b@studio.example", "jo @studio.example", "jo@.example"] {
            assert_eq!(addressed(bad), None, "{bad}");
        }
    }
    #[test]
    fn an_invite_to_a_workspace_says_all_it_gives() {
        let member = |to, n| gives(&invited(to), WorkspaceRole::Member, "Studio", n);
        assert_eq!(member("@jonas", 12), "@jonas can work on every project in Studio and use its 12 extensions.");
        assert_eq!(member("jon", 1), "Whoever you invite can work on every project in Studio and use its extension.");
        assert_eq!(member("", 0), "Whoever you invite can work on every project in Studio.");
        assert!(gives("Jo", WorkspaceRole::Owner, "Studio", 2).ends_with("manage its people, plan and deletion."));
    }
    #[test]
    fn an_invite_names_the_code_it_lets_someone_read() {
        let project: Project = serde_json::from_value(json!({
            "id": "00000000-0000-4000-8000-000000000001", "documentId": "P1", "name": "Launch Film", "as": "owner",
            "workspace": {"id": "00000000-0000-4000-8000-000000000002", "name": "Studio"},
            "guests": 0, "createdAt": "2026-12-24T10:00:00.000Z", "updatedAt": "2026-12-24T10:00:00.000Z",
            "suspended": false, "deletedAt": null, "goneAt": null,
        }))
        .unwrap();
        let exposure = |open: &[&str], new: &[&str], guests: &[&str]| -> Exposure {
            let named = |ids: &[&str]| -> Vec<_> {
                let one = |id: &&str| {
                    let n: u32 = id.bytes().map(u32::from).sum();
                    let whole = format!("ext_00000000-0000-4000-8000-{n:012}");
                    json!({"id": whole, "extensionId": id, "tree": "a".repeat(40)})
                };
                ids.iter().map(one).collect()
            };
            let guests: Vec<_> = guests.iter().map(|g| json!({"id": g, "name": g, "invited": false})).collect();
            serde_json::from_value(json!({
                "projectId": "00000000-0000-4000-8000-000000000001", "name": "Launch Film",
                "guests": guests, "extensions": named(new), "open": named(open),
            }))
            .unwrap()
        };
        assert!(!opens(&project, &exposure(&[], &[], &["Kit"])).contains("code"));
        let said = opens(&project, &exposure(&["wave", "glow"], &["type"], &[]));
        assert!(said.contains("the code of Glow, Type and Wave."), "{said}");
        assert!(!said.contains("guests it has"), "{said}");
        let said = opens(&project, &exposure(&["wave"], &["type"], &["Kit"]));
        assert!(said.contains("the code of Type and Wave. The guests it has get to read Type too."), "{said}");
        assert!(said.contains("whole history") && said.contains("nothing else in Studio"));
    }
}
