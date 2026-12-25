//! An extension at home in one workspace that joined another's: two copies
//! with an id each. Kept separate, nothing done to one reaches the other.
//! Kept together, a change to either goes to both, which is the person's to
//! sign: it puts others' code on their Macs, and theirs in front of others.
use super::{
    Answers, Joining, Link, Loaded, Settled, Shared, Step, Take, Taken,
    ask::{Conflicts, Extension, Question, Reply},
    lines::author,
    media::here,
};
use crate::{
    Error, Result,
    person::{Action, Pair},
    wire::{ExtensionCloudId, ExtensionId, Sha1, Uuid, sync::{ExtensionLine, Refs}},
};
use pm_ext_history::{
    Author, Choices, History,
    registry::{Place, Registry},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

/// The extension a workspace's copy was made from, until its line is there
/// and the two are linked if that is what the person chose.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Joined {
    pub own: ExtensionCloudId,
    pub together: bool,
}
/// The sidecar's member for them, by the team copy's id.
const JOINED: &str = "joined";
/// The line, here alone, of what was done to a workspace's copy on this Mac.
pub(crate) const SHELF: &str = "shelf";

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
        let (joined, registry) = (self.joined()?, self.registry()?);
        let mut links = BTreeMap::new();
        let mut out = vec![];
        for extension in extensions {
            let copied = joined.get(&extension.cloud_id).map(|joined| &joined.own);
            let own = copied.unwrap_or(&extension.cloud_id);
            let here = (registry.library_folder(None, own.as_str()))
                .and_then(|folder| registry.find(&folder))
                .is_some_and(|found| found.place == Place::Library);
            let home = registry.home(own.as_str()).filter(|_| here).and_then(Uuid::new);
            // At home in this workspace it goes there as itself: there is no
            // second copy.
            let home = home.filter(|home| *home != link.workspace);
            let can_keep_together = match &home {
                Some(home) => {
                    if !links.contains_key(home) {
                        let library = self.transfer.ask(|_| self.cloud.library(home))?;
                        links.insert(home.clone(), library.links);
                    }
                    !links[home].iter().any(|link| link.id == *own)
                }
                None => false,
            };
            out.push(Joining { can_keep_together, extension });
        }
        Ok(Question::Joins {
            workspace: project.workspace.name,
            extensions: out,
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
    /// Has the workspace's copy `team` and the extension it was made from change
    /// together from now on. The person signs for it.
    pub fn keep_together(&self, team: &ExtensionCloudId, answers: &Answers) -> Result<Settled> {
        Settled::of(self.keeping(team, answers))
    }
    fn keeping(&self, team: &ExtensionCloudId, answers: &Answers) -> Step<()> {
        let link = self.linked()?;
        if let Some(joined) = self.joined()?.remove(team) {
            let registry = self.registry()?;
            let home = registry.home(joined.own.as_str()).and_then(Uuid::new);
            let pair = Pair {
                workspace_id: home.ok_or(Error::Unexpected)?,
                id: joined.own,
                other_workspace_id: link.workspace.clone(),
                other_id: team.clone(),
            };
            let reaches = self.transfer.ask(|_| self.cloud.link_readers(&pair))?;
            let name = registry.team(link.workspace.as_str(), team.as_str()).ok_or(Error::Unexpected)?;
            let question = Question::KeepTogether {
                extension: name.to_owned(),
                reaches: reaches.clone(),
            };
            // Those in this workspace were named when it joined.
            let more = !reaches.readers.is_empty()
                || reaches.people.iter().any(|x| x.workspace_id != link.workspace && !x.people.is_empty());
            if self.person.is_none() || (more && answers.reply(question.clone())? != Reply::Yes) {
                return Err(question.ask().into());
            }
            let readers = reaches.shown();
            let action = Action::KeepTogether { pair: pair.clone(), readers: readers.clone() };
            let yes = self.signed(&action, "keep the two copies of this extension together")?;
            self.cloud.keep_together(&pair, &readers, yes)?;
            self.set_joined(team, None)?;
        }
        self.follow_links(&link, &self.refs(&link)?, answers)
    }
    /// Has this Mac do as the account's links say, wherever they were made:
    /// an extension kept together with one of this team's is one folder, in
    /// the Library, on both lines.
    pub(super) fn follow_links(&self, link: &Link, refs: &Refs, answers: &Answers) -> Step<()> {
        if refs.role.is_guest() {
            return Ok(());
        }
        let workspace = link.workspace.as_str();
        let mut links = self.transfer.ask(|_| self.cloud.library(&link.workspace))?.links;
        // The rest are at home here, and followed where their copies are.
        links.retain(|pair| pair.other.workspace_id == link.workspace);
        let registry = self.registry()?;
        let ended: Vec<_> = (registry.together(workspace))
            .filter(|(team, _)| !links.iter().any(|link| link.other.id.as_str() == *team))
            .map(|(team, _)| team)
            .collect();
        for team in &ended {
            shelve(self.profile, &registry, workspace, team, &|take| self.mac.take(take))?;
        }
        self.change_registry(|registry| {
            ended.iter().for_each(|team| registry.keep_separate(workspace, team));
            // One made from another workspace's still means that one's by
            // what it uses, until this library has them (`use_instead`).
            if registry.workspace(self.id()).is_none() {
                registry.set_workspace(self.id(), workspace)?;
            }
            Ok(())
        })?;
        for pair in &links {
            let line = refs.extensions.iter().find(|line| line.id == pair.other.id);
            // The Library holds one of a name, whichever id it had when they
            // were linked.
            let named = || {
                let roots = registry.library_roots();
                let mut there = roots.iter().rev().map(|root| root.join(pair.extension_id.as_str()));
                there.find(|folder| registry.find(folder).is_some_and(|found| found.cloud_id.starts_with("ext_")))
            };
            let own = registry.library_folder(None, pair.id.as_str()).or_else(named);
            let own = own.and_then(|own| Some((registry.find(&own)?.cloud_id, own)));
            let done = registry.together(workspace).any(|(team, _)| team == pair.other.id.as_str());
            if let (Some(line), Some((id, own)), false) = (line, own, done)
                && own.file_name().is_some_and(|name| name == line.extension_id.as_str())
                && let Some(id) = ExtensionCloudId::new(id)
            {
                self.make_one(link, line, &id, answers)?;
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
        let own_folder = self.library(None, own, &line.extension_id)?;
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
        history.record(&own_folder.key, &own_folder.folder, &Author::person(None), "Edited on this Mac")?;
        history.meet(&history.lock()?, &own_folder.key, workspace)?;
        take(workspace, line.tree.0, &author(&line.by))?;
        let shelf = from_shelf(self.profile, &link.workspace, &line.id, &line.extension_id, &own_folder.key)?;
        if let Some(tree) = shelf {
            take(SHELF, tree, &self.author())?;
        }
        self.change_registry(|registry| {
            registry.put_team(workspace, line.id.as_str(), line.extension_id.as_str())?;
            registry.keep_together(workspace, line.id.as_str(), own.as_str());
            Ok(())
        })?;
        self.mac.extensions_changed();
        Ok(())
    }
}

/// Brings what was done on this Mac to the folder projects load `workspace`'s
/// extension from, and is on no line, into the history `to` as [`SHELF`]: its
/// files, to be merged into the Library's folder. `None`: there is nothing.
pub(crate) fn from_shelf(
    profile: &Path,
    workspace: &Uuid,
    id: &ExtensionCloudId,
    name: &ExtensionId,
    to: &str,
) -> Result<Option<pm_ext_history::ObjectId>> {
    let (history, workspace) = (History::new(profile), workspace.as_str());
    let shelf = Registry::read(profile)?.shelf(workspace, id.as_str(), name.as_str())?;
    if !shelf.is_dir() {
        return Ok(None);
    }
    let key = pm_ext_history::key(&shelf, name.as_str());
    history.record(&key, &shelf, &Author::person(None), "Edited on this Mac")?;
    let (Some(head), Some(had)) = (history.head(&key)?, history.line(&key, workspace)?) else {
        return Ok(None);
    };
    if history.line_has(&key, workspace, head.tree)? {
        return Ok(None);
    }
    let there = match (history.head(to)?, history.line(to, SHELF)?) {
        (Some(newest), Some(seen)) if history.version(to, seen)?.tree == head.tree => {
            history.contains(to, newest.id, seen)?
        }
        _ => {
            let base = history.merge_base(&key, head.id, had)?;
            let frames = history.frames(&key, &history.objects_in(&key, &[head.tree])?)?;
            history.follow_tree(&history.lock()?, to, SHELF, &frames, head.tree, base)?;
            false
        }
    };
    Ok((!there).then_some(head.tree))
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
    let taken = take(&Take { root, id, key: &key, line: workspace, choices: &choices, by: &Author::app(), message: "Pulled" });
    // One edited there before the two were one: the next pull asks about it.
    taken.map(|_| ()).map_err(Error::Here)
}

/// `loaded`'s own id, as the cloud names it.
pub(super) fn cloud_id(loaded: &Loaded) -> Result<ExtensionCloudId> {
    ExtensionCloudId::new(&loaded.cloud_id).ok_or(Error::Unexpected)
}
