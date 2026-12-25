//! Who is ahead, for the title bar: asked when the window gets the focus and
//! now and then. It fetches nothing and changes nothing but the list of
//! blocked versions.
use super::{Link, Shared, ask::Extension, lock::Lock};
use crate::{
    Error, Result,
    wire::{
        ExtensionCloudId, ExtensionId, Sha1,
        people::Role,
        sync::Guests,
    },
};
use pm_ext_history::ObjectId;
use pm_project_history::undone::{PastPull, undone};

/// Where a project is against the cloud.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub role: Role,
    /// The project isn't here yet: [`Shared::receive`] goes on with it.
    pub arriving: bool,
    /// Versions and extensions changed here that a push would send.
    pub ahead: usize,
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
/// What a pull would bring.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Behind {
    /// Of the project.
    pub changes: usize,
    pub extensions: Vec<ExtensionId>,
    /// Who made them, the newest first, as the server recorded it: nobody
    /// for someone this account isn't to know.
    pub by: Vec<String>,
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
            for name in &pull.brought.by {
                if !self.by.contains(name) {
                    self.by.push(name.clone());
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
        let refs = self.refs(&link)?;
        let mut behind = Behind::default();
        let mut lacking = false;
        if let Some(project) = &refs.project
            && !self.has(project.commit.0)?
        {
            lacking = true;
            let last = self.history.cloud_head()?;
            (behind.changes, behind.by) = self.behind(&link, last)?;
        }
        let history = self.extensions();
        let lock = self.lock_of(self.history.head()?)?;
        let (mut ahead, unsent) = self.history.unsent_made()?;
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
                let by = line.by.user.as_ref().map(|who| who.name.clone());
                behind.by.extend(by.filter(|name| !behind.by.contains(name)));
            } else if lock.entries.contains_key(&line.id)
                && at.tree != line.tree.0
                && !(refs.role.is_guest() && said(&line.id, at.tree))
            {
                ahead += 1;
            }
        }
        // One the project holds: edited here, or let go for the library's.
        for (id, entry) in lock.entries.iter().filter(|(_, entry)| entry.hold.is_some()) {
            let at = self.own_copy(id, &entry.id)?;
            let gone = !refs.role.is_guest() && registry.copy(self.id(), id.as_str()).is_none();
            if gone || (history.head(&at.key)?.is_some() && at.tree != entry.tree.0) {
                ahead += 1;
            }
        }
        // What only joins versions still has to go.
        ahead = ahead.max(usize::from(unsent));
        if behind.extensions.is_empty() && behind.changes == 0 && lacking {
            behind.changes = 1;
        }
        let state = State {
            role: refs.role,
            arriving: self.arriving()?,
            ahead,
            behind: Behind::default(),
            newer: behind,
            pulls: self.history.pulls()?,
            waiting: refs.project.as_ref().map_or(refs.role.is_guest(), |project| project.waiting),
            guests_changes: (refs.held.iter())
                .filter(|held| !held.guests.accepted())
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
    /// How many changes the cloud has after `last`, and by whom.
    pub(super) fn behind(
        &self,
        link: &Link,
        last: Option<ObjectId>,
    ) -> Result<(usize, Vec<String>)> {
        let (mut count, mut by) = (0, vec![]);
        let mut before = None;
        // A project left alone for long says "many" rather than read them all.
        for _ in 0..5 {
            let page = self.transfer.ask(|_| self.cloud.history(&link.project, before))?;
            for version in page.commits {
                if last == Some(version.commit.0) || self.has(version.commit.0)? {
                    return Ok((count, by));
                }
                count += usize::from(version.made);
                if let Some(who) = version.by.user
                    && !by.contains(&who.name)
                {
                    by.push(who.name);
                }
            }
            match page.next {
                Some(next) => before = Some(next),
                None => break,
            }
        }
        Ok((count, by))
    }
}
/// " from Sam", " from Sam and Ada", " from 3 people"; nothing for nobody.
pub(super) fn from(by: &[String]) -> String {
    match by {
        [] => String::new(),
        [one] => format!(" from {one}"),
        [one, two] => format!(" from {one} and {two}"),
        all => format!(" from {} people", all.len()),
    }
}
