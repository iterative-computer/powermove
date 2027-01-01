//! Which projects Home lists while someone is signed in: those of one of
//! their workspaces, or those shared with them. Every project on this Mac
//! belongs to a workspace, the one it was made in, before it is shared too.
//! Signed out there is no [`Scope`] and Home lists everything, as it always
//! has.
use super::model::{Row, Snapshot, Summary};
use crate::surfaces::HERE;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Place {
    /// A workspace, by its id. Empty: the first, whichever that is.
    In(String),
    /// Every project the person is a guest of, whichever workspace has it.
    WithMe,
}
impl Default for Place {
    fn default() -> Self {
        Self::In(String::new())
    }
}
impl Place {
    /// As the profile's settings keep it.
    pub fn key(&self) -> &str {
        match self {
            Self::In(id) => id,
            Self::WithMe => "shared",
        }
    }
    pub fn from_key(key: &str) -> Self {
        match key {
            "shared" => Self::WithMe,
            id => Self::In(id.into()),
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
    /// Not shared yet, beside others that are.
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
            Self::OnlyHere => Some(format!("Only on {HERE}")),
            Self::NotHere => Some(format!("Not on {HERE}")),
            Self::From { workspace, here: true } => Some(workspace.clone()),
            Self::From { workspace, here: false } => Some(format!("{workspace} · Not on {HERE}")),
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
    /// The picture the cloud has of it, by its id.
    #[serde(default)]
    pub picture: Option<String>,
}
/// The place chosen, and what tells which project is where.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub place: Place,
    /// The person's workspaces, id and name: the one made with their account
    /// first. None before they were ever read.
    pub workspaces: Vec<(String, String)>,
    pub shared: Vec<Shared>,
    /// The workspaces other people are in too.
    pub with_others: Vec<String>,
}
/// The row of a project only the cloud has.
const ABSENT: &str = "cloud-";
/// The cloud project a row stands for while it isn't on this Mac.
pub fn absent(row_id: &str) -> Option<&str> {
    row_id.strip_prefix(ABSENT)
}
impl Scope {
    /// The name of the workspace of this id, if the person is in it.
    pub fn name(&self, id: &str) -> Option<&str> {
        self.workspaces.iter().find(|(known, _)| known == id).map(|(_, name)| name.as_str())
    }
    /// The workspace a project belongs to that this Mac noted `noted` of: one
    /// from before workspaces, or of one the person left, is the first's.
    pub fn workspace_of<'a>(&'a self, noted: Option<&'a str>) -> Option<&'a str> {
        let noted = noted.filter(|id| self.name(id).is_some());
        noted.or_else(|| self.workspaces.first().map(|(id, _)| id.as_str()))
    }
    /// Whether Home stands in the first workspace, or none is known yet.
    pub fn in_first(&self) -> bool {
        let first = self.workspaces.first();
        first.is_none_or(|(id, _)| self.at(&self.place) == Place::In(id.clone()))
    }
    /// `place`, if there is such a place; the first workspace otherwise.
    pub fn at(&self, place: &Place) -> Place {
        match place {
            Place::WithMe => Place::WithMe,
            Place::In(id) => Place::In(self.workspace_of(Some(id)).unwrap_or_default().to_owned()),
        }
    }
    /// A project on this Mac is always listed somewhere: one that isn't
    /// shared with the person any more, too.
    fn place_of(&self, row: &Row) -> Place {
        let own = || Place::In(self.workspace_of(row.kept.workspace.as_deref()).unwrap_or_default().to_owned());
        self.shared_of(row).map_or_else(own, |shared| shared.place.clone())
    }
    /// Whether a project is on this Mac alone, for the person to share.
    pub fn shares(&self, row: &Row) -> bool {
        !row.trashed && row.kept.cloud.is_none() && absent(&row.id).is_none()
    }
    /// The workspaces a project can be moved to: any other. One that is
    /// shared is its owner's to move.
    pub fn moves(&self, row: &Row) -> Vec<(String, String)> {
        let now = match self.shared_of(row) {
            Some(Shared { place: Place::In(id), owner: true, deleted_ms: None, .. }) if !row.trashed => Some(id.as_str()),
            None if self.shares(row) => self.workspace_of(row.kept.workspace.as_deref()),
            _ => return vec![],
        };
        self.workspaces.iter().filter(|(id, _)| Some(id.as_str()) != now).cloned().collect()
    }
    fn shared_of(&self, row: &Row) -> Option<&Shared> {
        let id = row.kept.cloud.as_ref()?;
        self.shared.iter().find(|s| &s.id == id)
    }
    /// The rows of the place chosen: this Mac's, each saying where it is if
    /// that isn't plain, then those only the cloud has.
    pub fn rows(&self, snapshot: &Snapshot) -> Vec<Row> {
        // With nobody to miss it and nothing shared, that a project isn't goes
        // without saying.
        let others = matches!(&self.place, Place::In(id) if self.with_others.contains(id));
        let shares = others || self.shared.iter().any(|s| s.place == self.place && s.deleted_ms.is_none());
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
                (Place::In(_), None) if shares => Whereabouts::OnlyHere,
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
    /// The workspace a project made now belongs to.
    pub fn workspace(&self) -> Option<&str> {
        match &self.place {
            Place::In(id) => self.workspace_of(Some(id)),
            Place::WithMe => self.workspace_of(None),
        }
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
            picture: None,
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
    fn place(id: &str) -> Place {
        Place::In(id.into())
    }
    fn two() -> Vec<(String, String)> {
        vec![("a".into(), "Ana’s Workspace".into()), ("s".into(), "Studio".into())]
    }
    #[test]
    fn each_project_is_listed_where_it_belongs_and_says_where_it_is() {
        let snapshot = Snapshot::of(vec![
            row("from-before", None, None),
            row("shared-in-first", Some("a"), Some("c1")),
            row("new-in-studio", Some("s"), None),
            row("studio", Some("s"), Some("c2")),
            row("guest", Some("theirs"), Some("c3")),
        ]);
        let mut scope = Scope {
            workspaces: two(),
            shared: vec![
                shared("c1", place("a")),
                shared("c2", place("s")),
                shared("c3", Place::WithMe),
                shared("c4", place("s")),
                shared("c5", Place::WithMe),
            ],
            ..Default::default()
        };
        let only = || some(&format!("Only on {HERE}"));
        assert_eq!(
            listed(place("a"), &scope, &snapshot),
            [("from-before".into(), only()), ("shared-in-first".into(), None)]
        );
        assert_eq!(
            listed(place("s"), &scope, &snapshot),
            [
                ("cloud-c4".into(), some(&format!("Not on {HERE}"))),
                ("new-in-studio".into(), only()),
                ("studio".into(), None),
            ]
        );
        assert_eq!(
            listed(Place::WithMe, &scope, &snapshot),
            [
                ("cloud-c5".into(), some(&format!("Studio · Not on {HERE}"))),
                ("guest".into(), some("Studio")),
            ]
        );
        // Nothing of the workspace is shared: nothing is said of it.
        scope.shared.clear();
        assert_eq!(listed(place("s"), &scope, &snapshot), [("new-in-studio".into(), None), ("studio".into(), None)]);
        // But where others are, they don't have it yet.
        scope.with_others = vec!["s".into()];
        assert_eq!(listed(place("s"), &scope, &snapshot)[0], ("new-in-studio".into(), only()));
        assert_eq!(listed(place("a"), &scope, &snapshot)[0], ("from-before".into(), None));
    }
    #[test]
    fn a_project_on_this_mac_is_never_unlisted() {
        // Left the workspace, removed as a guest, and one the cloud no longer has.
        let snapshot = Snapshot::of(vec![
            row("left", Some("old"), Some("c1")),
            row("removed", Some("theirs"), Some("c2")),
            row("deleted", Some("s"), Some("c3")),
        ]);
        let mut scope = Scope { workspaces: two(), ..Default::default() };
        assert_eq!(listed(place("a"), &scope, &snapshot), [("left".into(), None), ("removed".into(), None)]);
        assert_eq!(listed(place("s"), &scope, &snapshot), [("deleted".into(), None)]);
        // Signed in, and nothing was read yet.
        scope.workspaces.clear();
        assert_eq!(listed(Place::default(), &scope, &snapshot).len(), 3);
    }
    #[test]
    fn a_project_is_made_where_the_person_stands_and_moves_until_it_is_shared() {
        let mut scope = Scope { workspaces: two(), place: place("s"), ..Default::default() };
        assert_eq!(scope.workspace(), Some("s"));
        assert!(!scope.in_first());
        for elsewhere in [Place::WithMe, Place::default(), place("left")] {
            scope.place = elsewhere;
            assert_eq!(scope.workspace(), Some("a"));
            assert_eq!(scope.in_first(), scope.place != Place::WithMe);
        }
        assert_eq!(scope.at(&place("left")), place("a"));
        let to = |scope: &Scope, row| scope.moves(&row).into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(to(&scope, row("p", None, None)), ["s"]);
        assert_eq!(to(&scope, row("p", Some("s"), None)), ["a"]);
        // Shared, it is its owner's to move, wherever this Mac noted it to be.
        assert!(to(&scope, row("p", None, Some("c1"))).is_empty());
        scope.shared = vec![shared("c1", place("s")), shared("c2", Place::WithMe)];
        assert!(to(&scope, row("p", None, Some("c1"))).is_empty());
        scope.shared.iter_mut().for_each(|one| one.owner = true);
        assert_eq!(to(&scope, row("p", None, Some("c1"))), ["a"]);
        assert!(to(&scope, row("p", None, Some("c2"))).is_empty());
        assert!(to(&scope, Row { trashed: true, ..row("p", None, None) }).is_empty());
        assert_eq!(Scope::default().workspace(), None);
    }
    #[test]
    fn a_place_keeps_its_key() {
        for place in [Place::default(), Place::WithMe, place("a-b")] {
            assert_eq!(Place::from_key(place.key()), place);
        }
    }
    #[test]
    fn one_deleted_in_the_cloud_is_in_the_trash_of_its_workspace() {
        let mut gone = shared("c1", Place::default());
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
