//! What only a person can decide about a push or a pull, with what to show
//! them. Both stop at a question before anything changed here or in the
//! cloud, and start over with the answer; what was sent or fetched is there
//! already then.
//!
//! An answer belongs to exactly what was shown ([`Asked::id`]): a version, a
//! list of guests or a clash that changed meanwhile is asked about again.
use crate::wire::{
    ExtensionCloudId, ExtensionId, Sha1, Sha256,
    library::Reaches,
    sync::{Exposure, Guests, Reader},
};
use pm_ext_history::{Clash, ObjectId};
use pm_kernel::project_merge::Conflict;
use pm_model::json::to_canonical_string;
use pm_project_history::{BranchId, undone::TakenOut};
use pm_text::project_fonts;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::Digest as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

/// An extension of the project, at one version.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Extension {
    pub cloud_id: ExtensionCloudId,
    pub id: ExtensionId,
    pub tree: Sha1,
}
/// An extension of this Mac's Library on its way into another workspace's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Joining {
    pub extension: Extension,
    /// Whether to offer Keep Together ([`Answers::together`]): it is at home
    /// in a workspace, and isn't kept together with another copy.
    pub can_keep_together: bool,
    /// It is at home in that workspace and goes there as itself: no copy.
    pub itself: bool,
}
/// Something that looks like a password or a key.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Secret {
    /// The extension, or `None` for the project's own data.
    pub extension: Option<ExtensionId>,
    /// The file in it, or the layer's.
    pub file: String,
    pub line: u32,
    /// `publish_tree`'s name for it.
    pub kind: &'static str,
    /// It is in the newest version too, so sending only that doesn't help.
    pub latest: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct OldFile {
    pub sha256: Sha256,
    pub name: String,
    pub size: u64,
}

/// A file on this Mac that the project names and nobody put in it here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FromHere {
    /// What the project calls it.
    pub name: String,
    /// Where it is; `None` among the app's own. A sequence's first frame.
    pub path: Option<PathBuf>,
    pub size: u64,
    /// A font, which the project only has the name of.
    pub font: bool,
    /// How the project names it.
    pub names: String,
}

#[derive(Clone, Debug)]
pub enum Question {
    /// Nothing of these leaves this Mac before the person says so:
    /// [`Reply::Yes`], or [`Reply::Withhold`] to share the project without
    /// them, which is remembered.
    FromHere(Vec<FromHere>),
    /// Nothing is sent while the newest version holds one. If only older
    /// versions do, [`Reply::LatestOnly`] leaves those here.
    Secrets(Vec<Secret>),
    /// Files only older versions use, which would be sent with them:
    /// [`Reply::Yes`] or [`Reply::LatestOnly`].
    OldFiles(Vec<OldFile>),
    /// The workspace takes only small copies, and there is none of these:
    /// they stay on this Mac, and the others see them missing.
    /// [`Reply::Yes`].
    NoSmallCopy(Vec<OldFile>),
    /// Data this version of the app doesn't know and won't send: the others
    /// won't have it. [`Reply::Yes`].
    StaysHere(Vec<String>),
    /// Extensions the project uses that aren't on this Mac and that nobody
    /// sent: it goes without them, and draws without them everywhere.
    /// [`Reply::Yes`].
    Lacks(Vec<String>),
    /// The person brought back an earlier version, and this work of others
    /// isn't in it: they lose it too. [`Reply::Yes`].
    TakesOut(TakenOut),
    /// The same of a merge, which takes that out of `into`. [`Reply::Yes`].
    MergeTakesOut {
        branch: String,
        into: String,
        out: TakenOut,
    },
    /// The branch had pulls that were undone, and merging it brings what came
    /// with them along. [`Reply::Yes`].
    Undone {
        branch: String,
        into: String,
        changes: usize,
        by: Vec<String>,
    },
    /// The workspace's members will be able to read and use these.
    /// [`Reply::Yes`], which the person signs, gives the workspace a copy of
    /// its own.
    Joins {
        workspace: String,
        extensions: Vec<Joining>,
    },
    /// Whom a change to either copy then reaches, for an extension kept
    /// together with its copy in this workspace. [`Reply::Yes`], signed.
    KeepTogether {
        extension: String,
        reaches: Reaches,
    },
    /// The library has another extension of this name: [`Reply::Theirs`]
    /// uses it, [`Reply::Merge`] merges this one into it.
    Exists {
        extension: Extension,
        existing: ExtensionCloudId,
    },
    /// Guests would be able to read these for the first time.
    /// [`Reply::Yes`] needs the person's signature; [`Reply::Withhold`]
    /// sends now and leaves the guests on what they have.
    GuestsRead(Vec<Exposure>),
    /// A guest's change would become everyone's: its members read it first.
    /// Settled apart from the push (`Shared::add_guest_change`).
    GuestChange {
        extension: Extension,
        by: Guests,
        guests: Vec<Reader>,
        /// They brought it: the library has none to go back to.
        brought: bool,
    },
    /// Both sides changed the same thing. [`Answers::project`],
    /// [`Answers::extensions`] and [`Answers::fonts`] settle them.
    Conflicts(Conflicts),
}
#[derive(Clone, Debug, Default)]
pub struct Conflicts {
    pub project: Vec<Conflict>,
    pub extensions: Vec<(Extension, Vec<Clash>)>,
    pub fonts: Vec<project_fonts::Clash>,
    /// The versions the project's own are between.
    pub sides: Option<Sides>,
}
/// What a merge brings together. All are on this Mac, to be looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sides {
    /// The last version both had.
    pub base: Option<ObjectId>,
    pub ours: ObjectId,
    pub theirs: ObjectId,
}
impl Conflicts {
    pub fn is_empty(&self) -> bool {
        self.project.is_empty() && self.extensions.is_empty() && self.fonts.is_empty()
    }
}
#[derive(Clone, Debug)]
pub struct Asked {
    pub id: String,
    pub question: Question,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Yes,
    LatestOnly,
    Withhold,
    Theirs,
    Merge,
}
/// Which side a font both changed is taken from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Ours,
    Theirs,
}
#[derive(Clone, Debug, Default)]
pub struct Answers {
    /// The branch they are about, for whoever asks again with them
    /// (`Shared::on`): the one the project was on when it was first asked.
    pub on: Option<BranchId>,
    /// By [`Asked::id`].
    pub replies: BTreeMap<String, Reply>,
    /// Of those a yes to [`Question::Joins`] is for, the extensions to keep
    /// together with the one they came from; the others are kept separate.
    pub together: BTreeSet<ExtensionId>,
    /// By the conflict's own id.
    pub project: BTreeMap<String, pm_kernel::project_merge::Choice>,
    /// By the clash's own id, for all extensions.
    pub extensions: pm_ext_history::Choices,
    /// By [`font_clash`].
    pub fonts: BTreeMap<String, Side>,
    /// The review links this account made of the project before it was shared
    /// go along with it.
    pub reviews: bool,
}

impl Question {
    /// Everything it shows, for the agents' tools too. Names and values in it
    /// are other people's words.
    pub fn show(&self) -> Value {
        match self {
            Self::FromHere(files) => json!({ "kind": "fromHere", "files": files }),
            Self::Secrets(found) => json!({ "kind": "secrets", "found": found }),
            Self::OldFiles(files) => json!({ "kind": "oldFiles", "files": files }),
            Self::NoSmallCopy(files) => json!({ "kind": "noSmallCopy", "files": files }),
            Self::StaysHere(fields) => json!({ "kind": "staysHere", "fields": fields }),
            Self::Lacks(extensions) => json!({ "kind": "extensionsNotOnThisMac", "extensions": extensions }),
            Self::TakesOut(out) => {
                json!({ "kind": "takesOut", "restore": out.restore, "names": out.names, "others": out.others, "by": out.by })
            }
            Self::MergeTakesOut { branch, into, out } => json!({
                "kind": "mergeTakesOut", "branch": branch, "into": into,
                "restore": out.restore, "names": out.names, "others": out.others, "by": out.by,
            }),
            Self::Undone { branch, into, changes, by } => {
                json!({ "kind": "undone", "branch": branch, "into": into, "changes": changes, "by": by })
            }
            Self::Joins {
                workspace,
                extensions,
            } => {
                // The team's copy has another cloud id, and is the same answer.
                let shown = |x: &Joining| json!({ "id": x.extension.id, "tree": x.extension.tree, "canKeepTogether": x.can_keep_together, "itself": x.itself });
                let shown: BTreeSet<_> = extensions.iter().map(|x| shown(x).to_string()).collect();
                let shown: Vec<Value> =
                    shown.iter().map(|x| serde_json::from_str(x).unwrap()).collect();
                json!({ "kind": "joins", "workspace": workspace, "extensions": shown })
            }
            Self::KeepTogether { extension, reaches } => {
                let everyone: Vec<Value> = (reaches.people.iter())
                    .map(|x| json!({ "name": x.name, "people": people(&x.people) }))
                    .collect();
                let readers: Vec<Value> = (reaches.readers.iter())
                    .map(|x| json!({ "projectId": x.project_id, "name": x.name, "guests": people(&x.guests) }))
                    .collect();
                json!({ "kind": "keepTogether", "extension": extension, "workspaces": everyone, "projects": readers })
            }
            Self::Exists {
                extension,
                existing,
            } => json!({ "kind": "exists", "extension": extension, "existing": existing }),
            Self::GuestsRead(exposures) => {
                let exposures: Vec<Value> = (exposures.iter())
                    .map(|e| {
                        let extensions: Vec<Value> = (e.extensions.iter())
                            .map(|x| json!({ "cloudId": x.id, "id": x.extension_id, "tree": x.tree }))
                            .collect();
                        json!({ "projectId": e.project_id, "name": e.name, "guests": people(&e.guests), "extensions": extensions })
                    })
                    .collect();
                json!({ "kind": "guestsRead", "projects": exposures })
            }
            Self::GuestChange {
                extension,
                by,
                guests,
                brought,
            } => json!({
                "kind": "guestChange",
                "brought": brought,
                "extension": extension,
                "by": by.named().iter().map(|by| by.user.as_ref().map(|who| &who.name)).collect::<Vec<_>>(),
                "guests": people(guests),
            }),
            Self::Conflicts(conflicts) => conflicts.show(),
        }
    }
    pub fn ask(self) -> Asked {
        let shown = self.show().to_string();
        let id = sha2::Sha256::digest(shown).iter().map(|b| format!("{b:02x}")).collect();
        Asked { id, question: self }
    }
}
fn people(people: &[Reader]) -> Value {
    let people: BTreeSet<_> = people.iter().map(|x| (&x.id, &x.name, x.invited)).collect();
    let show = |(id, name, invited)| json!({ "id": id, "name": name, "invited": invited });
    people.into_iter().map(show).collect()
}
impl Conflicts {
    fn show(&self) -> Value {
        let plain = |v: &Option<pm_model::Value>| -> Value {
            let text = v.as_ref().map(to_canonical_string);
            text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
        };
        let project: Vec<Value> = (self.project.iter())
            .map(|c| {
                json!({
                    "id": c.id, "kind": format!("{:?}", c.kind), "file": c.file,
                    "composition": c.composition, "object": c.object, "property": c.property,
                    "base": plain(&c.base), "ours": plain(&c.ours), "theirs": plain(&c.theirs),
                    "chosen": match &c.chosen {
                        Some(pm_kernel::project_merge::Choice::Ours) => json!("ours"),
                        Some(pm_kernel::project_merge::Choice::Theirs) => json!("theirs"),
                        _ => Value::Null,
                    },
                })
            })
            .collect();
        let extensions: Vec<Value> = (self.extensions.iter())
            .map(|(extension, clashes)| {
                let clashes: Vec<Value> =
                    clashes.iter().map(|c| json!({ "id": c.id, "file": c.path })).collect();
                json!({ "extension": extension, "files": clashes })
            })
            .collect();
        let fonts: Vec<Value> = (self.fonts.iter())
            .map(|c| json!({ "id": font_clash(c), "family": c.family, "style": c.style }))
            .collect();
        json!({ "kind": "conflicts", "project": project, "extensions": extensions, "fonts": fonts })
    }
}
/// What names a font both sides changed: the style and both files.
pub fn font_clash(clash: &project_fonts::Clash) -> String {
    let shown = json!([clash.family, clash.style, clash.ours, clash.theirs]).to_string();
    sha2::Sha256::digest(shown)[..8].iter().map(|b| format!("{b:02x}")).collect()
}
impl Answers {
    /// The reply to `question`, or the question to ask.
    pub fn reply(&self, question: Question) -> Result<Reply, Asked> {
        let asked = question.ask();
        self.replies.get(&asked.id).copied().ok_or(asked)
    }
}
