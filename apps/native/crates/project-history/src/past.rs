//! What a version was made from, as far as anyone knows.
//!
//! A history that is shared, or started again, begins with a version that has
//! no parents, and one version can be sent in place of several. What such a
//! version holds is no longer there for others to read, so it says which
//! versions those were, by their ids alone. [`Past`] is that and the parents
//! together, and the one answer to what two versions have in common. What
//! others may read is a question for the parents alone.
//!
//! A merge that was undone isn't merged, though it is among what the project
//! was made from. The versions made since say so ([`Without`]), for everyone:
//! what the merge took in then counts for nothing, and comes with the branch
//! again.
use crate::{Author, ObjectId, ProjectHistory, Result, Version};
use pm_ext_history::repo::Repo;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BinaryHeap, HashMap, HashSet},
    rc::Rc,
};

/// The version of this Mac's that one somebody else sent stands for.
const STANDS_FOR: &str = "refs/local/squashed/";
/// The most versions one says it holds, for it to stay a small object: the
/// newest. What came with the others is as new to who still has it.
const MOST: usize = 20_000;

/// The merges a version has undone, by the versions those made. With each what
/// it had taken in, where others can't tell from their history.
pub type Without = BTreeMap<ObjectId, Vec<ObjectId>>;

/// A version that is merged with another, and what it is without.
#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    pub version: ObjectId,
    pub without: Without,
}
/// What the second of two versions is to the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum With {
    /// The same branch's: a merge undone in either is undone in both.
    Same,
    /// Another branch's, which is merged into it: that never takes out what
    /// only one of them has undone, and a branch brings its own work again.
    Branch,
}
/// What two versions have in common.
#[derive(Debug, Default, PartialEq)]
pub struct Common {
    /// The newest versions both go on from, none of them before another.
    pub here: Vec<ObjectId>,
    /// The merges some of those have that one of the two is without, the
    /// newest first: what those brought is not in common.
    pub less: HashMap<ObjectId, Vec<ObjectId>>,
    /// What the two are without once they are merged.
    pub without: Without,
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
    /// What each merge took in, of those that were undone.
    took_in: RefCell<HashMap<ObjectId, Rc<HashSet<ObjectId>>>>,
}
/// Merges that count for nothing, and what each had taken in, itself among it.
type Undone = HashMap<ObjectId, Rc<HashSet<ObjectId>>>;
impl<'r> Past<'r> {
    pub fn of(repo: &'r Repo) -> Result<Self> {
        let all = repo.names_under(STANDS_FOR)?.into_iter();
        let stands_for = all.filter_map(|(one, whole)| Some((ObjectId::from_hex(one.as_bytes()).ok()?, whole)));
        Ok(Self::knowing(repo, stands_for.collect()))
    }
    fn knowing(repo: &'r Repo, stands_for: HashMap<ObjectId, ObjectId>) -> Self {
        Self { repo, stands_for, here: RefCell::default(), took_in: RefCell::default() }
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
        self.held_but(id, &Undone::new())
    }
    /// The same but for what the merges `undone` took in.
    fn held_but(&self, id: ObjectId, undone: &Undone) -> Result<Vec<ObjectId>> {
        if !self.has(id) {
            return Ok(vec![]);
        }
        let mut held = self.repo.parents(id)?;
        if undone.contains_key(&id) {
            held.truncate(1);
            return Ok(held);
        }
        held.extend(self.stands_for.get(&id));
        held.extend(self.said_but(id, undone)?);
        Ok(held)
    }
    fn said_but(&self, id: ObjectId, undone: &Undone) -> Result<Vec<ObjectId>> {
        let mut holds = self.repo.holds(id)?;
        let less: Vec<_> = undone.iter().filter(|(merge, _)| holds.contains(merge)).map(|(_, took)| took).collect();
        holds.retain(|id| !less.iter().any(|took| took.contains(id)));
        Ok(holds)
    }
    /// `from` and everything before them, here or not.
    pub fn all(&self, from: impl IntoIterator<Item = ObjectId>) -> Result<HashSet<ObjectId>> {
        self.all_but(from, &Undone::new())
    }
    /// The same as if the merges `undone` had never been.
    fn all_but(&self, from: impl IntoIterator<Item = ObjectId>, undone: &Undone) -> Result<HashSet<ObjectId>> {
        let (mut all, mut next) = (HashSet::new(), Vec::from_iter(from));
        while let Some(id) = next.pop() {
            if all.insert(id) {
                next.extend(self.held_but(id, undone)?);
            }
        }
        all.retain(|id| !undone.contains_key(id));
        Ok(all)
    }
    /// The same as others find it from what is sent: what a version says it
    /// holds isn't there for them. The second is what the parents alone say.
    fn found(&self, from: &[ObjectId], undone: &Undone) -> Result<[HashSet<ObjectId>; 2]> {
        let (mut all, mut by_parents, mut next) = (HashSet::new(), HashSet::new(), from.to_vec());
        while let Some(id) = next.pop() {
            if !by_parents.insert(id) || !self.has(id) {
                continue;
            }
            let mut parents = self.repo.parents(id)?;
            if undone.contains_key(&id) {
                parents.truncate(1);
            } else {
                all.insert(id);
                all.extend(self.said_but(id, undone)?);
            }
            next.extend(parents);
        }
        Ok([all, by_parents])
    }

    /// `from` and what is before them, but for what merges took in.
    fn unmerged(&self, from: &[ObjectId]) -> Result<HashSet<ObjectId>> {
        let (mut own, mut next) = (HashSet::new(), from.to_vec());
        while let Some(id) = next.pop() {
            if own.insert(id) && self.has(id) {
                let mut before = self.before(id)?;
                if self.repo.parents(id)?.len() > 1 {
                    before.truncate(1);
                }
                next.extend(before);
            }
        }
        Ok(own)
    }

    /// What `id` says it is without.
    pub fn without(&self, id: ObjectId) -> Result<Without> {
        if !self.has(id) {
            return Ok(Without::new());
        }
        let said = self.repo.without(id)?.into_iter();
        Ok(said.filter_map(|of| Some((*of.first()?, of[1..].to_vec()))).collect())
    }
    /// `id` and everything before it, but for what it is without.
    pub fn in_it(&self, id: ObjectId) -> Result<HashSet<ObjectId>> {
        self.all_but([id], &self.undone(&self.without(id)?)?)
    }
    fn undone<'w>(&self, without: impl IntoIterator<Item = (&'w ObjectId, &'w Vec<ObjectId>)>) -> Result<Undone> {
        without.into_iter().map(|(merge, said)| Ok((*merge, self.took_in(*merge, said)?))).collect()
    }
    /// What the merge that made `merge` took in, itself among it: as `said`
    /// where it isn't here.
    fn took_in(&self, merge: ObjectId, said: &[ObjectId]) -> Result<Rc<HashSet<ObjectId>>> {
        if let Some(took) = self.took_in.borrow().get(&merge) {
            return Ok(took.clone());
        }
        let mut took: HashSet<_> = said.iter().copied().chain([merge]).collect();
        if self.has(merge) {
            took.extend(self.in_it(merge)?);
            if let Some(from) = self.repo.version(merge)?.parent {
                let before = self.in_it(from)?;
                took.retain(|id| !before.contains(id));
            }
        }
        let took = Rc::new(took);
        self.took_in.borrow_mut().insert(merge, took.clone());
        Ok(took)
    }
    pub fn holds(&self, one: ObjectId, other: ObjectId) -> Result<bool> {
        Ok(self.all([one])?.contains(&other))
    }
    /// What `sides` have in common when the second is merged into the first.
    pub fn common(&self, sides: [&Side; 2], with: With) -> Result<Common> {
        let [one, other] = sides.map(|side| side.version);
        if sides.iter().all(|side| side.without.is_empty()) {
            let none = Undone::new();
            return self.meet([self.all([one])?, self.all([other])?], [&none, &none]);
        }
        let whole = [self.all([one])?, self.all([other])?];
        let known = self.meet(whole.clone(), [&Undone::new(), &Undone::new()])?;
        let mut knew = HashSet::new();
        for id in known.here {
            knew.extend(self.without(id)?.into_keys());
        }
        // What each is taken to be without in this merge, and what both are
        // after it.
        let (mut apart, mut stays) = ([Without::new(), Without::new()], Without::new());
        for (n, side) in sides.into_iter().enumerate() {
            let of_other = &sides[1 - n];
            for (merge, said) in &side.without {
                let has = whole[1 - n].contains(merge) && !of_other.without.contains_key(merge);
                if has && knew.contains(merge) {
                    // The other took it in again.
                    apart[n].insert(*merge, said.clone());
                    continue;
                }
                let own = has && {
                    let mut undone = self.undone(&of_other.without)?;
                    let took = self.took_in(*merge, said)?;
                    undone.insert(*merge, took.clone());
                    let without_it = self.all_but([of_other.version], &undone)?;
                    // It has some of that by itself too.
                    took.iter().any(|id| id != merge && without_it.contains(id))
                };
                if !has || own || with == With::Branch && n == 1 {
                    apart[n].insert(*merge, said.clone());
                }
                if !has || !own && (with == With::Same || n == 0) {
                    stays.insert(*merge, said.clone());
                }
            }
        }
        let apart = [self.undone(&apart[0])?, self.undone(&apart[1])?];
        let each = [self.all_but([one], &apart[0])?, self.all_but([other], &apart[1])?];
        let mut common = self.meet(each, [&apart[0], &apart[1]])?;
        for id in &common.here {
            let has = self.in_it(*id)?;
            let mut less = vec![];
            for merge in apart[0].keys().chain(apart[1].keys()).filter(|merge| has.contains(*merge)) {
                if !less.iter().any(|(_, known)| known == merge) {
                    less.push((self.all([*merge])?.len(), *merge));
                }
            }
            less.sort_by(|one, other| other.cmp(one));
            if !less.is_empty() {
                common.less.insert(*id, less.into_iter().map(|(_, merge)| merge).collect());
            }
        }
        // What came in another way is there.
        let still = self.undone(&stays)?;
        let mut has = HashSet::new();
        for (n, side) in sides.into_iter().enumerate() {
            let undone = still.iter().chain(&apart[n]).map(|(merge, took)| (*merge, took.clone())).collect();
            has.extend(self.all_but([side.version], &undone)?);
        }
        stays.retain(|merge, _| {
            let mut took = still[merge].iter().filter(|id| !still.contains_key(*id)).peekable();
            took.peek().is_none() || took.any(|id| !has.contains(id))
        });
        common.without = stays;
        Ok(common)
    }
    /// What two versions have in common that go on from `each`, one without
    /// the first of `undone` and one without the second.
    fn meet(&self, each: [HashSet<ObjectId>; 2], undone: [&Undone; 2]) -> Result<Common> {
        let both: HashSet<_> = each[0].intersection(&each[1]).copied().collect();
        let undone: Undone = undone.iter().flat_map(|undone| undone.iter()).map(|(merge, took)| (*merge, took.clone())).collect();
        // One that both have goes on from nothing it is without itself, though
        // both may have that from elsewhere.
        let mut alike: BTreeMap<Without, Vec<ObjectId>> = BTreeMap::new();
        for id in &both {
            alike.entry(self.without(*id)?).or_default().push(*id);
        }
        let mut before = HashSet::new();
        for (without, ids) in alike {
            let mut less = self.undone(&without)?;
            less.extend(undone.iter().map(|(merge, took)| (*merge, took.clone())));
            let mut next = vec![];
            for id in ids {
                next.extend(self.held_but(id, &less)?);
            }
            before.extend(self.all_but(next, &less)?);
        }
        let mut here: Vec<_> = both.difference(&before).copied().collect();
        here.sort();
        let gone: HashSet<_> = here.extract_if(.., |id| !self.has(*id)).collect();
        if gone.is_empty() {
            return Ok(Common { here, ..Common::default() });
        }
        let took = |all: &HashSet<ObjectId>| -> Result<Took> {
            let (mut by, mut only) = (vec![], true);
            for id in all.difference(&both).filter(|id| self.has(**id)) {
                let mut holds = self.said_but(*id, &undone)?;
                if holds.iter().any(|id| gone.contains(id)) {
                    // Not what it only says again.
                    let [known, _] = self.found(&self.repo.parents(*id)?, &undone)?;
                    holds.retain(|id| !known.contains(id));
                }
                if holds.iter().any(|id| gone.contains(id)) {
                    only &= holds.iter().all(|id| both.contains(id));
                    by.push((self.all([*id])?.len(), *id, self.repo.parents(*id)?.first().copied()));
                }
            }
            by.sort();
            Ok(Took { by: by.into_iter().map(|(_, id, from)| (id, from)).collect(), only })
        };
        Ok(Common { gone: Some([took(&each[0])?, took(&each[1])?]), here, ..Common::default() })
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
/// everything one of `whole` does beside, whose past others can't read, or no
/// longer, it says so; and which merges it is `without`.
pub(crate) fn commit_for(
    repo: &Repo,
    whole: &[ObjectId],
    tree: ObjectId,
    parents: &[ObjectId],
    author: &Author,
    message: &str,
    mut without: Without,
) -> Result<ObjectId> {
    let past = Past::of(repo)?;
    let undone = past.undone(&without)?;
    // What the others find by the parents themselves. Of what those only say
    // they hold for a merge that took it in, this says again what it has
    // without that: the merge can be undone, and is not here for the others.
    let [mut known, by_parents] = past.found(parents, &undone)?;
    if !whole.is_empty() && known.iter().any(|id| !by_parents.contains(id)) {
        let own = past.unmerged(parents)?;
        known.retain(|id| by_parents.contains(id) || own.contains(id));
    }
    if !without.is_empty() {
        let [all, by_parents] = past.found(parents, &Undone::new())?;
        let mut most = MOST / 2;
        for (merge, said) in &mut without {
            // One that only a list names says nothing of what it took in.
            if past.has(*merge) {
                let unclear = all.contains(merge) && !by_parents.contains(merge);
                let took = undone[merge].iter().filter(|id| unclear && *id != merge);
                *said = took.copied().take(most).collect();
                said.sort();
            }
            most -= said.len().min(most);
        }
    }
    let most = MOST - without.values().map(|said| said.len() + 1).sum::<usize>().min(MOST);
    let (mut holds, mut seen, mut next) = (vec![], HashSet::new(), whole.to_vec());
    // Along the first parents first: the newest that somebody still has is
    // then the one it goes on from.
    while let Some(id) = next.pop().filter(|_| holds.len() < most) {
        if seen.insert(id) {
            holds.extend((!known.contains(&id) && !undone.contains_key(&id)).then_some(id));
            next.extend(past.held_but(id, &undone)?.into_iter().rev());
        }
    }
    Ok(repo.commit(tree, parents, author, message, &holds, &listed(&without))?)
}
/// The versions `to` has and `known` hasn't, each after those it descends
/// from: also those of a merge that was undone in `known`.
pub(crate) fn new_in(repo: &Repo, known: Option<ObjectId>, to: ObjectId) -> Result<Vec<ObjectId>> {
    let past = Past::of(repo)?;
    let without = known.map(|known| past.without(known)).transpose()?.unwrap_or_default();
    let Some(known) = known.filter(|_| !without.is_empty()) else {
        return Ok(repo.since_in_order(Some(to), known)?);
    };
    let (had, has) = (past.in_it(known)?, past.in_it(to)?);
    let mut new = repo.since_in_order(Some(to), None)?;
    new.retain(|id| has.contains(id) && !had.contains(id));
    Ok(new)
}
/// As a version says it.
pub(crate) fn listed(without: &Without) -> Vec<Vec<ObjectId>> {
    without.iter().map(|(merge, took)| [*merge].into_iter().chain(took.iter().copied()).collect()).collect()
}

impl ProjectHistory {
    /// What `ours` and `theirs`, which is merged into it, have in common,
    /// whatever was shared or started again in between.
    pub fn common(&self, ours: &Side, theirs: &Side, with: With) -> Result<Common> {
        Past::of(&self.existing()?)?.common([ours, theirs], with)
    }
    /// `version` with what it says it is without.
    pub fn side(&self, version: ObjectId) -> Result<Side> {
        let repo = self.existing()?;
        Ok(Side { version, without: Past::of(&repo)?.without(version)? })
    }
    /// The version to look at what merging `theirs`, another branch's, into
    /// `ours` brings from.
    pub fn parted(&self, ours: &Side, theirs: &Side) -> Result<Option<ObjectId>> {
        let repo = self.existing()?;
        let common = Past::of(&repo)?.common([ours, theirs], With::Branch)?;
        let mut newest: Option<Version> = None;
        for id in common.here {
            // Before all that isn't in common.
            let from = match common.less.get(&id).and_then(|less| less.last()) {
                Some(merge) if repo.has(*merge) => repo.version(*merge)?.parent.unwrap_or(id),
                Some(merge) => self.undid([ours, theirs], *merge)?,
                None => id,
            };
            let from = repo.version(from)?;
            if newest.as_ref().is_none_or(|newest| newest.time < from.time) {
                newest = Some(from);
            }
        }
        Ok(newest.map(|version| version.id))
    }
    /// The first version of the one of `sides` that is without `merge` to be
    /// without it: what it hasn't of the one before that is what the merge
    /// brought, where that isn't here, and what was changed as it was undone.
    pub fn undid(&self, sides: [&Side; 2], merge: ObjectId) -> Result<ObjectId> {
        let repo = self.existing()?;
        let past = Past::of(&repo)?;
        let side = if sides[0].without.contains_key(&merge) { sides[0] } else { sides[1] };
        let mut first = side.version;
        while let Some(from) = repo.version(first)?.parent
            && past.without(from)?.contains_key(&merge)
        {
            first = from;
        }
        Ok(first)
    }
    /// Whether `one` goes on from `other`, or is it, and isn't without it.
    pub fn holds(&self, one: ObjectId, other: ObjectId) -> Result<bool> {
        Ok(Past::of(&self.existing()?)?.in_it(one)?.contains(&other))
    }
}
