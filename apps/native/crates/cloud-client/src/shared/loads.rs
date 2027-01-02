//! What the open project loads of its extensions follows from what it says
//! ([`pm_project_history::loads`]), whichever way it came to say it: another
//! branch, a merge, an earlier version, Undo and Redo. Nothing else writes
//! over the folders of the copies it keeps, except what the others changed
//! and is taken in ([`Shared::pull`]).
use super::{
    Loaded, Put, Shared, Uses,
    lock::{Entry, Hold, Lock},
};
use crate::{
    Error, Result,
    wire::{ExtensionCloudId, ExtensionId, Sha1},
};
use pm_ext_history::{Author, Choices, HELD, ObjectId, Sides, registry::{Copy, Registry}};
use pm_project_history::loads::{List, Says};
use std::cell::RefCell;

/// What a version says that follows Undo, Redo or a file opened again.
const FOLLOWED: &str = "As the project had it";

/// From what to what the folders go.
struct Going<'a> {
    registry: Registry,
    /// The lists they may be at now, the last they were put for first.
    was: Vec<(Says, Lock)>,
    now: &'a Says,
    lock: Lock,
    /// The newest version there was with it, and what the others had of that,
    /// once somebody asks.
    at: ObjectId,
    sent: RefCell<Option<Lock>>,
    /// What the version says that the next one is made from.
    said: Lock,
    /// The project goes on from `was`: what was edited there meanwhile is in
    /// it too.
    merged: bool,
    label: &'a str,
}
impl Going<'_> {
    fn sent(&self, shared: &Shared<'_>, id: &ExtensionCloudId) -> Result<Option<Entry>> {
        let mut sent = self.sent.borrow_mut();
        if sent.is_none() {
            *sent = Some(shared.lock_of(shared.history.sent_in(&self.now.branch, self.at)?)?);
        }
        Ok(sent.as_ref().and_then(|lock| lock.entries.get(id)).cloned())
    }
    /// Whether every list has the same of `id`.
    fn same(&self, id: &ExtensionCloudId) -> bool {
        let of = |lock: &Lock| lock.entries.get(id).map(|entry| (entry.tree, entry.hold));
        self.was.iter().all(|(_, lock)| of(lock) == of(&self.lock))
    }
}

impl Shared<'_> {
    /// Has the folders be what the open project says. Finds nothing to do
    /// when they are.
    pub fn loads_follow(&self) -> Result<()> {
        let history = &self.history;
        if history.loads()?.loaded.is_none() {
            return Ok(());
        }
        let _one = history.loading()?;
        let (pull, now, project) = loop {
            let (open, pull) = (self.mac.says().map_err(Error::Here)?, history.pull()?);
            let crossed = pull.as_ref().filter(|pull| pull.crossed(&open.project));
            let branch = crossed.and_then(|pull| pull.switch.clone()).map_or_else(|| history.branch(), Ok)?;
            // It may have gone to another branch in between.
            if self.mac.says().map_err(Error::Here)?.at == open.at {
                break (pull, Says::by(branch, &open.project), open.project);
            }
        };
        let loads = history.loads()?;
        let (Some(before), Some(list)) = (&loads.loaded, loads.list(&now)) else {
            // It came from elsewhere: what is here is as good as any.
            return Ok(history.change_loads(|loads| (loads.loaded, loads.going) = (Some(now), vec![]))?);
        };
        if *before == now && loads.going.is_empty() {
            return Ok(());
        }
        history.change_loads(|loads| {
            if !loads.going.contains(&now) {
                loads.going.push(now.clone());
            }
        })?;
        let mut was = vec![];
        for one in [before].into_iter().chain(&loads.going).filter(|one| **one != now) {
            if let Some(list) = loads.list(one) {
                was.push((one.clone(), Lock::of(&list.lock)?));
            }
        }
        if self.link()?.is_some() {
            self.note_uses(&Uses { lock: list.lock.clone(), ..Uses::default() })?;
        }
        // Until a merge or a switch is through, its version isn't the newest.
        let going_on = pull.as_ref().filter(|pull| pull.crossed(&project) || pull.to.to_string() == now.list);
        let newest = going_on.map_or_else(|| history.newest_on(&now.branch), |pull| Ok(Some(pull.to)))?;
        self.use_versions(&Going {
            registry: self.registry()?,
            was,
            now: &now,
            lock: Lock::of(&list.lock)?,
            at: list.at,
            sent: RefCell::default(),
            said: self.lock_of(newest)?,
            merged: pull.as_ref().is_some_and(|pull| pull.switch.is_none()),
            label: pull.as_ref().map(|pull| &pull.label).or(list.label.as_ref()).map_or(FOLLOWED, |label| label),
        })?;
        history.change_loads(|loads| (loads.loaded, loads.going) = (Some(now.clone()), vec![]))?;
        self.mac.extensions_changed();
        Ok(())
    }
    fn use_versions(&self, going: &Going<'_>) -> Result<()> {
        let registry = &going.registry;
        for (id, copy) in registry.own_copies(self.id()) {
            let Some((id, name)) = ExtensionCloudId::new(id).zip(ExtensionId::new(copy.id.as_str())) else {
                continue;
            };
            let ends = match going.lock.entries.get(&id) {
                Some(entry) => {
                    !going.same(&id) && entry.hold.is_none() && self.in_library(registry, &id, &name)
                }
                None => {
                    let held = |lock: &Lock| lock.entries.get(&id).is_some_and(|entry| entry.hold.is_some());
                    going.was.iter().any(|(_, lock)| held(lock))
                        || going.lock.entries.values().any(|entry| entry.id == name)
                }
            };
            if ends {
                let at = self.own_copy(&id, &name)?;
                let was = self.trees(going, &at, &id)?;
                if let Some(there) = self.record_edits(&at)?
                    && let Some((says, tree)) = self.made_from(&at, there, None, &was)?
                    && tree != there
                {
                    self.keep_edit(says, &id, copy, there)?;
                }
                self.change_registry(|registry| Ok(registry.end_copy(self.id(), id.as_str())))?;
            }
        }
        for (id, entry) in &going.lock.entries {
            let at = self.own_copy(id, &entry.id)?;
            let own = registry.copy(self.id(), id.as_str()).is_some();
            // Whatever it is now, by a pull or by hand, nothing here is about it.
            if going.same(id) && (!own || at.folder.is_dir()) {
                continue;
            }
            let theirs = || Ok::<_, Error>(self.line_of(registry, &at)?.is_some());
            let here = match entry.hold {
                // The library's, or a guest's own copy of it.
                None => !self.in_library(registry, id, &entry.id) && (own || theirs()?),
                Some(_) => own || !self.brought(registry, id),
            };
            if here {
                self.use_version(going, &at, id, entry)?;
            }
        }
        Ok(())
    }
    fn use_version(&self, going: &Going<'_>, at: &Loaded, id: &ExtensionCloudId, entry: &Entry) -> Result<()> {
        let (history, registry) = (self.extensions(), &going.registry);
        let has = |tree: ObjectId| Ok::<_, Error>(history.lacks(&at.key, &[tree])?.is_empty());
        let line = self.line_of(registry, at)?;
        let mut wanted = self.tree_in(at, line, entry)?;
        let here = has(wanted)?;
        // What the others change next is merged from what they have now.
        let mut with = line.filter(|_| entry.hold.is_none());
        if entry.hold.is_some() && here {
            if let Some(sent) = going.sent(self, id)?.filter(|sent| sent.hold.is_some())
                && has(sent.tree.0)?
            {
                let base = sent.hold.and_then(|hold| hold.base).map(|base| base.0);
                with = Some(history.follow_tree(&history.lock()?, &at.key, HELD, &[], sent.tree.0, base)?);
            } else if let Some(held) = history.line(&at.key, HELD)?
                && history.version(&at.key, held)?.tree == wanted
            {
                with = Some(held);
            }
        }
        let was = self.trees(going, at, id)?;
        let copy = registry.copy(self.id(), id.as_str());
        let mut there = self.record_edits(at)?;
        let from = match (copy, there) {
            (Some(_), Some(there)) => self.made_from(at, there, Some(wanted), &was)?,
            _ => None,
        };
        // Edited since it was put there, by a try that got no further.
        let edited = copy.is_some() && there.is_some_and(|there| there != wanted) && from.is_none();
        let held = entry.hold.and_then(|hold| hold.base).map(|base| base.to_string());
        if copy.is_none_or(|copy| copy.held != held) || (there != Some(wanted) && !edited) {
            self.change_registry(|registry| registry.put_copy(self.id(), id.as_str(), &at.id, held.as_deref()))?;
        }
        if there == Some(wanted) {
            if let Some(with) = with {
                history.join(&history.lock()?, &at.key, with)?;
            }
        } else if !edited && (here || there.is_some()) {
            let root = at.folder.parent().unwrap_or(&at.folder);
            let mut put = None;
            loop {
                if let (Some((says, tree)), Some(there), Some(copy)) = (from, there, copy)
                    && tree != there
                {
                    self.keep_edit(says, id, copy, there)?;
                    if going.merged && here && says.branch == going.now.branch {
                        let both = history.merge(&at.key, Some(tree), there, wanted, Sides::People, &Choices::new())?;
                        wanted = both.tree.unwrap_or(wanted);
                    }
                }
                if put == Some(wanted) {
                    break;
                }
                let (id, key) = (&*at.id, &*at.key);
                let put_there = Put { root, id, key, tree: here.then_some(wanted), with, message: going.label };
                self.mac.put(&put_there).map_err(Error::Here)?;
                // What was edited while it went there is before it now.
                let before = history.head(key)?.and_then(|head| head.parent);
                let late = before.map(|before| history.version(key, before)).transpose()?.map(|before| before.tree);
                        if put.is_some() || late.is_none() || late == there {
                    break;
                }
                (put, there) = (Some(wanted), late);
            }
        }
        let Some(now) = history.head(&at.key)?.filter(|_| here) else {
            return Ok(());
        };
        self.change_registry(|registry| {
            let copy = registry.copy(self.id(), id.as_str());
            if !copy.map_or(Ok(false), |copy| history.unaccepted(&at.key, now.tree, copy))? {
                registry.keep_trust(self.id(), id.as_str(), now.tree)?;
            }
            Ok(())
        })?;
        // Where the branch's newest version has another, the next one says it.
        let says = going.said.entries.get(id).is_some_and(|said| (said.tree, said.hold) == (Sha1(wanted), entry.hold));
        self.settled(id.as_str(), (entry.hold.is_none() || says).then_some(wanted))
    }
    /// The files `entry` stands for. Without one of its own, a guest's
    /// project follows the `line`.
    fn tree_in(&self, at: &Loaded, line: Option<ObjectId>, entry: &Entry) -> Result<ObjectId> {
        match line.filter(|_| entry.hold.is_none()) {
            Some(line) => Ok(self.extensions().version(&at.key, line)?.tree),
            None => Ok(entry.tree.0),
        }
    }
    /// The files each list the folders may be at has of `id`.
    fn trees<'g>(&self, going: &'g Going<'_>, at: &Loaded, id: &ExtensionCloudId) -> Result<Vec<(&'g Says, ObjectId)>> {
        let line = self.line_of(&going.registry, at)?;
        let of = |(says, lock): &'g (Says, Lock)| lock.entries.get(id).map(|entry| (says, entry));
        going.was.iter().filter_map(of).map(|(says, entry)| Ok((says, self.tree_in(at, line, entry)?))).collect()
    }
    /// Which of `was` the files `there` were made from; `None`: from `wanted`.
    fn made_from<'g>(
        &self,
        at: &Loaded,
        there: ObjectId,
        wanted: Option<ObjectId>,
        was: &[(&'g Says, ObjectId)],
    ) -> Result<Option<(&'g Says, ObjectId)>> {
        let of = |tree: ObjectId| was.iter().find(|(_, one)| *one == tree).copied();
        if wanted == Some(there) || of(there).is_some() {
            return Ok(of(there).filter(|_| wanted != Some(there)));
        }
        let log = self.extensions().log(&at.key, usize::MAX)?;
        let last = log.iter().find(|version| wanted == Some(version.tree) || of(version.tree).is_some());
        Ok(match last {
            Some(last) if wanted == Some(last.tree) => None,
            Some(last) => of(last.tree),
            None => was.first().copied(),
        })
    }
    /// `tree` was made from what the list `says` has of `id`: it has that from
    /// now on.
    fn keep_edit(&self, says: &Says, id: &ExtensionCloudId, copy: &Copy, tree: ObjectId) -> Result<()> {
        let loads = self.history.loads()?;
        let Some(known) = loads.list(says) else { return Ok(()) };
        let mut lock = Lock::of(&known.lock)?;
        if let Some(entry) = lock.entries.get_mut(id) {
            entry.set_tree(Sha1(tree));
            let base = copy.held.as_ref().and_then(|held| ObjectId::from_hex(held.as_bytes()).ok());
            entry.set_hold(entry.hold.or(Some(Hold { base: base.map(Sha1) })));
        }
        Ok(self.history.change_loads(|loads| loads.keep(says, List { lock: lock.value(), ..known.clone() }))?)
    }
    /// The files in the folder, with what was edited kept as a version.
    pub(super) fn record_edits(&self, at: &Loaded) -> Result<Option<ObjectId>> {
        if !at.folder.is_dir() {
            return Ok(None);
        }
        let history = self.extensions();
        let held = history.lock()?;
        history.record(&at.key, &at.folder, &Author::person(None), pm_ext_history::EDITED)?;
        drop(held);
        Ok(history.head(&at.key)?.map(|head| head.tree))
    }
}
