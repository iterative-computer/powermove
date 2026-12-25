//! Whose plan and credits the agent and transcription spend: a project
//! shared in a team pays from that team's for everyone in the team. What is
//! only the person's, and what they are a guest in, their own workspace pays.
use crate::session::Controller;
use gpui::{App, Context};
use pm_agents::inference::{Payer, Team};
use pm_cloud_client::wire::people::{Workspace, WorkspaceRole};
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

/// Who pays in a project shared in `workspace`; `None`: it is only here.
/// `teams` are those the person is in, by id, and `read` their workspaces
/// once the cloud said them. `known`: whether anything was ever read.
fn payer(
    workspace: Option<&str>,
    teams: &BTreeMap<String, String>,
    read: Option<&[Workspace]>,
    known: bool,
) -> Result<Payer, String> {
    let read = read.unwrap_or_default();
    let Some(workspace) = workspace else {
        let pays = |w: &&Workspace| !w.personal && w.hosts && !w.suspended && w.deleted_at.is_none();
        let could_share_in = read.iter().find(pays).map(|w| w.name.clone());
        return Ok(Payer { team: None, could_share_in });
    };
    if let Some(name) = teams.get(workspace) {
        let owner = read.iter().any(|w| w.id.as_str() == workspace && w.role == WorkspaceRole::Owner);
        let team = Team { id: workspace.into(), name: name.clone(), owner };
        return Ok(Payer { team: Some(team), could_share_in: None });
    }
    if !known {
        return Err("Powermove is still reading your workspaces. Try again in a moment.".into());
    }
    Ok(Payer::default())
}

impl Controller {
    /// Says who pays for what is done in the open project from now on. What
    /// already runs goes on with whom it started with.
    pub(crate) fn tell_payer(&mut self, cx: &mut Context<Self>) {
        let own = cx.try_global::<super::Collab>().map(|collab| collab.own.clone());
        pm_builtins::speech::set_own(own.filter(|own| !own.is_empty()));
        let Some(project) = self.session.as_ref().map(|s| s.project.clone()) else {
            return;
        };
        let (Some(collab), Some(payers)) = (cx.try_global::<super::Collab>(), crate::cloud::payers(cx)) else {
            return;
        };
        let read = collab.lists.as_ref().map(|lists| &lists.workspaces[..]);
        let known = collab.account.is_none() || read.is_some() || !collab.own.is_empty();
        let payer = payer(self.shared_in().as_deref(), &collab.scope.teams, read, known);
        let team = payer.as_ref().ok().and_then(|payer| payer.team.as_ref());
        let hosts = |id: &str| read.is_some_and(|all| all.iter().any(|w| w.id.as_str() == id && w.hosts));
        pm_builtins::speech::set_team(team.filter(|team| hosts(&team.id)).map(|team| team.name.clone()));
        payers.set(&project, payer);
        if let Some(accounts) = self.builtins.runtime.as_ref().and_then(|r| r.agent_accounts()) {
            accounts.follow_payer(Some(&project));
        }
    }
    /// The id of the workspace the open project is shared in, if it is. Known
    /// here, without the cloud.
    fn shared_in(&self) -> Option<String> {
        let kept = self.published.as_ref().and_then(|p| super::history::of(&self.profile, p))?;
        let kept = kept.sidecar().ok()?;
        kept.cloud_project?;
        // Nobody's of theirs, for a project they were let into as a guest.
        Some(kept.workspace.map_or_else(String::new, |id| id.to_string()))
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
    fn workspace(id: &str, name: &str, personal: bool, role: &str, hosts: bool) -> Workspace {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "personal": personal, "role": role, "plan": hosts.then_some("aero"),
            "hosts": hosts, "members": 1, "createdAt": "2026-12-24T00:00:00.000Z", "suspended": false,
            "proxiesOnly": false, "deletedAt": null, "goneAt": null,
        }))
        .unwrap()
    }
    #[test]
    fn a_teams_project_is_paid_by_the_team_and_by_nobody_else() {
        const OWN: &str = "00000000-0000-4000-8000-000000000001";
        const TEAM: &str = "00000000-0000-4000-8000-000000000002";
        const OTHER: &str = "00000000-0000-4000-8000-000000000003";
        let all = [workspace(OWN, "Ana’s", true, "owner", false), workspace(TEAM, "Harbour", false, "member", true)];
        let teams = BTreeMap::from([(TEAM.to_owned(), "Harbour".to_owned())]);
        let team = |owner| Payer {
            team: Some(Team { id: TEAM.into(), name: "Harbour".into(), owner }),
            could_share_in: None,
        };
        assert_eq!(payer(Some(TEAM), &teams, Some(&all), true), Ok(team(false)));
        // Offline since launch: the team is known, the role isn't.
        assert_eq!(payer(Some(TEAM), &teams, None, true), Ok(team(false)));
        let owned = [workspace(TEAM, "Harbour", false, "owner", false)];
        assert_eq!(payer(Some(TEAM), &teams, Some(&owned), true), Ok(team(true)), "its plan ran out: still the team");
        // A guest's, or one of a team they left.
        for shared in [OTHER, "", OWN] {
            assert_eq!(payer(Some(shared), &teams, Some(&all), true), Ok(Payer::default()));
        }
        // Theirs alone: their own pays, and the team that could is named.
        let could = Payer { team: None, could_share_in: Some("Harbour".into()) };
        assert_eq!(payer(None, &teams, Some(&all), true), Ok(could));
        assert_eq!(payer(None, &teams, Some(&owned), true), Ok(Payer::default()));
        // Nothing was read yet: nobody pays by guess.
        assert!(payer(Some(TEAM), &BTreeMap::new(), None, false).is_err());
    }
}
