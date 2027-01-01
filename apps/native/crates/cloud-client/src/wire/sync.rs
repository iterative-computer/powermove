//! Push and pull of a shared project: `wire/sync.ts`, whose comments say how
//! the calls go together.
use super::{ExtensionCloudId, ExtensionId, Sha1, Sha256, Time, Uuid, billing::ExtraStorage, name, people::Role};
use pm_ext_history::registry::Blocks;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

/// `SYNC_LIMITS`: hashes one Missing, ObjectFrames or Downloads may name…
pub const MISSING: usize = 5000;
pub const FRAMES: usize = 500;
pub const DOWNLOADS: usize = 500;
/// …the parts and bytes of one Objects or Media request, what its objects
/// may come to once inflated, and the largest object it takes: larger ones
/// go through an upload, up to `LARGE_OBJECT_BYTES`.
pub const OBJECTS: usize = 500;
pub const REQUEST_BYTES: usize = 24 << 20;
pub const INFLATED_BYTES: usize = 64 << 20;
pub const OBJECT_BYTES: usize = 1 << 20;
pub const LARGE_OBJECT_BYTES: usize = 32 << 20;
/// The largest file of a Media request.
pub const MEDIA_BYTES: u64 = 8 << 20;
/// Extension lines one push may move.
pub const LINES: usize = 200;
/// Commits one ObjectList may want, and may say it has.
pub const WANTS: usize = 500;

pub use super::avatar::Who;
/// Who moved a ref, from the server's record: never a Git author or a word
/// in a lock. `user` is `None` for someone this account isn't to know ("a
/// member"), and then `at` is too.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Stamp {
    pub user: Option<Who>,
    #[serde(rename = "as")]
    pub role: Role,
    pub at: Option<Time>,
}
/// Someone in a project, and the version they last took in or pushed.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct WhoHas {
    pub user: Who,
    #[serde(rename = "as")]
    pub role: Role,
    /// `None`: not known, as from an app older than this.
    pub has: Option<Has>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Has {
    /// `None`: one this account may not read, or that is gone.
    pub commit: Option<Sha1>,
    /// `None`: Main. It may be one that was removed since.
    pub branch: Option<Uuid>,
    /// Since when.
    pub at: Time,
}
/// An extension version this project holds in place of its library's.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldExtension {
    pub id: ExtensionCloudId,
    pub extension_id: ExtensionId,
    pub tree: Sha1,
    pub base: Option<Sha1>,
    pub by: Stamp,
    #[serde(default)]
    pub guests: Guests,
}
/// Whose change is in a version that no member accepted. Accepted is only one
/// the cloud plainly says holds nobody's: where that is missing, or can't be
/// read, it isn't known, and the version runs in the sandbox.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Guests(Option<Vec<Stamp>>);
impl Guests {
    /// Everyone's changes in it were accepted.
    pub fn accepted(&self) -> bool {
        self.0.as_ref().is_some_and(Vec::is_empty)
    }
    /// It may reach what `account`'s own code does on their Mac: it was
    /// accepted, or nobody but they changed it.
    pub fn trusted_by(&self, account: &str) -> bool {
        let theirs = |by: &Stamp| by.user.as_ref().is_some_and(|who| who.id == account);
        self.accepted() || matches!(self.named(), [by] if theirs(by))
    }
    pub fn named(&self) -> &[Stamp] {
        self.0.as_deref().unwrap_or_default()
    }
}
impl From<Vec<Stamp>> for Guests {
    fn from(guests: Vec<Stamp>) -> Self {
        Self(Some(guests))
    }
}
impl<'de> Deserialize<'de> for Guests {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let said = serde_json::Value::deserialize(from)?;
        Ok(Self(serde_json::from_value(said).ok()))
    }
}
/// The newest version of an extension the project uses, as far as the
/// account may read it. `waiting`: a newer one exists that needs a member's
/// yes before this project's guests can read it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionLine {
    pub id: ExtensionCloudId,
    pub extension_id: ExtensionId,
    pub commit: Sha1,
    pub tree: Sha1,
    pub by: Stamp,
    pub waiting: bool,
}
/// A version that is never loaded, wherever its tree is named from: an owner
/// blocked it, or it was made from one they blocked (`derived`). Every version
/// the cloud knows is judged there; of files it never had,
/// `Registry::is_blocked` judges.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct BlockedVersion {
    pub id: ExtensionCloudId,
    pub tree: Sha1,
    pub derived: bool,
}
/// What an answer says of each extension it covers, for the registry: one it
/// names no version of has none blocked any more.
pub(crate) fn blocks<'a>(
    covers: impl Iterator<Item = &'a ExtensionCloudId>,
    blocked: &[BlockedVersion],
    cleared: &[ExtensionTree],
) -> BTreeMap<String, Blocks> {
    let mut out: BTreeMap<String, Blocks> =
        covers.map(|id| (id.to_string(), Blocks::default())).collect();
    for version in blocked {
        out.entry(version.id.to_string()).or_default().versions.insert(version.tree.to_string());
    }
    for version in cleared {
        out.entry(version.id.to_string()).or_default().cleared.insert(version.tree.to_string());
    }
    out
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExposedExtension {
    pub id: ExtensionCloudId,
    pub extension_id: ExtensionId,
    pub tree: Sha1,
}
/// Someone who would read what an [`Exposure`] names: a guest, or someone
/// `invited` who isn't in the project yet.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Reader {
    /// The account's id, or `invite:<the invite's id>`.
    pub id: String,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub invited: bool,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenExtension {
    pub id: ExtensionCloudId,
    pub extension_id: ExtensionId,
}
/// What a project's guests would be able to read for the first time: an
/// extension's newest version, and the one held here where that is another.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Exposure {
    pub project_id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub guests: Vec<Reader>,
    pub extensions: Vec<ExposedExtension>,
    /// Those they may read already, as whoever is invited next will.
    pub open: Vec<OpenExtension>,
}
/// The newest version of Main or of a branch. For a guest, the newest one
/// there they may read.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ProjectRef {
    pub commit: Sha1,
    pub by: Stamp,
    pub waiting: bool,
}
/// `Label`: the most characters of a branch's or a version's name.
pub const LABEL: usize = 64;
/// A branch beside Main, which has no id. Paths without one mean Main.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    pub id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
    #[serde(flatten)]
    pub newest: ProjectRef,
    pub made_by: Stamp,
}
/// It can be put back until `gone_at`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedBranch {
    pub id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub commit: Sha1,
    pub removed_by: Stamp,
    pub gone_at: Time,
}
/// A version somebody gave a name.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct NamedVersion {
    pub commit: Sha1,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub by: Stamp,
}
/// Where the project and everything it uses stand: Main, or the branch asked
/// about.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Refs {
    #[serde(rename = "as")]
    pub role: Role,
    /// The workspace it is in: another than before, once it was moved.
    #[serde(default, rename = "workspaceId")]
    pub workspace_id: Option<Uuid>,
    /// The workspace takes proxies in place of originals.
    #[serde(rename = "proxiesOnly")]
    pub proxies_only: bool,
    /// `None` until the first push.
    pub project: Option<ProjectRef>,
    /// The same of Main and of every branch, whichever was asked about.
    #[serde(default)]
    pub main: Option<ProjectRef>,
    /// `None`: this cloud has no branches.
    #[serde(default)]
    pub branches: Option<Vec<Branch>>,
    #[serde(default)]
    pub names: Option<Vec<NamedVersion>>,
    pub extensions: Vec<ExtensionLine>,
    pub held: Vec<HeldExtension>,
    pub blocked: Vec<BlockedVersion>,
    /// Versions an owner let run, though one before them is or was blocked.
    pub cleared: Vec<ExtensionTree>,
}
impl Refs {
    /// Those of a project that isn't shared yet, to its owner.
    pub fn none() -> Self {
        Self {
            role: Role::Owner,
            workspace_id: None,
            proxies_only: false,
            project: None,
            main: None,
            branches: None,
            names: None,
            extensions: vec![],
            held: vec![],
            blocked: vec![],
            cleared: vec![],
        }
    }
}
/// Moves one extension's line. `from` is what this Mac last saw: `None`
/// starts the line.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LineMove {
    pub id: ExtensionCloudId,
    pub extension_id: ExtensionId,
    pub from: Option<Sha1>,
    pub to: Sha1,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ProjectVersion {
    pub commit: Sha1,
    /// Somebody changed something in it: false for a pull's own version, and
    /// for one that only notes which extensions and fonts are used.
    pub made: bool,
    pub by: Stamp,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ExtensionVersion {
    pub commit: Sha1,
    pub tree: Sha1,
    pub by: Stamp,
}
/// Newest first; `next` asks for the page after.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Page<T> {
    pub commits: Vec<T>,
    pub next: Option<Sha1>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Missing {
    pub objects: Vec<Sha1>,
    pub media: Vec<Sha256>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RejectedObject {
    pub sha: Sha1,
    pub code: String,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct StoredObjects {
    pub stored: Vec<Sha1>,
    pub rejected: Vec<RejectedObject>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RejectedMedia {
    pub sha256: Sha256,
    pub code: String,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct StoredMedia {
    pub stored: Vec<Sha256>,
    pub rejected: Vec<RejectedMedia>,
}
/// What an upload is of. An object's bytes are the loose object.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum UploadOf {
    Media { sha: Sha256, size: u64 },
    Object { sha: Sha1, size: u64 },
    /// A video for a watcher, under its review link.
    Review { sha: Sha256, size: u64 },
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase", rename_all_fields = "camelCase")]
pub enum Upload {
    /// Send the parts not in `parts`, counted from 1: `part_bytes` each, the
    /// last one the rest.
    Open {
        id: Uuid,
        part_bytes: u64,
        part_count: u32,
        parts: Vec<u32>,
        expires_at: Time,
    },
    /// Every part is there: ask it to finish.
    Checking { id: Uuid, checked: u64, size: u64 },
    Stored,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Finish {
    /// Ask again at once.
    Checking { checked: u64, size: u64 },
    Stored,
}
/// A file a push names that stays on someone's drive. `no_proxy`: the person
/// was told that it gets none in a workspace that takes only those.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveMedia {
    pub sha256: Sha256,
    pub size: u64,
    pub no_proxy: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Push {
    pub from: Option<Sha1>,
    pub to: Sha1,
    pub extensions: Vec<LineMove>,
    pub drive_media: Vec<DriveMedia>,
    /// Files the project knows only as kept on a drive, given to it from what
    /// the workspace has.
    pub give_media: Vec<Sha256>,
    /// Send now and let guests wait for what would be new to them.
    pub withhold: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct ListedObject {
    pub sha: Sha1,
    pub size: u64,
}
/// What a project's versions call a file. A finished video is a `Render`;
/// fonts and comments' files are `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Original,
    Proxy,
    Render,
    Other,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase", rename_all_fields = "camelCase")]
pub enum Download {
    /// `url` is a path on the cloud's own origin that needs no sign-in, for a
    /// few minutes.
    Stored {
        sha256: Sha256,
        kind: MediaKind,
        size: u64,
        url: String,
        expires_at: Time,
    },
    /// Kept on someone's drive.
    Drive {
        sha256: Sha256,
        kind: MediaKind,
        size: u64,
        by: Stamp,
    },
    /// Taken out of the cloud.
    Removed {
        sha256: Sha256,
        kind: MediaKind,
        size: u64,
    },
    /// Never given to this project, whatever this Mac holds under that hash.
    Unknown { sha256: Sha256 },
}
impl Download {
    pub fn sha256(&self) -> &Sha256 {
        match self {
            Self::Stored { sha256, .. }
            | Self::Drive { sha256, .. }
            | Self::Removed { sha256, .. }
            | Self::Unknown { sha256 } => sha256,
        }
    }
}
/// One version of an extension, as a yes to it names it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtensionTree {
    pub id: ExtensionCloudId,
    pub tree: Sha1,
}
/// An owner's "start the history again". Every line named has a `from`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Restart {
    pub from: Sha1,
    pub to: Sha1,
    pub extensions: Vec<LineMove>,
    /// The branches as the owner was shown them: they end with the history.
    pub branches: Vec<BranchAt>,
}
/// A branch at a version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BranchAt {
    pub id: Uuid,
    pub commit: Sha1,
}

/// What a workspace holds, in bytes, everything once.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Storage {
    pub used: u64,
    pub limit: u64,
    pub held: u64,
    pub uploading: u64,
    /// An owner's to see.
    pub extra: Option<ExtraStorage>,
    /// Footage starts to leave the cloud then, as it isn't all paid for.
    /// Until then all of it can be downloaded.
    #[serde(default)]
    pub ending: Option<Ending>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ending {
    pub at: Time,
    pub why: EndingWhy,
    /// The plan has no review links, and nothing but their videos goes.
    #[serde(default)]
    pub only_reviews: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EndingWhy {
    /// More than the plan holds.
    Plan,
    /// What was paid for past the plan runs out.
    Extra,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct OldMediaProject {
    pub id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
}
/// A file only old versions use, or a finished video.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct OldMedia {
    pub sha256: Sha256,
    pub size: u64,
    pub kind: MediaKind,
    pub projects: Vec<OldMediaProject>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedMedia {
    pub removed: Vec<Sha256>,
    pub bytes: u64,
    pub freed_at: Time,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotForward {
    Parents,
    /// The history was started again: this Mac takes the new one first.
    Restarted,
}
/// `SyncError`: the refusals that say more than their code.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum SyncRefusal {
    /// Someone else moved a ref: pull, then push.
    Moved { refs: Refs },
    /// The project has a branch of that name.
    BranchExists { branch: BranchName },
    /// Put it back first.
    BranchRemoved { branch: RemovedBranch },
    NotForward { reason: NotForward, commits: Vec<Sha1> },
    ObjectsMissing { objects: Vec<Sha1>, media: Vec<Sha256> },
    /// Guests would read new source.
    NeedsYes { exposures: Vec<Exposure> },
    GuestExtension { extensions: Vec<ExtensionCloudId> },
    /// Carries a guest's change nobody accepted.
    GuestChange { extensions: Vec<GuestChange> },
    /// The library already has another extension with this id.
    ExtensionExists { extension_id: ExtensionId, existing: ExtensionCloudId, newest: Newest },
    BadExtension { extensions: Vec<ExtensionCloudId> },
    PlanRequired { used: u64, limit: u64, needed: u64 },
    /// The card didn't pay for storage past the plan, or a payment is
    /// disputed.
    PaymentNeeded { used: u64, limit: u64, needed: u64 },
    StorageFull { used: u64, limit: u64, needed: u64 },
    GuestStorageFull { used: u64, limit: u64, needed: u64 },
    PartsMissing { parts: Vec<u32> },
    InUse { media: Vec<Sha256> },
    /// This workspace takes only proxies.
    ProxiesOnly { files: Vec<RefusedFile> },
    /// A push that would go through once a person lets the team read these.
    PersonRequired { extensions: Vec<NewToTeam> },
    /// A render that can't be asked for. `version`: they can't read the
    /// project's version itself.
    RenderRefused { version: bool, extensions: Vec<Trouble> },
}
/// An extension that stands in the way of a render: not known here, blocked,
/// or not the other person's to read.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Trouble {
    /// An [`ExtensionCloudId`], or `store:<repo>`.
    pub id: String,
    pub why: String,
}
/// An extension a push is the first to bring to a team, written `<id> <at>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewToTeam {
    pub id: ExtensionCloudId,
    /// Its line's newest commit, or its tree when the project only holds it.
    pub at: Sha1,
}
impl std::fmt::Display for NewToTeam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.id, self.at)
    }
}
impl<'de> Deserialize<'de> for NewToTeam {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        let read = |(id, at): (&str, &str)| {
            Some(Self {
                id: ExtensionCloudId::new(id)?,
                at: serde_json::from_value(at.into()).ok()?,
            })
        };
        (text.split_once(' ').and_then(read))
            .ok_or_else(|| serde::de::Error::custom("not an extension and its version"))
    }
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RefusedFile {
    pub sha256: Sha256,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub why: RefusedWhy,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusedWhy {
    /// It is an original, which would be stored.
    Original,
    NoProxy,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct BranchName {
    pub id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
}
/// Where a line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Newest {
    pub commit: Sha1,
    pub tree: Sha1,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct GuestChange {
    pub id: ExtensionCloudId,
    pub tree: Sha1,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn a_push_says_what_a_team_would_newly_read() {
        const NEW: &str = "ext_0b7d9ad2-58a5-4b9c-8f1a-0123456789ab 4b825dc642cb6eb9a060e54bf8d69288fbee4904";
        let read = |extensions: serde_json::Value| {
            let error = serde_json::json!({ "code": "person_required", "extensions": extensions });
            serde_json::from_value::<SyncRefusal>(error).ok()
        };
        let Some(SyncRefusal::PersonRequired { extensions }) = read([NEW].as_slice().into()) else {
            panic!("it names them");
        };
        assert_eq!(extensions[0].to_string(), NEW);
        // What isn't an extension at a version is never signed for.
        for bad in [&NEW[..40], &NEW[4..], &format!("{NEW}0"), &NEW.to_uppercase()] {
            assert_eq!(read([bad].as_slice().into()), None);
        }
        assert_eq!(read(serde_json::Value::Null), None);
    }
    #[test]
    fn a_cloud_with_branches_and_one_without_both_read() {
        const MAIN: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
        const SHORT: &str = "5d1f1c8f0b7a4c2e9d3b6a7f8e9c0d1a2b3c4d5e";
        let by = json!({ "user": { "id": "ada", "name": "Ada" }, "as": "member", "at": null });
        let main = json!({ "commit": MAIN, "by": by, "waiting": false });
        let mut refs = json!({
            "as": "member", "proxiesOnly": false, "project": main,
            "extensions": [], "held": [], "blocked": [], "cleared": [],
        });
        assert!(serde_json::from_value::<Refs>(refs.clone()).unwrap().branches.is_none());
        let short = json!({
            "id": "00000000-0000-4000-8000-000000000001", "name": "Short\nversion",
            "commit": SHORT, "by": by, "madeBy": by, "waiting": true,
        });
        refs["main"] = main;
        refs["branches"] = json!([short]);
        refs["names"] = json!([{ "commit": MAIN, "name": "Sent to the client", "by": by }]);
        let moved = json!({ "code": "moved", "refs": refs });
        let Ok(SyncRefusal::Moved { refs }) = serde_json::from_value(moved) else { panic!() };
        let [branch] = refs.branches.as_deref().unwrap() else { panic!() };
        // On one line, whatever somebody else typed.
        assert!(!branch.name.contains('\n') && branch.newest.waiting);
        assert_eq!(branch.newest.commit.to_string(), SHORT);
        assert_eq!(refs.main, refs.project);
        assert_eq!(refs.names.unwrap()[0].name, "Sent to the client");
    }
    #[test]
    fn a_version_is_accepted_only_when_the_cloud_plainly_says_so() {
        let held = |guests: Option<Value>| -> Guests {
            let by = json!({ "user": null, "as": "member", "at": null });
            let mut version = json!({
                "id": "ext_00000000-0000-4000-8000-000000000001", "extensionId": "glow",
                "tree": "4b825dc642cb6eb9a060e54bf8d69288fbee4904", "base": null, "by": by,
            });
            if let Some(guests) = guests {
                version["guests"] = guests;
            }
            serde_json::from_value::<HeldExtension>(version).unwrap().guests
        };
        let guest = |id: &str| json!({ "user": { "id": id, "name": id }, "as": "guest", "at": null });
        let someone = json!({ "user": null, "as": "guest", "at": null });
        assert!(held(Some(json!([]))).accepted());
        assert!(held(Some(json!([guest("ada")]))).trusted_by("ada"));
        let not = [
            None,
            Some(Value::Null),
            Some(json!("ada")),
            Some(json!([{ "id": "ada" }])),
            Some(json!([someone])),
            Some(json!([guest("kit")])),
            Some(json!([guest("ada"), guest("kit")])),
            Some(json!([guest("ada"), someone])),
        ];
        for guests in not {
            let read = held(guests.clone());
            assert!(!read.accepted() && !read.trusted_by("ada"), "{guests:?}");
        }
    }
}
