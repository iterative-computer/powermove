//! An invite, as the person invited reads it: who sent it, by the address
//! the cloud checked, and what joining lets happen on this Mac.
use super::{
    form::Form,
    notices::verified,
    person::{At, agreed},
    told::Told,
};
use crate::{
    alert::{Alert, Button},
    dialogs::sheet_layout::native::Sheet,
    library_surface::places::Place,
};
use gpui::App;
use objc2::MainThreadMarker;
use objc2_app_kit::NSWindow;
use pm_cloud_client::{
    person::Action,
    wire::people::{About, Accepted, ReceivedInvite, WorkspaceRole},
};
use pm_design::Tokens;
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc};

/// What the sheet says, apart from how it is laid out.
#[derive(Debug, PartialEq)]
pub struct Words {
    pub title: String,
    pub rows: Vec<(&'static str, String, Option<String>)>,
    pub gives: String,
    pub trust: String,
}
pub fn words(invite: &ReceivedInvite, until: String) -> Words {
    let workspace = &invite.workspace.name;
    let (what, role) = match (&invite.project, invite.role) {
        (Some(project), _) => (format!("“{}”", project.name), "Guest"),
        (None, Some(WorkspaceRole::Owner)) => (workspace.clone(), "Owner"),
        (None, _) => (workspace.clone(), "Member"),
    };
    let mut rows = vec![("Invited By", invite.from.name.clone(), Some(verified(&invite.from)))];
    if invite.project.is_some() {
        rows.push(("Workspace", workspace.clone(), None));
    }
    rows.push(("You Join As", role.to_owned(), None));
    rows.push(("Open Until", until, None));
    let gives = match (&invite.project, invite.role) {
        (Some(_), _) => format!(
            "You can work on this project, read its whole history and use its extensions. You see nothing else in {workspace}. Your own AI use comes from your account."
        ),
        (None, Some(WorkspaceRole::Owner)) => format!(
            "You can work on every project in {workspace}, and manage its people, plan and deletion."
        ),
        (None, _) => format!("You can work on every project in {workspace} and use its extensions."),
    };
    Words {
        title: format!("Join {what}"),
        rows,
        gives,
        trust: format!(
            "Extensions from {workspace} will run on this Mac, later updates included. They can read your files and run programs. Join only if you know {}.",
            verified(&invite.from)
        ),
    }
}
fn sheet(words: &Words, tokens: &Tokens) -> Sheet {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let (body, c) = (tokens.typography.body.into(), &tokens.colors);
    let mut sheet = Sheet::new(&words.title, tokens, false, mtm);
    sheet.line(&words.gives, body, c.secondary);
    for (label, value, note) in &words.rows {
        sheet.fact(label, value);
        if let Some(note) = note {
            sheet.note(note, note, c.muted);
        }
    }
    sheet.line(&words.trust, body, c.secondary);
    sheet.button("decline", "Decline…", true, false, false);
    sheet.button("cancel", "Not Now", true, false, true);
    sheet.button("apply", "Join", true, true, false);
    sheet.footer(&["cancel", "apply"], Some("decline"));
    sheet
}
/// Shows the open invite `id`. `joined` gets where its projects are listed.
pub fn open(
    id: &str,
    window: &NSWindow,
    tokens: &Tokens,
    cx: &mut App,
    joined: impl FnOnce(Place, &mut App) + 'static,
) {
    let invites = super::lists(cx).into_iter().flat_map(|l| &l.invites);
    let Some(invite) = invites.into_iter().find(|i| i.id.as_str() == id).cloned() else {
        return;
    };
    show(invite, Told::default(), At { window: window.into(), tokens: tokens.clone() }, cx, joined);
}
pub fn show(
    invite: ReceivedInvite,
    told: Told,
    at: At,
    cx: &mut App,
    joined: impl FnOnce(Place, &mut App) + 'static,
) {
    let words = words(&invite, super::day(invite.expires_at));
    let joined = Rc::new(Cell::new(Some(joined)));
    let parts = (sheet(&words, &at.tokens), Default::default());
    let shown = at.clone();
    Form::present(parts, &shown.window, None, &shown.tokens, cx, move |form, action, cx| match action {
        "decline" => {
            form.close();
            decline(invite.clone(), Told::default(), at.clone(), cx);
        }
        "apply" => {
            form.wait("apply");
            let (joined, id, form, told) = (joined.clone(), invite.id.clone(), form.clone(), told.clone());
            let here = At { window: form.open.sheet.window.clone(), tokens: at.tokens.clone() };
            let action = Action::AcceptInvite { invite: id.clone() };
            let reason = format!("join {}", words.title.trim_start_matches("Join "));
            let call = move |cloud: &pm_cloud_client::Cloud, yes| cloud.accept_invite(&id, yes);
            agreed(here, action, &reason, cx, call, move |answer, cx| {
                super::refresh(cx);
                match answer {
                    Ok(accepted) => {
                        crate::notifications::others_wait(cx);
                        told.done(json!({"workspace": accepted.workspace_id, "project": accepted.project_id}));
                        form.close();
                        if let Some(joined) = joined.take() {
                            joined(place(&accepted), cx);
                        }
                    }
                    Err(why) => {
                        told.failed(&why);
                        form.failed("apply", &why);
                    }
                }
            });
        }
        _ => {}
    });
}
fn place(accepted: &Accepted) -> Place {
    match &accepted.workspace_id {
        Some(id) if accepted.project_id.is_none() => Place::In(id.to_string()),
        _ => Place::WithMe,
    }
}
/// Something the person asked for wasn't done, and why.
pub fn refused(message: &str, why: &str, window: &NSWindow) {
    let ok = vec![Button::new("OK", ()).default()];
    drop(Alert::new(message, why, ok).notice().sheet(window));
}
#[derive(Clone, Copy, PartialEq)]
enum Declined {
    Yes,
    Report,
}
fn decline_alert(invite: &ReceivedInvite) -> Alert<Option<Declined>> {
    Alert::new(
        format!("Decline the invite from {}?", verified(&invite.from)),
        format!("The owners of {} can see that you did, and can invite you again.", invite.workspace.name),
        vec![
            Button::new("Decline", Some(Declined::Yes)).default(),
            Button::new("Cancel", None).cancel(),
            Button::new("Report…", Some(Declined::Report)),
        ],
    )
}
pub fn decline(invite: ReceivedInvite, told: Told, at: At, cx: &mut App) {
    let answer = decline_alert(&invite).sheet(&at.window);
    cx.spawn(async move |cx| {
        let answer = answer.recv().await.ok().flatten().flatten();
        cx.update(|cx| match answer {
            Some(Declined::Yes) => decline_now(invite, told, at, cx),
            Some(Declined::Report) => {
                let about = (About::Invite, invite.id.clone(), verified(&invite.from));
                let (window, tokens) = (at.window.clone(), at.tokens.clone());
                super::report_sheet::open(about, &window, &tokens, cx, move |cx| {
                    decline_now(invite, told, at, cx)
                });
            }
            None => {}
        });
    })
    .detach();
}
fn decline_now(invite: ReceivedInvite, told: Told, at: At, cx: &mut App) {
    super::run(cx, move |cloud| cloud.decline_invite(&invite.id), move |answer, cx| {
        match answer {
            Ok(()) => told.done(Value::Null),
            Err(error) => {
                told.failed(&super::why(&error));
                refused("The invite wasn’t declined.", &super::why(&error), &at.window);
            }
        }
        super::refresh(cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn invite(project: bool, role: Option<&str>) -> ReceivedInvite {
        serde_json::from_value(json!({
            "id": "00000000-0000-4000-8000-000000000001",
            "from": {"id": "u", "name": "Ana Reyes", "handle": "ana", "email": "ana@studio.example"},
            "workspace": {"id": "w", "name": "Studio"},
            "project": project.then(|| json!({"id": "p", "name": "Launch Film"})),
            "role": role, "createdAt": "2026-12-24T10:00:00.000Z", "expiresAt": "2027-01-07T10:00:00.000Z",
        }))
        .unwrap()
    }
    #[test]
    fn an_invite_says_who_checked_what_it_gives_and_that_code_will_run() {
        let guest = words(&invite(true, None), "Jan 7".into());
        assert_eq!(guest.title, "Join “Launch Film”");
        assert_eq!(guest.rows[0], ("Invited By", "Ana Reyes".into(), Some("ana@studio.example".into())));
        assert_eq!(guest.rows[2].1, "Guest");
        assert!(guest.gives.contains("whole history") && guest.gives.contains("nothing else in Studio"));
        for (project, role) in [(true, None), (false, Some("member")), (false, Some("owner"))] {
            let words = words(&invite(project, role), "Jan 7".into());
            assert!(words.trust.contains("read your files and run programs"));
            assert!(words.trust.contains("ana@studio.example"), "never only the name they typed");
        }
        assert_eq!(words(&invite(false, Some("owner")), "Jan 7".into()).rows[1].1, "Owner");
    }
    #[test]
    fn a_project_is_listed_with_those_shared_and_a_team_as_itself() {
        let accepted = |workspace: Option<&str>, project: Option<&str>| -> Accepted {
            let id = |n: &str| format!("00000000-0000-4000-8000-{n}");
            serde_json::from_value(json!({"workspaceId": workspace.map(id), "projectId": project.map(id)}))
                .unwrap()
        };
        assert_eq!(place(&accepted(None, Some("000000000001"))), Place::WithMe);
        let team = place(&accepted(Some("000000000002"), None));
        assert_eq!(team, Place::In("00000000-0000-4000-8000-000000000002".into()));
    }
}
