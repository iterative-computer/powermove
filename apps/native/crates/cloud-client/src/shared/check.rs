//! Who is ahead, for the title bar: asked when the window gets the focus and
//! now and then. It changes nothing but what this Mac knows of the others:
//! their branches and newest versions, which can be shown before a pull, and
//! the list of blocked versions.
use super::{EXTENSIONS, Link, Removed, Shared, ask::Extension, lock::Lock};
use crate::{
    Error, Result,
    wire::{
        ExtensionCloudId, ExtensionId, Sha1, Uuid,
        people::Role,
        sync::{Guests, Who},
    },
};
use pm_ext_history::ObjectId;
use pm_project_history::{
    BranchId,
    undone::{Maker, PastPull, undone},
};
use std::collections::BTreeMap;

/// Who has the branch this Mac is on.
#[derive(Clone, Debug, PartialEq)]
pub enum Presence {
    /// Everyone in the project.
    Shared,
    /// Only this Mac, until it is pushed.
    OnlyHere,
    /// It was taken away for everyone. What this Mac has of it stays.
    Removed(Removed),
}
/// Where a project is against the cloud.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub role: Role,
    /// The branch this is about, which this Mac was on.
    pub branch: BranchId,
    pub presence: Presence,
    /// Its newest version there, which is here to look at.
    pub newest: Option<ObjectId>,
    /// The project isn't here yet: [`Shared::receive`] goes on with it.
    pub arriving: bool,
    /// Versions and extensions changed here that a push would send.
    pub ahead: usize,
    /// The extensions among them.
    pub going: Vec<Goes>,
    /// As the open project was then; [`State::at`] for what it is now.
    pub behind: Behind,
    /// What others changed that was never pulled.
    pub newer: Behind,
    /// The pulls there were: one that was undone isn't pulled.
    pub pulls: Vec<PastPull>,
    /// Newer versions exist that a member has to let guests read first.
    pub waiting: bool,
    /// Extensions held in this project that carry a guest's change no member
    /// has added or undone, and whose.
    pub guests_changes: Vec<(ExtensionCloudId, ExtensionId, Sha1, Guests)>,
    /// Extensions here whose version an owner blocked, or that was made from
    /// such a one: they aren't loaded until an owner clears that version.
    pub blocked: Vec<Extension>,
}
/// An extension that a push would send something of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Goes {
    pub cloud_id: ExtensionCloudId,
    pub id: ExtensionId,
    pub what: Sends,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sends {
    /// The project uses it, and no version says so yet: it was installed
    /// after the last one.
    Added,
    /// It was edited.
    Edited,
    /// The project has a version of its own from now on.
    Held,
    /// The project lets go of a version of its own.
    LetGo,
}
/// What a pull would bring.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Behind {
    /// Of the project.
    pub changes: usize,
    pub extensions: Vec<ExtensionId>,
    /// Who made them, the newest first, as the server recorded it: nobody
    /// for someone this account isn't to know, and never this account.
    pub by: Vec<Who>,
    /// Some of it is this account's own, from another Mac.
    pub mine: bool,
}
impl State {
    /// The same for a project that says it holds `pulled`.
    pub fn at(mut self, pulled: Option<ObjectId>) -> Self {
        self.behind = self.newer.clone();
        self.behind.again(&undone(&self.pulls, pulled));
        self
    }
    /// Whether some of what is behind was pulled before.
    pub fn undone(&self) -> bool {
        self.behind.changes > self.newer.changes
    }
}
impl Behind {
    /// Adds what `undone` brought, the oldest first.
    pub(super) fn again(&mut self, undone: &[&PastPull]) {
        for pull in undone.iter().rev() {
            self.changes += pull.brought.changes;
            for maker in &pull.brought.by {
                if !self.by.iter().any(|by| by.id == maker.id) {
                    let avatar = serde_json::from_value(maker.avatar.clone()).ok();
                    self.by.push(Who { id: maker.id.clone(), name: maker.name.clone(), avatar });
                }
            }
        }
    }
    pub fn count(&self) -> usize {
        self.changes + self.extensions.len()
    }
}

impl Shared<'_> {
    /// `None` for a project that isn't shared.
    pub fn check(&self) -> Result<Option<State>> {
        let Some(link) = self.link()? else {
            return Ok(None);
        };
        let arriving = self.arriving()?;
        let had = self.history.head()?;
        let refs = match arriving {
            true => self.look(&link)?,
            false => self.learn(&link, || self.look(&link))?,
        };
        let link = self.linked()?;
        let branch = self.history.branch()?;
        // What came was the same project: the others hear that this Mac has it.
        if let Some(newest) = self.history.cloud_head()?.filter(|newest| had != Some(*newest) && self.history.head().is_ok_and(|head| head == Some(*newest))) {
            let on = Uuid::new(branch.as_str()).filter(|_| !branch.is_main());
            let _ = self.cloud.say_has(&link.project, &Sha1(newest), on.as_ref());
        }
        let gone = |b: &Removed| b.id == branch && b.by.is_some();
        let presence = match self.there(&refs)? {
            true => Presence::Shared,
            false => match self.removed_branches()?.into_iter().find(gone) {
                Some(removed) => Presence::Removed(removed),
                None => Presence::OnlyHere,
            },
        };
        let there = presence == Presence::Shared;
        let mut behind = Behind::default();
        let mut lacking = false;
        if let Some(project) = &refs.project
            && !self.has(project.commit.0)?
        {
            lacking = true;
            // A look from another branch knows newer ones, which aren't here.
            let last = match (self.history.head()?, self.history.cloud_head()?) {
                (Some(head), Some(last)) if self.history.holds(head, last)? => Some(last),
                _ => None,
            };
            (behind.changes, behind.by, behind.mine) = self.behind(&link, last)?;
        }
        let history = self.extensions();
        let lock = self.lock_of(self.history.head()?)?;
        let (made, unsent) = self.history.unsent_made()?;
        let mut going = vec![];
        let registry = self.registry()?;
        // A guest whose change was undone still has it, and has sent it.
        let said = |id: &ExtensionCloudId, tree: ObjectId| {
            let last = registry.trees(self.id()).and_then(|trees| trees.get(id.as_str()));
            last.is_some_and(|last| *last == tree.to_string())
        };
        for line in &refs.extensions {
            if lock.entries.get(&line.id).is_some_and(|entry| entry.hold.is_some()) {
                continue;
            }
            let at = if refs.role.is_guest() {
                self.own_copy(&line.id, &line.extension_id)?
            } else {
                self.library(Some(&link.workspace), &line.id, &line.extension_id)?
            };
            let has = match history.head(&at.key)? {
                Some(head) => {
                    history.lacks(&at.key, &[line.commit.0])?.is_empty()
                        && history.contains(&at.key, head.id, line.commit.0)?
                }
                None => false,
            };
            if !has {
                behind.extensions.push(line.extension_id.clone());
                let mine = |id: &str| id == self.account.id;
                behind.mine |= line.by.user.as_ref().is_some_and(|who| mine(&who.id));
                let by = line.by.user.as_ref().filter(|who| !mine(&who.id) && !behind.by.iter().any(|by| by.id == who.id));
                behind.by.extend(by.cloned());
            }
            let used = lock.entries.contains_key(&line.id);
            // The lock says so once it is pushed.
            if used && !refs.role.is_guest() && registry.copy(self.id(), line.id.as_str()).is_some() {
                going.push(Goes { cloud_id: line.id.clone(), id: line.extension_id.clone(), what: Sends::Held });
            } else if has && used
                && at.tree != line.tree.0
                && !(refs.role.is_guest() && said(&line.id, at.tree))
            {
                going.push(Goes { cloud_id: line.id.clone(), id: line.extension_id.clone(), what: Sends::Edited });
            }
        }
        // One the project holds: edited here, or let go for the library's.
        for (id, entry) in lock.entries.iter().filter(|(_, entry)| entry.hold.is_some()) {
            let at = self.own_copy(id, &entry.id)?;
            let gone = !refs.role.is_guest() && registry.copy(self.id(), id.as_str()).is_none();
            if gone || (at.folder.is_dir() && history.head(&at.key)?.is_some() && at.tree != entry.tree.0) {
                let what = if gone { Sends::LetGo } else { Sends::Edited };
                going.push(Goes { cloud_id: id.clone(), id: entry.id.clone(), what });
            }
        }
        if !arriving && let Some(head) = self.history.head()? {
            let before = self.history.file(head, EXTENSIONS)?;
            let before = before.and_then(|said| serde_json::from_slice(&said).ok()).unwrap_or_default();
            // A window that is closing has nothing to add.
            let now = self.mac.uses(&before).map(|uses| Lock::of(&uses.lock)).unwrap_or_else(|_| Ok(Lock::default()))?;
            let added = now.entries.into_iter().filter(|(id, _)| !lock.entries.contains_key(id));
            going.extend(added.map(|(cloud_id, entry)| Goes { cloud_id, id: entry.id, what: Sends::Added }));
        }
        // What only joins versions still has to go.
        let ahead = (made + going.len()).max(usize::from(unsent));
        if behind.extensions.is_empty() && behind.changes == 0 && lacking {
            behind.changes = 1;
        }
        let state = State {
            role: refs.role,
            branch: branch.clone(),
            presence,
            newest: refs.project.as_ref().filter(|_| there && !arriving).map(|project| project.commit.0),
            arriving,
            ahead,
            going,
            behind: Behind::default(),
            newer: behind,
            pulls: self.history.pulls()?,
            waiting: refs.project.as_ref().map_or(refs.role.is_guest(), |project| project.waiting),
            guests_changes: (refs.held.iter())
                .filter(|held| !held.guests.accepted())
                // Undone here, which the next push says.
                .filter(|held| {
                    registry.copy(self.id(), held.id.as_str()).is_some()
                        || !registry.was_let_go(self.id(), branch.as_str(), held.id.as_str(), held.tree.0)
                })
                .map(|x| (x.id.clone(), x.extension_id.clone(), x.tree, x.guests.clone()))
                .collect(),
            blocked: self.blocked(&link, &lock)?,
        };
        Ok(Some(state.at(self.mac.pulled().map_err(Error::Here)?)))
    }
    fn blocked(&self, link: &Link, lock: &Lock) -> Result<Vec<Extension>> {
        let registry = self.registry()?;
        let mut out = vec![];
        for (id, entry) in &lock.entries {
            let at = match registry.copy(self.id(), id.as_str()) {
                Some(_) => self.own_copy(id, &entry.id)?,
                None => self.library(Some(&link.workspace), id, &entry.id)?,
            };
            if registry.is_blocked(&at.folder) {
                let (cloud_id, id) = (id.clone(), entry.id.clone());
                out.push(Extension { cloud_id, id, tree: Sha1(at.tree) });
            }
        }
        Ok(out)
    }
    /// Who sent the newest versions, `most` of each branch, as the server
    /// recorded it. One it doesn't have, or has nobody for, isn't there.
    pub fn people(&self, most: usize) -> Result<BTreeMap<ObjectId, Who>> {
        let mut out = BTreeMap::new();
        let Some(link) = self.link()? else {
            return Ok(out);
        };
        for branch in self.history.branches()?.into_iter().filter(|branch| branch.cloud.is_some()) {
            let id = Uuid::new(branch.id.as_str());
            let (mut read, mut before) = (0, None);
            while read < most {
                let page = self.transfer.ask(|_| match &id {
                    Some(id) => self.cloud.branch_history(&link.project, id, before),
                    None => self.cloud.history(&link.project, before),
                })?;
                read += page.commits.len();
                let known = page.commits.iter().any(|version| out.contains_key(&version.commit.0));
                out.extend(page.commits.into_iter().filter_map(|v| Some((v.commit.0, v.by.user?))));
                before = page.next;
                // From there on it is another branch's, which was read.
                if known || before.is_none() {
                    break;
                }
            }
        }
        Ok(out)
    }
    /// How many changes the cloud has after `last`, by whom else, and whether
    /// some are this account's own.
    pub(super) fn behind(
        &self,
        link: &Link,
        last: Option<ObjectId>,
    ) -> Result<(usize, Vec<Who>, bool)> {
        let (mut count, mut by, mut mine) = (0, vec![], false);
        let branch = self.history.branch()?;
        if !branch.is_main() && self.history.cloud_head()?.is_none() {
            // Only this Mac has it: what is new is what Main started with.
            return Ok((1, by, mine));
        }
        let id = Uuid::new(branch.as_str());
        let mut before = None;
        // A project left alone for long says "many" rather than read them all.
        for _ in 0..5 {
            let page = self.transfer.ask(|_| match &id {
                Some(id) => self.cloud.branch_history(&link.project, id, before),
                None => self.cloud.history(&link.project, before),
            })?;
            for version in page.commits {
                if last == Some(version.commit.0) || self.has(version.commit.0)? {
                    return Ok((count, by, mine));
                }
                count += usize::from(version.made);
                match version.by.user {
                    Some(who) if who.id == self.account.id => mine = true,
                    Some(who) if !by.iter().any(|by: &Who| by.id == who.id) => by.push(who),
                    _ => {}
                }
            }
            match page.next {
                Some(next) => before = Some(next),
                None => break,
            }
        }
        Ok((count, by, mine))
    }
}
/// `by` as a pull is remembered to be of.
pub(super) fn makers(by: &[Who]) -> Vec<Maker> {
    let maker = |who: &Who| Maker { id: who.id.clone(), name: who.name.clone(), avatar: serde_json::json!(who.avatar) };
    by.iter().map(maker).collect()
}
/// " from Sam", " from Sam and Ada", " from 3 people"; nothing for nobody.
pub fn from(by: &[Who]) -> String {
    match by {
        [] => String::new(),
        [one] => format!(" from {}", one.name),
        [one, two] => format!(" from {} and {}", one.name, two.name),
        all => format!(" from {} people", all.len()),
    }
}
