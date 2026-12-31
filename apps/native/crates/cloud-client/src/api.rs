//! One typed call for every `/v2` route the app uses. Each sends one request
//! and says what came back; waiting, trying again and the order of things
//! are the caller's.
use crate::{
    Body, Error, Moved, Reply, Request, Result, Transport,
    http::refusal,
    library,
    person::{Pair, Proof},
    wire::{ExtensionCloudId, Sha1, Sha256, Uuid, avatar::Avatar, billing::*, library::*, people::*, renders::*, reviews::*, sync::*},
};
use base64::Engine as _;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{cmp::Ordering, sync::Arc, time::Duration};

/// Longer than a phone's connection takes for a request of this size…
const SMALL: Duration = Duration::from_secs(30);
/// …and for one that carries up to 24 MB, or has the server hash half a GB.
const LARGE: Duration = Duration::from_secs(600);
/// The largest answer in JSON: the refs and lists of the largest projects.
const ANSWER: usize = 32 << 20;

/// The account's cloud.
#[derive(Clone)]
pub struct Cloud {
    transport: Arc<dyn Transport>,
    /// Signs for this Mac where it keeps a workspace's Library in step.
    mac: Option<Arc<library::ThisMac>>,
}
/// Whose objects a request moves: a shared project's, a workspace's
/// Library's, or a review link's.
#[derive(Clone, Copy, Debug)]
pub enum Objects<'a> {
    Project(&'a Uuid),
    Library(&'a Uuid),
    Review(&'a Uuid),
}
impl<'a> From<&'a Uuid> for Objects<'a> {
    fn from(project: &'a Uuid) -> Self {
        Self::Project(project)
    }
}
impl Objects<'_> {
    fn path(self, what: &str) -> String {
        match self {
            Self::Project(project) => sync(project, what),
            Self::Library(workspace) => library_of(workspace, &format!("/{what}")),
            Self::Review(review) => review_of(review, &format!("/{what}")),
        }
    }
}
impl std::fmt::Debug for Cloud {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cloud")
    }
}
#[derive(Deserialize)]
struct Items<T> {
    items: Vec<T>,
}

/// What a person chose as their picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewAvatar {
    Face { face: String, colour: String },
    /// Any other face.
    Another,
    /// A square PNG in sRGB, at most [`PHOTO_SIDE`] across and [`PHOTO_BYTES`].
    Photo(Vec<u8>),
}
pub const PHOTO_SIDE: u32 = 256;
pub const PHOTO_BYTES: usize = 300 << 10;
/// A payment page.
#[derive(Deserialize)]
struct PayPage {
    url: String,
}
impl Cloud {
    pub fn new(transport: Arc<dyn Transport>) -> Self {
        Self { transport, mac: None }
    }
    /// The same, with what moves a Library signed by this Mac: once the person
    /// approved one, the cloud takes a line they sync from no other.
    pub fn from_mac(self, mac: Arc<library::ThisMac>) -> Self {
        Self { mac: Some(mac), ..self }
    }

    // ── Pictures ────────────────────────────────────────────────────────────

    /// A person's photo, a PNG.
    pub fn photo(&self, id: &Uuid) -> Result<Vec<u8>> {
        self.ask(request("GET", format!("/v2/photos/{id}")), &mut |_| true).map(|reply| reply.body)
    }
    /// What a project looks like, a JPEG.
    pub fn picture(&self, project: &Uuid) -> Result<Vec<u8>> {
        self.ask(request("GET", format!("/v2/projects/{project}/picture")), &mut |_| true).map(|reply| reply.body)
    }
    pub fn set_picture(&self, project: &Uuid, jpeg: &[u8]) -> Result<()> {
        let jpeg = base64::engine::general_purpose::STANDARD.encode(jpeg);
        self.done("PUT", &format!("/v2/projects/{project}/picture"), json!({ "jpeg": jpeg }), None)
    }
    /// Gives this account another picture; what it is then.
    pub fn set_avatar(&self, new: NewAvatar) -> Result<Avatar> {
        #[derive(Deserialize)]
        struct Now {
            avatar: Avatar,
        }
        let body = match new {
            NewAvatar::Face { face, colour } => json!({ "face": face, "colour": colour }),
            NewAvatar::Another => json!({ "shuffle": true }),
            NewAvatar::Photo(png) => json!({ "photo": base64::engine::general_purpose::STANDARD.encode(png) }),
        };
        self.json::<Now>("PUT", "/v1/me/avatar", body, None).map(|now| now.avatar)
    }

    /// Gives this account another name; what it is then.
    pub fn set_name(&self, name: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Now {
            name: String,
        }
        self.json::<Now>("PUT", "/v1/me/name", json!({ "name": name }), None).map(|now| now.name)
    }

    // ── Workspaces ──────────────────────────────────────────────────────────

    /// The account's own first, then teams by name.
    pub fn workspaces(&self) -> Result<Vec<Workspace>> {
        self.get::<Items<_>>("/v2/workspaces").map(|r| r.items)
    }
    pub fn create_workspace(&self, name: &str) -> Result<Workspace> {
        self.post("/v2/workspaces", json!({ "name": name }))
    }
    pub fn workspace(&self, id: &Uuid) -> Result<WorkspaceDetail> {
        self.get(&format!("/v2/workspaces/{id}"))
    }
    /// Whether its projects take only small proxies, from the next push on.
    pub fn set_proxies_only(&self, id: &Uuid, only: bool) -> Result<Workspace> {
        let body = json!({ "proxiesOnly": only });
        self.json("PATCH", &format!("/v2/workspaces/{id}"), body, None)
    }
    pub fn rename_workspace(&self, id: &Uuid, name: &str) -> Result<Workspace> {
        self.json("PATCH", &format!("/v2/workspaces/{id}"), json!({ "name": name }), None)
    }
    pub fn delete_workspace(&self, id: &Uuid) -> Result<()> {
        self.delete(&format!("/v2/workspaces/{id}"))
    }
    pub fn restore_workspace(&self, id: &Uuid) -> Result<Workspace> {
        self.post(&format!("/v2/workspaces/{id}/restore"), json!({}))
    }
    pub fn leave_workspace(&self, id: &Uuid) -> Result<()> {
        self.done("POST", &format!("/v2/workspaces/{id}/leave"), json!({}), None)
    }
    /// `yes` ([`crate::person::Action::MakeOwner`]) when `role` is owner.
    pub fn set_member_role(
        &self,
        id: &Uuid,
        user: &str,
        role: WorkspaceRole,
        yes: Option<Proof>,
    ) -> Result<()> {
        let path = format!("/v2/workspaces/{id}/members/{}", encoded(user));
        self.done("PATCH", &path, json!({ "role": role }), yes)
    }
    pub fn remove_member(&self, id: &Uuid, user: &str) -> Result<()> {
        self.delete(&format!("/v2/workspaces/{id}/members/{}", encoded(user)))
    }
    /// `deleted`: those still held, for owners.
    pub fn workspace_projects(&self, id: &Uuid, deleted: bool) -> Result<Vec<Project>> {
        let which = if deleted { "?deleted=1" } else { "" };
        self.get::<Items<_>>(&format!("/v2/workspaces/{id}/projects{which}"))
            .map(|r| r.items)
    }
    /// Newest first, 100 at a time, for owners.
    pub fn activity(&self, id: &Uuid, before: Option<&str>) -> Result<ActivityPage> {
        let before = before.map(|b| format!("?before={}", encoded(b)));
        self.get(&format!("/v2/workspaces/{id}/activity{}", before.unwrap_or_default()))
    }

    // ── Projects ────────────────────────────────────────────────────────────

    /// The same document again answers with the project that is there.
    /// `reviews`: the links this account made of it go along, for everyone in
    /// the project to read.
    pub fn create_project(&self, workspace: &Uuid, document: &str, name: &str, reviews: bool) -> Result<Project> {
        let body = json!({ "workspaceId": workspace, "documentId": document, "name": name, "reviews": reviews });
        self.post("/v2/projects", body)
    }
    /// Every project the account is a guest of.
    pub fn shared_projects(&self) -> Result<Vec<FoundProject>> {
        self.get::<Items<_>>("/v2/projects/shared").map(|r| r.items)
    }
    /// Those the account can open that hold this document.
    pub fn find_projects(&self, document: &str) -> Result<Vec<FoundProject>> {
        self.get::<Items<_>>(&format!("/v2/projects/find?documentId={}", encoded(document)))
            .map(|r| r.items)
    }
    pub fn project(&self, id: &Uuid) -> Result<Project> {
        self.get(&format!("/v2/projects/{id}"))
    }
    pub fn project_people(&self, id: &Uuid) -> Result<ProjectPeople> {
        self.get(&format!("/v2/projects/{id}/people"))
    }
    /// Which version each of those has, whoever has a newer one first.
    pub fn who_has(&self, project: &Uuid) -> Result<Vec<WhoHas>> {
        #[derive(Deserialize)]
        struct People {
            people: Vec<WhoHas>,
        }
        Ok(self.get::<People>(&format!("/v2/projects/{project}/people/versions"))?.people)
    }
    /// Says that this account took in `commit`, on `branch` (`None`: Main).
    /// A push says it by itself.
    pub fn say_has(&self, project: &Uuid, commit: &Sha1, branch: Option<&Uuid>) -> Result<()> {
        self.done("PUT", &format!("/v2/projects/{project}/versions/{commit}/has"), json!({ "branch": branch }), None)
    }
    pub fn rename_project(&self, id: &Uuid, name: &str) -> Result<Project> {
        self.json("PATCH", &format!("/v2/projects/{id}"), json!({ "name": name }), None)
    }
    pub fn delete_project(&self, id: &Uuid) -> Result<()> {
        self.delete(&format!("/v2/projects/{id}"))
    }
    pub fn restore_project(&self, id: &Uuid) -> Result<Project> {
        self.post(&format!("/v2/projects/{id}/restore"), json!({}))
    }
    /// Has it be `workspace`'s, whose people have it from then on.
    pub fn move_project(&self, id: &Uuid, workspace: &Uuid) -> Result<Project> {
        self.post(&format!("/v2/projects/{id}/move"), json!({ "workspaceId": workspace }))
    }
    pub fn leave_project(&self, id: &Uuid) -> Result<()> {
        self.done("POST", &format!("/v2/projects/{id}/leave"), json!({}), None)
    }
    pub fn remove_guest(&self, id: &Uuid, user: &str) -> Result<()> {
        self.delete(&format!("/v2/projects/{id}/guests/{}", encoded(user)))
    }

    // ── Invites ─────────────────────────────────────────────────────────────

    /// `to`: a `@handle` or an address. Each needs
    /// [`crate::person::Action::InviteToWorkspace`] or `InviteToProject`.
    /// `extensions`: those the person will read, as the owner was shown.
    pub fn invite_to_workspace(
        &self,
        id: &Uuid,
        to: &str,
        role: WorkspaceRole,
        extensions: &[ExtensionCloudId],
        yes: Proof,
    ) -> Result<Sent> {
        let body = json!({ "to": to, "role": role, "extensions": extensions });
        self.json("POST", &format!("/v2/workspaces/{id}/invites"), body, Some(yes))
    }
    pub fn invite_to_project(
        &self,
        id: &Uuid,
        to: &str,
        extensions: &[ExtensionCloudId],
        yes: Proof,
    ) -> Result<Sent> {
        let path = format!("/v2/projects/{id}/invites");
        self.json("POST", &path, json!({ "to": to, "extensions": extensions }), Some(yes))
    }
    /// Those open for this account.
    pub fn invites(&self) -> Result<Vec<ReceivedInvite>> {
        self.get::<Items<_>>("/v2/invites").map(|r| r.items)
    }
    /// Needs [`crate::person::Action::AcceptInvite`].
    pub fn accept_invite(&self, id: &Uuid, yes: Proof) -> Result<Accepted> {
        self.json("POST", &format!("/v2/invites/{id}/accept"), json!({}), Some(yes))
    }
    pub fn decline_invite(&self, id: &Uuid) -> Result<()> {
        self.done("POST", &format!("/v2/invites/{id}/decline"), json!({}), None)
    }
    pub fn cancel_invite(&self, id: &Uuid) -> Result<()> {
        self.delete(&format!("/v2/invites/{id}"))
    }

    // ── The account's Macs, notices, reports ────────────────────────────────

    pub fn macs(&self) -> Result<Macs> {
        self.get("/v2/person/keys")
    }
    /// The public halves of its [`crate::person::Keys`], as uncompressed
    /// points. The same again answer with the one that is there.
    pub fn add_mac(&self, name: &str, person: &[u8; 65], sync: &[u8; 65]) -> Result<Mac> {
        let [person, sync] = [person, sync].map(|key| crate::person::base64url(key));
        self.post("/v2/person/keys", json!({ "name": name, "publicKey": person, "syncKey": sync }))
    }
    /// Emails a code to the account's address, for this Mac only.
    pub fn send_mac_code(&self, id: &Uuid) -> Result<()> {
        self.done("POST", &format!("/v2/person/keys/{id}/code"), json!({}), None)
    }
    pub fn confirm_mac(&self, id: &Uuid, code: &str) -> Result<Mac> {
        self.post(&format!("/v2/person/keys/{id}/confirm"), json!({ "code": code }))
    }
    /// Needs [`crate::person::Action::ApproveMac`].
    pub fn approve_mac(&self, id: &Uuid, yes: Proof) -> Result<Mac> {
        self.json("POST", &format!("/v2/person/keys/{id}/approve"), json!({}), Some(yes))
    }
    /// Removes a Mac, or refuses one that is asking. Needs
    /// [`crate::person::Action::RemoveMac`].
    pub fn remove_mac(&self, id: &Uuid, yes: Proof) -> Result<()> {
        self.done("DELETE", &format!("/v2/person/keys/{id}"), Value::Null, Some(yes))
    }
    pub(crate) fn challenge(&self, action: &str, subject: &Value) -> Result<Challenge> {
        let body = json!({ "action": action, "subject": subject });
        self.post("/v2/person/challenges", body)
    }
    pub fn notices(&self) -> Result<Notices> {
        self.get("/v2/notices")
    }
    pub fn read_notices(&self, ids: &[Uuid]) -> Result<()> {
        for ids in ids.chunks(200) {
            self.done("POST", "/v2/notices/read", json!({ "ids": ids }), None)?;
        }
        Ok(())
    }
    pub fn report(&self, about: About, id: &Uuid, reason: &str) -> Result<()> {
        let body = json!({ "about": about.as_str(), "id": id, "reason": reason });
        self.done("POST", "/v2/reports", body, None)
    }

    // ── Push and pull ───────────────────────────────────────────────────────

    pub fn refs(&self, project: &Uuid) -> Result<Refs> {
        self.get(&sync(project, "refs"))
    }
    pub fn history(&self, project: &Uuid, before: Option<Sha1>) -> Result<Page<ProjectVersion>> {
        self.get(&paged(sync(project, "history"), before))
    }
    /// [`Cloud::refs`] and [`Cloud::history`] of a branch.
    pub fn branch_refs(&self, project: &Uuid, branch: &Uuid) -> Result<Refs> {
        self.get(&branch_of(project, branch, "/refs"))
    }
    pub fn branch_history(
        &self,
        project: &Uuid,
        branch: &Uuid,
        before: Option<Sha1>,
    ) -> Result<Page<ProjectVersion>> {
        self.get(&paged(branch_of(project, branch, "/history"), before))
    }
    /// Makes a branch at `from`, a version the project has. The same `id`
    /// again is the same branch; a name that is taken is refused with
    /// `SyncRefusal::BranchExists`.
    pub fn make_branch(&self, project: &Uuid, id: &Uuid, name: &str, from: &Sha1) -> Result<Refs> {
        let body = json!({ "id": id, "name": name, "from": from });
        self.post(&sync(project, "branches"), body)
    }
    pub fn rename_branch(&self, project: &Uuid, branch: &Uuid, name: &str) -> Result<Refs> {
        self.json("PATCH", &branch_of(project, branch, ""), json!({ "name": name }), None)
    }
    /// Removes a branch whose newest version is `commit`, or is refused with
    /// `SyncRefusal::Moved`.
    pub fn remove_branch(&self, project: &Uuid, branch: &Uuid, commit: &Sha1) -> Result<()> {
        self.delete(&branch_of(project, branch, &format!("?commit={commit}")))
    }
    /// Those that can still be put back.
    pub fn removed_branches(&self, project: &Uuid) -> Result<Vec<RemovedBranch>> {
        #[derive(Deserialize)]
        struct Removed {
            branches: Vec<RemovedBranch>,
        }
        let removed: Removed = self.get(&sync(project, "branches/removed"))?;
        Ok(removed.branches)
    }
    /// Puts a branch back, as `name` when its own was taken meanwhile.
    pub fn restore_branch(&self, project: &Uuid, branch: &Uuid, name: Option<&str>) -> Result<Refs> {
        let body = name.map_or_else(|| json!({}), |name| json!({ "name": name }));
        self.post(&branch_of(project, branch, "/restore"), body)
    }
    /// Names a version for everyone in the project, or takes its name away.
    pub fn name_version(&self, project: &Uuid, commit: &Sha1, name: Option<&str>) -> Result<()> {
        let path = sync(project, &format!("versions/{commit}/name"));
        self.done("PUT", &path, json!({ "name": name }), None)
    }
    pub fn extension_history(
        &self,
        project: &Uuid,
        extension: &ExtensionCloudId,
        before: Option<Sha1>,
    ) -> Result<Page<ExtensionVersion>> {
        let path = sync(project, &format!("extensions/{extension}/history"));
        self.get(&paged(path, before))
    }
    /// What must be sent of what is named, at most [`MISSING`] of each.
    pub fn missing(&self, of: Objects<'_>, named: &Missing) -> Result<Missing> {
        self.post(&of.path("missing"), json!(named))
    }
    /// Git objects as loose objects, at most [`OBJECTS`] and
    /// [`REQUEST_BYTES`].
    pub fn send_objects(
        &self,
        of: Objects<'_>,
        objects: &[(Sha1, Vec<u8>)],
        watch: &mut dyn FnMut(Moved) -> bool,
    ) -> Result<StoredObjects> {
        let parts = objects.iter().map(|(sha, bytes)| (sha.to_string(), bytes.as_slice()));
        self.form(&of.path("objects"), "application/x-git-loose-object", parts, watch)
    }
    /// Files whole, at most [`MEDIA_BYTES`] each.
    pub fn send_media(
        &self,
        project: &Uuid,
        files: &[(Sha256, Vec<u8>)],
        watch: &mut dyn FnMut(Moved) -> bool,
    ) -> Result<StoredMedia> {
        let parts = files.iter().map(|(sha, bytes)| (sha.to_string(), bytes.as_slice()));
        self.form(&sync(project, "media"), "application/octet-stream", parts, watch)
    }
    /// Starts a large file, or finds this account's unfinished upload of it.
    pub fn start_upload(&self, whose: Objects<'_>, of: &UploadOf) -> Result<Upload> {
        self.post(&whose.path("uploads"), json!(of))
    }
    pub fn send_part(
        &self,
        of: Objects<'_>,
        upload: &Uuid,
        part: u32,
        bytes: Vec<u8>,
        watch: &mut dyn FnMut(Moved) -> bool,
    ) -> Result<()> {
        let path = of.path(&format!("uploads/{upload}/parts/{part}"));
        let kind = Some("application/octet-stream".into());
        let request = Request {
            body: Body { kind, bytes },
            timeout: LARGE,
            ..request("PUT", path)
        };
        self.ask(request, watch).map(drop)
    }
    /// On [`Finish::Checking`], ask again at once.
    pub fn finish_upload(&self, of: Objects<'_>, upload: &Uuid) -> Result<Finish> {
        let path = of.path(&format!("uploads/{upload}/finish"));
        let request = Request {
            body: json_body(&json!({})),
            timeout: LARGE,
            ..request("POST", path)
        };
        read(&self.ask(request, &mut |_| true)?)
    }
    pub fn abort_upload(&self, of: Objects<'_>, upload: &Uuid) -> Result<()> {
        self.delete(&of.path(&format!("uploads/{upload}")))
    }
    /// Moves the project and every line it touches together, or nothing. One
    /// that already landed answers the same again. One that brings extensions
    /// to a team is refused with `SyncRefusal::PersonRequired`, once
    /// everything else about it is right: ask for
    /// [`crate::person::Action::ShareExtensions`] and send it again.
    pub fn push(&self, project: &Uuid, push: &Push, yes: Option<Proof>) -> Result<Refs> {
        self.move_lines(sync(project, "push"), json!(push), yes)
    }
    /// [`Cloud::push`] onto a branch that was made.
    pub fn push_branch(
        &self,
        project: &Uuid,
        branch: &Uuid,
        push: &Push,
        yes: Option<Proof>,
    ) -> Result<Refs> {
        self.move_lines(branch_of(project, branch, "/push"), json!(push), yes)
    }
    /// Every object of `want` and its history that `have` doesn't cover:
    /// commits, then trees, then files.
    pub fn list_objects(
        &self,
        of: Objects<'_>,
        want: &[Sha1],
        have: &[Sha1],
    ) -> Result<Vec<ListedObject>> {
        #[derive(Deserialize)]
        struct Listed {
            objects: Vec<ListedObject>,
        }
        let body = json!({ "want": want, "have": have });
        self.post::<Listed>(&of.path("objects/list"), body)
            .map(|r| r.objects)
    }
    /// Those objects in the order asked, as `History::import_line` and
    /// `ProjectHistory::receive` read them. At most `limit` bytes.
    pub fn fetch_objects(
        &self,
        of: Objects<'_>,
        objects: &[Sha1],
        limit: usize,
        watch: &mut dyn FnMut(Moved) -> bool,
    ) -> Result<Vec<u8>> {
        let request = Request {
            body: json_body(&json!({ "objects": objects })),
            limit,
            timeout: LARGE,
            ..request("POST", of.path("objects/fetch"))
        };
        Ok(self.ask(request, watch)?.body)
    }
    // ── Renders ─────────────────────────────────────────────────────────────

    /// The newest 200 this account may see.
    pub fn renders(&self, project: &Uuid) -> Result<Vec<RenderRequest>> {
        self.get::<Items<_>>(&sync(project, "renders")).map(|r| r.items)
    }
    /// Who can be asked, and what each would lack of the newest version on
    /// `branch`; `None`: Main.
    pub fn render_people(&self, project: &Uuid, branch: Option<&Uuid>) -> Result<RenderPeople> {
        self.get(&match branch {
            Some(branch) => branch_of(project, branch, "/renders/people"),
            None => sync(project, "renders/people"),
        })
    }
    /// The same `id` again answers with the request that is there.
    pub fn ask_render(&self, project: &Uuid, ask: &AskRender) -> Result<RenderRequest> {
        self.post(&sync(project, "renders"), json!(ask))
    }
    pub fn render(&self, project: &Uuid, id: &Uuid) -> Result<RenderDetail> {
        self.get(&sync(project, &format!("renders/{id}")))
    }
    /// `yes`: [`crate::person::Action::AcceptRender`]. `drive`: the files of
    /// this account's own that will appear, each one of
    /// [`RenderDetail::absent`].
    pub fn accept_render(
        &self,
        project: &Uuid,
        id: &Uuid,
        drive: &[Sha256],
        yes: Proof,
    ) -> Result<RenderRequest> {
        let path = sync(project, &format!("renders/{id}/accept"));
        self.json("POST", &path, json!({ "drive": drive }), Some(yes))
    }
    pub fn decline_render(&self, project: &Uuid, id: &Uuid) -> Result<RenderRequest> {
        self.post(&sync(project, &format!("renders/{id}/decline")), json!({}))
    }
    /// For whoever asked.
    pub fn cancel_render(&self, project: &Uuid, id: &Uuid) -> Result<RenderRequest> {
        self.post(&sync(project, &format!("renders/{id}/cancel")), json!({}))
    }
    /// `drawn`: thousandths, now and then while an accepted one is drawn.
    pub fn render_progress(&self, project: &Uuid, id: &Uuid, drawn: u32) -> Result<()> {
        let path = sync(project, &format!("renders/{id}/progress"));
        self.done("POST", &path, json!({ "drawn": drawn }), None)
    }
    /// `media`: the version's files that stood in the way.
    pub fn fail_render(
        &self,
        project: &Uuid,
        id: &Uuid,
        reason: RenderFailure,
        media: &[Sha256],
    ) -> Result<RenderRequest> {
        let body = json!({ "reason": reason, "media": media });
        self.post(&sync(project, &format!("renders/{id}/fail")), body)
    }
    /// Once `video` was sent as any file of the project's is.
    pub fn finish_render(&self, project: &Uuid, id: &Uuid, video: &Sha256) -> Result<RenderRequest> {
        self.post(&sync(project, &format!("renders/{id}/finish")), json!({ "sha256": video }))
    }

    /// Where to get each file, at most [`DOWNLOADS`].
    pub fn downloads(&self, project: &Uuid, media: &[Sha256]) -> Result<Vec<Download>> {
        #[derive(Deserialize)]
        struct Media {
            media: Vec<Download>,
        }
        self.post::<Media>(&sync(project, "downloads"), json!({ "media": media }))
            .map(|r| r.media)
    }
    /// `length` bytes at `offset` of the file a [`Download::Stored`] says is
    /// at `url`.
    pub fn download(
        &self,
        url: &str,
        offset: u64,
        length: u64,
        watch: &mut dyn FnMut(Moved) -> bool,
    ) -> Result<Vec<u8>> {
        // A path on the cloud's own origin, whatever the answer said.
        if !url.starts_with('/') || url.starts_with("//") || length == 0 {
            return Err(Error::Unexpected);
        }
        let request = Request {
            headers: vec![("Range", format!("bytes={offset}-{}", offset + length - 1))],
            signed_in: false,
            limit: length as usize,
            timeout: LARGE,
            ..request("GET", url.to_owned())
        };
        let reply = self.ask(request, watch)?;
        // The whole file is only the stretch asked for when it starts there.
        let whole = reply.status == 200 && offset == 0;
        match (reply.body.len() as u64).cmp(&length) {
            _ if reply.status != 206 && !whole => Err(Error::Unexpected),
            Ordering::Equal => Ok(reply.body),
            // The connection ended early.
            Ordering::Less => Err(Error::Offline),
            Ordering::Greater => Err(Error::Unexpected),
        }
    }

    // ── Who reads what ──────────────────────────────────────────────────────

    /// What this project's guests can't read yet.
    pub fn exposure(&self, project: &Uuid) -> Result<Exposure> {
        self.get(&sync(project, "exposure"))
    }
    /// Needs [`crate::person::Action::WidenGuestReading`] naming the same.
    pub fn expose(
        &self,
        project: &Uuid,
        guests: &[String],
        extensions: &[ExtensionTree],
        yes: Proof,
    ) -> Result<Refs> {
        let body = json!({ "guests": guests, "extensions": extensions });
        self.json("POST", &sync(project, "exposure"), body, Some(yes))
    }
    /// Needs [`crate::person::Action::AcceptGuestChange`].
    pub fn accept_change(
        &self,
        project: &Uuid,
        ExtensionTree { id, tree }: &ExtensionTree,
        guests: &[String],
        yes: Proof,
    ) -> Result<Refs> {
        let body = json!({ "id": id, "tree": tree, "guests": guests });
        self.json("POST", &sync(project, "accept"), body, Some(yes))
    }
    /// Needs [`crate::person::Action::StartHistoryAgain`].
    pub fn restart(&self, project: &Uuid, restart: &Restart, yes: Proof) -> Result<Refs> {
        self.move_lines(sync(project, "restart"), json!(restart), Some(yes))
    }

    // ── What a workspace pays for: an owner's, whose card it is ─────────────

    /// How much the workspace may store past its plan. Raising it needs
    /// [`crate::person::Action::RaiseStorageLimit`]; `limit_too_high` past
    /// [`ExtraStorage::most`].
    pub fn set_storage_limit(
        &self,
        workspace: &Uuid,
        bytes: u64,
        yes: Option<Proof>,
    ) -> Result<ExtraStorage> {
        self.billing(workspace, "storage", json!({ "limitBytes": bytes }), yes)
    }
    /// What moving to `plan` costs, and when it happens. `None` ends it.
    pub fn plan_quote(&self, workspace: &Uuid, plan: Option<&str>) -> Result<PlanQuote> {
        self.billing(workspace, "plan/quote", json!({ "plan": plan }), None)
    }
    /// Moves up now, for what `quote` said and the person signed
    /// ([`crate::person::Action::ChangePlan`]). Without a quote nothing is
    /// charged and the plan changes when its month ends.
    pub fn change_plan(
        &self,
        workspace: &Uuid,
        plan: Option<&str>,
        quote: Option<(&str, Proof)>,
    ) -> Result<PlanChange> {
        let mut body = json!({ "plan": plan });
        let yes = quote.map(|(quote, yes)| {
            body["quote"] = quote.into();
            yes
        });
        self.billing(workspace, "plan", body, yes)
    }
    /// The workspace's plan and what is on sale, as the billing routes say it.
    pub fn billing_now(&self, workspace: &Uuid) -> Result<Value> {
        let request = Request {
            headers: vec![paying(workspace)],
            ..request("GET", "/v2/billing".into())
        };
        read(&self.ask(request, &mut |_| true)?)
    }
    /// Where to pay for `plan`, or, with none, to change how it is paid.
    pub fn billing_page(&self, workspace: &Uuid, plan: Option<&str>) -> Result<String> {
        let (what, body) = match plan {
            Some(plan) => ("checkout", json!({ "plan": plan })),
            None => ("portal", json!({})),
        };
        self.billing::<PayPage>(workspace, what, body, None).map(|p| p.url)
    }
    /// Where to buy credits past the plan's.
    pub fn extra_usage_page(&self, workspace: &Uuid) -> Result<String> {
        self.billing::<PayPage>(workspace, "extra-usage/checkout", json!({}), None).map(|p| p.url)
    }
    fn billing<T: DeserializeOwned>(
        &self,
        workspace: &Uuid,
        what: &str,
        body: Value,
        yes: Option<Proof>,
    ) -> Result<T> {
        let mut headers = vec![paying(workspace)];
        headers.extend(yes.map(Proof::header));
        let request = Request {
            body: json_body(&body),
            headers,
            ..request("POST", format!("/v2/billing/{what}"))
        };
        read(&self.ask(request, &mut |_| true)?)
    }

    // ── What a workspace holds ──────────────────────────────────────────────

    pub fn storage(&self, workspace: &Uuid) -> Result<Storage> {
        self.get(&format!("/v2/workspaces/{workspace}/storage"))
    }
    /// Takes a finished project's footage out of the cloud, every file no
    /// other project stores: the edit and its history stay. An owner's.
    /// [`Cloud::restore_media`] puts it back until `freed_at`.
    pub fn finish_project(&self, project: &Uuid) -> Result<RemovedMedia> {
        self.post(&sync(project, "finish"), json!({}))
    }
    /// Files only old versions use, biggest first, for owners.
    pub fn old_media(&self, workspace: &Uuid) -> Result<Vec<OldMedia>> {
        #[derive(Deserialize)]
        struct Media {
            media: Vec<OldMedia>,
        }
        self.get::<Media>(&format!("/v2/workspaces/{workspace}/storage/old"))
            .map(|r| r.media)
    }
    pub fn remove_media(&self, workspace: &Uuid, media: &[Sha256]) -> Result<RemovedMedia> {
        let path = format!("/v2/workspaces/{workspace}/storage/remove");
        self.post(&path, json!({ "media": media }))
    }
    pub fn restore_media(&self, workspace: &Uuid, media: &[Sha256]) -> Result<Vec<Sha256>> {
        #[derive(Deserialize)]
        struct Restored {
            restored: Vec<Sha256>,
        }
        let path = format!("/v2/workspaces/{workspace}/storage/restore");
        self.post::<Restored>(&path, json!({ "media": media }))
            .map(|r| r.restored)
    }
    /// Stops a version for the whole workspace. An owner's.
    pub fn block(&self, workspace: &Uuid, version: &ExtensionTree) -> Result<()> {
        self.done("PUT", &blocked(workspace, version), json!({}), None)
    }
    /// Needs [`crate::person::Action::UnblockExtension`].
    pub fn unblock(&self, workspace: &Uuid, version: &ExtensionTree, yes: Proof) -> Result<()> {
        self.done("DELETE", &blocked(workspace, version), Value::Null, Some(yes))
    }

    // ── A workspace's Library ───────────────────────────────────────────────

    pub fn library(&self, workspace: &Uuid) -> Result<Library> {
        self.get(&library_of(workspace, ""))
    }
    pub fn library_history(
        &self,
        workspace: &Uuid,
        extension: &ExtensionCloudId,
        before: Option<Sha1>,
    ) -> Result<Page<LibraryVersion>> {
        self.get(&paged(library_of(workspace, &format!("/extensions/{extension}/history")), before))
    }
    /// Whom keeping `pair` together would reach, on both sides.
    pub fn link_readers(&self, pair: &Pair) -> Result<Reaches> {
        let of = format!("otherWorkspaceId={}&otherId={}", pair.other_workspace_id, pair.other_id);
        self.get(&library_of(&pair.workspace_id, &format!("/links/{}/readers?{of}", pair.id)))
    }
    /// Remembers that the two are kept together. A change goes to each side
    /// by a push of its own. Needs [`crate::person::Action::KeepTogether`]
    /// with the same `readers` ([`Reaches::shown`]).
    pub fn keep_together(&self, pair: &Pair, readers: &[String], yes: Proof) -> Result<Library> {
        let body = json!({ "otherWorkspaceId": pair.other_workspace_id, "otherId": pair.other_id, "readers": readers });
        self.json("PUT", &library_of(&pair.workspace_id, &format!("/links/{}", pair.id)), body, Some(yes))
    }
    /// Needs [`crate::person::Action::KeepSeparate`].
    pub fn keep_separate(&self, pair: &Pair, yes: Proof) -> Result<()> {
        self.done("DELETE", &library_of(&pair.workspace_id, &format!("/links/{}", pair.id)), Value::Null, Some(yes))
    }

    /// Sync is on again, on all the person's Macs. `readers`: whom a change
    /// reaches ([`Library::reaches`]); `changed` when they are others by now.
    /// Needs [`crate::person::Action::SyncLibrary`] once a Mac of theirs is
    /// approved.
    pub fn start_library(&self, workspace: &Uuid, readers: &[String], yes: Option<Proof>) -> Result<Library> {
        self.json("POST", &library_of(workspace, "/start"), json!({ "readers": readers }), yes)
    }
    /// Off, on all the person's Macs. What was synced stays. Needs
    /// [`crate::person::Action::StopLibrarySync`], as starting does.
    pub fn stop_library(&self, workspace: &Uuid, yes: Option<Proof>) -> Result<Library> {
        self.json("POST", &library_of(workspace, "/stop"), json!({}), yes)
    }
    /// One that already landed answers the same again.
    /// Extensions new to others in the workspace need
    /// [`crate::person::Action::ShareExtensions`].
    pub fn push_library(&self, workspace: &Uuid, push: &LibraryPush, yes: Option<Proof>) -> Result<Library> {
        self.move_lines(library_of(workspace, "/push"), json!(push), yes)
    }

    // ── Review links ────────────────────────────────────────────────────────

    /// The links of the project whose own id is `document`, newest first.
    pub fn reviews(&self, document: &str) -> Result<Vec<Review>> {
        self.get::<Items<_>>(&format!("/v2/reviews?documentId={}", encoded(document))).map(|r| r.items)
    }
    /// Every link of a workspace that this account may know of.
    pub fn workspace_reviews(&self, workspace: &Uuid) -> Result<Vec<ReviewRow>> {
        self.get::<Items<_>>(&format!("/v2/workspaces/{workspace}/reviews")).map(|r| r.items)
    }
    pub fn make_review(&self, workspace: &Uuid, new: &NewReview) -> Result<Review> {
        self.post(&format!("/v2/workspaces/{workspace}/reviews"), json!(new))
    }
    pub fn review(&self, id: &Uuid) -> Result<Review> {
        self.get(&review_of(id, ""))
    }
    pub fn change_review(&self, id: &Uuid, change: &ReviewChange) -> Result<Review> {
        self.json("PATCH", &review_of(id, ""), json!(change), None)
    }
    /// Its address and its notes are gone for good.
    pub fn end_review(&self, id: &Uuid) -> Result<()> {
        self.delete(&review_of(id, ""))
    }
    /// The video has its number from here on; its file follows, by
    /// [`Objects::Review`].
    pub fn send_video(&self, review: &Uuid, video: &NewVideo) -> Result<Review> {
        self.post(&review_of(review, "/videos"), json!(video))
    }
    pub fn set_poster(&self, review: &Uuid, video: &Uuid, jpeg: Vec<u8>) -> Result<()> {
        self.put_jpeg(video_of(review, video, "/poster"), jpeg)
    }
    pub fn set_strip(&self, review: &Uuid, video: &Uuid, jpeg: Vec<u8>) -> Result<()> {
        self.put_jpeg(video_of(review, video, "/strip"), jpeg)
    }
    /// The first picture of a video, which is there before the video is.
    pub fn poster(&self, review: &Uuid, video: &Uuid) -> Result<Vec<u8>> {
        self.plain("GET", &video_of(review, video, "/poster"), Value::Null, None).map(|r| r.body)
    }
    /// Its sheet of small frames.
    pub fn strip(&self, review: &Uuid, video: &Uuid) -> Result<Vec<u8>> {
        self.plain("GET", &video_of(review, video, "/strip"), Value::Null, None).map(|r| r.body)
    }
    /// Everything of it is up: the server looks at the file, and the page
    /// shows it.
    pub fn video_ready(&self, review: &Uuid, video: &Uuid, file: &Sha256, strip: Option<Strip>) -> Result<Review> {
        self.post(&video_of(review, video, "/ready"), json!({ "sha256": file, "strip": strip }))
    }
    pub fn withdraw_video(&self, review: &Uuid, video: &Uuid) -> Result<Review> {
        self.post(&video_of(review, video, "/withdraw"), json!({}))
    }
    /// Frees its storage. Its notes stay.
    pub fn remove_video(&self, review: &Uuid, video: &Uuid) -> Result<Review> {
        self.post(&video_of(review, video, "/remove"), json!({}))
    }
    pub fn video_file(&self, review: &Uuid, video: &Uuid) -> Result<FileLink> {
        self.get(&video_of(review, video, "/file"))
    }
    pub fn review_notes(&self, review: &Uuid) -> Result<Vec<ReviewNote>> {
        self.get::<Items<_>>(&review_of(review, "/notes")).map(|r| r.items)
    }
    /// `commit`: the version of the edit it was seen to in.
    pub fn see_to_note(&self, review: &Uuid, note: &Uuid, state: NoteState, commit: Option<&Sha1>) -> Result<ReviewNote> {
        self.post(&note_of(review, note, "/state"), json!({ "state": state, "commit": commit }))
    }
    pub fn delete_note(&self, review: &Uuid, note: &Uuid) -> Result<()> {
        self.delete(&note_of(review, note, ""))
    }
    /// The frame a note was written on.
    pub fn note_still(&self, review: &Uuid, note: &Uuid) -> Result<Vec<u8>> {
        self.plain("GET", &note_of(review, note, "/still"), Value::Null, None).map(|r| r.body)
    }
    pub fn set_note_still(&self, review: &Uuid, note: &Uuid, jpeg: Vec<u8>) -> Result<()> {
        self.put_jpeg(note_of(review, note, "/still"), jpeg)
    }
    fn put_jpeg(&self, path: String, bytes: Vec<u8>) -> Result<()> {
        let body = Body { kind: Some("image/jpeg".into()), bytes };
        self.ask(Request { body, timeout: LARGE, ..request("PUT", path) }, &mut |_| true).map(drop)
    }

    // ── Sending ─────────────────────────────────────────────────────────────

    /// A request that can move a line of a Library, signed by this Mac.
    fn move_lines<T: DeserializeOwned>(
        &self,
        path: String,
        body: Value,
        yes: Option<Proof>,
    ) -> Result<T> {
        let body = json_body(&body);
        let mac = self.mac.as_ref().and_then(|mac| mac.signs("POST", &path, &body.bytes));
        let request = Request {
            headers: yes.into_iter().map(Proof::header).chain(mac).collect(),
            body,
            timeout: LARGE,
            ..request("POST", path)
        };
        read(&self.ask(request, &mut |_| true)?)
    }
    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.json("GET", path, Value::Null, None)
    }
    fn post<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T> {
        self.json("POST", path, body, None)
    }
    fn delete(&self, path: &str) -> Result<()> {
        self.done("DELETE", path, Value::Null, None)
    }
    fn json<T: DeserializeOwned>(
        &self,
        method: &'static str,
        path: &str,
        body: Value,
        yes: Option<Proof>,
    ) -> Result<T> {
        read(&self.plain(method, path, body, yes)?)
    }
    /// A call whose answer says nothing but that it was done.
    fn done(
        &self,
        method: &'static str,
        path: &str,
        body: Value,
        yes: Option<Proof>,
    ) -> Result<()> {
        self.plain(method, path, body, yes).map(drop)
    }
    fn plain(
        &self,
        method: &'static str,
        path: &str,
        body: Value,
        yes: Option<Proof>,
    ) -> Result<Reply> {
        let request = Request {
            body: json_body(&body),
            headers: yes.into_iter().map(Proof::header).collect(),
            ..request(method, path.to_owned())
        };
        self.ask(request, &mut |_| true)
    }
    fn form<'a, T: DeserializeOwned>(
        &self,
        path: &str,
        kind: &str,
        parts: impl Iterator<Item = (String, &'a [u8])>,
        watch: &mut dyn FnMut(Moved) -> bool,
    ) -> Result<T> {
        let boundary = format!("powermove-{}", pm_project_history::new_project_id());
        let mut bytes = Vec::new();
        for (name, data) in parts {
            bytes.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{name}\"\r\nContent-Type: {kind}\r\n\r\n").as_bytes());
            bytes.extend_from_slice(data);
            bytes.extend_from_slice(b"\r\n");
        }
        bytes.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let request = Request {
            body: Body {
                kind: Some(format!("multipart/form-data; boundary={boundary}")),
                bytes,
            },
            timeout: LARGE,
            ..request("POST", path.to_owned())
        };
        read(&self.ask(request, watch)?)
    }
    fn ask(&self, request: Request, watch: &mut dyn FnMut(Moved) -> bool) -> Result<Reply> {
        let reply = self.transport.send(request, watch)?;
        match reply.status {
            200..=299 => Ok(reply),
            401 => Err(Error::SignedOut),
            _ => Err(Error::Refused(refusal(&reply))),
        }
    }
}
fn request(method: &'static str, path: String) -> Request {
    Request {
        method,
        path,
        body: Body::default(),
        headers: vec![],
        signed_in: true,
        limit: ANSWER,
        timeout: SMALL,
    }
}
fn json_body(body: &Value) -> Body {
    if body.is_null() {
        return Body::default();
    }
    Body {
        kind: Some("application/json".into()),
        bytes: body.to_string().into_bytes(),
    }
}
fn read<T: DeserializeOwned>(reply: &Reply) -> Result<T> {
    serde_json::from_slice(&reply.body).map_err(|e| {
        eprintln!("[cloud] an answer that can't be read: {e}");
        Error::Unexpected
    })
}
fn paying(workspace: &Uuid) -> (&'static str, String) {
    ("X-Powermove-Workspace", workspace.to_string())
}
fn sync(project: &Uuid, what: &str) -> String {
    format!("/v2/projects/{project}/{what}")
}
fn branch_of(project: &Uuid, branch: &Uuid, what: &str) -> String {
    sync(project, &format!("branches/{branch}{what}"))
}
fn library_of(workspace: &Uuid, what: &str) -> String {
    format!("/v2/workspaces/{workspace}/library{what}")
}
fn review_of(review: &Uuid, what: &str) -> String {
    format!("/v2/reviews/{review}{what}")
}
fn video_of(review: &Uuid, video: &Uuid, what: &str) -> String {
    review_of(review, &format!("/videos/{video}{what}"))
}
fn note_of(review: &Uuid, note: &Uuid, what: &str) -> String {
    review_of(review, &format!("/notes/{note}{what}"))
}
fn blocked(workspace: &Uuid, version: &ExtensionTree) -> String {
    format!("/v2/workspaces/{workspace}/blocked/{}/{}", version.id, version.tree)
}
fn paged(path: String, before: Option<Sha1>) -> String {
    match before {
        Some(before) => format!("{path}?before={before}"),
        None => path,
    }
}
/// `text` as one part of an address.
fn encoded(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
