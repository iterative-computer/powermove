//! An extension of the person's own Library that joined a team's: two copies
//! with an id each. Kept separate, nothing done to one reaches the other.
//! Kept together, a change to either goes to both, which is the person's to
//! sign: it puts a team's code on their Macs, and theirs in front of a team.
use super::{
    Answers, Joining, Link, Loaded, Settled, Shared, Step, Take, Taken,
    ask::{Conflicts, Extension, Question, Reply},
    media::here,
    pull::Write,
};
use crate::{
    Error, Result,
    person::Action,
    wire::{ExtensionCloudId, ExtensionId, Sha1, Uuid, library::shown, sync::{ExtensionLine, Refs}},
};
use pm_ext_history::{
    Author, Choices, History,
    registry::{self, Place, Registry},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

/// The person's copy a team's was made from, until its line is there and
/// the two are linked if that is what they chose.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Joined {
    pub own: ExtensionCloudId,
    pub together: bool,
}
/// The sidecar's member for them, by the team copy's id.
const JOINED: &str = "joined";
/// The line, here alone, of what was done to a team's copy on this Mac.
pub(super) const SHELF: &str = "shelf";

impl Shared<'_> {
    pub(super) fn joined(&self) -> Result<BTreeMap<ExtensionCloudId, Joined>> {
        let sidecar = self.history.sidecar()?;
        let joined = sidecar.other.get(JOINED).cloned().unwrap_or_else(|| serde_json::json!({}));
        serde_json::from_value(joined).map_err(here)
    }
    pub(super) fn set_joined(&self, team: &ExtensionCloudId, joined: Option<Joined>) -> Result<()> {
        let mut all = self.joined()?;
        match joined {
            Some(joined) => all.insert(team.clone(), joined),
            None => all.remove(team),
        };
        self.history.update_sidecar(|sidecar| {
            if all.is_empty() {
                sidecar.other.remove(JOINED);
            } else {
                sidecar.other.insert(JOINED.into(), serde_json::json!(all));
            }
        })?;
        Ok(())
    }
    /// What to ask before `extensions` are a team's to read.
    pub(super) fn joining(&self, link: &Link, extensions: Vec<Extension>) -> Result<Question> {
        let project = self.transfer.ask(|_| self.cloud.project(&link.project))?;
        let links = self.transfer.ask(|_| self.cloud.library())?.links;
        let (joined, registry) = (self.joined()?, self.registry()?);
        let extensions = (extensions.into_iter())
            .map(|extension| {
                let copied = joined.get(&extension.cloud_id).map(|joined| &joined.own);
                let own = copied.unwrap_or(&extension.cloud_id);
                let mine = (registry.library_folder(None, own.as_str()))
                    .and_then(|folder| registry.find(&folder))
                    .is_some_and(|found| found.place == Place::Library);
                Joining {
                    can_keep_together: mine && !links.iter().any(|link| link.id == *own),
                    extension,
                }
            })
            .collect();
        Ok(Question::Joins {
            workspace: project.workspace.name,
            extensions,
        })
    }
    /// Links the pairs whose team copy the cloud has now. Those that wait,
    /// for an answer or a signature, for [`Shared::keep_together`].
    pub(super) fn link_joined(&self, answers: &Answers) -> Result<Vec<ExtensionCloudId>> {
        let refs = self.refs(&self.linked()?)?;
        let mut waiting = vec![];
        for (team, joined) in self.joined()? {
            if !refs.extensions.iter().any(|line| line.id == team) {
                continue;
            }
            if !joined.together {
                self.set_joined(&team, None)?;
                continue;
            }
            match self.keep_together(&team, answers) {
                Ok(Settled::Done) => {}
                Ok(Settled::Ask(_)) => waiting.push(team),
                Err(error) => {
                    eprintln!("[cloud] an extension isn't kept together yet: {error}");
                    waiting.push(team);
                }
            }
        }
        Ok(waiting)
    }
    /// Has the team's copy `team` and the person's own it was made from
    /// change together from now on. The person signs for it.
    pub fn keep_together(&self, team: &ExtensionCloudId, answers: &Answers) -> Result<Settled> {
        Settled::of(self.keeping(team, answers))
    }
    fn keeping(&self, team: &ExtensionCloudId, answers: &Answers) -> Step<()> {
        let link = self.linked()?;
        if let Some(joined) = self.joined()?.remove(team) {
            let workspace = &link.workspace;
            let readers = self.readers(workspace, team, &joined.own, answers)?;
            self.link_pair(workspace, team, &joined.own, &readers)?;
            self.set_joined(team, None)?;
        }
        self.follow_links(&link, &self.refs(&link)?, answers)
    }
    /// Whom a change to either would reach, once the person agreed to them.
    fn readers(
        &self,
        workspace: &Uuid,
        team: &ExtensionCloudId,
        own: &ExtensionCloudId,
        answers: &Answers,
    ) -> Step<Vec<String>> {
        let readers = self.transfer.ask(|_| self.cloud.link_readers(own, workspace, team))?;
        let registry = self.registry()?;
        let name = registry.team(workspace.as_str(), team.as_str()).ok_or(Error::Unexpected)?;
        let question = Question::KeepTogether {
            extension: name.to_owned(),
            readers: readers.clone(),
        };
        if self.person.is_none()
            || (!readers.is_empty() && answers.reply(question.clone())? != Reply::Yes)
        {
            return Err(question.ask().into());
        }
        Ok(shown(&readers))
    }
    fn link_pair(
        &self,
        workspace: &Uuid,
        team: &ExtensionCloudId,
        own: &ExtensionCloudId,
        readers: &[String],
    ) -> Result<()> {
        let action = Action::KeepTogether {
            own: own.clone(),
            workspace: workspace.clone(),
            team: team.clone(),
            readers: readers.to_vec(),
        };
        let yes = self.signed(&action, "keep your extension and the workspace’s together")?;
        self.cloud.keep_together(own, workspace, team, readers, yes)?;
        Ok(())
    }
    /// Gives the person's own Library a copy of a team's extension on this
    /// Mac, with its history and an id of its own; `together`: and keeps the
    /// two together, which is asked and signed for as when one joins a team.
    /// The same again goes on where a question or a no at the Mac stopped it.
    pub fn add_to_mine(
        &self,
        team: &ExtensionCloudId,
        together: bool,
        answers: &Answers,
    ) -> Result<Settled> {
        Settled::of(self.adding_to_mine(team, together, answers))
    }
    fn adding_to_mine(
        &self,
        team: &ExtensionCloudId,
        together: bool,
        answers: &Answers,
    ) -> Step<()> {
        let (registry, history) = (self.registry()?, self.extensions());
        let absent = || Error::Here("This extension isn’t on this Mac yet.".into());
        let link = self.link()?.ok_or_else(absent)?;
        let workspace = &link.workspace;
        if registry.library_folder(Some(workspace.as_str()), team.as_str()).is_some() {
            // The two are one already.
            return Ok(());
        }
        let name = registry.team(workspace.as_str(), team.as_str()).and_then(ExtensionId::new);
        let name = name.ok_or_else(absent)?;
        let shelf = self.library(Some(workspace), team, &name)?;
        if !shelf.folder.is_dir() {
            return Err(absent().into());
        }
        let by = Author::person(None);
        history.record(&shelf.key, &shelf.folder, &by, "Edited on this Mac")?;
        let head = history.head(&shelf.key)?.ok_or(Error::Unexpected)?;

        let roots = registry.library_roots();
        let there = roots.iter().map(|root| root.join(name.as_str())).find(|x| x.exists());
        let own = match &there {
            None => ExtensionCloudId::new(registry::new_id()?),
            // Only one made from this very copy, here, is what is meant.
            Some(folder) => match registry.find(folder) {
                Some(found) => match history.line(&found.key, SHELF)? {
                    Some(from) if history.contains(&shelf.key, head.id, from)? => {
                        ExtensionCloudId::new(found.cloud_id)
                    }
                    _ => None,
                },
                None => None,
            },
        };
        let own = own.ok_or_else(|| {
            Error::Here(format!("Your Library already has an extension called “{name}”."))
        })?;
        if together && there.is_some() {
            let links = self.transfer.ask(|_| self.cloud.library())?.links;
            if links.iter().any(|link| link.id == own && link.team.id != *team) {
                let why = "Yours is kept together with another workspace’s already.";
                return Err(Error::Here(why.into()).into());
            }
        }
        let readers = match together {
            true => Some(self.readers(workspace, team, &own, answers)?),
            false => None,
        };
        if there.is_none() {
            let folder = self.profile.join(registry::LIBRARY[1]).join(name.as_str());
            let mine = self.at(&own, &name, folder)?;
            let held = history.lock()?;
            history.copy_history(&held, &shelf.key, head.id, &mine.key, SHELF)?;
            drop(held);
            self.take_line(&mine, SHELF, head.tree, &self.author(), &Choices::default())?;
            self.change_registry(|registry| registry.adopt(&mine.folder, own.as_str()))?;
            self.mac.extensions_changed();
        }
        if let Some(readers) = readers {
            self.link_pair(workspace, team, &own, &readers)?;
            self.follow_links(&link, &self.refs(&link)?, answers)?;
        }
        Ok(())
    }
    /// What the account's links say, wherever they were made, that this Mac
    /// doesn't do yet.
    pub(super) fn links(&self, link: &Link, refs: &Refs) -> Result<Links> {
        if refs.role.is_guest() {
            return Ok(Links::default());
        }
        let workspace = link.workspace.as_str();
        let links = self.transfer.ask(|_| self.cloud.library())?.links;
        self.change_registry(|registry| {
            // One made from another workspace's still means that one's by
            // what it uses, until this library has them (`use_instead`).
            if registry.workspace(self.id()).is_none() {
                registry.set_workspace(self.id(), workspace)?;
            }
            Ok(())
        })?;
        let registry = self.registry()?;
        let ended = (registry.together(workspace))
            .filter(|(team, _)| !links.iter().any(|link| link.team.id.as_str() == *team))
            .filter_map(|(team, _)| ExtensionCloudId::new(team))
            .collect();
        let new = links.into_iter().filter_map(|pair| {
            let line = refs.extensions.iter().find(|line| line.id == pair.team.id)?;
            // The Library holds one of a name, whichever id it had when they
            // were linked.
            let named = || {
                let roots = registry.library_roots();
                let mut there = roots.iter().rev().map(|root| root.join(pair.extension_id.as_str()));
                there.find(|folder| registry.find(folder).is_some_and(|found| found.cloud_id.starts_with("ext_")))
            };
            let own = registry.library_folder(None, pair.id.as_str()).or_else(named)?;
            let done = registry.together(workspace).any(|(team, _)| team == pair.team.id.as_str());
            let one = pair.team.workspace_id == link.workspace
                && own.file_name().is_some_and(|name| name == line.extension_id.as_str())
                && !done;
            one.then_some(())?;
            Some((pair.team.id, ExtensionCloudId::new(registry.find(&own)?.cloud_id)?))
        });
        Ok(Links {
            new: new.collect(),
            ended,
        })
    }
    /// The team's extensions `ended` are apart from the person's own again.
    pub(super) fn part(&self, link: &Link, ended: &[ExtensionCloudId]) -> Result<()> {
        let workspace = link.workspace.as_str();
        let registry = self.registry()?;
        for team in ended {
            shelve(self.profile, &registry, workspace, team.as_str(), &|take| self.mac.take(take))?;
        }
        self.change_registry(|registry| {
            ended.iter().for_each(|team| registry.keep_separate(workspace, team.as_str()));
            Ok(())
        })
    }
    /// Has this Mac do as the account's links say, now: an extension kept
    /// together with one of this team's is one folder, in the Library, on
    /// both lines. A pull does it with everything else it brings.
    pub(super) fn follow_links(&self, link: &Link, refs: &Refs, answers: &Answers) -> Step<()> {
        let links = self.links(link, refs)?;
        self.part(link, &links.ended)?;
        for line in &refs.extensions {
            let Some((_, own)) = links.new.iter().find(|(team, _)| *team == line.id) else {
                continue;
            };
            let (write, at) = self.together(link, line, own)?;
            let mut conflicts = Conflicts::default();
            self.incoming(&write, &at, answers, &mut conflicts)?;
            if !conflicts.is_empty() {
                return Err(Question::Conflicts(conflicts).ask().into());
            }
            self.take_in(&write, &answers.extensions)?;
            self.mac.extensions_changed();
        }
        Ok(())
    }
    /// Has the history of the person's `own` know what the team's extension
    /// on `line` has, with what was done to the team's here and not pushed.
    /// Its folder is to take both in.
    pub(super) fn together(
        &self,
        link: &Link,
        line: &ExtensionLine,
        own: &ExtensionCloudId,
    ) -> Result<(Write, Loaded)> {
        let (history, workspace) = (self.extensions(), link.workspace.as_str());
        let shelf = self.library(Some(&link.workspace), &line.id, &line.extension_id)?;
        let own_folder = self.library(None, own, &line.extension_id)?;
        let edited = |loaded: &Loaded| {
            let by = Author::person(None);
            history.record(&loaded.key, &loaded.folder, &by, "Edited on this Mac")
        };
        self.fetch_line(link, &own_folder.key, line.commit.0)?;
        edited(&own_folder)?;
        history.meet(&history.lock()?, &own_folder.key, workspace)?;
        let mut unsent = None;
        if shelf.folder.is_dir() {
            edited(&shelf)?;
            let (head, had) = (history.head(&shelf.key)?, history.line(&shelf.key, workspace)?);
            if let (Some(head), Some(had)) = (head, had)
                && !history.line_has(&shelf.key, workspace, head.tree)?
            {
                let base = history.merge_base(&shelf.key, head.id, had)?;
                let objects = history.objects_in(&shelf.key, &[head.tree])?;
                let frames = history.frames(&shelf.key, &objects)?;
                let held = history.lock()?;
                history.follow_tree(&held, &own_folder.key, SHELF, &frames, head.tree, base)?;
                unsent = Some(Sha1(head.tree));
            }
        }
        Ok((Write::together(line, workspace, own, unsent), own_folder))
    }
}
/// What of the account's links this Mac is still to do for a project.
#[derive(Debug, Default)]
pub(super) struct Links {
    /// The team's extension, and the person's own it is one with.
    pub new: Vec<(ExtensionCloudId, ExtensionCloudId)>,
    /// The team's that were kept together and aren't.
    pub ended: Vec<ExtensionCloudId>,
}

/// The person's copy is about to be no longer kept together with the team's
/// `team` of `workspace`: nothing changed the team's own folder meanwhile, so it gets the
/// version of the team's line the person's has, and projects go on with that.
pub(crate) fn shelve(
    profile: &Path,
    registry: &Registry,
    workspace: &str,
    team: &str,
    take: &dyn Fn(&Take<'_>) -> std::result::Result<Taken, String>,
) -> Result<()> {
    let own = registry.library_folder(Some(workspace), team).and_then(|own| registry.find(&own));
    let (Some(id), Some(own)) = (registry.team(workspace, team), own) else {
        return Ok(());
    };
    let history = History::new(profile);
    let Some(newest) = history.line(&own.key, workspace)? else {
        return Ok(());
    };
    let folder = registry.shelf(workspace, team, id)?;
    let root = folder.parent().ok_or(Error::Unexpected)?;
    let key = pm_ext_history::key(&folder, id);
    if history.line(&key, workspace)? != Some(newest) {
        history.copy_history(&history.lock()?, &own.key, newest, &key, workspace)?;
    }
    let choices = Choices::default();
    let taken = take(&Take { root, id, key: &key, line: workspace, undone: None, choices: &choices, by: &Author::app(), message: "Pulled" });
    // One edited there before the two were one: the next pull asks about it.
    taken.map(|_| ()).map_err(Error::Here)
}

/// `loaded`'s own id, as the cloud names it.
pub(super) fn cloud_id(loaded: &Loaded) -> Result<ExtensionCloudId> {
    ExtensionCloudId::new(&loaded.cloud_id).ok_or(Error::Unexpected)
}
