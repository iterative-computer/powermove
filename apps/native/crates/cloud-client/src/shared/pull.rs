//! A pull: what the others did comes here, merged with what this Mac has,
//! completely or not at all. Nothing the project uses changes before the
//! journal says "ready" (`pm_project_history::pull`); from then on it is
//! finished, now or when the project is next opened.
use super::{
    Answers, Asked, Link, Loaded, Settled, Shared, Step, Stop, Uses,
    ask::{Conflicts, Extension, Question, Side, Sides, font_clash},
    check::{Behind, makers},
    lines::author,
    lock::{EXTENSIONS, FONTS, FromStore, Lock, canonical},
    media::{self, Kind, Named, Places, named},
    lock_value, small,
    together::{Links, SHELF},
};
use crate::{
    Error, Result,
    transfer::{Fetched, Phase, Took, Wanted, fetch_files},
    wire::{
        ExtensionCloudId, ExtensionId, Sha1, Sha256, Uuid,
        sync::{ExtensionLine, Refs, Stamp},
    },
};
use pm_ext_history::{Author, Choices, HELD, Merge, ObjectId};
use pm_kernel::project_merge;
use pm_model::{
    Value,
    shared_tree::{self, Files, Media},
};
use pm_project_history::{
    SavedFile, With, Without,
    loads::{List, Says},
    pull::Pull as Journal,
    undone::{Brought, Held, PastPull},
};
use pm_text::project_fonts::{self, FontsLock, LockedFace};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::{Path, PathBuf},
};

const TRIES: usize = 5;
/// The staged answers to extensions' clashes.
const CHOICES: &str = "choices.json";

#[derive(Clone, Copy, Debug)]
pub struct Pull<'a> {
    pub answers: &'a Answers,
}
#[derive(Clone, Debug)]
pub enum Pulled {
    /// This Mac has all of it.
    Nothing,
    Done(Arrived),
    /// What to ask the person; pull again with the answers.
    Ask(Asked),
}
/// What a pull brought.
#[derive(Clone, Debug, Default)]
pub struct Arrived {
    /// The undo step's name.
    pub label: String,
    /// The versions the project went between: this Mac's own, with what was
    /// edited saved, and the one it is at now. `None` for one that wasn't
    /// here before.
    pub went: Option<(ObjectId, ObjectId)>,
    /// Extensions with new files, and who made them.
    pub extensions: Vec<(Extension, Stamp)>,
    /// Store extensions the project needs, for the app's own way of
    /// installing them.
    pub store: Vec<FromStore>,
    /// Used, and nobody could give them.
    pub missing: Vec<ExtensionId>,
    pub files: Vec<NotHere>,
    /// Why the rest of a branch that was never open here didn't come yet.
    pub rest: Option<Error>,
}
/// A file of the project this Mac couldn't get.
#[derive(Clone, Debug, PartialEq)]
pub struct NotHere {
    pub sha256: Sha256,
    pub name: String,
    pub why: Fetched,
}
enum Round {
    Done(Pulled),
    Again,
}

/// What the journal carries for the client: checked again when it is read.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Writes {
    /// Nothing came from the cloud: a branch was merged or gone over to.
    #[serde(default)]
    here: bool,
    /// The version the branch was at that this one was merged into on the way
    /// there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) onto: Option<Sha1>,
    extensions: Vec<Write>,
    /// The team's no longer kept together with the person's own.
    #[serde(default)]
    apart: Vec<ExtensionCloudId>,
    /// Copies of its own the project stops loading.
    ends: Vec<ExtensionCloudId>,
    uses: BTreeMap<String, String>,
    /// Where each arrived file is, by hash.
    pub(super) files: BTreeMap<Sha256, PathBuf>,
}
impl Writes {
    pub(super) fn here(files: BTreeMap<Sha256, PathBuf>, onto: Option<Sha1>) -> Self {
        Self { here: true, onto, files, ..Self::default() }
    }
}
/// Whether what was cut short is a switch or a merge of branches, which
/// [`Shared::finish_pull`] finishes with nobody signed in too.
pub fn left_here(pull: &Journal) -> bool {
    pull.writes.get("here") == Some(&true.into())
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Write {
    cloud_id: ExtensionCloudId,
    id: ExtensionId,
    place: Where,
    line: String,
    /// The version the project held and holds no more: where the folder
    /// still is that, it gets the line's files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    undone: Option<Sha1>,
    /// The line's files.
    tree: Sha1,
    /// They hold nothing a member hasn't accepted, or it is this account's.
    trust: bool,
    by: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Where {
    /// The person's own folder of it.
    Library,
    /// The person's own `own`, which the team's is kept together with from
    /// now on. `shelf`: what was done to the team's here and not pushed.
    Together { own: ExtensionCloudId, shelf: Option<Sha1> },
    Team { workspace: String },
    Copy { held: Option<Sha1> },
}
impl Write {
    /// `line` of the workspace, in the person's `own` folder.
    pub(super) fn together(line: &ExtensionLine, workspace: &str, own: &ExtensionCloudId, shelf: Option<Sha1>) -> Self {
        Self {
            cloud_id: line.id.clone(),
            id: line.extension_id.clone(),
            place: Where::Together { own: own.clone(), shelf },
            line: workspace.to_owned(),
            undone: None,
            tree: line.tree,
            trust: true,
            by: author(&line.by).name,
        }
    }
    fn extension(&self, tree: Sha1) -> Extension {
        Extension {
            cloud_id: self.cloud_id.clone(),
            id: self.id.clone(),
            tree,
        }
    }
}
/// What is known of one extension's side of a pull before anything changes.
struct Plan {
    write: Write,
    at: Loaded,
    by: Stamp,
}

impl Shared<'_> {
    pub fn pull(&self, pull: Pull<'_>) -> Result<Pulled> {
        // One that was cut short is this pull too.
        let mut finished = None;
        for _ in 0..TRIES {
            match self.pull_once(pull, &mut finished) {
                Ok(Round::Done(Pulled::Nothing)) => {
                    return Ok(finished.map_or(Pulled::Nothing, Pulled::Done));
                }
                Ok(Round::Done(pulled)) => return Ok(pulled),
                Ok(Round::Again) => {}
                Err(Stop::Ask(asked)) => return Ok(Pulled::Ask(*asked)),
                Err(Stop::Failed(error)) => return Err(error),
            }
        }
        Err(changing())
    }
    /// Finishes a pull that was cut short. Call it when the project opens. A
    /// question is one of [`Shared::pull`]'s: pull again with the answers.
    pub fn finish_pull(&self) -> Result<Settled> {
        Settled::of(self.finish(&Answers::default()).map(drop))
    }
    /// Gives up on one that can't be finished. A switch whose document is in
    /// place is finished all the same: the project is the other branch's
    /// then, and nothing of it belongs on this one. One that can't be read may
    /// be such a one: it stays, and no version is made meanwhile.
    pub fn set_aside(&self) -> Result<()> {
        if let Some(pull) = self.history.pull()?
            && pull.crossed(&self.mac.says().map_err(Error::Here)?.project)
        {
            return self.finish_pull().map(drop);
        }
        self.history.set_aside()?;
        self.loads_follow()
    }
    pub(super) fn finish(&self, answers: &Answers) -> Step<Option<Arrived>> {
        let Some(pull) = self.history.pull()? else {
            return Ok(None);
        };
        if !self.signed_in() && !left_here(&pull) {
            return Err(Error::SignedOut.into());
        }
        let mut finish = Finish {
            shared: self,
            answers,
            asked: Conflicts::default(),
            edited: false,
            back: false,
        };
        let done = self.history.finish(&mut finish);
        if finish.back {
            self.history.set_aside()?;
            return Ok(None);
        }
        if !finish.asked.is_empty() {
            return Err(Question::Conflicts(finish.asked).ask().into());
        }
        done?;
        if finish.edited {
            self.mac.save_again().map_err(Error::Here)?;
        }
        Ok(Some(Arrived {
            label: pull.label,
            went: pull.from.map(|from| (from, pull.to)),
            store: self.lock_of(Some(pull.to))?.store(),
            missing: self.not_here(&self.lock_of(Some(pull.to))?)?,
            ..Arrived::default()
        }))
    }
    fn pull_once(&self, pull: Pull<'_>, finished: &mut Option<Arrived>) -> Step<Round> {
        self.transfer.phase(Phase::Preparing);
        if let Some(arrived) = self.finish(pull.answers)? {
            *finished = Some(arrived);
        }
        let (link, refs) = self.refs()?;
        let Some(cloud) = refs.project.as_ref().map(|project| project.commit.0) else {
            if self.arriving()? {
                // A guest gets the project once a member lets them read its
                // extensions, and a push asks for that.
                let why = match refs.role.is_guest() {
                    true => "Its extensions aren’t open to guests yet. Ask someone in its workspace to push it once more and let guests read them.",
                    false => "Nothing was pushed to this project yet.",
                };
                return Err(Error::Here(why.into()).into());
            }
            return Ok(Round::Done(Pulled::Nothing));
        };
        let there = self.there(&refs)?;
        let links = self.links(&link, &refs)?;
        let arriving = self.arriving()?;
        if arriving && !self.mac.says().map_err(Error::Here)?.arriving {
            self.find_again(&link)?;
            return Ok(Round::Again);
        }
        let held = Held::by(&self.mac.says().map_err(Error::Here)?.project);
        let uses = if arriving { Uses::default() } else { self.save(&refs)? };
        let from = self.history.head()?;
        let open = self.mac.open().map_err(Error::Here)?;
        if Held::by(&open.project) != held {
            // Undone or redone in between: the newest version may not say so.
            return Ok(Round::Again);
        }
        let at = open.at;
        self.fetch_project(&link, cloud)?;

        let mut conflicts = Conflicts::default();
        // One that is still arriving has nothing of its own.
        let own = from.map_or(Ok(Files::new()), |from| self.history.files(from))?;
        // A pull that was undone isn't pulled: what it brought comes again.
        let undone = self.undone(held.pulled)?;
        let ours = self.again(&own, &undone, pull.answers, &mut conflicts)?;
        // Nothing of a history the others don't have goes along: that is only
        // where this Mac came from.
        let related = match from {
            Some(from) => self.history.merge_base(from, cloud)?.is_some(),
            None => true,
        };
        let (mut base, mut without) = (None, Without::new());
        if let Some(from) = from {
            let mut ours = self.history.side(from)?;
            self.history.again(&mut ours, &undone)?;
            (base, without) = self.base(&ours, &self.history.side(cloud)?, With::Same)?;
        }
        let theirs = match base {
            // Nothing new in the project itself.
            Some(base) if base == cloud => None,
            _ => {
                let files = self.history.files(cloud)?;
                shared_tree::check_format(&files).map_err(media::here)?;
                shared_tree::join(&files, &Value::Null).map_err(media::here)?;
                Some(files)
            }
        };
        let base_files = match base {
            Some(base) if theirs.is_some() => self.history.files(base)?,
            _ => Files::new(),
        };
        let theirs = theirs.as_ref().unwrap_or(&ours);
        let lock = |files: &Files| Lock::read(files.get(EXTENSIONS).map(Vec::as_slice));
        let before = lock(&base_files)?;
        let mine = lock(&ours)?;
        let mut locked = Lock::merge(&before, &mine, &lock(theirs)?);
        // What was let go of here before it came stays with the library's.
        let (registry, branch) = (self.registry()?, self.history.branch()?);
        for (id, entry) in &mut locked.entries {
            let comes = entry.hold.is_some() && mine.entries.get(id).is_none_or(|mine| mine.hold.is_none());
            if comes && registry.was_let_go(self.id(), branch.as_str(), id.as_str(), entry.tree.0) {
                entry.set_hold(None);
                if let Some(line) = refs.extensions.iter().find(|line| line.id == *id) {
                    entry.set_tree(line.tree);
                }
            }
        }
        // What no version names yet is the project's all the same, unless
        // theirs brings one of that name.
        for (id, entry) in Lock::of(&uses.lock)?.entries {
            let theirs = locked.entries.values().any(|x| x.id == entry.id);
            if uses.joining.contains(&id) && !theirs {
                locked.entries.insert(id, entry);
            }
        }
        let (plans, mut missing) =
            self.plan(&link, &refs, &uses, &links, &before, &mut locked, pull.answers, &mut conflicts)?;

        let merges = from.is_some() && base != Some(cloud) && base != from;
        // With nothing new in it, it still has to go on from the others' own.
        let again = base == Some(cloud) && (!undone.is_empty() || !related);
        let mut files = theirs.clone();
        let mut fonts = media::fonts(theirs)?;
        if merges {
            let merged = project_merge::merge(&base_files, &ours, theirs, &pull.answers.project)
                .map_err(media::here)?;
            files = merged.files;
            conflicts.project.extend(merged.conflicts);
            conflicts.sides = from.map(|ours| Sides { base, ours, theirs: cloud });
            let ours = media::fonts(&ours)?;
            let (both, clashes) = project_fonts::merge(&media::fonts(&base_files)?, &ours, &fonts);
            fonts = settle_fonts(both, clashes, pull.answers, &mut conflicts);
        }
        if !conflicts.is_empty() {
            return Err(Question::Conflicts(conflicts).ask().into());
        }
        let ends = self.ends(&locked, &refs)?;
        if base == Some(cloud) && !again && plans.is_empty() && ends.is_empty() {
            self.part(&link, &links.ended)?;
            if there {
                self.history.set_cloud_head(cloud)?;
            }
            return Ok(Round::Done(Pulled::Nothing));
        }

        let (label, behind) = self.label(&link, base, cloud, &undone, &plans)?;
        let to = if let Some(from) = from.filter(|_| merges || again) {
            let mut known = locked.clone();
            known.entries.retain(|id, _| !uses.joining.contains(id));
            files.insert(EXTENSIONS.into(), known.bytes());
            files.insert(FONTS.into(), canonical(&fonts.to_value()));
            let (parents, whole) = if related { (vec![from, cloud], None) } else { (vec![cloud], Some(from)) };
            self.history.commit_merge(files.clone(), parents, whole, without, &self.author(), &label)?
        } else if let Some(from) = from.filter(|_| base != from) {
            files.clone_from(&ours);
            from
        } else {
            cloud
        };
        let (arrived, not_here) = self.bring_files(&link, &own, &files)?;

        // Everything is here. From the last look on, nothing may have moved.
        let stage = self.history.stage()?;
        if self.history.head()? != from
            || self.mac.says().map_err(Error::Here)?.at != at
            || plans.iter().any(|plan| self.moved(plan))
        {
            return Ok(Round::Again);
        }
        let mut uses_now: BTreeMap<String, String> =
            locked.entries.iter().map(|(id, e)| (id.to_string(), e.id.to_string())).collect();
        uses_now.extend(plans.iter().map(|p| (p.write.cloud_id.to_string(), p.write.id.to_string())));
        uses_now.extend(locked.store().into_iter().map(|x| (format!("store:{}", x.repo), x.id)));
        let writes = Writes {
            extensions: plans.iter().map(|plan| plan.write.clone()).collect(),
            apart: links.ended,
            ends,
            uses: uses_now,
            files: arrived,
            ..Writes::default()
        };
        let choices = serde_json::to_vec(&pull.answers.extensions).map_err(media::here)?;
        std::fs::write(stage.dir().join(CHOICES), choices).map_err(media::here)?;
        let writes = serde_json::to_value(writes).map_err(media::here)?;
        let brought = Brought {
            before: held.pulled,
            merged: held.merged,
            changes: behind.changes.max(1),
            by: makers(&behind.by),
        };
        stage.ready(to, there.then_some(cloud), &label, brought, writes)?;
        if self.finish(pull.answers)?.is_none() {
            return Ok(Round::Again);
        }
        // What nobody sent, as far as this window can say, and once.
        let now = lock_value(self.history.file(to, EXTENSIONS)?.as_deref());
        if let Ok(uses) = self.mac.uses(&now) {
            let lacks = self.lacks(&uses, &locked)?;
            missing.extend(lacks.iter().filter_map(ExtensionId::new));
            self.tell_lacks(lacks)?;
        }
        Ok(Round::Done(Pulled::Done(Arrived {
            label,
            went: from.map(|from| (from, to)),
            extensions: (plans.into_iter())
                .map(|plan| {
                    let extension = Extension {
                        cloud_id: plan.write.cloud_id,
                        id: plan.write.id,
                        tree: plan.write.tree,
                    };
                    (extension, plan.by)
                })
                .collect(),
            store: locked.store(),
            missing,
            files: not_here,
            rest: None,
        })))
    }

    /// What each extension's folder will take in. The lock then says what the
    /// folders will have. `before`: the last lock both had.
    fn plan(
        &self,
        link: &Link,
        refs: &Refs,
        uses: &Uses,
        links: &Links,
        before: &Lock,
        locked: &mut Lock,
        answers: &Answers,
        conflicts: &mut Conflicts,
    ) -> Result<(Vec<Plan>, Vec<ExtensionId>)> {
        let guest = refs.role.is_guest();
        // As it will be: the team's own folder of one no longer kept together.
        let mut registry = self.registry()?;
        links.ended.iter()
            .for_each(|team| registry.keep_separate(link.workspace.as_str(), team.as_str()));
        let mut plans = vec![];
        let mut held = BTreeSet::new();
        // A branch only this Mac has goes on from its own.
        let stands = match self.there(refs)? {
            true => None,
            false => Some(self.lock_of(refs.project.as_ref().map(|project| project.commit.0))?),
        };
        for version in &refs.held {
            let of = |lock: &Lock| lock.entries.get(&version.id).is_some_and(|entry| entry.tree == version.tree);
            if stands.as_ref().is_some_and(|lock| !of(lock)) {
                continue;
            }
            // One only this Mac let go of, or never held, stays as it is.
            if locked.entries.get(&version.id).is_none_or(|entry| entry.hold.is_none()) {
                continue;
            }
            held.insert(version.id.clone());
            let at = self.own_copy(&version.id, &version.extension_id)?;
            let copy = registry.copy(self.id(), version.id.as_str());
            // What the folder has of one it held before or, a guest's, of
            // the workspace's is no change to what it holds now.
            let left = match self.record_edits(&at)?.filter(|_| copy.is_none_or(|copy| copy.held.is_none())) {
                Some(tree) if copy.is_none() || self.extensions().line_has(&at.key, link.workspace.as_str(), tree)? => {
                    Some(Sha1(tree))
                }
                _ => None,
            };
            let write = Write {
                cloud_id: version.id.clone(),
                id: version.extension_id.clone(),
                place: Where::Copy { held: version.base },
                line: HELD.into(),
                undone: left,
                tree: version.tree,
                trust: version.guests.trusted_by(&self.account.id),
                by: author(&version.by).name,
            };
            self.fetch_held(link, &at.key, HELD, version)?;
            self.change_registry(|registry| {
                registry.note_arrival(self.id(), write.cloud_id.as_str(), version.tree.0, write.trust)
            })?;
            plans.push((write, at, version.by.clone()));
        }
        for line in &refs.extensions {
            let ours = locked.entries.get(&line.id).is_some_and(|entry| entry.hold.is_some());
            if held.contains(&line.id) || ours {
                continue;
            }
            if let Some((_, own)) = links.new.iter().find(|(team, _)| *team == line.id) {
                let (write, at) = self.together(link, line, own)?;
                plans.push((write, at, line.by.clone()));
                continue;
            }
            let (at, place) = if guest {
                (self.own_copy(&line.id, &line.extension_id)?, Where::Copy { held: None })
            } else {
                let at = self.library_in(&registry, Some(&link.workspace), &line.id, &line.extension_id)?;
                let place = if self.is_library(&at)? {
                    Where::Library
                } else {
                    Where::Team { workspace: link.workspace.to_string() }
                };
                (at, place)
            };
            self.fetch_line(link, &at.key, line.commit.0)?;
            let write = Write {
                cloud_id: line.id.clone(),
                id: line.extension_id.clone(),
                undone: (matches!(place, Where::Copy { .. }))
                    .then(|| before.entries.get(&line.id).filter(|entry| entry.hold.is_some()))
                    .flatten()
                    .map(|entry| entry.tree),
                place,
                line: link.workspace.to_string(),
                tree: line.tree,
                trust: true,
                by: author(&line.by).name,
            };
            plans.push((write, at, line.by.clone()));
        }
        let mut out = vec![];
        for (write, at, by) in plans {
            // The files may be there already, and it doesn't load them yet.
            let lets_in = held.contains(&write.cloud_id)
                && self.registry()?.copy(self.id(), write.cloud_id.as_str()).is_none();
            let after = self.incoming(&write, &at, answers, conflicts)?;
            let Some(after) = after.or(lets_in.then_some(write.tree.0)) else {
                continue;
            };
            // The lock follows the folder only where it has more than the
            // others do.
            if let Some(entry) = locked.entries.get_mut(&write.cloud_id)
                && (after != write.tree.0 || links.ended.contains(&write.cloud_id))
            {
                entry.set_tree(Sha1(after));
            }
            out.push(Plan { write, at, by });
        }
        let known = |id: &ExtensionCloudId| {
            refs.extensions.iter().any(|line| line.id == *id)
                || held.contains(id)
                || uses.loaded.iter().any(|loaded| loaded.cloud_id == id.as_str())
        };
        let missing = (locked.entries.iter())
            .filter(|(id, _)| !known(id))
            .map(|(_, entry)| entry.id.clone())
            .collect();
        Ok((out, missing))
    }
    pub(super) fn is_library(&self, at: &Loaded) -> Result<bool> {
        Ok(self.registry()?.library_roots().iter().any(|root| at.folder.starts_with(root)))
    }
    /// The files `at` will have once it takes `write`'s line in; `None` when
    /// it has them.
    pub(super) fn incoming(
        &self,
        write: &Write,
        at: &Loaded,
        answers: &Answers,
        conflicts: &mut Conflicts,
    ) -> Result<Option<ObjectId>> {
        let history = self.extensions();
        let held = history.lock()?;
        if !at.folder.is_dir() {
            return Ok(Some(write.tree.0));
        }
        history.record(&at.key, &at.folder, &Author::person(None), pm_ext_history::EDITED)?;
        let mut clashed = |tree: Sha1, clashes| {
            conflicts.extensions.push((write.extension(tree), clashes));
            Ok(Some(write.tree.0))
        };
        let undone = write.undone.map(|undone| undone.0);
        let incoming =
            history.incoming_over(&held, &at.key, &write.line, undone, &answers.extensions)?;
        let Where::Together { shelf, .. } = &write.place else {
            return match incoming.map(|incoming| incoming.merge) {
                Some(Merge { tree: Some(tree), .. }) => Ok(Some(tree)),
                Some(merge) => clashed(write.tree, merge.clashes),
                None => Ok(None),
            };
        };
        // Then what was done to the team's here, on top of that.
        let head = history.head(&at.key)?.ok_or(Error::Unexpected)?;
        let (mut ours, mut tree) = (head.id, head.tree);
        if let Some(incoming) = incoming {
            let Some(merged) = incoming.merge.tree else {
                return clashed(write.tree, incoming.merge.clashes);
            };
            let (parents, by) = (incoming.parents(), Author::app());
            ours = history.commit_aside(&at.key, &at.folder, merged, &parents, &by, "Pulled")?;
            tree = merged;
        }
        let Some(shelf) = *shelf else {
            return Ok(Some(tree));
        };
        match history.incoming_on(&at.key, ours, SHELF, &answers.extensions)? {
            None => Ok(Some(tree)),
            Some(incoming) => match incoming.merge.tree {
                Some(tree) => Ok(Some(tree)),
                None => clashed(shelf, incoming.merge.clashes),
            },
        }
    }
    /// Has the folder of `write` take its line in, and this Mac know the
    /// extension by it. Finds nothing to do when it was done before.
    pub(super) fn take_in(&self, write: &Write, choices: &Choices) -> Step<()> {
        let (cloud_id, id) = (write.cloud_id.as_str(), write.id.as_str());
        let at = match &write.place {
            Where::Together { own, .. } => self.library(None, own, &write.id)?,
            // What this account brought to another's project.
            Where::Library if write.line == HELD => {
                if self.registry()?.library_folder(None, cloud_id).is_none() {
                    // They removed theirs since.
                    return Ok(());
                }
                self.library(None, &write.cloud_id, &write.id)?
            }
            Where::Library | Where::Team { .. } => {
                let workspace = Uuid::new(&write.line).ok_or(Error::Unexpected)?;
                self.library(Some(&workspace), &write.cloud_id, &write.id)?
            }
            Where::Copy { .. } => self.own_copy(&write.cloud_id, &write.id)?,
        };
        let library = self.is_library(&at)?;
        let before = at.folder.is_dir();
        let trusted = !before
            || self.registry()?.copy(self.id(), cloud_id).is_some_and(|copy| copy.trusted);
        self.change_registry(|registry| {
            match &write.place {
                Where::Together { .. } => {}
                Where::Library | Where::Team { .. } if library => {}
                Where::Library | Where::Team { .. } => {
                    registry.put_team(&write.line, cloud_id, id)?;
                }
                Where::Copy { held } => {
                    let held = held.map(|held| held.to_string());
                    registry.put_copy(self.id(), cloud_id, id, held.as_deref())?;
                }
            }
            Ok(())
        })?;
        let undone = write.undone.map(|undone| undone.0);
        let take = |line: &str, tree: Sha1, by: &Author| -> Step<()> {
            match self.take_line_over(&at, line, undone, tree.0, by, choices)? {
                None => Ok(()),
                Some(clashes) => {
                    let conflicts = Conflicts {
                        extensions: vec![(write.extension(tree), clashes)],
                        ..Conflicts::default()
                    };
                    Err(Question::Conflicts(conflicts).ask().into())
                }
            }
        };
        take(&write.line, write.tree, &Author::person(Some(&write.by)))?;
        if let Where::Together { own, shelf } = &write.place {
            if let Some(shelf) = shelf {
                take(SHELF, *shelf, &self.author())?;
            }
            self.change_registry(|registry| {
                registry.put_team(&write.line, cloud_id, id)?;
                registry.keep_together(&write.line, cloud_id, own.as_str());
                Ok(())
            })?;
        }
        let now = self.extensions().head(&at.key)?.map(|head| head.tree);
        if let (Where::Copy { .. }, Some(now)) = (&write.place, now) {
            self.change_registry(|registry| {
                if write.trust && (trusted || now == write.tree.0) {
                    registry.trust_copy(self.id(), cloud_id, now)?;
                } else {
                    registry.note_arrival(self.id(), cloud_id, now, false)?;
                }
                Ok(())
            })?;
        }
        if let Some(now) = now {
            self.settled(cloud_id, Some(now))?;
        }
        Ok(())
    }
    /// Whether the folder changed since it was looked at.
    fn moved(&self, plan: &Plan) -> bool {
        let now = pm_ext_history::read_folder(&plan.at.folder)
            .and_then(|files| pm_ext_history::registry::tree_of(&files));
        let head = self.extensions().head(&plan.at.key);
        plan.at.folder.is_dir()
            && !matches!((now, head), (Ok(now), Ok(Some(head))) if head.tree == now)
    }
    /// The project's own copies that the lock no longer holds. A guest's
    /// project keeps every extension it uses as one.
    fn ends(&self, locked: &Lock, refs: &Refs) -> Result<Vec<ExtensionCloudId>> {
        let registry = self.registry()?;
        let ended = |id: &ExtensionCloudId| match locked.entries.get(id) {
            Some(entry) => entry.hold.is_none() && !refs.role.is_guest(),
            None => true,
        };
        Ok((registry.own_copies(self.id()))
            .filter_map(|(id, _)| ExtensionCloudId::new(id))
            .filter(|id| ended(id) && !refs.extensions.iter().any(|x| x.id == *id && refs.role.is_guest()))
            .collect())
    }

    /// "Pulled changes from Chike", by the server's record of who pushed. How
    /// many isn't said: what is counted here are versions, and the person was
    /// shown what is different.
    fn label(
        &self,
        link: &Link,
        base: Option<ObjectId>,
        cloud: ObjectId,
        undone: &[PastPull],
        plans: &[Plan],
    ) -> Result<(String, Behind)> {
        let mut behind = Behind::default();
        if base == Some(cloud) && undone.is_empty() {
            let names: BTreeSet<_> = plans.iter().map(|plan| plan.write.id.as_str()).collect();
            let label = match names.into_iter().collect::<Vec<_>>()[..] {
                [one] => format!("Updated {one}"),
                ref all => format!("Updated {} extensions", all.len()),
            };
            return Ok((label, behind));
        }
        if base != Some(cloud) {
            (behind.changes, behind.by, behind.mine) = self.behind(link, base)?;
        }
        behind.again(&undone.iter().collect::<Vec<_>>());
        Ok((format!("Pulled changes{}", super::check::from(&behind.by)), behind))
    }
    /// The pulls a project that says it holds `held` was taken back from, the
    /// oldest first.
    pub(super) fn undone(&self, held: Option<ObjectId>) -> Result<Vec<PastPull>> {
        let last = self.history.pulls()?.last().map(|pull| pull.to);
        Ok(self.history.undone_since(last, held)?)
    }
    /// `ours` with what each of `undone` had brought in it again.
    pub(super) fn again(
        &self,
        ours: &Files,
        undone: &[PastPull],
        answers: &Answers,
        conflicts: &mut Conflicts,
    ) -> Result<Files> {
        let mut ours = ours.clone();
        for pull in undone {
            let (was, is) = (self.history.files(pull.from)?, self.history.files(pull.to)?);
            let lock = |files: &Files| Lock::read(files.get(EXTENSIONS).map(Vec::as_slice));
            let locked = Lock::merge(&lock(&was)?, &lock(&ours)?, &lock(&is)?);
            let (both, clashes) =
                project_fonts::merge(&media::fonts(&was)?, &media::fonts(&ours)?, &media::fonts(&is)?);
            let merged =
                project_merge::merge(&was, &ours, &is, &answers.project).map_err(media::here)?;
            conflicts.project.extend(merged.conflicts);
            ours = merged.files;
            ours.insert(EXTENSIONS.into(), locked.bytes());
            let fonts = settle_fonts(both, clashes, answers, conflicts);
            ours.insert(FONTS.into(), canonical(&fonts.to_value()));
        }
        Ok(ours)
    }

    /// Makes the shared version `cloud` the open project, saved, in place of
    /// this file's own `from`.
    pub(super) fn open_shared(&self, link: &Link, from: ObjectId, cloud: ObjectId) -> Result<()> {
        let (ours, files) = (self.history.files(from)?, self.history.files(cloud)?);
        shared_tree::check_format(&files).map_err(media::here)?;
        let (arrived, _) = self.bring_files(link, &ours, &files)?;
        let (changes, by, _) = self.behind(link, None)?;
        for _ in 0..TRIES {
            let open = self.mac.open().map_err(Error::Here)?;
            let held = Held::by(&open.project);
            let split = shared_tree::split(&open.project).map_err(media::here)?;
            let local = self.history.with_local(&split.local)?;
            let project = joined(self, &files, &local, &open.project, Held { pulled: Some(cloud), ..held }, &arrived)?;
            let brought = Brought { before: held.pulled, merged: held.merged, changes: changes.max(1), by: makers(&by) };
            self.history.note_pull(from, cloud, &brought)?;
            let label = "Open the shared version";
            let fonts = media::fonts(&files)?;
            if self.mac.replace(project, &fonts, label, open.at).map_err(Error::Here)? {
                self.mac.save().map_err(Error::Here)?;
                return Ok(());
            }
        }
        Err(changing())
    }

    /// What this Mac has of the project: `ours`, and each branch as it was
    /// left here. A file only these name was seen to before.
    pub(super) fn left_here(&self, ours: &Files) -> Result<Vec<Files>> {
        let tips: BTreeSet<_> = self.history.made_here()?.into_iter().map(|(tip, _)| tip).collect();
        let mut out = vec![ours.clone()];
        for tip in tips {
            out.push(self.history.files(tip)?);
        }
        Ok(out)
    }
    /// Fetches the files the project now names that this Mac can't find.
    /// Where each is, and those nobody could give.
    pub(super) fn bring_files(
        &self,
        link: &Link,
        ours: &Files,
        files: &Files,
    ) -> Result<(BTreeMap<Sha256, PathBuf>, Vec<NotHere>)> {
        let (mut before, now) = (named(ours)?, named(files)?);
        let mut had = vec![shared_tree::media(ours).map_err(media::here)?];
        if now.keys().any(|sha256| !before.contains_key(sha256)) {
            for left in &self.left_here(ours)?[1..] {
                before.extend(named(left)?);
                had.push(shared_tree::media(left).map_err(media::here)?);
            }
        }
        let open = self.mac.open().map_err(Error::Here)?;
        let places = Places::look(self.profile, &self.history, &open.project)?;
        let downloaded = media::kept(self.history.dir());
        // One the project had is where it was, also when that is the
        // person's own disk and the disk is away.
        let wanted: Vec<(Sha256, Named)> = (now.into_iter())
            .filter(|(sha256, file)| {
                file.kind != Kind::Small
                    && (!before.contains_key(sha256)
                        || !places.persons(sha256, &downloaded)
                            && places.outgoing(sha256, file).is_err())
            })
            .collect();
        // Said before they are there, so no clean-up takes one in between.
        media::keep(&self.history, wanted.iter().map(|(sha256, _)| sha256))?;
        let mut gave = BTreeSet::new();
        let mut named: BTreeSet<_> =
            wanted.iter().map(|(sha256, _)| sha256.to_string()).collect();
        // Where a small copy came, the whole file is on its way, and nobody
        // waits for it.
        let frames = small::frames(files)?;
        let lacks: BTreeSet<_> = (wanted.iter().map(|(sha256, _)| sha256))
            .filter(|sha256| places.own(sha256).is_none() && !frames.contains(sha256))
            .cloned()
            .collect();
        let small = self.bring_small(link, files, &places, &lacks, &mut gave, &mut named)?;
        let (later, wanted): (Vec<_>, Vec<_>) =
            wanted.into_iter().partition(|(sha256, _)| small.contains_key(sha256));
        let mut at: BTreeMap<Sha256, PathBuf> = (later.into_iter())
            .map(|(sha256, file)| {
                let to = media::footage(self.profile, &sha256, &file.name);
                (sha256, to)
            })
            .collect();
        let ask: Vec<Wanted> =
            wanted.iter().map(|(sha256, file)| small::wanted(sha256, file)).collect();
        let incoming = media::incoming(self.profile);
        let (here, own) = (|x: &Sha256| places.whole(x), |x: &Sha256| places.own(x));
        let mut got =
            fetch_files(self.cloud, &link.project, &ask, &incoming, &here, &own, self.transfer)?;
        let fonts = media::fonts(files)?;
        for ((sha256, file), got) in wanted.iter().zip(&mut got) {
            if let Fetched::Here(path) = got
                && file.kind == Kind::Font
                && !media::is_font(&fonts, sha256, path)
            {
                if path.starts_with(&incoming) {
                    let _ = std::fs::remove_file(path);
                }
                *got = Fetched::Unreadable;
            }
        }
        let mut not_here = vec![];
        for ((sha256, file), got) in wanted.into_iter().zip(got) {
            if let Fetched::Own(path) = got {
                // As it was: theirs, and still nobody else's to have.
                named.remove(sha256.as_str());
                at.insert(sha256, path);
                continue;
            }
            let Fetched::Here(path) = got else {
                if matches!(got, Fetched::Drive(_)) && file.kind != Kind::Font {
                    // A sequence whose frames stay on a drive plays from its
                    // small copy, which comes next.
                    if frames.contains(&sha256) {
                        continue;
                    }
                    // It has its place already, for [`Shared::fetch_rest`] to
                    // fill once whoever has it may send it.
                    let to = media::footage(self.profile, &sha256, &file.name);
                    at.insert(sha256.clone(), to);
                }
                // The comment itself says that it isn't here yet.
                if file.kind == Kind::Comment {
                    continue;
                }
                not_here.push(NotHere {
                    sha256,
                    name: file.name,
                    why: got,
                });
                continue;
            };
            let to = match file.kind {
                Kind::Font => media::font(self.profile, &sha256),
                // By a name that says what kind of file it is.
                _ if path.starts_with(&incoming) || file.kind == Kind::Comment => {
                    media::footage(self.profile, &sha256, &file.name)
                }
                _ => path.clone(),
            };
            if to != path {
                small::place(&path, &to, &file.name)?;
                if path.starts_with(&incoming) {
                    let _ = std::fs::remove_file(&path);
                }
            }
            if file.kind == Kind::Font {
                self.history.fonts().keep(sha256.as_str(), &to)?;
            }
            gave.insert(sha256.to_string());
            at.insert(sha256, to);
        }
        // A sequence with other frames gets a folder of its own with all of
        // them.
        for (asset, media) in shared_tree::media(files).map_err(media::here)? {
            let changed = !had.iter().any(|had| had.get(&asset) == Some(&media));
            let Media::Sequence(sequence) = media else {
                continue;
            };
            let frames: Vec<_> =
                sequence.frames.iter().filter_map(|(_, sha256, _)| Sha256::new(sha256)).collect();
            if changed || frames.iter().any(|sha256| at.contains_key(sha256)) {
                for sha256 in frames {
                    if let Entry::Vacant(place) = at.entry(sha256)
                        && let Some(path) = places.own(place.key())
                    {
                        place.insert(path);
                    }
                }
            }
        }
        // Before the project that names them is anywhere.
        self.history.came(&gave, &named)?;
        Ok((at, not_here))
    }
}
pub(super) fn settle_fonts(
    mut both: FontsLock,
    clashes: Vec<project_fonts::Clash>,
    answers: &Answers,
    conflicts: &mut Conflicts,
) -> FontsLock {
    for clash in clashes {
        match answers.fonts.get(&font_clash(&clash)) {
            Some(Side::Ours) => {}
            Some(Side::Theirs) => {
                let theirs: LockedFace = clash.theirs.clone();
                both.insert(&clash.family, &clash.style, theirs);
            }
            None => conflicts.fonts.push(clash),
        }
    }
    both
}

/// The steps of a pull that is ready. Each finds its own work done when it
/// is run again.
pub(super) struct Finish<'a, 'b> {
    pub(super) shared: &'a Shared<'b>,
    answers: &'a Answers,
    /// What was changed here since the pull was ready and clashes with it.
    asked: Conflicts,
    /// The project has edits of the person's that the pulled version hasn't.
    pub(super) edited: bool,
    /// It was changed before any of this was done: it stays as it is.
    pub(super) back: bool,
}
pub(super) type Done<T> = std::result::Result<T, String>;
pub(super) fn said(error: impl Into<Error>) -> String {
    error.into().to_string()
}
impl Finish<'_, '_> {
    pub(super) fn writes(&self, pull: &Journal) -> Done<Writes> {
        serde_json::from_value(pull.writes.clone())
            .map_err(|_| "What was pulled can’t be read any more.".into())
    }
    /// Stops here: nothing is changed until the person decided.
    fn ask<T>(&mut self, conflicts: Conflicts) -> Done<T> {
        self.asked = conflicts;
        Err("It waits for an answer.".into())
    }
}
impl pm_project_history::pull::Steps for Finish<'_, '_> {
    fn extensions(&mut self, pull: &Journal, stage: &Path) -> Done<()> {
        let writes = self.writes(pull)?;
        if writes.here {
            // They change with the document.
            return Ok(());
        }
        let choices = std::fs::read(stage.join(CHOICES)).unwrap_or_default();
        let mut choices: Choices = serde_json::from_slice(&choices).unwrap_or_default();
        choices.extend(self.answers.extensions.clone());
        let shared = self.shared;
        let link = shared.linked().map_err(said)?;
        shared.part(&link, &writes.apart).map_err(said)?;
        for write in &writes.extensions {
            match shared.take_in(write, &choices) {
                Ok(()) => {}
                Err(Stop::Failed(error)) => return Err(said(error)),
                Err(Stop::Ask(asked)) => match asked.question {
                    Question::Conflicts(conflicts) => return self.ask(conflicts),
                    _ => return Err(said(Error::Unexpected)),
                },
            }
        }
        shared
            .change_registry(|registry| {
                for id in &writes.ends {
                    registry.end_copy(shared.id(), id.as_str());
                }
                registry.set_workspace(shared.id(), link.workspace.as_str())?;
                registry.set_uses(shared.id(), writes.uses.clone())
            })
            .map_err(said)?;
        shared.mac.extensions_changed();
        Ok(())
    }
    /// Every file is in its place already, and the fonts change with the
    /// text that is set in them.
    fn media(&mut self, _: &Journal, _: &Path) -> Done<()> {
        Ok(())
    }
    fn document(&mut self, pull: &Journal, _: &Path) -> Done<()> {
        if pull.switch.is_some() {
            return self.cross(pull);
        }
        if pull.from == Some(pull.to) {
            return Ok(());
        }
        let shared = self.shared;
        let (writes, history) = (self.writes(pull)?, &shared.history);
        let to = history.files(pull.to).map_err(said)?;
        let fonts = media::fonts(&to).map_err(said)?;
        let from = match pull.from {
            Some(from) => Some(history.files(from).map_err(said)?),
            None => None,
        };
        let list = |files: &Files| Lock::read(files.get(EXTENSIONS).map(Vec::as_slice)).map_err(said);
        let lists = from.as_ref().map(|from| Ok::<_, String>((list(from)?, list(&to)?))).transpose()?;
        let lists = lists.filter(|(was, is)| writes.here && was != is);
        let (from, to) = (from.map(without_locks), without_locks(to));
        if let (Some(from), true) = (pull.from, writes.here) {
            let on = history.branch().map_err(said)?;
            if Says::by(on, &shared.mac.says()?.project).list == pull.to.to_string() {
                return Ok(());
            }
            self.copies_as(from)?;
        }
        // The person may have gone on working: what they did since is theirs.
        for _ in 0..TRIES {
            let open = shared.mac.open()?;
            let held = Held::by(&open.project);
            if [held.pulled, held.merged].contains(&Some(pull.to)) {
                return Ok(());
            }
            let mut live = shared_tree::split_known(&open.project, from.as_ref().unwrap_or(&to))
                .map_err(|e| e.to_string())?;
            // A merge was undone since this one was made ready, which has it.
            if held.merged != pull.brought.merged {
                self.back = true;
                return Err("A merge was undone in the meantime.".into());
            }
            // An earlier pull was undone since then.
            let undone = history.undone_since(pull.brought.before, held.pulled).map_err(said)?;
            if let Some(from) = pull.from.filter(|_| !undone.is_empty()) {
                let mut files = history.files(from).map_err(said)?;
                files.retain(|path, _| path == EXTENSIONS || path == FONTS);
                files.append(&mut live.files);
                let mut conflicts = Conflicts::default();
                let again = shared.again(&files, &undone, self.answers, &mut conflicts);
                if !conflicts.is_empty() {
                    return self.ask(conflicts);
                }
                live.files = without_locks(again.map_err(said)?);
            }
            let files = match &from {
                // Nobody has had anything of it here yet.
                None if open.arriving => to.clone(),
                // Put in place before, by a try that got no further.
                None => {
                    self.edited = live.files != to;
                    return Ok(());
                }
                Some(from) if live.files == *from || live.files == to => to.clone(),
                Some(from) => {
                    self.edited = true;
                    let merged =
                        project_merge::merge(from, &live.files, &to, &self.answers.project)
                            .map_err(|e| e.to_string())?;
                    if !merged.conflicts.is_empty() {
                        return self.ask(Conflicts {
                            project: merged.conflicts,
                            ..Conflicts::default()
                        });
                    }
                    merged.files
                }
            };
            let local = history.with_local(&live.local).map_err(said)?;
            let holds = match pull.brought.changes {
                0 => Held { merged: Some(pull.to), ..held },
                _ => Held { pulled: Some(pull.to), ..held },
            };
            let mut project = joined(shared, &files, &local, &open.project, holds, &writes.files).map_err(said)?;
            if let (Some((was, is)), Some(from)) = (&lists, pull.from) {
                let before = Says::by(history.branch().map_err(said)?, &project);
                let after = before.say(&mut project, &pull.to.to_string());
                history
                    .change_loads(|loads| {
                        loads.leave(&before, List { at: from, lock: was.value(), label: None });
                        loads.keep(&after, List { at: pull.to, lock: is.value(), label: None });
                    })
                    .map_err(said)?;
            }
            if shared.mac.replace(project, &fonts, &pull.label, open.at)? {
                if let Some(from) = pull.from.filter(|_| pull.brought.changes > 0) {
                    shared.transfer.took(Took { went: (from, pull.to), label: pull.label.clone() });
                }
                return Ok(());
            }
        }
        Err("The project keeps changing. Try again in a moment.".into())
    }
    fn save(&mut self, pull: &Journal, _: &Path) -> Done<SavedFile> {
        if self.writes(pull)?.here {
            self.shared.loads_follow().map_err(said)?;
        }
        let file = self.shared.mac.save()?;
        // Nothing stops the person between the document and its file.
        let to = without_locks(self.shared.history.files(pull.to).map_err(said)?);
        let live = shared_tree::split_known(&self.shared.mac.open()?.project, &to).map_err(|e| e.to_string())?;
        self.edited |= live.files != to;
        Ok(file)
    }
    fn waits(&self) -> bool {
        !self.asked.is_empty()
    }
    fn edited(&self) -> bool {
        self.edited
    }
}
/// `files` as the open project, with what this Mac says of it: `local`, and
/// where the files that `arrived` are. `holds`: the last pull and merge it has.
pub(super) fn joined(
    shared: &Shared<'_>,
    files: &Files,
    local: &Value,
    open: &Value,
    holds: Held,
    arrived: &BTreeMap<Sha256, PathBuf>,
) -> Result<Value> {
    let mut project = shared_tree::join(files, local).map_err(media::here)?;
    keep_own(&mut project, open, holds);
    media::point(&mut project, files, arrived, shared.profile, shared.id())?;
    // A comment's file that was here for something else didn't arrive now.
    if media::kept_with_comments(&project).any(|file| file.get("path").is_none()) {
        let places = Places::look(shared.profile, &shared.history, open)?;
        media::point_comments(&mut project, |sha256, there| places.own(sha256).filter(|_| !there));
    }
    Ok(project)
}
/// Somebody works faster than this can keep up with.
pub(super) fn changing() -> Error {
    Error::Here("The project keeps changing. Try again in a moment.".into())
}
pub(super) fn without_locks(mut files: Files) -> Files {
    files.remove(EXTENSIONS);
    files.remove(FONTS);
    files
}
/// What the project is on this Mac stays: its id.
fn keep_own(project: &mut Value, open: &Value, holds: Held) {
    let Some(members) = project.as_object_mut() else { return };
    if let Some(id) = open.get("id") {
        members.insert("id", id.clone());
    }
    holds.put(project);
}
