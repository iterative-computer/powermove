//! The versions a project holds in place of its library's: a guest's change
//! that a member adds or undoes, and an earlier version somebody went back
//! to. Each is a change of the project like any other: the next push sends
//! it.
use super::{
    Answers, Asked, Loaded, Shared, Step, Stop,
    ask::{Conflicts, Extension, Question, Reply},
    lines::{author, fetch_line, fetch_tree},
};
use crate::{
    Error, Result,
    person::Action,
    wire::{
        ExtensionCloudId, ExtensionId,
        sync::{ExtensionTree, Guests, HeldExtension, Refs},
    },
};
use pm_ext_history::{Choices, Files, History};

/// What became of a version the project held.
#[derive(Clone, Debug)]
pub enum Settled {
    Done,
    Ask(Asked),
}
impl Settled {
    pub(super) fn of(step: Step<()>) -> Result<Self> {
        match step {
            Ok(()) => Ok(Self::Done),
            Err(Stop::Ask(asked)) => Ok(Self::Ask(*asked)),
            Err(Stop::Failed(error)) => Err(error),
        }
    }
}

/// A guest's change as a member reads it before saying what becomes of it.
#[derive(Clone, Debug)]
pub struct GuestChange {
    pub extension: Extension,
    pub by: Guests,
    /// What it was made from; nothing for an extension they brought.
    pub before: Files,
    pub after: Files,
}

impl Shared<'_> {
    /// The guests' changes this project holds and nobody added or undid, each
    /// with its files as they are in the cloud: reading takes no pull, and
    /// leaves nothing here.
    pub fn guest_changes(&self) -> Result<Vec<GuestChange>> {
        let link = self.linked()?;
        let refs = self.refs(&link)?;
        if refs.role.is_guest() {
            return Ok(vec![]);
        }
        let read = |held: &HeldExtension| {
            let folder = tempfile::tempdir().map_err(|e| Error::Here(e.to_string()))?;
            let (history, key) = (History::new(folder.path()), format!("local~{}", held.extension_id));
            let whose = (&link.project).into();
            let (mine, library) = (
                self.extensions(),
                self.library(Some(&link.workspace), &held.id, &held.extension_id)?,
            );
            let before = match held.base {
                Some(base) if mine.lacks(&library.key, &[base.0])?.is_empty() => {
                    mine.files(&library.key, mine.version(&library.key, base.0)?.tree)?
                }
                Some(base) => {
                    fetch_line(self.cloud, whose, "base", &history, &key, base.0, self.transfer)?;
                    history.files(&key, history.version(&key, base.0)?.tree)?
                }
                None => Files::new(),
            };
            fetch_tree(self.cloud, whose, &history, &key, "change", held.tree.0, None, self.transfer)?;
            Ok(GuestChange {
                extension: extension(held),
                by: held.guests.clone(),
                before,
                after: history.files(&key, held.tree.0)?,
            })
        };
        refs.held.iter().filter(|held| !held.guests.accepted()).map(read).collect()
    }
    /// Adds a guest's change to the library: the person says yes to exactly
    /// the version shown, it merges with what the library has by now, and
    /// the project uses the library's again.
    pub fn add_guest_change(&self, id: &ExtensionCloudId, answers: &Answers) -> Result<Settled> {
        Settled::of(self.adding(id, answers))
    }
    fn adding(&self, id: &ExtensionCloudId, answers: &Answers) -> Step<()> {
        let link = self.linked()?;
        let refs = self.refs(&link)?;
        let held = held(&refs, id)?;
        if !held.guests.accepted() {
            let readers = self.transfer.ask(|_| self.cloud.exposure(&link.project))?.guests;
            let guests: Vec<_> = readers.iter().map(|reader| reader.id.clone()).collect();
            let question = Question::GuestChange {
                extension: extension(held),
                by: held.guests.clone(),
                guests: readers,
                brought: refs.extensions.iter().all(|line| line.id != held.id),
            };
            if self.person.is_none() || answers.reply(question.clone())? != Reply::Yes {
                return Err(question.ask().into());
            }
            let version = ExtensionTree::new(&held.id, held.tree);
            let action = Action::AcceptGuestChange {
                project: link.project.clone(),
                version: version.clone(),
                guests: guests.clone(),
            };
            let yes = self.signed(&action, "add a guest’s change to your library")?;
            self.cloud.accept_change(&link.project, &version, &guests, yes)?;
        }
        let library = self.library_with_line(&refs, &link, &held.id, &held.extension_id)?;
        // From where it was made, onto what the library has.
        let line = format!("add-{}", held.tree);
        self.fetch_held(&link, &library.key, &line, held)?;
        let by = match held.guests.named() {
            [guest] => author(guest),
            _ => author(&held.by),
        };
        let clashes =
            self.take_line(&library, &line, held.tree.0, &by, &answers.extensions)?;
        if let Some(clashes) = clashes {
            let conflicts = Conflicts {
                extensions: vec![(extension(held), clashes)],
                ..Conflicts::default()
            };
            return Err(Question::Conflicts(conflicts).ask().into());
        }
        self.let_go(&refs, &held.id, &held.extension_id)?;
        Ok(())
    }
    /// The project uses the library's newest version again. What the held
    /// one had stays in its history.
    pub fn use_newest(&self, id: &ExtensionCloudId) -> Result<Settled> {
        Settled::of(self.letting_go(id))
    }
    fn letting_go(&self, id: &ExtensionCloudId) -> Step<()> {
        self.still_on()?;
        let link = self.link()?;
        let refs = match &link {
            Some(link) => self.refs(link)?,
            None => Refs::none(),
        };
        if refs.role.is_guest() {
            return Err(Error::Here("Only a member can undo this.".into()).into());
        }
        // One held here since the last push is known to this Mac alone.
        let here = self.registry()?.copy(self.id(), id.as_str()).map(|copy| copy.id.clone());
        let name = match here.and_then(ExtensionId::new) {
            Some(name) => name,
            None => held(&refs, id)?.extension_id.clone(),
        };
        if let Some(link) = &link
            && refs.extensions.iter().any(|line| line.id == *id)
        {
            self.library_with_line(&refs, link, id, &name)?;
        } else {
            let workspace = link.as_ref().map(|link| &link.workspace);
            if !self.library(workspace, id, &name)?.folder.is_dir() {
                return Err(Error::Here("The library doesn’t have this extension.".into()).into());
            }
        }
        Ok(self.let_go(&refs, id, &name)?)
    }
    /// The member's folder of the library's extension, with what its line
    /// has. One a guest brought has no line yet, and starts empty.
    fn library_with_line(
        &self,
        refs: &Refs,
        link: &super::Link,
        id: &ExtensionCloudId,
        name: &ExtensionId,
    ) -> Step<Loaded> {
        let library = self.library(Some(&link.workspace), id, name)?;
        if !self.is_library(&library)? {
            let workspace = link.workspace.as_str();
            self.change_registry(|registry| {
                registry.put_team(workspace, id.as_str(), name.as_str())
            })?;
        }
        if let Some(line) = refs.extensions.iter().find(|line| line.id == *id) {
            self.fetch_line(link, &library.key, line.commit.0)?;
            let (workspace, by) = (link.workspace.as_str(), author(&line.by));
            let clashes =
                self.take_line(&library, workspace, line.tree.0, &by, &Choices::default())?;
            if clashes.is_some() {
                return Err(Error::Here("Pull first, then try again.".into()).into());
            }
        }
        Ok(library)
    }
    /// This project stops loading its own copy, and the one of `refs` too
    /// where that isn't pulled yet.
    fn let_go(&self, refs: &Refs, id: &ExtensionCloudId, name: &ExtensionId) -> Result<()> {
        let branch = self.history.branch()?;
        self.change_registry(|registry| {
            if let Ok(held) = held(refs, id) {
                registry.note_let_go(self.id(), branch.as_str(), id.as_str(), held.tree.0)?;
            }
            registry.end_copy(self.id(), id.as_str());
            // `None`: not shared, so it loads the Library's by itself.
            let Some(mut uses) = registry.uses(self.id()).cloned() else {
                return Ok(());
            };
            uses.insert(id.to_string(), name.to_string());
            registry.set_uses(self.id(), uses)
        })?;
        self.mac.extensions_changed();
        Ok(())
    }
}
fn held<'a>(refs: &'a Refs, id: &ExtensionCloudId) -> Result<&'a HeldExtension> {
    (refs.held.iter().find(|held| held.id == *id))
        .ok_or_else(|| Error::Here("This project uses the library’s version already.".into()))
}
fn extension(held: &HeldExtension) -> Extension {
    Extension {
        cloud_id: held.id.clone(),
        id: held.extension_id.clone(),
        tree: held.tree,
    }
}
