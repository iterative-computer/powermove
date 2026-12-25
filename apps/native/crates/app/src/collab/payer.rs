//! Whose plan and credits the agent and transcription spend: those of the
//! workspace a project belongs to, shared or not, for everyone in it. For a
//! project they are a guest in, the person's default workspace pays.
use crate::{library_surface::places::Scope, session::Controller};
use gpui::{App, Context};
use pm_agents::inference::{Payer, Team};
use pm_cloud_client::wire::people::{Workspace, WorkspaceRole};
use pm_project_history::ProjectHistory;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

/// What is known of each project that was opened, for the threads that start
/// something in one.
#[derive(Clone, Debug, Default)]
pub struct Payers(Arc<Mutex<BTreeMap<String, Result<Payer, String>>>>);
impl Payers {
    pub fn of(&self, project: Option<&str>) -> Result<Payer, String> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        project.and_then(|project| all.get(project)).cloned().unwrap_or_else(|| Ok(Payer::default()))
    }
    fn set(&self, project: &str, payer: Result<Payer, String>) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(project.into(), payer);
    }
}

/// What this Mac noted of whose the open project is.
#[derive(Clone, Copy, Debug, Default)]
struct Noted<'a> {
    workspace: Option<&'a str>,
    /// It is in the cloud: it stays where it is.
    shared: bool,
}
/// Who pays in a project. `scope` has the workspaces the person is in, and
/// `read` what the cloud said of them. `known`: whether anything was ever read.
fn payer(noted: Noted, scope: &Scope, read: Option<&[Workspace]>, known: bool) -> Result<Payer, String> {
    if !known && (noted.shared || noted.workspace.is_some()) {
        return Err("Powermove is still reading your workspaces. Try again in a moment.".into());
    }
    let read = read.unwrap_or_default();
    // A guest pays for themselves, and so does whoever left.
    let of = match noted.shared {
        true => noted.workspace.filter(|id| scope.name(id).is_some()),
        false => scope.workspace_of(noted.workspace),
    };
    let one = |id: &str| read.iter().find(|w| w.id.as_str() == id);
    let has_plan = |w: &Workspace| w.plan.is_some() && !w.suspended && w.deleted_at.is_none();
    let could_move_to = match noted.shared {
        true => None,
        false => read.iter().find(|w| has_plan(w) && Some(w.id.as_str()) != of).map(|w| w.name.clone()),
    };
    // The one that pays when nobody is named.
    let default = |id: &str| match one(id) {
        Some(w) => w.default,
        None => scope.workspaces.first().is_some_and(|(first, _)| first == id),
    };
    let team = of.filter(|id| !default(id)).and_then(|id| {
        let owner = one(id).is_some_and(|w| w.role == WorkspaceRole::Owner);
        // One that is suspended, or whose payment failed: the cloud says so.
        let pays = one(id).and_then(|w| match w.plan {
            Some(_) => (w.hosts && !w.suspended).then_some(true),
            None => Some(false),
        });
        Some(Team { id: id.into(), name: scope.name(id)?.into(), owner, pays })
    });
    Ok(Payer { team, could_move_to })
}

impl Controller {
    /// Says who pays for what is done in the open project from now on. What
    /// already runs goes on with whom it started with.
    pub(crate) fn tell_payer(&mut self, cx: &mut Context<Self>) {
        let first = cx.try_global::<super::Collab>().and_then(|collab| collab.scope.workspaces.first());
        pm_builtins::speech::set_own(first.map(|(_, name)| name.clone()));
        let accounts = self.builtins.runtime.as_ref().and_then(|r| r.agent_accounts());
        let Some(project) = self.session.as_ref().map(|s| s.project.clone()) else {
            if let Some(accounts) = accounts {
                accounts.follow_payer(None);
            }
            return;
        };
        let (Some(collab), Some(payers)) = (cx.try_global::<super::Collab>(), crate::cloud::payers(cx)) else {
            return;
        };
        let read = collab.lists.as_ref().map(|lists| &lists.workspaces[..]);
        let known = collab.account.is_none() || read.is_some() || !collab.scope.workspaces.is_empty();
        // One never saved as a file is noted under its own id.
        let file = self.published.as_ref().and_then(|p| p.file_project.as_ref());
        let kept = ProjectHistory::open(&self.profile, file.unwrap_or(&project));
        let kept = kept.and_then(|kept| kept.sidecar()).unwrap_or_default();
        let noted = Noted { workspace: kept.workspace.as_deref(), shared: kept.cloud_project.is_some() };
        payers.set(&project, payer(noted, &collab.scope, read, known));
        if let Some(accounts) = accounts {
            accounts.follow_payer(Some(&project));
        }
    }
    /// The agent's Subscribe and Add Extra Usage: the page of whoever pays.
    pub(crate) fn show_payer(&mut self, cx: &mut App) {
        let project = self.session.as_ref().map(|s| s.project.clone());
        let payer = crate::cloud::payers(cx).and_then(|all| all.of(project.as_deref()).ok());
        match payer.and_then(|payer| payer.team) {
            Some(team) => super::settings::show(team.id, cx),
            None => crate::cloud::subscribe_offered(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn workspace(id: &str, name: &str, role: &str, plan: Option<&str>) -> Workspace {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "default": id == FIRST, "role": role, "plan": plan, "hosts": plan.is_some(),
            "takesMembers": plan == Some("aero"), "members": 1, "createdAt": "2026-12-24T00:00:00.000Z",
            "suspended": false, "proxiesOnly": false, "deletedAt": null, "goneAt": null,
        }))
        .unwrap()
    }
    const FIRST: &str = "00000000-0000-4000-8000-000000000001";
    const HARBOUR: &str = "00000000-0000-4000-8000-000000000002";
    const OTHER: &str = "00000000-0000-4000-8000-000000000003";
    #[test]
    fn a_projects_workspace_pays_for_it_shared_or_not_and_nobody_else_does() {
        let all = [workspace(FIRST, "Ana’s", "owner", None), workspace(HARBOUR, "Harbour", "member", Some("aero"))];
        let names = [(FIRST.to_owned(), "Ana’s".to_owned()), (HARBOUR.to_owned(), "Harbour".to_owned())];
        let scope = Scope { workspaces: names.to_vec(), ..Default::default() };
        let who = |workspace, shared, read| payer(Noted { workspace, shared }, &scope, read, true).unwrap();
        let harbour = |owner, pays| Some(Team { id: HARBOUR.into(), name: "Harbour".into(), owner, pays });
        for shared in [true, false] {
            let paid = who(Some(HARBOUR), shared, Some(&all));
            assert_eq!(paid, Payer { team: harbour(false, Some(true)), could_move_to: None });
            // Offline since launch: it is known, the role and the plan aren't.
            assert_eq!(who(Some(HARBOUR), shared, None).team, harbour(false, None));
        }
        let owned = [workspace(HARBOUR, "Harbour", "owner", None)];
        assert_eq!(who(Some(HARBOUR), true, Some(&owned)).team, harbour(true, Some(false)), "its plan ran out: still it");
        // A guest's, or one of a workspace they left.
        for of in [None, Some(OTHER)] {
            assert_eq!(who(of, true, Some(&all)), Payer::default());
        }
        // Not shared: the one that could pay is named, as it can be moved there.
        for of in [None, Some(OTHER), Some(FIRST)] {
            assert_eq!(who(of, false, Some(&all)), Payer { team: None, could_move_to: Some("Harbour".into()) });
        }
        let other = [workspace(FIRST, "Ana’s", "owner", Some("aerolite")), workspace(HARBOUR, "Harbour", "member", None)];
        let paid = who(Some(HARBOUR), false, Some(&other));
        assert_eq!(paid, Payer { team: harbour(false, Some(false)), could_move_to: Some("Ana’s".into()) });
        // What is wrong with a plan it has is the cloud's to say.
        let mut held = workspace(HARBOUR, "Harbour", "member", Some("aero"));
        held.suspended = true;
        assert_eq!(who(Some(HARBOUR), true, Some(&[held])).team, harbour(false, None));
    }
    #[test]
    fn nobody_pays_by_guess_before_the_workspaces_were_read() {
        let who = |workspace, shared| payer(Noted { workspace, shared }, &Scope::default(), None, false);
        assert!(who(Some(HARBOUR), true).is_err());
        assert!(who(Some(HARBOUR), false).is_err());
        assert_eq!(who(None, false), Ok(Payer::default()));
    }
}
