//! An extension of the person's own Library that joined a team's: two copies
//! with an id each. Kept separate, nothing done to one reaches the other.
//! Kept together, a change to either goes to both, which is the person's to
//! sign: it puts a team's code on their Macs, and theirs in front of a team.
use super::{
    Answers, Joining, Link, Loaded, Settled, Shared, Step,
    ask::{Conflicts, Extension, Question, Reply},
    lines::author,
    media::here,
};
use crate::{
    Error, Result,
    person::Action,
    wire::{ExtensionCloudId, ExtensionId, Sha1, Uuid, library::shown, sync::{ExtensionLine, Refs}},
};
use pm_ext_history::{
    Author, Choices,
    registry::{self, Place},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
const SHELF: &str = "shelf";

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
                let mine = (registry.library_folder(own.as_str()))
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
        let (name, _) = registry.team(team.as_str()).ok_or(Error::Unexpected)?;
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
        let yes = self.signed(&action, "keep your extension and your team’s together")?;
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
        if registry.library_folder(team.as_str()).is_some() {
            // The two are one already.
            return Ok(());
        }
        let known = registry.team(team.as_str());
        let known = known.and_then(|(id, at)| Some((ExtensionId::new(id)?, Uuid::new(at)?)));
        let absent = || Error::Here("This extension isn’t on this Mac yet.".into());
        let (name, workspace) = known.ok_or_else(absent)?;
        let shelf = self.library(team, &name)?;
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
                let why = "Yours is kept together with another team’s already.";
                return Err(Error::Here(why.into()).into());
            }
        }
        let readers = match together {
            true => Some(self.readers(&workspace, team, &own, answers)?),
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
            self.link_pair(&workspace, team, &own, &readers)?;
            // Another project's team is followed at that one's next pull.
            if let Some(link) = self.link()?.filter(|link| link.workspace == workspace) {
                self.follow_links(&link, &self.refs(&link)?, answers)?;
            }
        }
        Ok(())
    }
    /// The person's own extension `own` and the team's it is kept together
    /// with go their own ways again, each as it is. The person signs for it.
    pub fn keep_separate(&self, own: &ExtensionCloudId) -> Result<()> {
        let links = self.transfer.ask(|_| self.cloud.library())?.links;
        let Some(pair) = links.into_iter().find(|pair| pair.id == *own) else {
            return Ok(());
        };
        let team = pair.team;
        let action = Action::KeepSeparate {
            own: own.clone(),
            workspace: team.workspace_id,
            team: team.id.clone(),
        };
        let yes = self.signed(&action, "keep your extension and your team’s apart")?;
        self.cloud.keep_separate(own, yes)?;
        self.change_registry(|registry| {
            registry.keep_separate(team.id.as_str());
            Ok(())
        })?;
        self.mac.extensions_changed();
        Ok(())
    }
    /// Has this Mac do as the account's links say, wherever they were made:
    /// an extension kept together with one of this team's is one folder, in
    /// the Library, on both lines.
    pub(super) fn follow_links(&self, link: &Link, refs: &Refs, answers: &Answers) -> Step<()> {
        if refs.role.is_guest() {
            return Ok(());
        }
        let workspace = link.workspace.as_str();
        let links = self.transfer.ask(|_| self.cloud.library())?.links;
        let registry = self.registry()?;
        let ended: Vec<_> = (registry.together(workspace))
            .filter(|(team, _)| !links.iter().any(|link| link.team.id.as_str() == *team))
            .map(|(team, _)| team)
            .collect();
        self.change_registry(|registry| {
            ended.iter().for_each(|team| registry.keep_separate(team));
            registry.set_workspace(self.id(), workspace)
        })?;
        for pair in links.iter().filter(|pair| pair.team.workspace_id == link.workspace) {
            let line = refs.extensions.iter().find(|line| line.id == pair.team.id);
            let own = registry.library_folder(pair.id.as_str());
            let done = registry.together(workspace).any(|(team, _)| team == pair.team.id.as_str());
            if let (Some(line), Some(own), false) = (line, own, done)
                && own.file_name().is_some_and(|name| name == line.extension_id.as_str())
            {
                self.make_one(link, line, &pair.id, answers)?;
            }
        }
        Ok(())
    }
    /// Merges the team's extension on `line` into the person's `own`, with
    /// what was done to the team's here and not pushed.
    fn make_one(
        &self,
        link: &Link,
        line: &ExtensionLine,
        own: &ExtensionCloudId,
        answers: &Answers,
    ) -> Step<()> {
        let (history, workspace) = (self.extensions(), link.workspace.as_str());
        let shelf = self.library(&line.id, &line.extension_id)?;
        let own_folder = self.library(own, &line.extension_id)?;
        let edited = |loaded: &Loaded| {
            let by = Author::person(None);
            history.record(&loaded.key, &loaded.folder, &by, "Edited on this Mac")
        };
        let take = |name: &str, tree, by: &Author| -> Step<()> {
            match self.take_line(&own_folder, name, tree, by, &answers.extensions)? {
                None => Ok(()),
                Some(clashes) => {
                    let extension = Extension {
                        cloud_id: line.id.clone(),
                        id: line.extension_id.clone(),
                        tree: Sha1(tree),
                    };
                    let conflicts = Conflicts {
                        extensions: vec![(extension, clashes)],
                        ..Conflicts::default()
                    };
                    Err(Question::Conflicts(conflicts).ask().into())
                }
            }
        };
        self.fetch_line(link, &own_folder.key, line.commit.0)?;
        edited(&own_folder)?;
        history.meet(&history.lock()?, &own_folder.key, workspace)?;
        take(workspace, line.tree.0, &author(&line.by))?;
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
                drop(held);
                take(SHELF, head.tree, &self.author())?;
            }
        }
        self.change_registry(|registry| {
            registry.put_team(line.id.as_str(), line.extension_id.as_str(), workspace)?;
            registry.keep_together(line.id.as_str(), own.as_str());
            Ok(())
        })?;
        self.mac.extensions_changed();
        Ok(())
    }
}

/// `loaded`'s own id, as the cloud names it.
pub(super) fn cloud_id(loaded: &Loaded) -> Result<ExtensionCloudId> {
    ExtensionCloudId::new(&loaded.cloud_id).ok_or(Error::Unexpected)
}
