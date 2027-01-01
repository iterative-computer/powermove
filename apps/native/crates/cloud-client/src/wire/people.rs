//! Workspaces, projects, invites, the account's Macs and what it is told:
//! `wire/{workspaces,projects,invites,person,people}.ts`.
use super::{Time, Uuid, avatar::{Avatar, Who}, name, names, renders::RenderState, sync::OpenExtension};
use serde::{Deserialize, Deserializer, Serialize};

/// Someone, as the reader may see them. `email` is a verified address, given
/// only to people of the same workspace and to whoever they invited.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Person {
    pub id: String,
    #[serde(deserialize_with = "name")]
    pub name: String,
    pub handle: Option<String>,
    pub email: Option<String>,
    #[serde(default, deserialize_with = "super::avatar::known")]
    pub avatar: Option<Avatar>,
}
/// What someone is to a workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceRole {
    Owner,
    Member,
}
impl WorkspaceRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Member => "member",
        }
    }
}
/// What someone is to a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Member,
    Guest,
}
impl Role {
    pub fn is_guest(self) -> bool {
        self == Self::Guest
    }
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Named {
    pub id: String,
    #[serde(deserialize_with = "name")]
    pub name: String,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct NamedExtension {
    pub id: String,
    pub tree: String,
}
/// What an activity line or a notice is about, by the names it had then.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Detail {
    pub workspace: Option<Named>,
    pub project: Option<Named>,
    pub person: Option<Who>,
    pub mac: Option<Named>,
    /// An invite's address or @handle, as it was typed.
    #[serde(deserialize_with = "names")]
    pub to: Option<String>,
    pub role: Option<WorkspaceRole>,
    #[serde(deserialize_with = "names")]
    pub from: Option<String>,
    pub extension: Option<NamedExtension>,
    #[serde(deserialize_with = "names")]
    pub reason: Option<String>,
    pub render: Option<NamedRender>,
    pub footage: Option<NamedFootage>,
    /// A round of notes at a review link.
    pub review: Option<super::reviews::Round>,
    /// A version line of the project beside Main.
    pub branch: Option<Named>,
}
/// Footage that goes, or went: how much, and from when.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct NamedFootage {
    pub bytes: Option<u64>,
    pub at: Time,
    /// Whether videos at review links are of it.
    #[serde(default, deserialize_with = "sent")]
    pub sent: Option<SentToo>,
}
/// Videos at review links among footage that goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SentToo {
    /// They are all of it.
    Only,
    Too,
}
fn sent<'de, D: Deserializer<'de>>(from: D) -> Result<Option<SentToo>, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(from)?).ok())
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct NamedRender {
    pub id: Uuid,
    /// How it stands as the list is asked for. `None` for one that is gone,
    /// or stands in a way this app doesn't know.
    #[serde(default, deserialize_with = "stands")]
    pub state: Option<RenderState>,
}
fn stands<'de, D: Deserializer<'de>>(from: D) -> Result<Option<RenderState>, D::Error> {
    Ok(RenderState::deserialize(serde_json::Value::deserialize(from)?).ok())
}
/// `kind` is an open set: show those this app knows.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub id: Uuid,
    pub kind: String,
    pub detail: Detail,
    pub created_at: Time,
    pub read_at: Option<Time>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Notices {
    pub items: Vec<Notice>,
    pub unread: u32,
}
/// `action` is an open set. `actor` is `None` once they closed their account.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub id: Uuid,
    pub action: String,
    pub actor: Option<Person>,
    pub detail: Detail,
    pub created_at: Time,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ActivityPage {
    pub items: Vec<Activity>,
    /// Asks for the page after this one.
    pub before: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum About {
    Workspace,
    Project,
    Invite,
}
impl About {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Project => "project",
            Self::Invite => "invite",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
    /// The one a request that names none is about. It says nothing of what
    /// is allowed in it.
    pub default: bool,
    pub role: WorkspaceRole,
    pub plan: Option<String>,
    /// Whether the plan lets it take pushes and invite guests.
    pub hosts: bool,
    /// Whether the plan lets others be members of it.
    pub takes_members: bool,
    pub members: u32,
    pub created_at: Time,
    pub suspended: bool,
    /// Its projects take small proxies and leave the originals on people's
    /// drives.
    pub proxies_only: bool,
    /// Deleted, and when its data goes. Only its owners still see it.
    pub deleted_at: Option<Time>,
    pub gone_at: Option<Time>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceMember {
    #[serde(flatten)]
    pub person: Person,
    pub role: WorkspaceRole,
    pub joined_at: Time,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct WorkspaceDetail {
    pub workspace: Workspace,
    pub people: Vec<WorkspaceMember>,
    /// Open invites, its projects' included; none for those who aren't owners.
    pub invites: Vec<SentInvite>,
    /// All that everyone in it reads the source of: its Library, and what only
    /// its projects hold.
    pub extensions: Vec<OpenExtension>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ProjectWorkspace {
    pub id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: Uuid,
    /// The id inside its `.pmv`.
    pub document_id: String,
    #[serde(deserialize_with = "name")]
    pub name: String,
    /// What the account is to it.
    #[serde(rename = "as")]
    pub role: Role,
    pub workspace: ProjectWorkspace,
    pub guests: u32,
    pub created_at: Time,
    pub updated_at: Time,
    pub suspended: bool,
    pub deleted_at: Option<Time>,
    pub gone_at: Option<Time>,
    /// The picture it has now: another id when that changes.
    #[serde(default)]
    pub picture: Option<Uuid>,
}
/// A project met outside its workspace, with who it belongs to.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct FoundProject {
    #[serde(flatten)]
    pub project: Project,
    pub owners: Vec<Person>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ProjectPerson {
    #[serde(flatten)]
    pub person: Person,
    #[serde(rename = "as")]
    pub role: Role,
    pub since: Time,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ProjectPeople {
    pub people: Vec<ProjectPerson>,
    /// How many more can open it, for a guest, who isn't told who.
    pub others: u32,
    pub invites: Vec<SentInvite>,
}

/// An open invite, as the inviting side sees it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentInvite {
    pub id: Uuid,
    #[serde(deserialize_with = "name")]
    pub to: String,
    pub project: Option<Named>,
    pub role: Option<WorkspaceRole>,
    pub by: Person,
    pub created_at: Time,
    pub expires_at: Time,
}
/// `emailed`: whether the mail went out. The invite waits in their app
/// either way.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Sent {
    pub invite: SentInvite,
    pub emailed: bool,
}
/// An invite, as the person invited sees it: `from` with their verified
/// address, since every other name here is whatever its owner typed.
/// `project` is `None` for a workspace, `role` for a project.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedInvite {
    pub id: Uuid,
    pub from: Person,
    pub workspace: Named,
    pub project: Option<Named>,
    pub role: Option<WorkspaceRole>,
    pub created_at: Time,
    pub expires_at: Time,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Accepted {
    pub workspace_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MacState {
    /// Waits for an approved Mac or an emailed code.
    Asking,
    /// A recovery, until `usable_at`.
    Waiting,
    /// Only this one signs.
    Approved,
}
/// One of the account's Macs.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mac {
    pub id: Uuid,
    #[serde(deserialize_with = "name")]
    pub name: String,
    /// 12 letters and digits, shown on both Macs to compare.
    pub fingerprint: String,
    pub state: MacState,
    pub created_at: Time,
    pub usable_at: Option<Time>,
    pub last_used_at: Option<Time>,
    /// Let in by email because no approved Mac was left to do it.
    pub recovered: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeApproves {
    /// An emailed code approves this Mac at once: the account never had one.
    Now,
    /// It starts a wait any approved Mac can end.
    AfterWait,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Macs {
    pub items: Vec<Mac>,
    pub code_approves: CodeApproves,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Challenge {
    pub id: String,
    pub message: String,
    pub expires_at: Time,
}
