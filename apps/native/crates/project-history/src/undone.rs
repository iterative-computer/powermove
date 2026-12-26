//! Undoing a pull means it isn't pulled. A pull is one undo step of the open
//! project, and the history can't tell its undoing from the person deleting
//! what others made. So the project itself says which pull it holds
//! ([`PULLED`]), changed by the pull's own step: undoing, redoing, saving and
//! a crash leave it true. [`ProjectHistory::undone`] compares it with the
//! pulls there were.
//!
//! "Restore This Version" isn't an undo: the person asked for the old one,
//! and [`RESTORED`] says so. [`ProjectHistory::taken_out`] then names what of
//! the others' work that takes out.
//!
//! A branch merged here is noted beside the pulls ([`MERGED`]) and undone the
//! same way, only no pull brings it again. The versions made since say that they
//! are without it ([`Without`]).
use crate::{
    BranchId, ObjectId, ProjectHistory, Result, Side, Without,
    past::Past,
    pull::{Pull, id},
    said::Said,
    storage, write_whole,
};
use pm_ext_history::repo::Repo;
use pm_model::{NodeKind, Value};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The project's member for the version its last pull put in place. It stays
/// on this Mac.
pub const PULLED: &str = "pulled";
/// The same for the last branch that was merged here.
pub const MERGED: &str = "merged";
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
impl PastPull {
    /// Nothing came from others: a branch was merged here.
    fn merged(&self) -> bool {
        self.brought.changes == 0
    }
    /// What a project said before it, and once it was there.
    fn went(&self) -> [Held; 2] {
        let before = Held { pulled: self.brought.before, merged: self.brought.merged };
        let to = Some(self.to);
        [before, if self.merged() { Held { merged: to, ..before } } else { Held { pulled: to, ..before } }]
    }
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
    /// What [`MERGED`] said before.
    #[serde(with = "id::option", default, skip_serializing_if = "Option::is_none")]
    pub merged: Option<ObjectId>,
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

/// The last pull and the last merge a project says it holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub pulled: Option<ObjectId>,
    pub merged: Option<ObjectId>,
}
impl Held {
    pub fn by(project: &Value) -> Self {
        let of = |member| version(project.get(member)?.as_str()?);
        Self { pulled: of(PULLED), merged: of(MERGED) }
    }
    /// The same of an open project.
    pub fn by_open(project: &pm_kernel::Snapshot) -> Self {
        let of = |member| match project.root()?.get(member)?.kind() {
            NodeKind::String(says) => version(says.as_str()?),
            _ => None,
        };
        Self { pulled: of(PULLED), merged: of(MERGED) }
    }
    pub(crate) fn said(said: &Said) -> Self {
        let of = |says: &Option<String>| version(says.as_ref()?);
        Self { pulled: of(&said.pulled), merged: of(&said.merged) }
    }
    /// Has `project` say so.
    pub fn put(self, project: &mut Value) {
        let Some(members) = project.as_object_mut() else { return };
        for (member, held) in [(PULLED, self.pulled), (MERGED, self.merged)] {
            match held {
                Some(held) => members.insert(member, held.to_string().into()),
                None => members.remove(member),
            };
        }
    }
}
fn version(says: &str) -> Option<ObjectId> {
    ObjectId::from_hex(says.as_bytes()).ok()
}
/// What an open project says its last pull was.
pub fn pulled_in(project: &pm_kernel::Snapshot) -> Option<ObjectId> {
    Held::by_open(project).pulled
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
/// The pulls and merges a project that said `last` has undone once it says
/// `held`, by their places in `noted`, the newest first; `None` when undoing
/// doesn't lead there.
fn between(noted: &[PastPull], last: Held, held: Held) -> Option<Vec<usize>> {
    let (mut out, mut at) = (vec![], last);
    while at != held {
        let n = noted.iter().rposition(|pull| pull.went()[1] == at).filter(|n| !out.contains(n))?;
        out.push(n);
        at = noted[n].went()[0];
    }
    Some(out)
}

impl ProjectHistory {
    /// The pulls that changed the open project on this branch, the oldest
    /// first.
    pub fn pulls(&self) -> Result<Vec<PastPull>> {
        self.pulls_on(&self.branch()?)
    }
    fn pulls_on(&self, branch: &BranchId) -> Result<Vec<PastPull>> {
        let mut pulls = self.noted_on(branch)?;
        pulls.retain(|pull| !pull.merged());
        Ok(pulls)
    }
    /// The same with the branches that were merged there.
    fn noted_on(&self, branch: &BranchId) -> Result<Vec<PastPull>> {
        let mut noted = self.all_pulls()?;
        noted.retain(|pull| pull.branch == *branch);
        Ok(noted)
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
        let has = Past::of(&repo)?.in_it(one)?;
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
    /// The newest version of this branch, without what `project`, the open one,
    /// has undone since.
    pub fn open_side(&self, project: &pm_kernel::Snapshot) -> Result<Option<Side>> {
        let Some(version) = self.head()? else {
            return Ok(None);
        };
        let repo = self.existing()?;
        let was = Past::of(&repo)?.without(version)?;
        Ok(Some(Side { version, without: self.without_now(&repo, version, Held::by_open(project), &was)? }))
    }
    /// What the open project, which says it holds `held`, is without. `was`:
    /// what its newest version `head` is.
    pub(crate) fn without_now(&self, repo: &Repo, head: ObjectId, held: Held, was: &Without) -> Result<Without> {
        let had = Held::said(&self.said_in(repo, head)?);
        if had == held {
            return Ok(was.clone());
        }
        let (noted, past) = (self.noted_on(&self.branch()?)?, Past::of(repo)?);
        // Undone, it is as it was before the first of them; redone, as after
        // the last. What was merged later is undone either way.
        let (mut without, later) = if let Some(&first) = between(&noted, had, held).as_ref().and_then(|undone| undone.last()) {
            (past.without(noted[first].from)?, first)
        } else if let Some(&last) = between(&noted, held, had).as_ref().and_then(|redone| redone.first()) {
            (past.without(noted[last].to)?, last + 1)
        } else {
            return Ok(was.clone());
        };
        let all = past.all([head])?;
        for pull in &noted[later..] {
            if pull.merged() && all.contains(&pull.to) {
                without.entry(pull.to).or_default();
            }
        }
        Ok(without)
    }
    /// What a project that is `without` those is once it has what `undone`
    /// brought again.
    pub fn again(&self, side: &mut Side, undone: &[PastPull]) -> Result<()> {
        let repo = self.existing()?;
        let past = Past::of(&repo)?;
        for pull in undone {
            let (was, is) = (past.without(pull.from)?, past.without(pull.to)?);
            side.without.retain(|merge, _| is.contains_key(merge) || !was.contains_key(merge));
            side.without.extend(is.into_iter().filter(|(merge, _)| !was.contains_key(merge)));
        }
        Ok(())
    }
    /// Notes that a pull put `to` in place of `from` in the open project.
    pub fn note_pull(&self, from: ObjectId, to: ObjectId, brought: &Brought) -> Result<()> {
        self.note(PastPull { from, to, brought: brought.clone(), branch: self.branch()?, aside: false })
    }
    /// The same for the pull that is being finished, or given up (`aside`).
    pub(crate) fn note_journal(&self, pull: &Pull, aside: bool) -> Result<()> {
        let (to, brought) = (pull.to, pull.brought.clone());
        let (branch, from) = match &pull.switch {
            Some(branch) => (branch.clone(), self.newest_on(branch)?),
            None => (self.branch()?, pull.from),
        };
        match from.filter(|from| *from != to) {
            Some(from) => self.note(PastPull { from, to, brought, branch, aside }),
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
            if pull.went()[0] == pull.went()[1] {
                (pull.brought.before, pull.brought.merged) = (old.brought.before, old.brought.merged);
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
