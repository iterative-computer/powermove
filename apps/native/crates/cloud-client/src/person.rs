//! The yes only a person can give. An agent can hold the account's sign-in,
//! so what lets someone in, shares code or spends money also needs a
//! signature the cloud asks for by name (`wire/person.ts`), from a key in
//! this Mac's Secure Enclave that signs only after Touch ID or the Mac's
//! password. Linux keeps the key in the desktop's keyring and asks through
//! polkit (`person/linux.rs` says what that is worth).
//!
//! The key is a [`Key`]: the real one is [`Enclave`] or `Kept`, and everything
//! that isn't a shipped app uses `Pretend`, so no test asks a person anything.
use crate::{
    Cloud, Error,
    wire::{
        ExtensionCloudId, Sha1, Uuid,
        people::{CodeApproves, Mac, MacState, WorkspaceRole},
        sync::{BranchAt, ExposedExtension, ExtensionTree, LineMove, NewToTeam},
    },
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, sync::Arc};

#[cfg(target_os = "macos")]
mod enclave;
#[cfg(target_os = "macos")]
pub use enclave::Enclave;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{Kept, Polkit};
#[cfg(debug_assertions)]
mod pretend;
#[cfg(debug_assertions)]
pub use pretend::Pretend;

/// Why a key didn't sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoKey {
    /// The person said no, or didn't pass.
    Refused,
    /// This Mac can't keep one.
    Unavailable,
    /// The one kept here is from another Mac, or damaged. It is gone now:
    /// asking again makes a new one, which has to be approved.
    Gone,
    /// Linux: no keyring is running to keep one in.
    NoKeyring,
    /// Linux: the keyring is locked, and stayed so.
    Locked,
    /// Linux: the system doesn't know Powermove's questions, or has no polkit.
    NotInstalled,
    /// Linux: nothing in this session can ask the person.
    NoAgent,
    /// Linux: the system says yes without asking anyone.
    NobodyAsked,
}
/// One account's key on this Mac.
pub trait Key: Send + Sync {
    /// Its public half as an uncompressed point, made the first time. Asks
    /// the person nothing.
    fn public(&self) -> Result<[u8; 65], NoKey>;
    /// Whether there is one yet.
    fn exists(&self) -> bool;
    /// Asks for Touch ID or the Mac's password, saying `reason` ("Powermove
    /// is trying to `reason`"), and signs the SHA-256 of `message` with ECDSA:
    /// `r` and `s`. Blocks until the person answers.
    fn sign(&self, message: &[u8], reason: &str) -> Result<[u8; 64], NoKey>;
}

/// Where no key is kept yet: whatever needs a person's yes is refused.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub struct Absent;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
impl Key for Absent {
    fn public(&self) -> Result<[u8; 65], NoKey> {
        Err(NoKey::Unavailable)
    }
    fn exists(&self) -> bool {
        false
    }
    fn sign(&self, _: &[u8], _: &str) -> Result<[u8; 64], NoKey> {
        Err(NoKey::Unavailable)
    }
}

/// One account's two keys on this Mac, let in together: whoever approves the
/// Mac compares one [`Keys::fingerprint`] of both.
#[derive(Clone)]
pub struct Keys {
    /// Asks the person each time.
    pub person: Arc<dyn Key>,
    /// Asks nobody, so that sync goes on by itself: it says which Mac moved
    /// something in a Library, never that a person agreed.
    pub sync: Arc<dyn Key>,
}
impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Keys")
    }
}
impl Keys {
    /// What names this Mac to a person; `None` before it has both. Asks
    /// nothing.
    pub fn fingerprint(&self) -> Result<Option<String>, NoKey> {
        if !self.person.exists() || !self.sync.exists() {
            return Ok(None);
        }
        Ok(Some(fingerprint(&self.person.public()?, &self.sync.public()?)))
    }
}

/// What is being agreed to. Each names exactly what the cloud checks it for,
/// so a yes covers what was shown and nothing newer.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    InviteToWorkspace {
        workspace: Uuid,
        /// As the call has it.
        to: String,
        role: WorkspaceRole,
        /// Those the person will read, as shown (`WorkspaceDetail::extensions`).
        extensions: Vec<ExtensionCloudId>,
    },
    InviteToProject {
        project: Uuid,
        to: String,
        /// Those the person will read, as shown (`Exposure::open`).
        extensions: Vec<ExtensionCloudId>,
    },
    AcceptInvite {
        invite: Uuid,
    },
    MakeOwner {
        workspace: Uuid,
        user: String,
    },
    ApproveMac {
        key: Uuid,
        fingerprint: String,
    },
    RemoveMac {
        key: Uuid,
        fingerprint: String,
    },
    AcceptGuestChange {
        project: Uuid,
        version: ExtensionTree,
        /// The readers of the project's `Exposure`, as shown.
        guests: Vec<String>,
    },
    WidenGuestReading {
        project: Uuid,
        guests: Vec<String>,
        extensions: Vec<ExtensionTree>,
    },
    UnblockExtension {
        workspace: Uuid,
        version: ExtensionTree,
    },
    /// Brings extensions to a workspace, whose members can then read them.
    ShareExtensions {
        workspace: Uuid,
        /// Those the push was refused for (`SyncRefusal::PersonRequired`).
        extensions: Vec<NewToTeam>,
    },
    /// An extension where it is at home and its copy in another workspace
    /// change together from then on.
    KeepTogether {
        pair: Pair,
        /// Whom a change then reaches, as shown (`wire::library::Reaches`).
        readers: Vec<String>,
    },
    KeepSeparate {
        pair: Pair,
    },
    /// Turns sync of a workspace's Library on again, on all the person's Macs.
    SyncLibrary {
        workspace: Uuid,
        /// Whom a change to the Library reaches, as shown.
        readers: Vec<String>,
    },
    StopLibrarySync {
        workspace: Uuid,
    },
    /// Storing up to `bytes` past the plan, for up to `cents` a month before
    /// tax.
    RaiseStorageLimit {
        workspace: Uuid,
        bytes: u64,
        cents: u64,
    },
    /// Moving up to `plan` now, for exactly `cents`, tax included.
    ChangePlan {
        workspace: Uuid,
        plan: String,
        cents: u64,
    },
    /// Has this Mac render a version of a project for someone.
    AcceptRender {
        project: Uuid,
        render: Uuid,
        commit: Sha1,
        /// The files of the person's own that will be in it, as shown.
        drive: Vec<crate::wire::Sha256>,
    },
    StartHistoryAgain {
        project: Uuid,
        /// The newest version of the old history.
        from: Sha1,
        /// The first version of the new history.
        to: Sha1,
        /// The same for each extension's line that starts again.
        lines: Vec<LineMove>,
        /// The branches that end with the old one, as they were shown.
        branches: Vec<BranchAt>,
    },
}
/// Two copies of an extension: `id` where it is at home, and `other_id`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pair {
    pub workspace_id: Uuid,
    pub id: ExtensionCloudId,
    pub other_workspace_id: Uuid,
    pub other_id: ExtensionCloudId,
}
impl From<&crate::wire::library::LibraryLink> for Pair {
    fn from(link: &crate::wire::library::LibraryLink) -> Self {
        Self {
            workspace_id: link.workspace_id.clone(),
            id: link.id.clone(),
            other_workspace_id: link.other.workspace_id.clone(),
            other_id: link.other.id.clone(),
        }
    }
}
impl Action {
    fn name(&self) -> &'static str {
        match self {
            Self::InviteToWorkspace { .. } | Self::InviteToProject { .. } => "invite",
            Self::AcceptInvite { .. } => "accept_invite",
            Self::MakeOwner { .. } => "make_owner",
            Self::ApproveMac { .. } => "approve_mac",
            Self::RemoveMac { .. } => "remove_mac",
            Self::AcceptGuestChange { .. } => "accept_guest_change",
            Self::WidenGuestReading { .. } => "widen_guest_reading",
            Self::UnblockExtension { .. } => "unblock_extension",
            Self::ShareExtensions { .. } => "share_extension",
            Self::KeepTogether { .. } => "keep_together",
            Self::KeepSeparate { .. } => "keep_separate",
            Self::SyncLibrary { .. } => "sync_library",
            Self::StopLibrarySync { .. } => "stop_library_sync",
            Self::RaiseStorageLimit { .. } => "raise_storage_limit",
            Self::ChangePlan { .. } => "change_plan",
            Self::AcceptRender { .. } => "accept_render_request",
            Self::StartHistoryAgain { .. } => "start_history_again",
        }
    }
    fn subject(&self) -> Value {
        match self {
            Self::InviteToWorkspace { workspace, to, role, extensions } => {
                json!({ "workspaceId": workspace, "to": invited(to), "role": role, "extensions": extensions })
            }
            Self::InviteToProject {
                project,
                to,
                extensions,
            } => json!({ "projectId": project, "to": invited(to), "extensions": extensions }),
            Self::AcceptInvite { invite } => json!({ "inviteId": invite }),
            Self::MakeOwner { workspace, user } => {
                json!({ "workspaceId": workspace, "userId": user })
            }
            Self::ApproveMac { key, fingerprint } | Self::RemoveMac { key, fingerprint } => {
                json!({ "keyId": key, "fingerprint": fingerprint })
            }
            Self::AcceptGuestChange {
                project,
                version: ExtensionTree { id, tree },
                guests,
            } => json!({ "projectId": project, "id": id, "tree": tree, "guests": guests }),
            Self::WidenGuestReading {
                project,
                guests,
                extensions,
            } => {
                let extensions: Vec<String> = (extensions.iter())
                    .map(|version| format!("{} {}", version.id, version.tree))
                    .collect();
                json!({ "projectId": project, "guests": guests, "extensions": extensions })
            }
            Self::UnblockExtension { workspace, version } => {
                json!({ "workspaceId": workspace, "id": version.id, "tree": version.tree })
            }
            Self::ShareExtensions {
                workspace,
                extensions,
            } => {
                let extensions: Vec<String> = extensions.iter().map(|x| x.to_string()).collect();
                json!({ "workspaceId": workspace, "extensions": extensions })
            }
            Self::KeepTogether { pair, readers } => {
                let mut subject = json!(pair);
                subject["readers"] = json!(readers);
                subject
            }
            Self::KeepSeparate { pair } => json!(pair),
            Self::SyncLibrary { workspace, readers } => json!({ "workspaceId": workspace, "readers": readers }),
            Self::StopLibrarySync { workspace } => json!({ "workspaceId": workspace }),
            Self::RaiseStorageLimit {
                workspace,
                bytes,
                cents,
            } => json!({ "workspaceId": workspace, "bytes": bytes.to_string(), "cents": cents.to_string() }),
            Self::ChangePlan {
                workspace,
                plan,
                cents,
            } => json!({ "workspaceId": workspace, "plan": plan, "cents": cents.to_string() }),
            Self::AcceptRender {
                project,
                render,
                commit,
                drive,
            } => {
                let drive: BTreeSet<&str> = drive.iter().map(|x| x.as_str()).collect();
                let drive = drive.into_iter().collect::<Vec<_>>().join("\n");
                let drive: String =
                    Sha256::digest(drive).iter().map(|b| format!("{b:02x}")).collect();
                json!({ "projectId": project, "renderId": render, "commit": commit, "drive": drive })
            }
            Self::StartHistoryAgain {
                project,
                from,
                to,
                lines,
                branches,
            } => {
                // Every line that starts again has a newest commit.
                let line = |x: &LineMove| Some(format!("{} {} {}", x.id, x.from?, x.to));
                let lines: Vec<String> = lines.iter().filter_map(line).collect();
                let mut subject = json!({ "projectId": project, "from": from, "to": to, "extensions": lines });
                if !branches.is_empty() {
                    let branch = |x: &BranchAt| format!("{} {}", x.id, x.commit);
                    subject["branches"] = json!(branches.iter().map(branch).collect::<Vec<_>>());
                }
                subject
            }
        }
    }
}
/// An address or @handle as the cloud reads it.
fn invited(to: &str) -> String {
    to.trim().to_lowercase()
}
impl From<&ExposedExtension> for ExtensionTree {
    fn from(shown: &ExposedExtension) -> Self {
        Self {
            id: shown.id.clone(),
            tree: shown.tree,
        }
    }
}
impl ExtensionTree {
    pub fn new(id: &ExtensionCloudId, tree: Sha1) -> Self {
        Self {
            id: id.clone(),
            tree,
        }
    }
}

/// A person's signed yes to one action, good for one request in the next
/// five minutes. Only [`Person::yes`] makes one.
pub struct Proof(String);
impl std::fmt::Debug for Proof {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Proof")
    }
}
impl Proof {
    pub(crate) fn header(self) -> (&'static str, String) {
        ("X-Powermove-Person", self.0)
    }
}

/// Why there is no yes.
#[derive(Clone, Debug, PartialEq)]
pub enum NoYes {
    Key(NoKey),
    /// This Mac can't approve things for the account yet. `mac` is what the
    /// cloud knows of it (`None`: nothing, [`Person::add`] it), `code` what
    /// an emailed code would do.
    NotApproved {
        mac: Option<Mac>,
        code: CodeApproves,
    },
    /// The cloud asked to have something else signed than what was shown.
    Different,
    Cloud(Error),
}
impl From<Error> for NoYes {
    fn from(error: Error) -> Self {
        Self::Cloud(error)
    }
}
impl From<NoKey> for NoYes {
    fn from(why: NoKey) -> Self {
        Self::Key(why)
    }
}
impl std::fmt::Display for NoYes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const THIS: &str = if cfg!(target_os = "macos") { "This Mac" } else { "This computer" };
        f.write_str(match self {
            Self::Key(NoKey::Refused) => "Nothing was approved.",
            Self::Key(NoKey::Unavailable) if cfg!(not(any(target_os = "macos", target_os = "linux"))) => {
                "This needs your approval, and Powermove can’t ask for that on this computer yet. Do it on a Mac."
            }
            Self::Key(NoKey::Unavailable) => return write!(f, "{THIS} can’t approve things for your account."),
            Self::Key(NoKey::Gone) => return write!(f, "{THIS} has to be approved again."),
            #[cfg(target_os = "linux")]
            Self::Key(NoKey::NoKeyring) => return crate::keyring::Closed::Missing.fmt(f),
            #[cfg(target_os = "linux")]
            Self::Key(NoKey::Locked) => return crate::keyring::Closed::Locked.fmt(f),
            #[cfg(not(target_os = "linux"))]
            Self::Key(NoKey::NoKeyring | NoKey::Locked) => "Nothing was approved.",
            Self::Key(NoKey::NotInstalled) => {
                "This needs your password, and this system doesn’t know Powermove’s question for it. Run install-desktop from Powermove’s folder again."
            }
            Self::Key(NoKey::NoAgent) => "This needs your password, and nothing on this desktop can ask for it.",
            Self::Key(NoKey::NobodyAsked) => {
                "This needs your password, and this system is set up to approve without asking. Nothing was approved."
            }
            Self::NotApproved { .. } => return write!(f, "{THIS} can’t approve things for your account yet."),
            Self::Different => "The cloud asked for something else than what you saw. Nothing was approved.",
            Self::Cloud(error) => return error.fmt(f),
        })
    }
}
impl std::error::Error for NoYes {}

/// The account's person at this Mac.
#[derive(Clone, Copy)]
pub struct Person<'a> {
    pub cloud: &'a Cloud,
    /// The account's id.
    pub account: &'a str,
    pub keys: &'a Keys,
}
impl Person<'_> {
    /// What the cloud knows of this Mac.
    pub fn mac(&self) -> Result<(Option<Mac>, CodeApproves), NoYes> {
        let macs = self.cloud.macs()?;
        let mine = self.keys.fingerprint()?;
        let mac = macs.items.into_iter().find(|mac| mine.as_ref() == Some(&mac.fingerprint));
        Ok((mac, macs.code_approves))
    }
    /// Has the cloud know of this Mac, called `name`. It can't approve
    /// anything until an approved Mac or an emailed code lets it.
    pub fn add(&self, name: &str) -> Result<Mac, NoYes> {
        Ok(self.cloud.add_mac(name, &self.keys.person.public()?, &self.keys.sync.public()?)?)
    }
    /// Asks the person to agree to `action`. `reason` goes on with "Powermove
    /// is trying to …".
    pub fn yes(&self, action: &Action, reason: &str) -> Result<Proof, NoYes> {
        let mac = match self.mac()? {
            (Some(mac), _) if mac.state == MacState::Approved => mac,
            (mac, code) => return Err(NoYes::NotApproved { mac, code }),
        };
        let subject = action.subject();
        let asked = self.cloud.challenge(action.name(), &subject)?;
        let message = message(&asked.id, self.account, action.name(), &subject);
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        if asked.message != message || !asked.id.bytes().all(plain) {
            return Err(NoYes::Different);
        }
        let signature = self.keys.person.sign(message.as_bytes(), reason)?;
        Ok(Proof(format!("{}.{}.{}", mac.id, asked.id, base64url(&signature))))
    }
}

/// What is signed, as the cloud writes it: the subject's keys in order, its
/// lists as sets.
fn message(id: &str, account: &str, action: &str, subject: &Value) -> String {
    let order = |a: &str, b: &str| a.encode_utf16().cmp(b.encode_utf16());
    let mut members: Vec<_> = subject.as_object().into_iter().flatten().collect();
    members.sort_by(|(a, _), (b, _)| order(a, b));
    let sorted: Vec<String> = (members.into_iter())
        .map(|(key, value)| {
            let mut value = value.clone();
            if let Some(items) = value.as_array_mut() {
                items.sort_by(|a, b| order(a.as_str().unwrap_or(""), b.as_str().unwrap_or("")));
                items.dedup();
            }
            // One member at a time: a map of this crate's JSON has an order
            // of its own.
            let one = Value::Object(Map::from_iter([(key.clone(), value)])).to_string();
            one[1..one.len() - 1].to_owned()
        })
        .collect();
    let subject = format!("{{{}}}", sorted.join(","));
    ["powermove-person", "1", id, account, action, &subject].join("\n")
}
/// What a person compares on two Macs, of the public halves of its keys.
pub fn fingerprint(person: &[u8; 65], sync: &[u8; 65]) -> String {
    Sha256::digest([&person[..], &sync[..]].concat())[..6].iter().map(|b| format!("{b:02x}")).collect()
}
pub(crate) fn base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subject_is_written_as_the_cloud_writes_it() {
        let action = Action::WidenGuestReading {
            project: Uuid::new("0b7d9ad2-58a5-4b9c-8f1a-0123456789ab").unwrap(),
            guests: vec!["b".into(), "a".into(), "b".into()],
            extensions: vec![ExtensionTree {
                id: ExtensionCloudId::new("ext_0b7d9ad2-58a5-4b9c-8f1a-0123456789ab").unwrap(),
                tree: serde_json::from_str("\"4b825dc642cb6eb9a060e54bf8d69288fbee4904\"").unwrap(),
            }],
        };
        assert_eq!(
            message("id", "me", action.name(), &action.subject()),
            "powermove-person\n1\nid\nme\nwiden_guest_reading\n{\"extensions\":[\"ext_0b7d9ad2-58a5-4b9c-8f1a-0123456789ab 4b825dc642cb6eb9a060e54bf8d69288fbee4904\"],\"guests\":[\"a\",\"b\"],\"projectId\":\"0b7d9ad2-58a5-4b9c-8f1a-0123456789ab\"}"
        );
    }

    /// Knows one approved Mac, and asks `lie` instead of what it was asked.
    struct Server {
        public: [[u8; 65]; 2],
        lie: Option<&'static str>,
    }
    impl crate::Transport for Server {
        fn send(
            &self,
            request: crate::Request,
            _: &mut dyn FnMut(crate::Moved) -> bool,
        ) -> Result<crate::Reply, crate::Failed> {
            let answer = if request.path == "/v2/person/keys" {
                json!({ "codeApproves": "now", "items": [{
                    "id": MAC, "name": "Mac", "fingerprint": fingerprint(&self.public[0], &self.public[1]),
                    "state": "approved", "createdAt": "2026-01-01T00:00:00.000Z",
                    "usableAt": null, "lastUsedAt": null, "recovered": false,
                }] })
            } else {
                let asked: Value = serde_json::from_slice(&request.body.bytes).unwrap();
                let action = self.lie.unwrap_or(asked["action"].as_str().unwrap());
                let subject = &asked["subject"];
                json!({
                    "id": "asked", "message": message("asked", "me", action, subject),
                    "expiresAt": "2026-01-01T00:05:00.000Z",
                })
            };
            Ok(crate::Reply {
                status: 200,
                retry_after: None,
                body: answer.to_string().into(),
            })
        }
    }
    const MAC: &str = "0b7d9ad2-58a5-4b9c-8f1a-0123456789ab";

    /// `pretend.rs` doesn't compile without debug assertions, and what people
    /// get is built without them.
    #[test]
    fn a_shipped_app_has_no_pretend_key() {
        let manifest = include_str!("../../../Cargo.toml");
        let profiles = || manifest.split("\n[").filter(|one| one.starts_with("profile."));
        let named = |name: &str| profiles().any(|one| one.starts_with(&format!("profile.{name}]")));
        assert!(named("dist") && !named("release"), "what the app is shipped with has changed");
        let shipped = profiles().filter(|one| ["profile.dist", "profile.release"].iter().any(|p| one.starts_with(p)));
        for one in shipped {
            assert!(!one.contains("debug-assertions"), "{one}");
        }
        assert!(include_str!("person/pretend.rs").contains("#[cfg(not(debug_assertions))]\ncompile_error!"));
    }

    /// Linux asks by the name of an action its system knows, always for the
    /// password, and never where the person isn't at the computer.
    #[test]
    fn every_action_has_its_question_on_linux() {
        let source = include_str!("person.rs");
        let names = source.split("fn name(&self)").nth(1).unwrap().split("fn subject(").next().unwrap();
        let mut names: Vec<_> = names.split('"').skip(1).step_by(2).map(|x| x.replace('_', "-")).collect();
        let policy = include_str!("../../../packaging/linux/com.zellzoi.powermove.policy");
        let id = "<action id=\"com.zellzoi.powermove.";
        let mut asked: Vec<_> = policy.split(id).skip(1).map(|x| x.split('"').next().unwrap().to_owned()).collect();
        (names.sort(), asked.sort());
        assert_eq!(names, asked);
        for (tag, answer) in [("any", "no"), ("inactive", "no"), ("active", "auth_self")] {
            let said = policy.matches(&format!("<allow_{tag}>{answer}</allow_{tag}>")).count();
            assert_eq!((said, policy.matches(&format!("<allow_{tag}>")).count()), (names.len(), names.len()));
        }
    }

    #[test]
    fn a_yes_signs_what_was_shown_and_nothing_else() {
        use std::sync::atomic::Ordering;
        let (key, sync) = (Arc::new(Pretend::default()), Arc::new(Pretend::default()));
        let public = [key.public().unwrap(), sync.public().unwrap()];
        let keys = Keys { person: key.clone(), sync };
        let action = Action::AcceptInvite { invite: Uuid::new(MAC).unwrap() };
        let ask = |lie| {
            let cloud = Cloud::new(std::sync::Arc::new(Server { public, lie }));
            let person = Person { cloud: &cloud, account: "me", keys: &keys };
            person.yes(&action, "accept the invite")
        };
        let (name, proof) = ask(None).unwrap().header();
        assert_eq!(name, "X-Powermove-Person");
        let signature = proof.strip_prefix(&format!("{MAC}.asked.")).unwrap();
        let signed = message("asked", "me", "accept_invite", &action.subject());
        ring::signature::UnparsedPublicKey::new(
            &ring::signature::ECDSA_P256_SHA256_FIXED,
            public[0],
        )
        .verify(signed.as_bytes(), &URL_SAFE_NO_PAD.decode(signature).unwrap())
        .unwrap();
        // The person isn't even asked to sign something they weren't shown.
        assert_eq!(ask(Some("make_owner")).unwrap_err(), NoYes::Different);
        assert_eq!(key.asked.load(Ordering::Relaxed), 1);
        key.refuses.store(true, Ordering::Relaxed);
        assert_eq!(ask(None).unwrap_err(), NoYes::Key(NoKey::Refused));
    }
}
