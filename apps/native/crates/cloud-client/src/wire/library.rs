//! The person's own Library on all their Macs, and which of its extensions
//! they keep together with a team's: `wire/library.ts`.
use super::{ExtensionCloudId, ExtensionId, Sha1, Time, Uuid, name, sync::{BlockedVersion, LineMove, Reader}};
use serde::{Deserialize, Serialize};

/// The Mac that moved something. `asks`: it was let in by email with no
/// approved one left, so its person is asked before another Mac takes this.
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
    pub at: Time,
    /// `None`: moved while sync was off, by a project's push.
    pub mac: Option<Mover>,
    /// Taken out of the Library. The line stays for projects that use it.
    pub removed: bool,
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
/// What a yes had in mind, as the cloud lists it.
pub fn shown(readers: &[LibraryReaders]) -> Vec<String> {
    let of = |x: &LibraryReaders| -> Vec<String> {
        x.guests.iter().map(|who| format!("{} {}", x.project_id, who.id)).collect()
    };
    readers.iter().flat_map(of).collect()
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamCopy {
    pub workspace_id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub id: ExtensionCloudId,
}
/// "Keep Together": the person's own copy `id` and one team's.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryLink {
    pub id: ExtensionCloudId,
    pub extension_id: ExtensionId,
    pub team: TeamCopy,
    pub made_at: Time,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Library {
    pub workspace_id: Uuid,
    /// Sync was turned on and not stopped.
    pub on: bool,
    /// The plan includes it.
    pub included: bool,
    pub macs: Vec<LibraryMac>,
    pub extensions: Vec<LibraryLine>,
    pub blocked: Vec<BlockedVersion>,
    pub store: StoreList,
    /// Projects of the person's own workspace whose guests read something in
    /// the Library.
    pub readers: Vec<LibraryReaders>,
    pub links: Vec<LibraryLink>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct LibraryVersion {
    pub commit: Sha1,
    pub tree: Sha1,
    pub at: Time,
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
/// `LibraryError`: the refusals that say more than their code.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum LibraryRefusal {
    LibraryMoved { library: Box<Library> },
    NewReaders { readers: Vec<LibraryReaders> },
}
