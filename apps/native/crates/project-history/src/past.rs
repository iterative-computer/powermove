//! What a version was made from, as far as this Mac knows.
//!
//! A version's own parents are for everyone to read. A history that is shared,
//! or started again, begins with a version that has none, and one version can
//! be sent in place of several. What such a version holds came from others,
//! which never leave this Mac: a ref of its own says which it stands for.
//! [`Past`] is both together, and the one answer to what two versions have in
//! common. What others may read is a question for the parents alone.
use crate::{ObjectId, ProjectHistory, Result, Version};
use pm_ext_history::repo::Repo;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

const STANDS_FOR: &str = "refs/local/squashed/";

pub(crate) struct Past<'r> {
    repo: &'r Repo,
    pub stands_for: HashMap<ObjectId, ObjectId>,
}
impl<'r> Past<'r> {
    pub fn of(repo: &'r Repo) -> Result<Self> {
        let all = repo.names_under(STANDS_FOR)?.into_iter();
        let stands_for = all.filter_map(|(one, whole)| Some((ObjectId::from_hex(one.as_bytes()).ok()?, whole)));
        Ok(Self { repo, stands_for: stands_for.collect() })
    }
    /// What `id` goes on from: its parents, then what it stands for.
    pub fn before(&self, id: ObjectId) -> Result<Vec<ObjectId>> {
        let mut before = self.repo.parents(id)?;
        before.extend(self.stands_for.get(&id).filter(|whole| !before.contains(whole)).copied().as_slice());
        Ok(before)
    }
    /// `from` and everything before them.
    pub fn all(&self, from: impl IntoIterator<Item = ObjectId>) -> Result<HashSet<ObjectId>> {
        let (mut all, mut next) = (HashSet::new(), Vec::from_iter(from));
        while let Some(id) = next.pop() {
            if all.insert(id) {
                next.extend(self.before(id)?);
            }
        }
        Ok(all)
    }
    pub fn holds(&self, one: ObjectId, other: ObjectId) -> Result<bool> {
        Ok(self.all([one])?.contains(&other))
    }
    /// The newest versions `one` and `other` both go on from, none of them
    /// before another.
    pub fn common(&self, one: ObjectId, other: ObjectId) -> Result<Vec<ObjectId>> {
        let mut both = self.all([one])?;
        let others = self.all([other])?;
        both.retain(|id| others.contains(id));
        let mut before = vec![];
        for id in &both {
            before.extend(self.before(*id)?);
        }
        let before = self.all(before)?;
        let mut newest: Vec<_> = both.into_iter().filter(|id| !before.contains(id)).collect();
        newest.sort();
        Ok(newest)
    }
    /// The versions before `from` and itself, at most `limit`: this Mac's side
    /// of every merge, and after a version what it stands for that its parent
    /// hasn't.
    pub fn log(&self, from: ObjectId, limit: usize) -> Result<Vec<Version>> {
        let (mut out, mut seen) = (vec![], HashSet::new());
        let mut next = vec![(from, Rc::new(HashSet::new()))];
        while let Some((id, known)) = next.pop().filter(|_| out.len() < limit) {
            if known.contains(&id) || !seen.insert(id) {
                continue;
            }
            let version = self.repo.version(id)?;
            next.extend(version.parent.map(|parent| (parent, known.clone())));
            if let Some(whole) = self.stands_for.get(&id) {
                let parents = self.all(version.parent)?;
                next.push((*whole, Rc::new(known.union(&parents).copied().collect())));
            }
            out.push(version);
        }
        Ok(out)
    }
}
/// Notes that `one` holds everything `whole` does. Nothing to note where one
/// of them goes on from the other.
pub(crate) fn stands_for(repo: &Repo, one: ObjectId, whole: ObjectId) -> Result<()> {
    let past = Past::of(repo)?;
    let old = past.stands_for.get(&one).copied();
    if past.holds(one, whole)? || past.holds(whole, one)? || old.is_some_and(|old| past.holds(whole, old) != Ok(true)) {
        return Ok(());
    }
    Ok(repo.point(&format!("{STANDS_FOR}{one}"), whole, old)?)
}

impl ProjectHistory {
    /// Notes that `one` holds everything `whole` does, whose own past stays on
    /// this Mac.
    pub fn stands_for(&self, one: ObjectId, whole: ObjectId) -> Result<()> {
        let _held = self.lock()?;
        stands_for(&self.existing()?, one, whole)
    }
    /// The newest versions `ours` and `theirs` both go on from, whatever was
    /// shared or started again in between: one, or several where each had the
    /// other's merged before.
    pub fn common(&self, ours: ObjectId, theirs: ObjectId) -> Result<Vec<ObjectId>> {
        Past::of(&self.existing()?)?.common(ours, theirs)
    }
    /// Whether `one` goes on from `other`, or is it.
    pub fn holds(&self, one: ObjectId, other: ObjectId) -> Result<bool> {
        Past::of(&self.existing()?)?.holds(one, other)
    }
}
