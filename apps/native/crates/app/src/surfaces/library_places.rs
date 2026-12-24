//! Whose projects Home lists while someone is signed in: their own
//! workspace's, a team's, or those shared with them. Signed out there is no
//! [`Scope`] and Home lists everything, as it always has.
use super::model::{Row, Snapshot, Summary};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Place {
    /// The person's own workspace.
    #[default]
    Own,
    /// A team's, by its id.
    Team(String),
    /// Every project the person is a guest of, whichever workspace has it.
    WithMe,
}
impl Place {
    /// As the profile's settings keep it.
    pub fn key(&self) -> &str {
        match self {
            Self::Own => "",
            Self::Team(id) => id,
            Self::WithMe => "shared",
        }
    }
    pub fn from_key(key: &str) -> Self {
        match key {
            "" => Self::Own,
            "shared" => Self::WithMe,
            id => Self::Team(id.into()),
        }
    }
}
/// What this Mac noted of where a project belongs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    pub workspace: Option<String>,
    /// Its project in the cloud, once shared.
    pub cloud: Option<String>,
}
/// What a card says about where its project is, when that isn't plain.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Whereabouts {
    #[default]
    Unsaid,
    /// A team's, and nobody else has it yet.
    OnlyHere,
    /// In the cloud, not on this Mac.
    NotHere,
    /// Shared with the person, by this workspace.
    From { workspace: String, here: bool },
}
impl Whereabouts {
    pub fn text(&self) -> Option<String> {
        match self {
            Self::Unsaid => None,
            Self::OnlyHere => Some("Only on this Mac".into()),
            Self::NotHere => Some("Not on this Mac".into()),
            Self::From { workspace, here: true } => Some(workspace.clone()),
            Self::From { workspace, here: false } => Some(format!("{workspace} · Not on this Mac")),
        }
    }
}
/// A project in the cloud the person can open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shared {
    /// Its id in the cloud.
    pub id: String,
    pub name: String,
    pub place: Place,
    /// The name of the workspace that has it.
    pub workspace: String,
    /// The person may delete it for everyone.
    pub owner: bool,
    pub updated_ms: i64,
    pub deleted_ms: Option<i64>,
}
/// The place chosen, and what tells which project is where.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub place: Place,
    /// The person's teams, by id.
    pub teams: BTreeMap<String, String>,
    pub shared: Vec<Shared>,
}
/// The row of a project only the cloud has.
const ABSENT: &str = "cloud-";
/// The cloud project a row stands for while it isn't on this Mac.
pub fn absent(row_id: &str) -> Option<&str> {
    row_id.strip_prefix(ABSENT)
}
impl Scope {
    /// A project on this Mac is always listed somewhere: one whose workspace
    /// the person left, or that isn't shared with them any more, is among
    /// their own.
    fn place_of(&self, row: &Row) -> Place {
        let shared = self.shared_of(row);
        shared.map(|s| s.place.clone()).unwrap_or_else(|| {
            let team = row.kept.workspace.as_ref().filter(|id| self.teams.contains_key(*id));
            team.map_or(Place::Own, |id| Place::Team(id.clone()))
        })
    }
    fn shared_of(&self, row: &Row) -> Option<&Shared> {
        let id = row.kept.cloud.as_ref()?;
        self.shared.iter().find(|s| &s.id == id)
    }
    /// The rows of the place chosen: this Mac's, each saying where it is if
    /// that isn't plain, then those only the cloud has.
    pub fn rows(&self, snapshot: &Snapshot) -> Vec<Row> {
        let mut rows: Vec<Row> = (snapshot.rows.iter())
            .filter(|row| self.place_of(row) == self.place)
            .cloned()
            .collect();
        for row in rows.iter_mut().filter(|row| !row.trashed) {
            let shared = self.shared_of(row).filter(|s| s.deleted_ms.is_none());
            row.whereabouts = match (&self.place, shared) {
                (Place::WithMe, Some(shared)) => Whereabouts::From {
                    workspace: shared.workspace.clone(),
                    here: true,
                },
                (Place::Team(_), None) => Whereabouts::OnlyHere,
                _ => Whereabouts::Unsaid,
            };
        }
        let here = |shared: &Shared| {
            // In the Trash here is not here: opening it brings it again.
            let live = |row: &&Row| !row.trashed || shared.deleted_ms.is_some();
            let is = |row: &Row| row.kept.cloud.as_ref() == Some(&shared.id);
            snapshot.rows.iter().filter(live).any(is)
        };
        let gone = self.shared.iter().filter(|s| s.place == self.place && !here(s));
        rows.extend(gone.map(|shared| Row {
            id: format!("{ABSENT}{}", shared.id),
            name: shared.name.clone(),
            modified_ms: Some(shared.updated_ms),
            deleted_ms: shared.deleted_ms,
            trashed: shared.deleted_ms.is_some(),
            summary: None::<Summary>,
            file: None,
            edited: false,
            open: false,
            kept: Kept {
                workspace: None,
                cloud: Some(shared.id.clone()),
            },
            whereabouts: match &self.place {
                Place::WithMe => Whereabouts::From {
                    workspace: shared.workspace.clone(),
                    here: false,
                },
                _ => Whereabouts::NotHere,
            },
        }));
        rows
    }
    /// The team a project made now belongs to.
    pub fn team(&self) -> Option<&str> {
        match &self.place {
            Place::Team(id) => Some(id),
            _ => None,
        }
    }
    /// What the cloud has of `cloud`.
    pub fn shared(&self, cloud: &str) -> Option<&Shared> {
        self.shared.iter().find(|s| s.id == cloud)
    }
}

#[cfg(test)]
mod tests {
    use super::{super::model::*, *};
    fn row(id: &str, workspace: Option<&str>, cloud: Option<&str>) -> Row {
        Row {
            id: id.into(),
            name: id.into(),
            modified_ms: Some(5),
            deleted_ms: None,
            trashed: false,
            summary: None,
            file: None,
            edited: false,
            open: false,
            kept: Kept {
                workspace: workspace.map(Into::into),
                cloud: cloud.map(Into::into),
            },
            whereabouts: Whereabouts::Unsaid,
        }
    }
    fn shared(id: &str, place: Place) -> Shared {
        Shared {
            id: id.into(),
            name: format!("Cloud {id}"),
            place,
            workspace: "Studio".into(),
            owner: false,
            updated_ms: 9,
            deleted_ms: None,
        }
    }
    fn listed(place: Place, scope: &Scope, snapshot: &Snapshot) -> Vec<(String, Option<String>)> {
        let scope = Scope {
            place,
            ..scope.clone()
        };
        let mut query = Query {
            section: Section::Recents,
            sort: Sort::Name,
            scope: Some(std::sync::Arc::new(scope)),
            ..Default::default()
        };
        query.text = String::new();
        let rows = query.apply(snapshot);
        rows.iter().map(|r| (r.id.clone(), r.whereabouts.text())).collect()
    }
    fn some(text: &str) -> Option<String> {
        Some(text.into())
    }
    #[test]
    fn each_project_is_listed_where_it_belongs_and_says_where_it_is() {
        let team = Place::Team("t".into());
        let snapshot = Snapshot::of(vec![
            row("mine", None, None),
            row("shared-mine", Some("own"), Some("c1")),
            row("new-in-team", Some("t"), None),
            row("team", Some("t"), Some("c2")),
            row("guest", Some("theirs"), Some("c3")),
        ]);
        let scope = Scope {
            teams: [("t".into(), "Studio".into())].into(),
            shared: vec![
                shared("c1", Place::Own),
                shared("c2", team.clone()),
                shared("c3", Place::WithMe),
                shared("c4", team.clone()),
                shared("c5", Place::WithMe),
            ],
            ..Default::default()
        };
        assert_eq!(
            listed(Place::Own, &scope, &snapshot),
            [("mine".into(), None), ("shared-mine".into(), None)]
        );
        assert_eq!(
            listed(team, &scope, &snapshot),
            [
                ("cloud-c4".into(), some("Not on this Mac")),
                ("new-in-team".into(), some("Only on this Mac")),
                ("team".into(), None),
            ]
        );
        assert_eq!(
            listed(Place::WithMe, &scope, &snapshot),
            [
                ("cloud-c5".into(), some("Studio · Not on this Mac")),
                ("guest".into(), some("Studio")),
            ]
        );
    }
    #[test]
    fn a_project_on_this_mac_is_never_unlisted() {
        // Left the team, removed as a guest, and one the cloud no longer has.
        let snapshot = Snapshot::of(vec![
            row("left", Some("old-team"), Some("c1")),
            row("removed", Some("theirs"), Some("c2")),
            row("deleted", Some("t"), Some("c3")),
        ]);
        let scope = Scope {
            teams: [("t".into(), "Studio".into())].into(),
            ..Default::default()
        };
        assert_eq!(
            listed(Place::Own, &scope, &snapshot),
            [("left".into(), None), ("removed".into(), None)]
        );
        assert_eq!(
            listed(Place::Team("t".into()), &scope, &snapshot),
            [("deleted".into(), some("Only on this Mac"))]
        );
    }
    #[test]
    fn a_place_keeps_its_key() {
        for place in [Place::Own, Place::WithMe, Place::Team("a-b".into())] {
            assert_eq!(Place::from_key(place.key()), place);
        }
    }
    #[test]
    fn one_deleted_in_the_cloud_is_in_the_trash_of_its_workspace() {
        let mut gone = shared("c1", Place::Own);
        gone.deleted_ms = Some(7);
        let scope = Scope {
            shared: vec![gone],
            ..Default::default()
        };
        let query = Query {
            section: Section::Deleted,
            scope: Some(std::sync::Arc::new(scope)),
            ..Default::default()
        };
        let rows = query.apply(&Snapshot::default());
        assert_eq!(rows.len(), 1);
        assert_eq!(absent(&rows[0].id), Some("c1"));
        assert_eq!(context_menu(&rows[0]), vec![Some(MenuAction::PutBack)]);
        assert_eq!(rows[0].facts(8), "Deleted just now");
    }
}
