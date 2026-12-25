//! Share…: who has a project, and inviting more; and inviting someone to a
//! team. An invite needs the person's own yes, so nothing else can let
//! anyone in.
use super::{
    ask_sheet::{self, Pick, Said, Words},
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
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::{NSButton, NSPopUpButton, NSWindow};
use objc2_foundation::{NSRect, NSString};
use pm_cloud_client::{
    Cloud, Error,
    person::Action,
    wire::{
        Uuid,
        people::{Project, ProjectPeople, Role, Sent, Workspace, WorkspaceRole},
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
    let to = text.trim();
    let plain = !to.is_empty() && !to.contains(char::is_whitespace);
    let handle = to.strip_prefix('@').is_some_and(|h| !h.is_empty() && !h.contains('@'));
    let email = to.split_once('@').is_some_and(|(name, host)| {
        !name.is_empty() && !host.contains('@') && host.split('.').all(|p| !p.is_empty()) && host.contains('.')
    });
    (plain && (handle || email)).then(|| to.to_owned())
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
fn gives(role: WorkspaceRole, workspace: &str) -> String {
    match role {
        WorkspaceRole::Owner => format!(
            "An owner can work on every project in {workspace}, and manage its people, plan and deletion."
        ),
        WorkspaceRole::Member => {
            format!("A member can work on every project in {workspace} and use its extensions.")
        }
    }
}
/// What the sheet says once an invite is on its way.
fn went(sent: &Sent) -> String {
    match sent.emailed {
        true => format!("Invited {}.", sent.invite.to),
        // It waits in their app either way.
        false => format!("Invited {}. The email didn’t go out, so tell them to look in Powermove.", sent.invite.to),
    }
}
fn small(title: &str, mtm: MainThreadMarker) -> Retained<NSButton> {
    let title = NSString::from_str(title);
    unsafe { NSButton::buttonWithTitle_target_action(&title, None, None, mtm) }
}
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

// ── A team ──────────────────────────────────────────────────────────────────

/// Invite… on a workspace's page.
pub fn invite_to_workspace(workspace: Workspace, fill: Fill, at: At, cx: &mut App) {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let (t, name) = (&at.tokens, workspace.name.clone());
    let (body, secondary) = (t.typography.body.into(), t.colors.secondary);
    let mut sheet = Sheet::new(&format!("Invite to {name}"), t, false, mtm);
    let longest = gives(WorkspaceRole::Owner, &name);
    let as_ = if fill.owner { WorkspaceRole::Owner } else { WorkspaceRole::Member };
    let line = sheet.line_reserving(&gives(as_, &name), &longest, body, secondary);
    to_field(&mut sheet, "Invite", &fill.to);
    let roles = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), NSRect::ZERO, false);
    for role in [WorkspaceRole::Member, WorkspaceRole::Owner] {
        roles.addItemWithTitle(&NSString::from_str(settings::role(role)));
    }
    roles.selectItemAtIndex(fill.owner.into());
    sheet.control("role", "They Join As", roles.into_super().into_super());
    sheet.button("cancel", "Done", true, false, true);
    sheet.button("apply", "Invite", addressed(&fill.to).is_some(), true, false);
    sheet.footer(&["cancel", "apply"], None);
    let window = at.window.clone();
    Form::present((sheet, Default::default()), &window, Some(TO), &at.tokens, cx, move |form, action, cx| {
        let role = match form.open.popup("role") {
            Some(1) => WorkspaceRole::Owner,
            _ => WorkspaceRole::Member,
        };
        let to = addressed(&form.open.text(TO));
        match (action, to) {
            ("changed:to", to) => form.open.enable("apply", to.is_some()),
            ("role", _) => line.setStringValue(&NSString::from_str(&gives(role, &name))),
            ("apply", Some(to)) => {
                let id = workspace.id.clone();
                let yes = Action::InviteToWorkspace { workspace: id.clone(), to: to.clone(), role };
                let reason = format!("invite {to} to {name}");
                invite(form, yes, &reason, &fill.told, cx, move |cloud, yes| {
                    cloud.invite_to_workspace(&id, &to, role, yes)
                });
            }
            _ => {}
        }
    });
}
/// Asks for the yes on the sheet itself, sends the invite, and leaves the
/// sheet ready for the next; the one an agent asked for was all there was.
fn invite(
    form: &Rc<Form>,
    action: Action,
    reason: &str,
    told: &Told,
    cx: &mut App,
    call: impl Fn(&Cloud, pm_cloud_client::person::Proof) -> Result<Sent, Error> + Send + Sync + 'static,
) {
    form.wait("apply");
    let (form, told) = (form.clone(), told.clone());
    let at = At { window: form.open.sheet.window.clone(), tokens: form.tokens.clone() };
    agreed(at, action, reason, cx, call, move |answer, cx| match answer {
        Ok(sent) => {
            if told.agent() {
                told.done(json!({"to": sent.invite.to, "emailed": sent.emailed}));
                form.close();
            }
            form.open.set_text(TO, "");
            form.said(&went(&sent));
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

/// Share… on a project only this Mac has: which workspace it goes to.
/// `workspaces`: those that can take it, the likeliest first.
pub fn first(
    project: &str,
    workspaces: &[Workspace],
    chosen: Option<&Uuid>,
    at: &At,
    cx: &mut App,
    go: impl FnOnce(Uuid, &mut App) + 'static,
) {
    let mut words = Words::new(
        format!("Share “{project}”"),
        "It goes to the cloud with its files, fonts and extensions, and its history from now on. Undo steps, notes and earlier versions stay on this Mac.",
    );
    words.options = (workspaces.iter())
        .map(|w| Pick {
            answer: w.id.clone(),
            title: w.name.clone(),
            note: match w.personal {
                true => "Only you have it, until you invite someone.".into(),
                false => format!("Everyone in {} can open it and work on it.", w.name),
            },
        })
        .collect();
    words.chosen = workspaces.iter().position(|w| Some(&w.id) == chosen).unwrap_or_default();
    words.yes = Some(("Share", None));
    ask_sheet::open(words, at, cx, move |said, cx| {
        if let Said::Answer(workspace) = said {
            go(workspace, cx);
        }
    });
}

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
        Ok((project, people, exposure)) => show(project, people, exposure, fill, at, cx),
        Err(error) => {
            fill.told.failed(&super::why(&error));
            super::invite_sheet::refused("Who has this project can’t be shown.", &super::why(&error), &at.window)
        }
    });
}
fn show(project: Project, people: ProjectPeople, exposure: Option<Exposure>, fill: Fill, at: At, cx: &mut App) {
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
    });
}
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
fn sheet(project: &Project, people: &ProjectPeople, exposure: Option<&Exposure>, to: &str, tokens: &Tokens) -> Sheet {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let (body, c) = (tokens.typography.body.into(), &tokens.colors);
    let mut sheet = Sheet::new(&format!("Share “{}”", project.name), tokens, false, mtm);
    if let Some(exposure) = exposure {
        sheet.line(&opens(project, exposure), body, c.secondary);
        to_field(&mut sheet, "Invite", to);
    }
    sheet.heading("Who Has Access");
    if !project.workspace.personal {
        sheet.fact(&format!("Everyone in {}", project.workspace.name), "Members");
    }
    // A team's people are the line above; its owners and guests are named.
    let team = |role: Role| !project.workspace.personal && role == Role::Member;
    for one in people.people.iter().filter(|p| !team(p.role)) {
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
fn ask(window: &NSWindow, alert: Alert<bool>, cx: &mut App, then: impl FnOnce(&mut App) + 'static) {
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
    window: &NSWindow,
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
        for bad in ["", "jo", "@", "jo@", "@jo@x", "jo@studio", "jo @studio.example", "jo@.example"] {
            assert_eq!(addressed(bad), None, "{bad}");
        }
    }
    #[test]
    fn an_invite_names_the_code_it_lets_someone_read() {
        let project: Project = serde_json::from_value(json!({
            "id": "00000000-0000-4000-8000-000000000001", "documentId": "P1", "name": "Launch Film", "as": "owner",
            "workspace": {"id": "00000000-0000-4000-8000-000000000002", "name": "Studio", "personal": false},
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
        assert!(said.contains("the code of glow, type and wave."), "{said}");
        assert!(!said.contains("guests it has"), "{said}");
        let said = opens(&project, &exposure(&["wave"], &["type"], &["Kit"]));
        assert!(said.contains("the code of type and wave. The guests it has get to read type too."), "{said}");
        assert!(said.contains("whole history") && said.contains("nothing else in Studio"));
    }
}
