//! A workspace's Library, a person's Macs in it, and which of its extensions
//! they keep together with another workspace's: `wire/library.ts`.
use super::{
    ExtensionCloudId, ExtensionId, Sha1, Time, Uuid, name,
    sync::{BlockedVersion, ExtensionTree, LineMove, Reader, Stamp},
};
use serde::{Deserialize, Serialize};

/// The person's own Mac that moved something. `asks`: it was let in by email
/// with no approved one left, so they are asked before another takes this.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Mover {
    pub id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub asks: bool,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryLine {
    pub id: ExtensionCloudId,
    pub extension_id: ExtensionId,
    pub commit: Sha1,
    pub tree: Sha1,
    /// Whose change the newest version is.
    pub by: Stamp,
    /// The newest version this person moved it to, which their other Macs take
    /// by themselves. Anything after it is by others and waits for them.
    pub yours: Option<Moved>,
    /// Taken out of the Library, and by whom. The line stays for projects that
    /// use it.
    pub removed: Option<Stamp>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Moved {
    pub commit: Sha1,
    pub tree: Sha1,
    pub at: Time,
    /// `None`: moved while they didn't sync, by a project's push.
    pub mac: Option<Mover>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryMac {
    pub id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub fingerprint: String,
    pub joined_at: Time,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreItem {
    pub repo_id: Uuid,
    pub release: Uuid,
    /// Changed on a Mac; the changes stay there.
    pub edited: bool,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct StoreList {
    pub revision: u64,
    pub items: Vec<StoreItem>,
    pub at: Option<Time>,
    pub mac: Option<Mover>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadExtension {
    pub id: ExtensionCloudId,
    pub extension_id: ExtensionId,
}
/// Guests who read an extension, in one project: a change to it reaches them.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryReaders {
    pub project_id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub guests: Vec<Reader>,
    pub workspace_id: Uuid,
    pub extensions: Vec<ReadExtension>,
    /// This was named to the person since sync began.
    pub told: bool,
}
/// Everyone else in a workspace, and whoever is invited to it: they read its
/// whole Library.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryPeople {
    pub workspace_id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub people: Vec<Reader>,
}
/// Whom a change reaches.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Reaches {
    pub people: Vec<LibraryPeople>,
    pub readers: Vec<LibraryReaders>,
}
impl Reaches {
    pub fn is_empty(&self) -> bool {
        self.readers.is_empty() && self.people.iter().all(|x| x.people.is_empty())
    }
    /// What a yes had in mind, as the cloud lists it.
    pub fn shown(&self) -> Vec<String> {
        let line = |of: &Uuid, who: &[Reader]| who.iter().map(|who| format!("{of} {}", who.id)).collect::<Vec<_>>();
        let guests = self.readers.iter().flat_map(|x| line(&x.project_id, &x.guests));
        guests.chain(self.people.iter().flat_map(|x| line(&x.workspace_id, &x.people))).collect()
    }
}
/// A copy of an extension in another workspace, with an id of its own.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtherCopy {
    pub workspace_id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub id: ExtensionCloudId,
}
/// "Keep Together", for this person: an extension where it is at home and its
/// copy in another workspace.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryLink {
    pub workspace_id: Uuid,
    pub id: ExtensionCloudId,
    pub extension_id: ExtensionId,
    pub other: OtherCopy,
    pub made_at: Time,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Library {
    pub workspace_id: Uuid,
    /// This person turned sync on here and didn't stop it.
    pub on: bool,
    /// The plan includes it.
    pub included: bool,
    /// Theirs that joined.
    pub macs: Vec<LibraryMac>,
    pub extensions: Vec<LibraryLine>,
    pub blocked: Vec<BlockedVersion>,
    pub cleared: Vec<ExtensionTree>,
    /// The Store extensions this person has: one list, whichever workspace
    /// says it.
    pub store: StoreList,
    /// Who else reads all of it.
    pub people: Vec<Reader>,
    /// Projects whose guests read something in it.
    pub readers: Vec<LibraryReaders>,
    /// The person's, with either copy here.
    pub links: Vec<LibraryLink>,
}
impl Library {
    /// Whom a change to it reaches; `name`: what the workspace is called.
    pub fn reaches(&self, name: &str) -> Reaches {
        let all = LibraryPeople { workspace_id: self.workspace_id.clone(), name: name.into(), people: self.people.clone() };
        Reaches { people: Some(all).filter(|x| !x.people.is_empty()).into_iter().collect(), readers: self.readers.clone() }
    }
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Joined {
    pub mac_id: Uuid,
    pub library: Library,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct LibraryVersion {
    pub commit: Sha1,
    pub tree: Sha1,
    pub by: Stamp,
    pub mac: Option<Mover>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RemovedLine {
    pub id: ExtensionCloudId,
    /// The version this Mac last saw.
    pub from: Sha1,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StoreMove {
    /// The revision this Mac last saw.
    pub from: u64,
    pub items: Vec<StoreItem>,
}
/// Lines and the Store list together, or nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct LibraryPush {
    pub extensions: Vec<LineMove>,
    pub removed: Vec<RemovedLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<StoreMove>,
    /// Projects whose guests this reaches, as the person was shown.
    pub told: Vec<Uuid>,
    pub withhold: bool,
}
