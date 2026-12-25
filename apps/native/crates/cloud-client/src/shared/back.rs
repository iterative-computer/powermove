//! Going back: to an earlier version of the project, of an extension in this
//! project alone, or from that to the Library's newest. Each is one undo step
//! of the branch it was asked on, which the extensions go along with
//! ([`super::loads`]).
use super::{
    Shared,
    lock::{Entry, Hold, Lock},
};
use crate::{
    Error, Result,
    wire::{ExtensionCloudId, ExtensionId, Sha1},
};
use pm_ext_history::{HELD, ObjectId};
use pm_model::Value;
use pm_project_history::{
    Restore,
    loads::{List, Says},
};

/// An extension at version `version` of the history `key`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Earlier {
    pub cloud_id: ExtensionCloudId,
    pub id: ExtensionId,
    pub key: String,
    pub version: ObjectId,
}
#[derive(Clone, Debug, Default)]
pub struct GoBack {
    /// The project as it was, and what is something else once the open one
    /// changed since that was read. `None`: only the extensions go back.
    pub to: Option<(Restore, (u64, u64))>,
    /// The undo step's name then.
    pub label: String,
    pub extensions: Vec<Earlier>,
}
/// What came of the extensions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WentBack {
    pub held: Vec<ExtensionId>,
    /// Those that stay as they are, and why.
    pub not: Vec<(ExtensionId, String)>,
}

/// The open project, and the list of what it loads now.
struct Now {
    project: Value,
    at: (u64, u64),
    head: ObjectId,
    lock: Lock,
}

impl Shared<'_> {
    pub fn go_back(&self, to: &GoBack) -> Result<WentBack> {
        let now = self.loads_now()?;
        let (mut lock, mut done) = (now.lock.clone(), WentBack::default());
        for earlier in &to.extensions {
            match self.earlier(earlier, &mut lock) {
                Ok(()) => done.held.push(earlier.id.clone()),
                Err(why) => done.not.push((earlier.id.clone(), why.to_string())),
            }
        }
        let restore = match &to.to {
            Some((_, at)) if *at != now.at => return Err(changed()),
            Some((restore, _)) => restore.clone(),
            None if done.held.is_empty() => return Ok(done),
            None => step(&now, &to.label),
        };
        self.step_to(now, restore, &lock, "Went back to an earlier version")?;
        Ok(done)
    }
    /// The project, which nobody shared, loads the Library's `id` again.
    pub fn follow_library(&self, id: &ExtensionCloudId, label: &str) -> Result<()> {
        let now = self.loads_now()?;
        let (registry, mut lock) = (self.registry()?, now.lock.clone());
        let folder = registry.library_folder(None, id.as_str());
        let folder = folder.ok_or_else(|| Error::Here("Your Library doesn’t have this extension any more.".into()))?;
        let copy = registry.copy(self.id(), id.as_str()).and_then(|copy| ExtensionId::new(copy.id.as_str()));
        let Some(name) = copy else { return Ok(()) };
        let tree = Sha1(self.at(id, &name, folder)?.tree);
        let entry = lock.entries.entry(id.clone()).or_insert_with(|| Entry::new(name, tree));
        entry.set_tree(tree);
        entry.set_hold(None);
        let restore = step(&now, label);
        self.step_to(now, restore, &lock, label)
    }

    fn loads_now(&self) -> Result<Now> {
        self.still_on()?;
        if self.history.pull_waiting() {
            return Err(pm_project_history::Error::PullUnfinished.into());
        }
        self.loads_follow()?;
        let open = self.mac.open().map_err(Error::Here)?;
        let head = self.history.head()?.ok_or_else(|| Error::Here("Save the project first.".into()))?;
        let lock = match self.copies_since(head)? {
            Some(lock) => lock,
            None => self.lock_of(Some(head))?,
        };
        Ok(Now { project: open.project, at: open.at, head, lock })
    }
    /// Has the project be `restore`, with the extensions of `lock`.
    fn step_to(&self, now: Now, mut restore: Restore, lock: &Lock, label: &str) -> Result<()> {
        if *lock != now.lock {
            let before = Says::by(self.history.branch()?, &now.project);
            let after = before.say(&mut restore.project, &pm_project_history::new_project_id());
            self.history.change_loads(|loads| {
                loads.leave(&before, List { at: now.head, lock: now.lock.value(), label: None });
                loads.keep(&after, List { at: now.head, lock: lock.value(), label: Some(label.to_owned()) });
            })?;
        }
        if !self.mac.restore(restore, now.at).map_err(Error::Here)? {
            return Err(changed());
        }
        self.loads_follow()
    }
    /// Has `lock` hold an extension at an earlier version, whose history is
    /// then the copy's too.
    fn earlier(&self, earlier: &Earlier, lock: &mut Lock) -> Result<()> {
        let Earlier { cloud_id, id, key, version } = earlier;
        let (history, registry) = (self.extensions(), self.registry()?);
        let tree = history.version(key, *version)?.tree;
        let manifest = history.files(key, tree).ok().and_then(|mut files| files.remove("manifest.json"));
        let manifest = manifest.and_then(|file| serde_json::from_slice::<serde_json::Value>(&file.data).ok());
        if !manifest.is_some_and(|manifest| manifest["id"] == id.as_str()) {
            return Err(Error::Here("That version isn’t a whole extension.".into()));
        }
        // Where the two parted, for whoever adds this copy to the library
        // again.
        let base = match registry.copy(self.id(), cloud_id.as_str()) {
            Some(copy) => copy.held.as_ref().and_then(|held| ObjectId::from_hex(held.as_bytes()).ok()),
            None => {
                let link = self.link()?;
                let line = link.map(|link| history.line(key, link.workspace.as_str())).transpose()?.flatten();
                match line {
                    Some(line) => history.merge_base(key, *version, line)?,
                    None => Some(*version),
                }
            }
        };
        let own = self.own_copy(cloud_id, id)?.key;
        if own != *key {
            history.copy_history(&history.lock()?, key, *version, &own, HELD)?;
        }
        let entry = lock.entries.entry(cloud_id.clone());
        let entry = entry.or_insert_with(|| Entry::new(id.clone(), Sha1(tree)));
        entry.set_tree(Sha1(tree));
        entry.set_hold(Some(Hold { base: base.map(Sha1) }));
        Ok(())
    }
}
/// What is open, as a step of its own.
fn step(now: &Now, label: &str) -> Restore {
    Restore { project: now.project.clone(), fonts: None, label: label.to_owned(), inexact: vec![] }
}
fn changed() -> Error {
    Error::Here("The project changed in the meantime. Nothing was done.".into())
}
