//! What a version was made from, as far as anyone knows.
//!
//! A history that is shared, or started again, begins with a version that has
//! no parents, and one version can be sent in place of several. What such a
//! version holds is no longer there for others to read, so it says which
//! versions those were, by their ids alone. [`Past`] is that and the parents
//! together, and the one answer to what two versions have in common. What
//! others may read is a question for the parents alone.
use crate::{Author, ObjectId, ProjectHistory, Result, Version};
use pm_ext_history::repo::Repo;
use std::{
    cell::RefCell,
    collections::{BinaryHeap, HashMap, HashSet},
};

/// The version of this Mac's that one somebody else sent stands for.
const STANDS_FOR: &str = "refs/local/squashed/";
/// The most versions one says it holds, for it to stay a small object: the
/// newest. What came with the others is as new to who still has it.
const MOST: usize = 20_000;

/// What two versions have in common.
#[derive(Debug, Default, PartialEq)]
pub struct Common {
    /// The newest versions both go on from, none of them before another.
    pub here: Vec<ObjectId>,
    /// How each took in what both hold beside those, where that isn't on this
    /// Mac.
    pub gone: Option<[Took; 2]>,
}
/// How one of two versions took in what can't be read here: what was in that
/// shows only in the versions that did.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Took {
    /// Each after those it goes on from, with what it was made from.
    pub by: Vec<(ObjectId, Option<ObjectId>)>,
    /// They took in nothing the other hasn't.
    pub only: bool,
}

pub(crate) struct Past<'r> {
    repo: &'r Repo,
    pub stands_for: HashMap<ObjectId, ObjectId>,
    /// Which versions are here, of those asked about: there can be thousands
    /// that aren't.
    here: RefCell<HashMap<ObjectId, bool>>,
}
impl<'r> Past<'r> {
    pub fn of(repo: &'r Repo) -> Result<Self> {
        let all = repo.names_under(STANDS_FOR)?.into_iter();
        let stands_for = all.filter_map(|(one, whole)| Some((ObjectId::from_hex(one.as_bytes()).ok()?, whole)));
        Ok(Self::knowing(repo, stands_for.collect()))
    }
    fn knowing(repo: &'r Repo, stands_for: HashMap<ObjectId, ObjectId>) -> Self {
        Self { repo, stands_for, here: RefCell::default() }
    }
    fn has(&self, id: ObjectId) -> bool {
        *self.here.borrow_mut().entry(id).or_insert_with(|| self.repo.has(id))
    }
    /// The newest version here that `id` stands for, beside what it was made
    /// from.
    pub fn whole(&self, id: ObjectId) -> Result<Option<ObjectId>> {
        if let Some(whole) = self.stands_for.get(&id) {
            return Ok(Some(*whole));
        }
        Ok(self.repo.holds(id)?.into_iter().find(|id| self.has(*id)))
    }
    /// Whether it stands for any, here or not.
    pub fn stands(&self, id: ObjectId) -> Result<bool> {
        Ok(self.stands_for.contains_key(&id) || !self.repo.holds(id)?.is_empty())
    }
    /// What `id` goes on from: its parents, then what it stands for.
    pub fn before(&self, id: ObjectId) -> Result<Vec<ObjectId>> {
        let mut before = self.repo.parents(id)?;
        before.extend(self.whole(id)?.filter(|whole| !before.contains(whole)));
        Ok(before)
    }
    /// The same with every version it says it holds.
    fn held(&self, id: ObjectId) -> Result<Vec<ObjectId>> {
        if !self.has(id) {
            return Ok(vec![]);
        }
        let mut held = self.repo.parents(id)?;
        held.extend(self.stands_for.get(&id));
        held.extend(self.repo.holds(id)?);
        Ok(held)
    }
    /// `from` and everything before them, here or not.
    pub fn all(&self, from: impl IntoIterator<Item = ObjectId>) -> Result<HashSet<ObjectId>> {
        let (mut all, mut next) = (HashSet::new(), Vec::from_iter(from));
        while let Some(id) = next.pop() {
            if all.insert(id) {
                next.extend(self.held(id)?);
            }
        }
        Ok(all)
    }
    pub fn holds(&self, one: ObjectId, other: ObjectId) -> Result<bool> {
        Ok(self.all([one])?.contains(&other))
    }
    pub fn common(&self, one: ObjectId, other: ObjectId) -> Result<Common> {
        let each = [self.all([one])?, self.all([other])?];
        let both: HashSet<_> = each[0].intersection(&each[1]).copied().collect();
        let mut before = vec![];
        for id in &both {
            before.extend(self.held(*id)?);
        }
        let before = self.all(before)?;
        let mut here: Vec<_> = both.difference(&before).copied().collect();
        here.sort();
        let gone: HashSet<_> = here.extract_if(.., |id| !self.has(*id)).collect();
        if gone.is_empty() {
            return Ok(Common { here, gone: None });
        }
        let took = |all: &HashSet<ObjectId>| -> Result<Took> {
            let (mut by, mut only) = (vec![], true);
            for id in all.difference(&both).filter(|id| self.has(**id)) {
                let holds = self.repo.holds(*id)?;
                if holds.iter().any(|id| gone.contains(id)) {
                    only &= holds.iter().all(|id| both.contains(id));
                    by.push((self.all([*id])?.len(), *id, self.repo.parents(*id)?.first().copied()));
                }
            }
            by.sort();
            Ok(Took { by: by.into_iter().map(|(_, id, from)| (id, from)).collect(), only })
        };
        Ok(Common { gone: Some([took(&each[0])?, took(&each[1])?]), here })
    }
    /// The versions before `from` and itself, at most `limit`: this Mac's side
    /// of every merge, and after a version what it stands for that its parent
    /// hasn't.
    pub fn log(&self, from: ObjectId, limit: usize) -> Result<Vec<Version>> {
        self.listed(from).take(limit).collect()
    }
    /// [`Past::log`] from after `before` on, if that is in it.
    pub fn log_before(&self, from: ObjectId, before: ObjectId, limit: usize) -> Result<Option<Vec<Version>>> {
        let mut listed = self.listed(from);
        for version in &mut listed {
            if version?.id == before {
                return Ok(Some(listed.take(limit).collect::<Result<_>>()?));
            }
        }
        Ok(None)
    }
    fn listed(&self, from: ObjectId) -> impl Iterator<Item = Result<Version>> {
        let mut listing = Listing { past: self, seen: HashSet::new(), next: vec![(from, vec![])], held: vec![] };
        std::iter::from_fn(move || listing.next().transpose())
    }
}
/// A log, read no further than it is asked for.
struct Listing<'p, 'r> {
    past: &'p Past<'r>,
    seen: HashSet<ObjectId>,
    /// What comes next, last first, and which of `held` is listed elsewhere.
    next: Vec<(ObjectId, Vec<usize>)>,
    held: Vec<Held>,
}
/// A version and what is before it, as far back as was read.
struct Held {
    read: HashSet<ObjectId>,
    next: BinaryHeap<(i64, ObjectId)>,
}
/// How far the clocks of two Macs may be apart, in seconds.
const APART: i64 = 24 * 60 * 60;
impl Listing<'_, '_> {
    fn next(&mut self) -> Result<Option<Version>> {
        while let Some((id, elsewhere)) = self.next.pop() {
            if self.seen.contains(&id) {
                continue;
            }
            let version = self.past.repo.version(id)?;
            let mut listed = false;
            for &held in &elsewhere {
                listed |= self.held[held].has(self.past, &version)?;
            }
            if listed {
                continue;
            }
            self.seen.insert(id);
            self.next.extend(version.parent.map(|parent| (parent, elsewhere.clone())));
            if let Some(whole) = self.past.whole(id)? {
                let mut elsewhere = elsewhere;
                if let Some(parent) = version.parent {
                    elsewhere.push(self.held.len());
                    self.held.push(Held::of(self.past, parent)?);
                }
                self.next.push((whole, elsewhere));
            }
            return Ok(Some(version));
        }
        Ok(None)
    }
}
impl Held {
    fn of(past: &Past<'_>, id: ObjectId) -> Result<Self> {
        Ok(Self { read: [id].into(), next: [(past.repo.version(id)?.time, id)].into() })
    }
    fn has(&mut self, past: &Past<'_>, version: &Version) -> Result<bool> {
        while !self.read.contains(&version.id)
            && self.next.peek().is_some_and(|(time, _)| *time >= version.time - APART)
            && let Some((_, id)) = self.next.pop()
        {
            // What it says it holds comes with everything before that.
            let before: Vec<_> = past.before(id)?.into_iter().filter(|id| !self.read.contains(id)).collect();
            self.read.extend(past.held(id)?);
            for id in before {
                self.next.push((past.repo.version(id)?.time, id));
            }
        }
        Ok(self.read.contains(&version.id))
    }
}
/// Notes that `one`, which somebody else sent, holds everything `whole` does.
/// Nothing to note where one of them goes on from the other.
pub(crate) fn stands_for(repo: &Repo, one: ObjectId, whole: ObjectId) -> Result<()> {
    let past = Past::of(repo)?;
    let old = past.stands_for.get(&one).copied();
    if past.holds(one, whole)? || past.holds(whole, one)? || old.is_some_and(|old| past.holds(whole, old) != Ok(true)) {
        return Ok(());
    }
    Ok(repo.point(&format!("{STANDS_FOR}{one}"), whole, old)?)
}
/// Stores a version of `tree` that goes on from `parents`. Where it holds
/// everything `whole` does beside, whose past others can't read, or no longer,
/// it says so.
pub(crate) fn commit_for(
    repo: &Repo,
    whole: Option<ObjectId>,
    tree: ObjectId,
    parents: &[ObjectId],
    author: &Author,
    message: &str,
) -> Result<ObjectId> {
    // What the others find by the parents themselves.
    let known = Past::knowing(repo, HashMap::new()).all(parents.iter().copied())?;
    let past = Past::of(repo)?;
    let (mut holds, mut seen, mut next) = (vec![], HashSet::new(), Vec::from_iter(whole));
    // Along the first parents first: the newest that somebody still has is
    // then the one it goes on from.
    while let Some(id) = next.pop().filter(|_| holds.len() < MOST) {
        if seen.insert(id) {
            holds.extend((!known.contains(&id)).then_some(id));
            next.extend(past.held(id)?.into_iter().rev());
        }
    }
    Ok(repo.commit(tree, parents, author, message, &holds)?)
}

impl ProjectHistory {
    /// What `ours` and `theirs` have in common, whatever was shared or started
    /// again in between.
    pub fn common(&self, ours: ObjectId, theirs: ObjectId) -> Result<Common> {
        Past::of(&self.existing()?)?.common(ours, theirs)
    }
    /// Whether `one` goes on from `other`, or is it.
    pub fn holds(&self, one: ObjectId, other: ObjectId) -> Result<bool> {
        Past::of(&self.existing()?)?.holds(one, other)
    }
}
