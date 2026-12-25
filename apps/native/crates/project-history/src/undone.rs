//! Undoing a pull means it isn't pulled. A pull is one undo step of the open
//! project, and the history can't tell its undoing from the person deleting
//! what others made. So the project itself says which pull it holds
//! ([`PULLED`]), changed by the pull's own step: undoing, redoing, saving and
//! a crash leave it true. [`ProjectHistory::undone`] compares it with the
//! pulls there were.
//!
//! Undoing the merge of a branch means it isn't merged. That is for everyone
//! who has the branch to know, so the first version without it says which
//! merge was undone ([`ProjectHistory::steps`]); [`MERGED_IN`] is how the
//! project tells.
//!
//! "Restore This Version" isn't an undo: the person asked for the old one,
//! and [`RESTORED`] says so. [`ProjectHistory::taken_out`] then names what of
//! the others' work that takes out.
use crate::{Author, BranchId, ObjectId, ProjectHistory, Result, past::Past, pull::{Pull, id}, said::Said, storage, write_whole};
use pm_ext_history::repo::{Beside, Repo};
use pm_model::{NodeKind, Value};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The project's member for the version its last pull put in place. It stays
/// on this Mac.
pub const PULLED: &str = "pulled";
/// The project's member for the last branch that was merged into it here, by
/// the version that did. It stays on this Mac.
pub const MERGED_IN: &str = "merged";
/// The project's member for the version it was last brought back to, while it
/// is shared. It stays on this Mac.
pub const RESTORED: &str = "restored";

/// A pull that changed the open project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PastPull {
    /// This Mac's newest version before it.
    #[serde(with = "id")]
    pub from: ObjectId,
    /// The version it put in place: what [`PULLED`] says while it holds.
    #[serde(with = "id")]
    pub to: ObjectId,
    #[serde(flatten)]
    pub brought: Brought,
    /// The branch it was on: each has pulls of its own.
    #[serde(default, skip_serializing_if = "BranchId::is_main")]
    branch: BranchId,
    /// It was given up halfway: whether the project ever had it isn't known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    aside: bool,
}
/// Somebody, as the cloud named them when their work came in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Maker {
    pub id: String,
    pub name: String,
    /// Their picture, in the cloud's own words.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub avatar: serde_json::Value,
}
/// What a pull brings, and what the project held before it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brought {
    /// What [`PULLED`] said before.
    #[serde(with = "id::option", default)]
    pub before: Option<ObjectId>,
    /// None when nobody else made them: a branch was merged here.
    pub changes: usize,
    /// Who made them, the newest first.
    pub by: Vec<Maker>,
}

/// Work of others that a restored version took out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TakenOut {
    /// The restore, for telling it from another of the same version.
    pub restore: String,
    /// What it was, by name.
    pub names: Vec<String>,
    /// How many more have no name.
    pub others: usize,
    pub by: Vec<String>,
}

/// What `project` says its last pull was.
pub fn pulled(project: &Value) -> Option<ObjectId> {
    version(project, PULLED)
}
/// The same of the last merge made here.
pub fn merged_in(project: &Value) -> Option<ObjectId> {
    version(project, MERGED_IN)
}
fn version(project: &Value, member: &str) -> Option<ObjectId> {
    ObjectId::from_hex(project.get(member)?.as_str()?.as_bytes()).ok()
}
/// The same of an open project.
pub fn pulled_in(project: &pm_kernel::Snapshot) -> Option<ObjectId> {
    said_in(project, PULLED)
}
/// [`merged_in`] of an open project.
pub fn merged_into(project: &pm_kernel::Snapshot) -> Option<ObjectId> {
    said_in(project, MERGED_IN)
}
fn said_in(project: &pm_kernel::Snapshot, member: &str) -> Option<ObjectId> {
    let NodeKind::String(says) = project.root()?.get(member)?.kind() else {
        return None;
    };
    ObjectId::from_hex(says.as_str()?.as_bytes()).ok()
}
/// Those of `pulls` that a project which says `held` doesn't hold, the oldest
/// first. None, when it says something no pull did.
pub fn undone(pulls: &[PastPull], held: Option<ObjectId>) -> Vec<&PastPull> {
    since(pulls, pulls.last().map(|pull| pull.to), held)
}
fn since(pulls: &[PastPull], last: Option<ObjectId>, held: Option<ObjectId>) -> Vec<&PastPull> {
    let (mut out, mut at) = (vec![], last);
    while at != held {
        let pull = at.and_then(|at| pulls.iter().find(|pull| pull.to == at));
        let Some(pull) = pull.filter(|_| out.len() < pulls.len()) else {
            return vec![];
        };
        out.push(pull);
        at = pull.brought.before;
    }
    // Nothing of a pull given up is missed until a later one had it too.
    let given_up = out.iter().take_while(|pull| pull.aside).count();
    out.drain(..given_up);
    out.reverse();
    out
}

impl ProjectHistory {
    /// Which merges were undone, and which redone, between the version `head`
    /// and a project that says `now`.
    pub(crate) fn steps(&self, repo: &Repo, head: ObjectId, now: &Said) -> Result<[Vec<ObjectId>; 2]> {
        let was = self.said_in(repo, head)?;
        if was.merged == now.merged {
            return Ok(Default::default());
        }
        // The merges made here from the one a project says back to `end`.
        let back = |said: &Said, end: &Said| -> Result<Option<Vec<ObjectId>>> {
            let (mut out, mut at) = (vec![], said.merged.clone());
            while at != end.merged {
                let merge = at.and_then(|id| ObjectId::from_hex(id.as_bytes()).ok());
                let Some(merge) = merge.filter(|id| repo.has(*id) && !out.contains(id)) else { return Ok(None) };
                out.push(merge);
                let Some(from) = repo.parents(merge)?.first().copied() else { return Ok(None) };
                at = self.said_in(repo, from)?.merged;
            }
            Ok(Some(out))
        };
        Ok(match back(&was, now)? {
            Some(undid) => [undid, vec![]],
            None => [vec![], back(now, &was)?.unwrap_or_default()],
        })
    }
    /// What to compare in place of the newest version `head`, where the open
    /// project says it holds the merge `merged`: a merge that was undone is
    /// undone before it is saved. Nothing names it.
    pub fn as_open(&self, head: ObjectId, merged: Option<ObjectId>) -> Result<ObjectId> {
        let repo = self.existing()?;
        let now = Said { merged: merged.map(|id| id.to_string()), ..Said::default() };
        let [undid, redid] = self.steps(&repo, head, &now)?;
        if undid.is_empty() && redid.is_empty() {
            return Ok(head);
        }
        let beside = Beside { undid, redid, ..Beside::default() };
        Ok(repo.commit_beside(repo.version(head)?.tree, &[head], &Author::person(None), "Open", &beside)?)
    }
    /// The pulls that changed the open project on this branch, the oldest
    /// first.
    pub fn pulls(&self) -> Result<Vec<PastPull>> {
        self.pulls_on(&self.branch()?)
    }
    fn pulls_on(&self, branch: &BranchId) -> Result<Vec<PastPull>> {
        let mut pulls = self.all_pulls()?;
        pulls.retain(|pull| pull.branch == *branch);
        Ok(pulls)
    }
    /// The pulls `branch` was taken back from, the oldest first. `project`: the
    /// open one.
    pub fn undone_on(&self, branch: &BranchId, project: &Value) -> Result<Vec<PastPull>> {
        let held = self.said_on(branch, project, PULLED)?;
        let held = held.and_then(|held| ObjectId::from_hex(held.as_bytes()).ok());
        Ok(undone(&self.pulls_on(branch)?, held).into_iter().cloned().collect())
    }
    /// Whether version `one` has what `pull` brought.
    pub fn has_pulled(&self, one: ObjectId, pull: &PastPull) -> Result<bool> {
        let repo = self.existing()?;
        let has = Past::of(&repo)?.all([one])?;
        let mut came = repo.parents(pull.to)?;
        came.retain(|parent| *parent != pull.from);
        Ok(has.contains(&pull.to) || !came.is_empty() && came.iter().all(|came| has.contains(came)))
    }
    fn all_pulls(&self) -> Result<Vec<PastPull>> {
        match std::fs::read(self.dir.join("pulls.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(storage),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e.into()),
        }
    }
    /// The pulls up to `last` that a project which says `held` was taken back
    /// from, the oldest first.
    pub fn undone_since(&self, last: Option<ObjectId>, held: Option<ObjectId>) -> Result<Vec<PastPull>> {
        Ok(since(&self.pulls()?, last, held).into_iter().cloned().collect())
    }
    /// Notes that a pull put `to` in place of `from` in the open project.
    pub fn note_pull(&self, from: ObjectId, to: ObjectId, brought: &Brought) -> Result<()> {
        self.note(PastPull { from, to, brought: brought.clone(), branch: self.branch()?, aside: false })
    }
    /// The same for the pull that is being finished, or given up (`aside`).
    pub(crate) fn note_journal(&self, pull: &Pull, aside: bool) -> Result<()> {
        let (to, brought) = (pull.to, pull.brought.clone());
        match pull.from.filter(|from| *from != to && brought.changes > 0) {
            Some(from) => self.note(PastPull { from, to, brought, branch: self.branch()?, aside }),
            None => Ok(()),
        }
    }
    /// Has `branch`, made from a version that said `said`, start with the
    /// pulls there had been in that one.
    pub(crate) fn starts_as(&self, branch: &BranchId, said: &Said) -> Result<()> {
        let mut pulls = self.all_pulls()?;
        let mut own: HashMap<_, _> = pulls.iter().filter(|pull| pull.branch == said.branch).map(|pull| (pull.to, pull.clone())).collect();
        let (mut had, mut next) = (vec![], said.last);
        while let Some(pull) = next.and_then(|to| own.remove(&to)) {
            next = pull.brought.before;
            had.push(PastPull { branch: branch.clone(), ..pull });
        }
        if had.is_empty() {
            return Ok(());
        }
        pulls.extend(had.into_iter().rev());
        self.write_pulls(&pulls)
    }
    fn note(&self, mut pull: PastPull) -> Result<()> {
        let mut pulls = self.all_pulls()?;
        if let Some(n) = pulls.iter().position(|old| old.to == pull.to && old.branch == pull.branch) {
            // Given up once with its step done: that has what came before.
            let old = pulls.remove(n);
            if pull.brought.before == Some(pull.to) {
                pull.brought.before = old.brought.before;
            }
        }
        pulls.push(pull);
        self.write_pulls(&pulls)
    }
    fn write_pulls(&self, pulls: &[PastPull]) -> Result<()> {
        let bytes = serde_json::to_vec(pulls).map_err(storage)?;
        write_whole(&self.dir.join("pulls.json"), &bytes)
    }

    /// What [`RESTORED`] says once the version `to` is brought back.
    pub(crate) fn restoring(&self, to: ObjectId) -> Result<Option<Value>> {
        let Some(head) = self.head()?.filter(|_| self.sidecar().is_ok_and(|s| s.cloud_project.is_some())) else {
            return Ok(None);
        };
        // Its time tells it from the same version brought back again.
        let at = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default().as_millis();
        Ok(Some(format!("{to} {head} {at}").into()))
    }
    /// What others had made that isn't in the newest version because the
    /// person brought back an older one, and that the cloud still has.
    /// `project`: the open one.
    pub fn taken_out(&self, project: &Value) -> Result<Option<TakenOut>> {
        let restore = project.get(RESTORED).and_then(Value::as_str);
        match (restore, self.head()?, self.cloud_head()?) {
            (Some(restore), Some(head), Some(cloud)) => self.lost(restore, head, cloud),
            _ => Ok(None),
        }
    }
    /// The same for `merged`, which has `branch` merged into `into`.
    pub fn taken_out_by(&self, branch: &BranchId, project: &Value, merged: ObjectId, into: ObjectId) -> Result<Option<TakenOut>> {
        match self.said_on(branch, project, RESTORED)? {
            Some(restore) => self.lost(&restore, merged, into),
            None => Ok(None),
        }
    }
    /// What `now` hasn't and `shared` has, because of `restore`.
    fn lost(&self, restore: &str, now: ObjectId, shared: ObjectId) -> Result<Option<TakenOut>> {
        let mut ids = restore.split(' ').map(|id| ObjectId::from_hex(id.as_bytes()).ok());
        let (Some(Some(to)), Some(Some(over))) = (ids.next(), ids.next()) else {
            return Ok(None);
        };
        // A copy of the project says it too, and has another history.
        let repo = self.existing()?;
        if !repo.has(to) || !repo.has(over) {
            return Ok(None);
        }
        let files = |id| -> Result<HashMap<String, ObjectId>> {
            let mut files: HashMap<_, _> = repo.entries(id)?.into_iter().collect();
            files.retain(|path, _| {
                !pm_model::shared_tree::LOCKS.contains(&path.as_str()) && !path.starts_with("comments/")
            });
            Ok(files)
        };
        let [then, had, now, shared] = [files(to)?, files(over)?, files(now)?, files(shared)?];
        let mut gone: BTreeSet<&String> = had.keys().chain(then.keys()).collect();
        gone.retain(|path| {
            let [then, had, now, shared] = [&then, &had, &now, &shared].map(|files| files.get(*path));
            then != had && now != had && now != shared
        });
        let me = self.sidecar()?.me;
        let mine = |name: &str| {
            let after = me.as_deref().and_then(|me| name.strip_prefix(me));
            matches!(after, Some("" | crate::keeper::S_AGENT))
        };
        // Everyone else who had changed each, the newest version first.
        let mut whose: BTreeMap<&String, Vec<String>> = BTreeMap::new();
        for id in repo.since_in_order(Some(over), Some(to))?.into_iter().rev() {
            let [parent] = repo.parents(id)?[..] else { continue };
            let (is, was, who) = (files(id)?, files(parent)?, repo.version(id)?.author);
            if mine(&who) {
                continue;
            }
            for path in gone.iter().filter(|path| is.get(**path) != was.get(**path)) {
                let whose = whose.entry(path).or_default();
                if !whose.contains(&who) {
                    whose.push(who.clone());
                }
            }
        }
        if whose.is_empty() {
            return Ok(None);
        }
        let value = |files: &HashMap<String, ObjectId>, path: &String| -> Result<Option<Value>> {
            let file = files.get(path).map(|blob| repo.blob(*blob)).transpose()?;
            Ok(file.and_then(|file| pm_model::json::parse_bytes(&file).ok()?.get("value").cloned()))
        };
        let mut out = TakenOut { restore: restore.to_owned(), ..TakenOut::default() };
        let paths: Vec<&String> = whose.keys().copied().collect();
        for (path, who) in whose {
            let [was, is] = [value(&then, path)?, value(&had, path)?];
            // Only its order changed, with the layers that say so themselves.
            let layers = path.strip_suffix("comp.json").map(|comp| format!("{comp}layers/"));
            if was == is && layers.is_some_and(|layers| paths.iter().any(|path| path.starts_with(&layers))) {
                continue;
            }
            let name = is.or(was).and_then(|value| Some(value.get("name")?.as_str()?.to_owned()));
            match name.filter(|_| path != "project.json") {
                Some(name) => out.names.push(name),
                None => out.others += 1,
            }
            for who in who {
                if !out.by.contains(&who) {
                    out.by.push(who);
                }
            }
        }
        out.names.sort();
        Ok(Some(out))
    }
}
