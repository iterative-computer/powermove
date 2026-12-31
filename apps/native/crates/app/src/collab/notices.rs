//! What a notice says, and what can be done about it. Its names are other
//! people's words: shown, never acted on.
use super::extensions::{called, called_in_cloud};
use pm_cloud_client::wire::{
    people::{Activity, Detail, Named, Notice, ReceivedInvite, SentToo, WorkspaceRole},
    renders::RenderState,
    reviews::{Answer, Round},
    sync::OpenExtension,
};

/// Where a notice's button goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    /// Settings › Approved Macs.
    Macs,
    Account,
    /// What someone asks to have rendered.
    Render,
}
fn quoted(named: &Option<Named>) -> String {
    named.as_ref().map_or_else(|| "a project".into(), |n| format!("“{}”", n.name))
}
fn plain(named: &Option<Named>, or: &str) -> String {
    named.as_ref().map_or_else(|| or.to_owned(), |n| n.name.clone())
}
fn role(role: Option<WorkspaceRole>) -> &'static str {
    match role {
        Some(WorkspaceRole::Owner) => "an owner",
        _ => "a member",
    }
}
/// What a client did, in a line: “Alder left 3 comments on V2”.
pub fn round(round: &Round) -> String {
    did(round, "")
}
/// The same with `of` after the video: which project it is, where that isn't
/// in front.
fn did(round: &Round, of: &str) -> String {
    let client = if round.client.is_empty() { "A client" } else { &round.client };
    let notes = match round.notes {
        0 => None,
        1 => Some("a comment".to_owned()),
        n => Some(format!("{n} comments")),
    };
    match (round.answer, notes) {
        (Some(Answer::Approved), None) => format!("{client} approved V{}{of}", round.number),
        (Some(Answer::Approved), Some(notes)) => format!("{client} approved V{}{of} and left {notes}", round.number),
        (_, Some(notes)) => format!("{client} left {notes} on V{}{of}", round.number),
        (_, None) => format!("{client} asks for changes to V{}{of}", round.number),
    }
}
/// `None` for a kind this version doesn't know.
pub fn text(kind: &str, detail: &Detail) -> Option<String> {
    let person = detail.person.as_ref().map_or("Someone", |who| who.name.as_str());
    let workspace = plain(&detail.workspace, "a workspace");
    let project = quoted(&detail.project);
    let mac = plain(&detail.mac, "A Mac");
    let extension = detail.extension.as_ref().and_then(|e| called_in_cloud(e.id.as_str()));
    let extension = extension.unwrap_or_else(|| "an extension".into());
    Some(match kind {
        "guest_joined" => format!("{person} joined {project} as a guest."),
        "member_joined" => format!("{person} joined {workspace} as {}.", role(detail.role)),
        "guest_left" => format!("{person} left {project}."),
        "member_left" => format!("{person} left {workspace}."),
        "removed_from_workspace" => {
            format!("You’re not in {workspace} any more. What’s on this Mac stays here.")
        }
        "removed_from_project" => {
            let project = detail.project.as_ref().map_or("A project".into(), |_| project);
            format!("{project} isn’t shared with you any more. What’s on this Mac stays here.")
        }
        "role_changed" => format!("{person} is now {} of {workspace}.", role(detail.role)),
        "project_deleted" => format!("{person} deleted {project}. Copies on people’s Macs stay."),
        "project_restored" => format!("{person} restored {project}."),
        "project_moved" => format!("{person} moved {project} to another workspace. Copies on people’s Macs stay."),
        "workspace_deleted" => format!("{person} deleted {workspace}. Copies on people’s Macs stay."),
        "workspace_restored" => format!("{person} restored {workspace}."),
        "owner_closed_account" => {
            format!("{person} closed their account, so {project} isn’t in the cloud any more.")
        }
        "suspended" => format!("{} was suspended. Contact support to find out why.", about(detail)),
        "unsuspended" => format!("{} works again.", about(detail)),
        "guest_change_accepted" => format!("Your change to an extension in {project} was added."),
        "extension_blocked" => format!("An owner blocked a version of {extension}. It won’t run here."),
        // One line per request: how it stands now.
        "render_asked" => match detail.render.as_ref().and_then(|render| render.state) {
            Some(RenderState::Asked) => format!("{person} asks you to render {project}."),
            Some(RenderState::Accepted) => format!("You’re rendering {project} for {person}."),
            Some(RenderState::Done) => format!("You rendered {project} for {person}."),
            Some(RenderState::Declined) => format!("You said no to rendering {project} for {person}."),
            Some(RenderState::Failed) => format!("{project} couldn’t be rendered here for {person}."),
            Some(RenderState::Expired) => format!("{person} asked you to render {project}. It wasn’t done in time."),
            Some(RenderState::Cancelled) => format!("{person} asked you to render {project}. It isn’t needed any more."),
            None => format!("{person} asked you to render {project}."),
        },
        "render_accepted" => match detail.render.as_ref().and_then(|render| render.state) {
            Some(RenderState::Cancelled) => format!("{person} was rendering {project} for you. It isn’t needed any more."),
            Some(RenderState::Expired) => format!("{person} didn’t finish rendering {project} in time."),
            _ => format!("{person} is rendering {project} for you."),
        },
        "render_declined" => format!("{person} can’t render {project} for you."),
        "render_cancelled" => format!("{person} doesn’t need {project} rendered any more."),
        "render_failed" => format!("{person} couldn’t finish rendering {project}."),
        "render_finished" => {
            format!("{person} finished rendering {project}. The video is in its Export window.")
        }
        "footage_ending" => match sent(detail) {
            Some(SentToo::Only) => format!("Videos at the review links of {workspace} leave the cloud{} unless an owner pays for them. Comments stay.", on(detail)),
            Some(SentToo::Too) => format!("Footage of {workspace} and the videos at its review links leave the cloud{}. Until then it can all be downloaded.", on(detail)),
            None => format!("Footage of {workspace} leaves the cloud{}. Until then it can all be downloaded.", on(detail)),
        },
        "footage_removed" => match sent(detail) {
            Some(SentToo::Only) => format!("Videos at the review links of {workspace} left the cloud. An owner can bring them back by paying for them{}.", until(detail)),
            Some(SentToo::Too) => format!("Footage of {workspace} and the videos at its review links left the cloud. An owner can bring it back by paying for it{}.", until(detail)),
            None => format!("Footage of {workspace} left the cloud. An owner can bring it back by paying for it{}.", until(detail)),
        },
        "footage_back" => match sent(detail) {
            Some(SentToo::Only) => format!("The videos at the review links of {workspace} are back in the cloud."),
            _ => format!("The footage of {workspace} is back in the cloud."),
        },
        "project_finished" => {
            format!("{person} finished {project}. Its footage left the cloud; the edit and its history stay.")
        }
        "review_round" => format!("{}.", detail.review.as_ref().map_or_else(|| "A client answered".into(), |round| did(round, &format!(" of “{}”", round.title)))),
        "mac_asking" => format!("{mac} asks to approve things for your account."),
        "mac_recovering" => format!(
            "{mac} is being let in by email. If that isn’t you, refuse it now."
        ),
        "mac_approved" => format!("{mac} can now approve things for your account."),
        "mac_removed" => format!("{mac} can’t approve things for your account any more."),
        "signed_in" => match &detail.from {
            Some(from) => format!("New sign-in to your account: {from}."),
            None => "New sign-in to your account.".into(),
        },
        _ => return None,
    })
}
fn sent(detail: &Detail) -> Option<SentToo> {
    detail.footage.as_ref()?.sent
}
fn on(detail: &Detail) -> String {
    detail.footage.as_ref().map_or_else(|| " soon".into(), |f| format!(" on {}", super::day(f.at)))
}
fn until(detail: &Detail) -> String {
    detail.footage.as_ref().map_or_else(String::new, |f| format!(" by {}", super::day(f.at)))
}
fn about(detail: &Detail) -> String {
    match (&detail.project, &detail.workspace) {
        (Some(_), _) => quoted(&detail.project),
        (_, workspace) => plain(workspace, "A workspace"),
    }
}
/// The title of a notice worth a notification while another app is in front:
/// somebody waits for the person, what they waited for came, or footage goes
/// unless something is done.
pub fn aloud(kind: &str, detail: &Detail) -> Option<&'static str> {
    match kind {
        "footage_ending" if sent(detail) == Some(SentToo::Only) => Some("Review videos leave the cloud"),
        "footage_ending" => Some("Footage leaves the cloud"),
        "review_round" => Some("Review Link"),
        "render_asked" => Some("Render request"),
        "render_declined" => Some("Render declined"),
        "render_failed" => Some("Render failed"),
        "render_finished" => Some("Render finished"),
        _ => None,
    }
}
pub fn go(kind: &str, detail: &Detail) -> Option<(&'static str, Go)> {
    match kind {
        "mac_asking" | "mac_recovering" => Some(("Review…", Go::Macs)),
        "signed_in" => Some(("Account…", Go::Account)),
        // Only a question somebody still waits on.
        "render_asked" => {
            let open = detail.render.as_ref().is_some_and(|render| render.state == Some(RenderState::Asked));
            open.then_some(("Review…", Go::Render))
        }
        _ => None,
    }
}
/// A line of a workspace's activity. `None` for an action this version
/// doesn't know. `extensions`: the workspace's, which this Mac may not have.
pub fn activity(line: &Activity, extensions: &[OpenExtension]) -> Option<String> {
    let detail = &line.detail;
    let actor = line.actor.as_ref().map_or("Someone", |a| a.name.as_str());
    let person = detail.person.as_ref().map_or("someone", |who| who.name.as_str());
    let workspace = plain(&detail.workspace, "the workspace");
    let project = quoted(&detail.project);
    let branch = detail.branch.as_ref().map_or_else(|| "a branch".into(), |b| format!("the branch “{}”", b.name));
    let to = detail.to.as_deref().unwrap_or("someone");
    let extension = detail.extension.as_ref().and_then(|e| {
        let there = || extensions.iter().find(|x| x.id.as_str() == e.id.as_str()).map(|x| called(x.extension_id.as_str()));
        called_in_cloud(e.id.as_str()).or_else(there)
    });
    let extension = extension.unwrap_or_else(|| "an extension".into());
    let did = match line.action.as_str() {
        "workspace_created" => format!("made {workspace}"),
        "workspace_renamed" => match &detail.from {
            Some(from) => format!("renamed {from} to {workspace}"),
            None => format!("renamed the workspace to {workspace}"),
        },
        "workspace_deleted" => format!("deleted {workspace}"),
        "workspace_restored" => format!("restored {workspace}"),
        "member_invited" => format!("invited {to} as {}", role(detail.role)),
        "member_joined" => format!("joined as {}", role(detail.role)),
        "member_left" => "left".into(),
        "member_removed" => format!("removed {person}"),
        "role_changed" => format!("made {person} {}", role(detail.role)),
        "invite_cancelled" => format!("cancelled the invite to {to}"),
        "invite_declined" => "declined an invite".into(),
        "project_created" => format!("shared {project}"),
        "project_renamed" => match &detail.from {
            Some(from) => format!("renamed “{from}” to {project}"),
            None => format!("renamed {project}"),
        },
        "project_deleted" => format!("stopped sharing {project}"),
        "project_restored" => format!("restored {project}"),
        "project_moved" => format!("moved {project} to another workspace"),
        "guest_invited" => format!("invited {to} to {project}"),
        "guest_joined" => format!("joined {project} as a guest"),
        "guest_left" => format!("left {project}"),
        "guest_removed" => format!("removed {person} from {project}"),
        "guest_change_accepted" => format!("added a guest’s change to {extension}"),
        "guests_may_read" => format!("let guests of {project} read {extension}"),
        "extension_blocked" => format!("blocked a version of {extension}"),
        "extension_unblocked" => format!("unblocked a version of {extension}"),
        "extension_updated" => format!("updated {extension}"),
        "history_started_again" => format!("started the history of {project} again"),
        "media_removed" => "removed clips only old versions used".into(),
        "media_restored" => "put clips of old versions back".into(),
        "footage_removed" if sent(detail) == Some(SentToo::Only) => return Some(format!("Videos at review links left {workspace}")),
        "footage_removed" => return Some(format!("Footage past what is paid for left {workspace}")),
        "footage_back" if sent(detail) == Some(SentToo::Only) => return Some(format!("Videos at the review links of {workspace} came back")),
        "footage_back" => return Some(format!("The footage of {workspace} came back")),
        "project_finished" => format!("finished {project} and took its footage out of the cloud"),
        "proxies_only" => "chose to keep full-size footage out of the cloud".into(),
        "originals_too" => "chose to send full-size footage to the cloud again".into(),
        "branch_removed" => format!("removed {branch} from {project}"),
        "branch_restored" => format!("brought {branch} back to {project}"),
        "render_asked" => format!("asked {person} to render {project}"),
        "render_finished" => format!("rendered {project}"),
        "suspended" => return Some(format!("Powermove suspended {}", about(detail))),
        "unsuspended" => return Some(format!("Powermove let {} work again", about(detail))),
        _ => return None,
    };
    Some(format!("{actor} {did}"))
}
/// Those this version knows, newest first as they came.
pub fn known(notices: &[Notice]) -> Vec<(&Notice, String)> {
    notices.iter().filter_map(|n| Some((n, text(&n.kind, &n.detail)?))).collect()
}
/// Who someone is, by what the cloud checked: the names people type
/// themselves come after it.
pub fn verified(person: &pm_cloud_client::wire::people::Person) -> String {
    match (&person.email, &person.handle) {
        (Some(email), _) => email.clone(),
        (None, Some(handle)) => format!("@{handle}"),
        (None, None) => person.name.clone(),
    }
}
/// One line for an invite.
pub fn invite(invite: &ReceivedInvite) -> String {
    let what = match &invite.project {
        Some(project) => format!("“{}”", project.name),
        None => invite.workspace.name.clone(),
    };
    format!("{} ({}) invited you to {what}.", invite.from.name, verified(&invite.from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn detail(value: serde_json::Value) -> Detail {
        serde_json::from_value(value).unwrap()
    }
    #[test]
    fn every_kind_the_server_sends_reads_as_a_sentence() {
        let kinds = [
            "guest_joined", "member_joined", "guest_left", "member_left", "removed_from_workspace",
            "removed_from_project", "role_changed", "project_deleted", "project_restored",
            "project_moved", "workspace_deleted", "workspace_restored", "owner_closed_account", "suspended",
            "unsuspended", "guest_change_accepted", "extension_blocked", "mac_asking",
            "mac_approved", "mac_recovering", "mac_removed", "signed_in", "render_asked",
            "render_accepted", "render_declined", "render_cancelled", "render_failed", "render_finished",
            "footage_ending", "footage_removed", "footage_back", "project_finished", "review_round",
        ];
        for kind in kinds {
            // With nothing known of it, and with everything.
            for of in [detail(json!({})), detail(json!({
                "workspace": {"id": "w", "name": "Studio"}, "project": {"id": "p", "name": "Launch Film"},
                "person": {"id": "u", "name": "Sam"}, "mac": {"id": "m", "name": "Sam’s Mac"},
                "role": "owner", "from": "Safari on a Mac", "footage": {"bytes": 5, "at": "2026-12-24T10:00:00.000Z"},
            }))] {
                let said = text(kind, &of).unwrap_or_else(|| panic!("{kind}"));
                assert!(said.ends_with('.') && said.chars().next().is_some_and(|c| !c.is_lowercase()), "{said}");
            }
        }
        assert_eq!(text("something_new", &Detail::default()), None);
    }
    #[test]
    fn footage_that_goes_is_called_what_it_is() {
        let said = |kind: &str, sent: serde_json::Value| {
            let of = json!({"workspace": {"id": "w", "name": "Studio"}, "footage": {"at": "2026-12-24T10:00:00.000Z", "sent": sent}});
            text(kind, &detail(of)).unwrap()
        };
        for (kind, only) in [("footage_ending", "unless an owner pays for them. Comments stay."), ("footage_removed", "by paying for them"), ("footage_back", "are back")] {
            let one = said(kind, json!("only"));
            assert!(one.contains("ideos at the review links of Studio") && one.contains(only) && !one.contains("ootage"), "{one}");
            // What a newer cloud may say reads as before.
            assert_eq!(said(kind, json!("else")), said(kind, json!(null)));
            assert!(!said(kind, json!(null)).contains("review"));
        }
        assert!(said("footage_ending", json!("too")).starts_with("Footage of Studio and the videos at its review links leave the cloud on"));
    }
    #[test]
    fn a_clients_round_is_one_line() {
        let said = |notes: u32, answer: Option<&str>| {
            let id = "00000000-0000-4000-8000-000000000001";
            let of = json!({"id": id, "documentId": "P1", "client": "Alder", "title": "Film", "videoId": id, "number": 2, "notes": notes, "answer": answer});
            text("review_round", &detail(json!({ "review": of }))).unwrap()
        };
        assert_eq!(said(1, None), "Alder left a comment on V2 of “Film”.");
        assert_eq!(said(3, Some("changes")), "Alder left 3 comments on V2 of “Film”.");
        assert_eq!(said(0, Some("changes")), "Alder asks for changes to V2 of “Film”.");
        assert_eq!(said(0, Some("approved")), "Alder approved V2 of “Film”.");
        assert_eq!(said(2, Some("approved")), "Alder approved V2 of “Film” and left 2 comments.");
    }
    #[test]
    fn a_request_to_render_is_a_question_only_while_it_is_open() {
        let of = |state: serde_json::Value| detail(json!({
            "person": {"id": "u", "name": "Sam"}, "project": {"id": "p", "name": "Launch Film"},
            "render": {"id": "00000000-0000-4000-8000-000000000001", "state": state},
        }));
        let says = |state: serde_json::Value| text("render_asked", &of(state)).unwrap();
        assert_eq!(says(json!("asked")), "Sam asks you to render “Launch Film”.");
        assert_eq!(go("render_asked", &of(json!("asked"))), Some(("Review…", Go::Render)));
        assert_eq!(says(json!("done")), "You rendered “Launch Film” for Sam.");
        // One that is gone, and a word from a newer cloud, read as over.
        let over = ["accepted", "declined", "cancelled", "expired", "done", "failed", "paused"];
        for state in over.map(|state| json!(state)).into_iter().chain([json!(null)]) {
            assert_ne!(says(state.clone()), says(json!("asked")), "{state}");
            assert_eq!(go("render_asked", &of(state)), None);
        }
    }
    #[test]
    fn every_action_the_server_keeps_reads_as_a_line() {
        let actions = [
            "workspace_created", "workspace_renamed", "workspace_deleted", "workspace_restored",
            "member_invited", "member_joined", "member_left", "member_removed", "role_changed",
            "invite_cancelled", "invite_declined", "project_created", "project_renamed",
            "project_deleted", "project_restored", "project_moved", "guest_invited", "guest_joined", "guest_left",
            "guest_removed", "guest_change_accepted", "guests_may_read", "extension_blocked",
            "extension_unblocked", "extension_updated", "history_started_again", "media_removed",
            "media_restored", "suspended", "unsuspended", "render_asked", "render_finished",
            "footage_removed", "footage_back", "project_finished", "proxies_only", "originals_too",
            "branch_removed", "branch_restored",
        ];
        let line = |action: &str, actor: serde_json::Value| -> Activity {
            serde_json::from_value(json!({"id": "00000000-0000-4000-8000-000000000001", "action": action,
                "actor": actor, "detail": {}, "createdAt": "2026-12-24T10:00:00.000Z"}))
            .unwrap()
        };
        let ana = json!({"id": "u", "name": "Ana Reyes", "handle": null, "email": null});
        for action in actions {
            let said = activity(&line(action, ana.clone()), &[]).unwrap_or_else(|| panic!("{action}"));
            assert!(said.starts_with("Ana Reyes ") || said.starts_with("Powermove ") || action.starts_with("footage"), "{said}");
            // Someone who closed their account since.
            assert!(activity(&line(action, serde_json::Value::Null), &[]).is_some());
        }
        assert_eq!(activity(&line("something_new", ana), &[]), None);
        let id = "ext_00000000-0000-4000-8000-0000000000aa";
        let mut changed = line("extension_updated", json!({"id": "u", "name": "Ana Reyes", "handle": null, "email": null}));
        changed.detail = serde_json::from_value(json!({"extension": {"id": id, "tree": "0".repeat(40)}})).unwrap();
        assert_eq!(activity(&changed, &[]).unwrap(), "Ana Reyes updated an extension");
        // One only others have is listed on the same page.
        let listed: OpenExtension = serde_json::from_value(json!({"id": id, "extensionId": "tidal-glow"})).unwrap();
        assert_eq!(activity(&changed, &[listed]).unwrap(), "Ana Reyes updated Tidal Glow");
    }
    #[test]
    fn an_invite_names_the_address_the_cloud_checked() {
        let sent: ReceivedInvite = serde_json::from_value(json!({
            "id": "00000000-0000-4000-8000-000000000001",
            "from": {"id": "u", "name": "Ana Reyes", "handle": "ana", "email": "ana@studio.example"},
            "workspace": {"id": "w", "name": "Studio"}, "project": {"id": "p", "name": "Launch Film"},
            "role": null, "createdAt": "2026-12-24T10:00:00.000Z", "expiresAt": "2027-01-07T10:00:00.000Z",
        }))
        .unwrap();
        assert_eq!(invite(&sent), "Ana Reyes (ana@studio.example) invited you to “Launch Film”.");
    }
}
