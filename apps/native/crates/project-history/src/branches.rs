//! Branches: more than one newest version of a project, on this Mac and in the
//! cloud.
//!
//! Main is always there. Each other branch is a random id with a name that can
//! change: `refs/heads/<id>` is this Mac's newest version on it, and
//! `refs/remotes/cloud/<id>` the cloud's as last seen. One of them is the one
//! this Mac is on ([`ProjectHistory::branch`]): it is what `head`, `commit`,
//! `log`, a push and a pull are about. The sidecar says which, beside the file
//! its newest version was read from, so both change at once.
//!
//! `branches.json` keeps the names. A branch that was removed keeps its newest
//! version (`refs/local/removed/<id>`), so nothing made on it is ever lost.
use crate::{
    Error, Fault, ObjectId, ProjectHistory, Result, Version, fault, loads::LOADS, new_project_id, past::Past, storage,
    said::Said, undone::{MERGED as MERGE, PULLED, RESTORED},
    write_whole,
};
use pm_ext_history::repo::Repo;
use pm_model::Value;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet},
    sync::LazyLock,
};

/// The most a branch's or a version's name is, in UTF-16 units as the cloud
/// counts.
pub const LABEL: usize = 64;
const MAIN: &str = "main";

/// Which branch: `main`, or a lowercase UUID.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct BranchId(String);
impl Default for BranchId {
    fn default() -> Self {
        Self(MAIN.into())
    }
}
impl BranchId {
    /// `None` for what isn't one.
    pub fn new(id: &str) -> Option<Self> {
        let uuid = id.len() == 36
            && id.bytes().enumerate().all(|(n, b)| match n {
                8 | 13 | 18 | 23 => b == b'-',
                _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
            });
        (uuid || id == MAIN).then(|| Self(id.into()))
    }
    pub(crate) fn random() -> Self {
        let id = new_project_id();
        let hex = id.trim_start_matches("project-");
        // Version 4, as whoever reads one expects.
        let id = format!("{}-{}-4{}-a{}-{}", &hex[..8], &hex[8..12], &hex[13..16], &hex[17..20], &hex[20..]);
        Self(id)
    }
    pub fn is_main(&self) -> bool {
        self.0 == MAIN
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub(crate) fn here(&self) -> String {
        format!("refs/heads/{}", self.0)
    }
    pub(crate) fn cloud(&self) -> String {
        format!("refs/remotes/cloud/{}", self.0)
    }
    fn removed(&self) -> String {
        format!("refs/local/removed/{}", self.0)
    }
}
impl std::fmt::Display for BranchId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl<'de> Deserialize<'de> for BranchId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let id = String::deserialize(d)?;
        Self::new(&id).ok_or_else(|| serde::de::Error::custom("not a branch"))
    }
}

#[derive(Clone, Debug)]
pub struct Branch {
    pub id: BranchId,
    pub name: String,
    /// Who made it, as far as this Mac knows: Main is nobody's.
    pub made_by: Option<String>,
    /// The newest version there is here: this Mac's, or the cloud's where
    /// nobody has worked on the branch at this Mac.
    pub newest: Version,
    /// The cloud's, as last seen; `None`: nobody else has the branch.
    pub cloud: Option<ObjectId>,
    /// This Mac is on it.
    pub current: bool,
    /// It is, or was before.
    pub was_here: bool,
}

/// What the cloud said it has.
#[derive(Clone, Debug, Default)]
pub struct InCloud {
    /// What [`ProjectHistory::changes`] was before it was asked.
    pub since: u64,
    /// By id, name and newest version.
    pub branches: Vec<(BranchId, String, ObjectId)>,
    /// Who made each.
    pub makers: Vec<(BranchId, String)>,
    /// What people called versions.
    pub names: Vec<(ObjectId, String)>,
}
/// What a version is, beside what it says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Saved,
    /// It brought an earlier one back.
    Restored,
    Pulled,
    /// Another branch was merged into this one with it.
    Merged,
    /// Anything else that says something of its own.
    Other,
}
/// A version among all branches.
#[derive(Clone, Debug)]
pub struct Entry {
    pub version: Version,
    pub kind: Kind,
    /// First the one on its own branch, then what was pulled or merged.
    pub parents: Vec<ObjectId>,
    /// The branch it was made on, as far as this Mac can tell.
    pub branch: BranchId,
    /// The name somebody gave it.
    pub name: Option<String>,
    /// The cloud has it.
    pub sent: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Known {
    /// What each branch is called, removed ones too.
    branches: BTreeMap<String, String>,
    /// Who made those the cloud has.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    makers: BTreeMap<String, String>,
    /// What people called versions, by commit.
    versions: BTreeMap<String, Named>,
    /// The branches taken away with something of this Mac's on them that
    /// nobody else has.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    unsent: BTreeSet<String>,
    /// Those being taken away for everyone. One the cloud doesn't have any
    /// more goes from here too, whenever that is noticed.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    removing: BTreeSet<String>,
    /// How often any of this changed, or the cloud took something from here:
    /// what was read of it before that is out of date.
    changes: u64,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Named {
    /// `None`: its name was taken away here.
    name: Option<String>,
    /// The cloud doesn't say so yet.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unsent: bool,
}

/// `name` as a branch or a version can have it.
pub fn label(name: &str) -> Option<String> {
    let line = name.split_whitespace().collect::<Vec<_>>().join(" ");
    // Cut first: half of an emoji ends in what shows nothing.
    let line = shown().replace_all(cut(&line, LABEL), "$keep").trim().to_owned();
    Some(line).filter(|line| !line.is_empty())
}
/// The start of `name`, `most` UTF-16 units of it.
pub fn cut(name: &str, most: usize) -> &str {
    let mut units = 0;
    let end = name.char_indices().find(|(_, c)| {
        units += c.len_utf16();
        units > most
    });
    &name[..end.map_or(name.len(), |(at, _)| at)]
}
/// Finds the characters that end a line, turn it around or show nothing, and
/// as `keep` those that belong where they are: in scripts that join letters
/// with them, in emoji made of several, in an old form of an ideograph and in
/// flags. The cloud refuses a name with others (`typedName` in the wire).
fn shown() -> &'static Regex {
    static SHOWN: LazyLock<Regex> = LazyLock::new(|| {
        let scripts = |names: &[&str]| names.iter().map(|name| format!(r"\p{{scx={name}}}")).collect::<String>();
        let joined = scripts(&[
            "Arabic", "Syriac", "Nko", "Mongolian", "Devanagari", "Bengali", "Gurmukhi", "Gujarati", "Oriya", "Tamil",
            "Telugu", "Kannada", "Malayalam", "Sinhala", "Khmer", "Myanmar",
        ]);
        let spaceless = scripts(&["Khmer", "Myanmar", "Thai", "Lao"]);
        let part = r"\p{Extended_Pictographic}[\x{fe0f}\p{Emoji_Modifier}]?";
        let keep = [
            format!(r"[{joined}][\x{{200c}}\x{{200d}}]"),
            format!(r"[{spaceless}]\x{{200b}}"),
            r"\p{sc=Mongolian}[\x{180b}-\x{180d}\x{180f}]".into(),
            format!(r"{part}(?:\x{{200d}}{part})+"),
            r"\x{1f3f4}[\x{e0030}-\x{e0039}\x{e0061}-\x{e007a}]{3,6}\x{e007f}".into(),
            r"\p{Emoji}[\x{fe0e}\x{fe0f}]".into(),
            r"\p{Ideographic}[\x{fe00}-\x{fe02}\x{e0100}-\x{e01ef}]".into(),
        ];
        let hidden = r"[\p{Cc}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}\x{2800}\x{fff9}-\x{fffb}]";
        Regex::new(&format!("(?P<keep>{})|{hidden}", keep.join("|"))).expect("a pattern")
    });
    &SHOWN
}

impl ProjectHistory {
    /// The branch this Mac is on.
    pub fn branch(&self) -> Result<BranchId> {
        Ok(self.sidecar()?.branch)
    }
    /// Its two refs: this Mac's newest version, and the cloud's.
    pub(crate) fn main(&self) -> Result<String> {
        Ok(self.branch()?.here())
    }
    pub(crate) fn cloud(&self) -> Result<String> {
        Ok(self.branch()?.cloud())
    }
    fn known(&self) -> Result<Known> {
        match std::fs::read(self.dir().join("branches.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(storage),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Known::default()),
            Err(e) => Err(e.into()),
        }
    }
    fn change_known<T>(&self, change: impl FnOnce(&mut Known) -> T) -> Result<T> {
        let mut known = self.known()?;
        let before = known.clone();
        let done = change(&mut known);
        if known != before {
            known.changes = before.changes + 1;
            let bytes = serde_json::to_vec_pretty(&known).map_err(storage)?;
            write_whole(&self.dir().join("branches.json"), &bytes)?;
        }
        Ok(done)
    }
    /// Main, then the others, the one last worked on first. Only Main in a
    /// project without branches; none before its first version.
    pub fn branches(&self) -> Result<Vec<Branch>> {
        let Some(repo) = self.repo()? else {
            return Ok(vec![]);
        };
        let (known, sidecar) = (self.known()?, self.sidecar()?);
        let mut out = vec![];
        for id in std::iter::once(MAIN).chain(known.branches.keys().map(String::as_str)) {
            let Some(id) = BranchId::new(id) else { continue };
            let (here, cloud) = (repo.named(&id.here())?, repo.named(&id.cloud())?);
            let Some(newest) = here.or(cloud) else { continue };
            out.push(Branch {
                name: known.branches.get(id.as_str()).cloned().unwrap_or_else(|| "Main".into()),
                // One the cloud never had was made here.
                made_by: known.makers.get(id.as_str()).or(sidecar.me.as_ref()).filter(|_| !id.is_main()).cloned(),
                newest: repo.version(newest)?,
                current: id == sidecar.branch,
                was_here: here.is_some(),
                cloud,
                id,
            });
        }
        out.sort_by_key(|branch| (!branch.id.is_main(), std::cmp::Reverse(branch.newest.time)));
        Ok(out)
    }
    /// This Mac's newest version on `branch`, or the cloud's.
    pub fn newest_on(&self, branch: &BranchId) -> Result<Option<ObjectId>> {
        let Some(repo) = self.repo()? else {
            return Ok(None);
        };
        Ok(match repo.named(&branch.here())? {
            Some(here) => Some(here),
            None => repo.named(&branch.cloud())?,
        })
    }
    /// The newest version this Mac had on every branch it was on, removed ones
    /// too, and the cloud's that is counted from there.
    pub fn made_here(&self) -> Result<Vec<(ObjectId, Option<ObjectId>)>> {
        let Some(repo) = self.repo()? else {
            return Ok(vec![]);
        };
        let (known, main) = (self.known()?, repo.named(&BranchId::default().cloud())?);
        let mut out = vec![];
        for id in std::iter::once(MAIN).chain(known.branches.keys().map(String::as_str)) {
            let Some(id) = BranchId::new(id) else { continue };
            let sent = repo.named(&id.cloud())?.or(main);
            for name in [id.here(), id.removed()] {
                out.extend(repo.named(&name)?.map(|newest| (newest, sent)));
            }
        }
        Ok(out)
    }
    /// Makes a branch at `from`, a version kept here, with what that one said
    /// of its pulls. This Mac stays where it is. Another branch of that name,
    /// whatever its case, makes this one `Name 2`.
    pub fn make_branch(&self, name: &str, from: ObjectId) -> Result<BranchId> {
        let _held = self.lock()?;
        let repo = self.existing()?;
        repo.version(from)?;
        let id = BranchId::random();
        // It is there last, with all that is known of it.
        self.starts_as(&id, &self.said_in(&repo, from)?)?;
        self.change_known(|known| {
            let name = free(known, &repo, name, &id);
            known.branches.insert(id.to_string(), name);
        })?;
        repo.point(&id.here(), from, None)?;
        Ok(id)
    }
    /// What `branch`'s project says in `member` of the versions it holds.
    /// `project`: the open one.
    pub(crate) fn said_on(&self, branch: &BranchId, project: &Value, member: &str) -> Result<Option<String>> {
        let said = if self.branch()? == *branch { self.says(project)? } else { self.said_last(branch)? };
        Ok(said.of(member).cloned())
    }
    /// What `branch`'s newest version said.
    pub(crate) fn said_last(&self, branch: &BranchId) -> Result<Said> {
        match self.newest_on(branch)? {
            Some(newest) => self.said_in(&self.existing()?, newest),
            None => Ok(Said::default()),
        }
    }
    /// Has `project`, `branch`'s newest version, say what it said then.
    pub fn come_back(&self, branch: &BranchId, project: &mut Value) -> Result<()> {
        let said = self.said_last(branch)?;
        let members = project.as_object_mut().ok_or_else(|| storage("no project"))?;
        for member in [PULLED, MERGE, RESTORED, LOADS] {
            match said.of(member) {
                Some(said) => members.insert(member, said.as_str().into()),
                None => members.remove(member),
            };
        }
        Ok(())
    }
    pub fn rename_branch(&self, id: &BranchId, name: &str) -> Result<()> {
        let _held = self.lock()?;
        let repo = self.existing()?;
        if id.is_main() || self.newest_on(id)?.is_none() {
            return Err(Error::NoBranch);
        }
        self.change_known(|known| {
            let name = free(known, &repo, name, id);
            known.branches.insert(id.to_string(), name);
        })
    }
    /// Takes a branch off this Mac. What was made on it stays, and
    /// [`ProjectHistory::entries`] still shows it. Never Main, nor the one
    /// this Mac is on.
    pub fn remove_branch(&self, id: &BranchId) -> Result<()> {
        let _held = self.lock()?;
        let repo = self.existing()?;
        if id.is_main() || *id == self.branch()? || self.pull_waiting() {
            return Err(Error::OnBranch);
        }
        self.take_away(&repo, id)
    }
    /// Notes that a branch is about to be taken away for everyone, or that it
    /// wasn't: a quit in between leaves none of it undone.
    pub fn note_removing(&self, id: &BranchId, removing: bool) -> Result<()> {
        let _held = self.lock()?;
        self.change_known(|known| match removing {
            true => _ = known.removing.insert(id.to_string()),
            false => _ = known.removing.remove(id.as_str()),
        })
    }
    /// Has a branch be one that was taken away, whose newest version is this
    /// Mac's where it has something nobody else does. Done again, it goes on
    /// from wherever it was cut short.
    fn take_away(&self, repo: &Repo, id: &BranchId) -> Result<()> {
        let (here, cloud, kept) = (repo.named(&id.here())?, repo.named(&id.cloud())?, repo.named(&id.removed())?);
        let own = match (here, cloud) {
            (Some(here), Some(cloud)) => !repo.contains(cloud, here)?,
            (here, _) => here.is_some(),
        };
        if let Some(newest) = if own { here } else { cloud } {
            let past = Past::of(repo)?;
            // What was taken away before may have more in it, or something else.
            let has_all = match kept {
                Some(kept) => past.holds(kept, newest)?,
                None => false,
            };
            if own {
                self.change_known(|known| known.unsent.insert(id.to_string()))?;
            }
            if !has_all {
                if let Some(kept) = kept
                    && !past.holds(newest, kept)?
                {
                    self.keep_apart(repo, id, kept)?;
                }
                if !own {
                    self.change_known(|known| known.unsent.remove(id.as_str()))?;
                }
                repo.point(&id.removed(), newest, kept)?;
            }
        }
        fault(Fault::BeforeRefs);
        // What others have goes first: this Mac's never seems to be only that.
        if let Some(cloud) = cloud {
            repo.unname(&id.cloud(), cloud)?;
        }
        fault(Fault::BetweenRefs);
        if let Some(here) = here {
            repo.unname(&id.here(), here)?;
        }
        self.change_known(|known| drop(known.removing.remove(id.as_str())))?;
        self.took()
    }
    /// Keeps `newest`, what this Mac had of `id` when it was taken away once,
    /// as a branch of its own that was.
    fn keep_apart(&self, repo: &Repo, id: &BranchId, newest: ObjectId) -> Result<()> {
        let apart = BranchId::random();
        self.change_known(|known| {
            let name = known.branches.get(id.as_str()).cloned().unwrap_or_default();
            known.branches.insert(apart.to_string(), name);
            known.unsent.insert(apart.to_string());
        })?;
        Ok(repo.point(&apart.removed(), newest, None)?)
    }
    /// The branches taken off this Mac, with the newest version each had.
    pub fn removed_branches(&self) -> Result<Vec<(BranchId, String, Version)>> {
        let Some(repo) = self.repo()? else {
            return Ok(vec![]);
        };
        let mut out = vec![];
        for (id, name) in self.known()?.branches {
            if let Some(id) = BranchId::new(&id)
                && self.newest_on(&id)?.is_none()
                && let Some(newest) = repo.named(&id.removed())?
            {
                out.push((id, name, repo.version(newest)?));
            }
        }
        Ok(out)
    }
    /// Puts one of them back, as it was.
    pub fn restore_branch(&self, id: &BranchId) -> Result<()> {
        let _held = self.lock()?;
        let repo = self.existing()?;
        if repo.named(&id.removed())?.is_none() {
            return Err(Error::NoBranch);
        }
        if self.newest_on(id)?.is_none() {
            self.change_known(|known| {
                let name = known.branches.get(id.as_str()).cloned().unwrap_or_default();
                let name = free(known, &repo, &name, id);
                known.branches.insert(id.to_string(), name);
            })?;
        }
        self.bring_back(&repo, id)
    }
    /// Gives a branch that is there again what this Mac had of it when it was
    /// taken away and nobody else has.
    fn bring_back(&self, repo: &Repo, id: &BranchId) -> Result<()> {
        let Some(kept) = repo.named(&id.removed())? else {
            return Ok(());
        };
        let (here, cloud) = (repo.named(&id.here())?, repo.named(&id.cloud())?);
        let mut there = false;
        for tip in [here, cloud].into_iter().flatten() {
            there |= repo.contains(tip, kept)?;
        }
        if !there {
            // The history was started again without it, or neither has all of
            // the other: both are kept.
            if here.is_some() || cloud.is_some() && !self.known()?.unsent.contains(id.as_str()) {
                return Ok(());
            }
            repo.point(&id.here(), kept, None)?;
        }
        repo.unname(&id.removed(), kept)?;
        self.change_known(|known| drop(known.unsent.remove(id.as_str())))?;
        self.took()
    }
    /// To ask before the cloud is ([`InCloud::since`]).
    pub fn changes(&self) -> Result<u64> {
        Ok(self.known()?.changes)
    }
    /// What the cloud has moved, as far as this Mac knows.
    pub(crate) fn took(&self) -> Result<()> {
        self.change_known(|known| known.changes += 1)
    }
    /// Notes what the cloud has, the versions being here already. False when
    /// something changed since it was asked: it is to be asked again. The
    /// branch this Mac is on moves with a push or a pull, unless this Mac's
    /// has all of it, or what came goes on from it and is the same project:
    /// there is nothing in that to pull. A branch the cloud doesn't have any more, with nothing
    /// of this Mac's on it, goes; one with work of this Mac's stays, as a
    /// branch nobody else has. What was named here and not sent stays.
    pub fn note_cloud(&self, says: &InCloud) -> Result<bool> {
        let _held = self.lock()?;
        if self.changes()? != says.since {
            return Ok(false);
        }
        self.note_cloud_branches(&says.branches)?;
        self.change_known(|known| {
            known.makers.extend(says.makers.iter().map(|(id, who)| (id.to_string(), who.clone())));
            known.versions.retain(|_, named| named.unsent);
            for (id, name) in &says.names {
                let named = Named { name: Some(name.clone()), unsent: false };
                known.versions.entry(id.to_string()).or_insert(named);
            }
        })?;
        Ok(true)
    }
    fn note_cloud_branches(&self, there: &[(BranchId, String, ObjectId)]) -> Result<()> {
        let repo = self.existing()?;
        let current = self.branch()?;
        for (id, _, newest) in there {
            let before = repo.named(&id.cloud())?;
            if *id == current {
                let Some(here) = repo.named(&id.here())?.filter(|_| before != Some(*newest)) else { continue };
                let same = here != *newest
                    && !self.pull_waiting()
                    && repo.version(here)?.tree == repo.version(*newest)?.tree
                    && repo.contains(*newest, here)?;
                if same {
                    repo.point(&id.here(), *newest, Some(here))?;
                }
                // The answer to a push that got there never came.
                if same || repo.contains(here, *newest)? {
                    self.move_cloud(&repo, *newest)?;
                }
                continue;
            }
            if before != Some(*newest) {
                repo.point(&id.cloud(), *newest, before)?;
                self.took()?;
            }
            self.bring_back(&repo, id)?;
        }
        self.change_known(|known| {
            for (id, name, _) in there.iter().filter(|(id, ..)| !id.is_main()) {
                known.branches.insert(id.to_string(), name.clone());
                known.removing.remove(id.as_str());
            }
        })?;
        let known = self.known()?;
        for id in known.branches.keys().filter_map(|id| BranchId::new(id)) {
            if there.iter().any(|(there, ..)| *there == id) {
                continue;
            }
            let (here, cloud) = (repo.named(&id.here())?, repo.named(&id.cloud())?);
            let own = match (here, cloud) {
                (Some(here), Some(cloud)) => !repo.contains(cloud, here)?,
                (here, _) => here.is_some(),
            };
            if id != current && (known.removing.contains(id.as_str()) || cloud.is_some() && !own) {
                self.take_away(&repo, &id)?;
            } else if let Some(cloud) = cloud {
                repo.unname(&id.cloud(), cloud)?;
                self.took()?;
            }
        }
        Ok(())
    }

    /// Names a version, or takes its name away.
    pub fn name_version(&self, id: ObjectId, name: Option<&str>) -> Result<()> {
        self.version(id)?;
        let _held = self.lock()?;
        let named = Named { name: name.and_then(label), unsent: true };
        self.change_known(|known| known.versions.insert(id.to_string(), named))?;
        Ok(())
    }
    /// What people called versions.
    pub fn names(&self) -> Result<BTreeMap<ObjectId, String>> {
        let named = self.known()?.versions.into_iter();
        Ok(named.filter_map(|(id, named)| Some((ObjectId::from_hex(id.as_bytes()).ok()?, named.name?))).collect())
    }
    /// The names given or taken away here that the cloud doesn't have yet, of
    /// versions it has.
    pub fn unsent_names(&self) -> Result<Vec<(ObjectId, Option<String>)>> {
        let mut out = vec![];
        for (id, named) in self.known()?.versions.into_iter().filter(|(_, named)| named.unsent) {
            if let Ok(id) = ObjectId::from_hex(id.as_bytes())
                && self.cloud_has(id)?
            {
                out.push((id, named.name));
            }
        }
        Ok(out)
    }
    /// The versions the cloud has, on any branch.
    pub fn in_cloud(&self) -> Result<HashSet<ObjectId>> {
        let mut sent = HashSet::new();
        let Some(repo) = self.repo()? else {
            return Ok(sent);
        };
        let mut next: Vec<_> = self.branches()?.into_iter().filter_map(|branch| branch.cloud).collect();
        while let Some(id) = next.pop() {
            if sent.insert(id) {
                next.extend(repo.parents(id)?);
            }
        }
        Ok(sent)
    }
    /// Whether the cloud has version `id`, on any branch.
    pub fn cloud_has(&self, id: ObjectId) -> Result<bool> {
        let repo = self.existing()?;
        for branch in self.branches()? {
            if let Some(cloud) = branch.cloud
                && repo.contains(cloud, id)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// The cloud has this name now.
    pub fn sent_name(&self, id: ObjectId, name: Option<&str>) -> Result<()> {
        let _held = self.lock()?;
        self.change_known(|known| {
            if let Some(named) = known.versions.get_mut(&id.to_string())
                && named.name.as_deref() == name
            {
                named.unsent = false;
            }
        })
    }

    /// The newest `limit` versions of every branch, removed ones too, newest
    /// first and each before what it was made from.
    pub fn entries(&self, limit: usize) -> Result<Vec<Entry>> {
        let Some(repo) = self.repo()? else {
            return Ok(vec![]);
        };
        let known = self.known()?;
        let ids: Vec<BranchId> = std::iter::once(MAIN)
            .chain(known.branches.keys().map(String::as_str))
            .filter_map(BranchId::new)
            .collect();
        let tips = |name: fn(&BranchId) -> String| -> Result<Vec<Option<ObjectId>>> {
            ids.iter().map(|id| Ok(repo.named(&name(id))?)).collect()
        };
        let (here, cloud, gone) = (tips(BranchId::here)?, tips(BranchId::cloud)?, tips(BranchId::removed)?);
        let sent = self.in_cloud()?;
        // A version is on the branch whose first parents lead to it, Main
        // before the others.
        let mut on: HashMap<ObjectId, usize> = HashMap::new();
        for (rank, tip) in [&here, &cloud, &gone].iter().flat_map(|tips| tips.iter().enumerate()) {
            let mut next = *tip;
            while let Some(id) = next.filter(|id| !on.contains_key(id)) {
                on.insert(id, rank);
                next = repo.parents(id)?.first().copied();
            }
        }
        // Everything the tips lead to, and what each was made from.
        let past = Past::of(&repo)?;
        let mut made: HashMap<ObjectId, (Version, Vec<ObjectId>)> = HashMap::new();
        let mut after: HashMap<ObjectId, usize> = HashMap::new();
        let mut next: Vec<ObjectId> = [here, cloud, gone].into_iter().flatten().flatten().collect();
        while let Some(id) = next.pop() {
            if made.contains_key(&id) {
                continue;
            }
            let parents = past.before(id)?;
            for parent in &parents {
                *after.entry(*parent).or_default() += 1;
            }
            next.extend(&parents);
            made.insert(id, (repo.version(id)?, parents));
        }
        // Never one before what was made from it, whatever the clocks of two
        // Macs say.
        let tips = made.iter().filter(|(id, _)| !after.contains_key(*id));
        let mut heap: BinaryHeap<_> = tips.map(|(id, (version, _))| (version.time, *id)).collect();
        let mut out: Vec<Entry> = vec![];
        while let Some((time, id)) = heap.pop().filter(|_| out.len() < limit) {
            let (version, parents) = made.remove(&id).expect("each comes up once");
            let rank = on.get(&id).copied().unwrap_or_default();
            for parent in &parents {
                on.entry(*parent).or_insert(rank);
                let left = after.get_mut(parent).expect("it was made from it");
                *left -= 1;
                if *left == 0 {
                    heap.push((made[parent].0.time.min(time), *parent));
                }
            }
            out.push(Entry {
                kind: kind(&version, &parents),
                branch: ids[rank].clone(),
                name: known.versions.get(&id.to_string()).and_then(|named| named.name.clone()),
                sent: sent.contains(&id),
                parents,
                version,
            });
        }
        Ok(out)
    }
    /// The version `id`'s history starts with.
    pub fn first(&self, id: ObjectId) -> Result<ObjectId> {
        let repo = self.existing()?;
        Ok(repo.log(Some(id), usize::MAX)?.last().map_or(id, |version| version.id))
    }
    /// Whether anything but the branch this Mac is on holds on to `id`, or to
    /// what was made from it.
    pub(crate) fn named_elsewhere(&self, repo: &Repo, id: ObjectId) -> Result<bool> {
        let (known, current) = (self.known()?, self.branch()?);
        if known.versions.contains_key(&id.to_string()) {
            return Ok(true);
        }
        let past = Past::of(repo)?;
        let mut held: Vec<_> = past.stands_for.values().copied().collect();
        held.extend(repo.names_under(crate::sent::SENT)?.into_iter().map(|(_, id)| id));
        let others = std::iter::once(MAIN).chain(known.branches.keys().map(String::as_str)).filter_map(BranchId::new);
        for other in others.filter(|other| *other != current) {
            for name in [other.here(), other.cloud(), other.removed()] {
                held.extend(repo.named(&name)?);
            }
        }
        Ok(past.all(held)?.contains(&id))
    }
}
/// The message of the version that merges a branch starts with this.
pub const MERGED: &str = "Merged ";
fn kind(version: &Version, parents: &[ObjectId]) -> Kind {
    let said = version.message.trim();
    if said == crate::SAVED || said == crate::SAVED_OUTSIDE {
        Kind::Saved
    } else if said.starts_with(pm_kernel::project_files::RESTORE) {
        Kind::Restored
    } else if said.starts_with(MERGED) {
        Kind::Merged
    } else if said.starts_with("Pulled") || parents.len() > 1 {
        Kind::Pulled
    } else {
        Kind::Other
    }
}
/// `name`, or `name 2`, whichever no other branch has.
fn free(known: &Known, repo: &Repo, name: &str, id: &BranchId) -> String {
    let name = label(name).unwrap_or_else(|| "Branch".into());
    let there = |id: &str| {
        BranchId::new(id).is_some_and(|id| {
            [id.here(), id.cloud()].iter().any(|name| repo.named(name).ok().flatten().is_some())
        })
    };
    let others = known.branches.iter().filter(|(other, _)| *other != id.as_str() && there(other));
    let mut taken: BTreeSet<String> = others.map(|(_, name)| name.to_lowercase()).collect();
    taken.insert(MAIN.into());
    if !taken.contains(&name.to_lowercase()) {
        return name;
    }
    let short = cut(&name, LABEL - 5);
    (2..).map(|n| format!("{short} {n}")).find(|name| !taken.contains(&name.to_lowercase())).expect("one is free")
}
