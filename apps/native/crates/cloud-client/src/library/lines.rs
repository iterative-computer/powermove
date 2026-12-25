//! One round of a sync. Each extension goes by itself: one that waits for an
//! answer, or that the cloud won't take, keeps no other back.
use super::{
    Answers, Kept, Question, Step, Stop, Synced, Syncing, known::{Known, now}, own_folders,
    store::plan,
};
use crate::{
    Error, Result,
    api::Objects,
    shared::{Extension, Take, Taken, fetch_line, in_extension},
    transfer::send_objects,
    wire::{
        ExtensionCloudId, ExtensionId, Sha1, Uuid,
        library::{Library, LibraryLine, LibraryPush, Mover, RemovedLine, StoreItem, StoreMove},
        sync::{ExtensionTree, LineMove, SyncRefusal},
    },
};
use pm_ext_history::{
    Author, Choices, LINE_SAVED, LineChange, ObjectId, STORE_MARKER, no_files, read_folder,
    registry::{self, tree_of},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

/// The name in the manifest of the extension `id` in `folder`, else its id.
fn called(folder: &Path, id: &ExtensionId) -> String {
    let manifest = fs::read(folder.join("manifest.json")).ok();
    let manifest: Option<serde_json::Value> = manifest.and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let name = manifest.as_ref().and_then(|manifest| manifest["name"].as_str()).map_or("", str::trim);
    if name.is_empty() { id.to_string() } else { name.to_owned() }
}
/// An extension of the Library with files of its own on this Mac.
struct Mine {
    id: ExtensionCloudId,
    name: ExtensionId,
    folder: PathBuf,
    key: String,
}
/// What became of what the cloud has of one extension.
enum Came {
    /// All of it is here, or was before.
    Here,
    /// It has to wait: nothing of it is sent either.
    Waits,
    /// It was removed here: the cloud is to hear of it.
    RemovedHere,
}

impl Syncing<'_> {
    pub(super) fn round(&self, known: &mut Known, answers: &Answers, out: &mut Synced) -> Step<()> {
        let library = out.library.clone().ok_or(Error::Unexpected)?;
        let workspace = library.workspace_id.as_str();
        // An unreadable folder is no removal of everything in it.
        let root = self.profile.join(registry::LIBRARY[1]);
        if !known.present.is_empty() && fs::read_dir(&root).is_err() {
            return Err(Error::Here("Your extensions folder can’t be read.".into()).into());
        }
        let mut mine = self.mine(&library)?;
        let (waits, store_waits) = self.from_unknown_macs(&library, &mine, known, answers, out)?;
        let (mut removed, mut held, mut clashes) = (vec![], BTreeSet::new(), vec![]);
        for line in &library.extensions {
            let here = mine.iter().find(|x| x.id == line.id);
            let came = if waits.contains(&line.id) {
                Came::Waits
            } else {
                match self.come(line, here, workspace, known, answers, &mut clashes, out) {
                    Ok(came) => came,
                    // This one's own folder or history.
                    Err(Error::Here(why)) => {
                        out.kept.insert(line.extension_id.clone(), Kept::Because(why));
                        Came::Waits
                    }
                    Err(error) => return Err(error.into()),
                }
            };
            match came {
                Came::Here => {}
                Came::Waits => {
                    held.insert(line.id.clone());
                }
                Came::RemovedHere => removed.push(RemovedLine {
                    id: line.id.clone(),
                    from: line.commit,
                }),
            }
        }
        if !clashes.is_empty() {
            out.asks.push(Question::Conflicts(clashes).ask());
        }
        for removed in removed.chunks(LINES) {
            let push = LibraryPush { removed: removed.to_vec(), ..LibraryPush::default() };
            self.push(&push, out)?;
            for gone in removed {
                known.present.remove(&gone.id);
                known.missing.remove(&gone.id);
            }
            self.mac.keep(known)?;
        }
        // Those that arrived just now are the same on both sides.
        mine = self.mine(&library)?;
        mine.retain(|x| !held.contains(&x.id));
        self.send(&mine, workspace, known, answers, out)?;
        if !store_waits {
            self.store(known, out)?;
        }
        Ok(())
    }

    /// What this Mac has, each under the id the Library has that name under:
    /// it holds one extension of a name, whichever Mac brought it first.
    fn mine(&self, library: &Library) -> Result<Vec<Mine>> {
        let lines = &library.extensions;
        self.change_registry(|registry| {
            let mut out = vec![];
            for (name, folder) in own_folders(self.profile) {
                let own = registry.record(&folder)?.and_then(ExtensionCloudId::new);
                let (Some(own), Some(name)) = (own, ExtensionId::new(name)) else {
                    // The Store's.
                    continue;
                };
                let id = match lines.iter().find(|line| line.extension_id == name) {
                    Some(line) => line.id.clone(),
                    // Called something else before: another one from here on.
                    None if lines.iter().any(|line| line.id == own) => {
                        ExtensionCloudId::new(registry::new_id()?).unwrap_or(own.clone())
                    }
                    None => own.clone(),
                };
                if id != own {
                    registry.adopt(&folder, id.as_str())?;
                }
                let key = pm_ext_history::key(&folder, name.as_str());
                out.push(Mine { id, name, folder, key });
            }
            Ok(out)
        })
    }
    /// Whether everything up to `commit` is part of this Mac's history of
    /// `key`, in the folder or since removed from it.
    fn had(&self, key: &str, commit: ObjectId) -> Result<bool> {
        let history = self.history();
        Ok(match history.head(key)? {
            Some(head) => {
                history.lacks(key, &[commit])?.is_empty() && history.contains(key, head.id, commit)?
            }
            None => false,
        })
    }

    /// The lines that wait for a yes to the Mac that moved them, asked once
    /// for each such Mac, and whether the Store list does.
    fn from_unknown_macs(
        &self,
        library: &Library,
        mine: &[Mine],
        known: &mut Known,
        answers: &Answers,
        out: &mut Synced,
    ) -> Result<(BTreeSet<ExtensionCloudId>, bool)> {
        let mut asking: BTreeMap<Uuid, (String, Vec<&LibraryLine>, bool)> = BTreeMap::new();
        let unknown = |by: &Mover| by.asks && known.mac.as_ref() != Some(&by.id) && !known.accepted.contains(&by.id);
        for line in library.extensions.iter().filter(|line| !line.removed) {
            let here = mine.iter().find(|x| x.id == line.id);
            for by in self.movers(line, here, known)?.into_iter().filter(unknown) {
                let (_, lines, _) = asking.entry(by.id).or_insert((by.name, vec![], false));
                if lines.last().is_none_or(|last| last.id != line.id) {
                    lines.push(line);
                }
            }
        }
        if let Some(by) = library.store.mac.clone().filter(unknown) {
            asking.entry(by.id).or_insert((by.name, vec![], false)).2 = true;
        }
        let (mut waits, mut store_waits) = (BTreeSet::new(), false);
        for (mac, (name, lines, store)) in asking {
            let question = Question::FromMac {
                mac: mac.clone(),
                name,
                extensions: lines.iter().map(|line| line.extension_id.clone()).collect(),
                store,
            }
            .ask();
            if self.person.is_some() && answers.yes.contains(&question.id) {
                known.accepted.insert(mac);
                self.mac.keep(known)?;
                continue;
            }
            waits.extend(lines.iter().map(|line| line.id.clone()));
            store_waits |= store;
            out.asks.push(question);
        }
        Ok((waits, store_waits))
    }
    /// The Macs that made what `line` has and this one never took.
    fn movers(&self, line: &LibraryLine, here: Option<&Mine>, known: &Known) -> Result<Vec<Mover>> {
        let had = |commit: Sha1| -> Result<bool> {
            Ok(known.had.get(&line.id) == Some(&commit)
                || here.map_or(Ok(false), |here| self.had(&here.key, commit.0))?)
        };
        if had(line.commit)? {
            return Ok(vec![]);
        }
        let (mut out, mut before) = (vec![], None);
        loop {
            let page = self.transfer.ask(|_| self.cloud.library_history(&line.id, before))?;
            for version in page.commits {
                if had(version.commit)? {
                    return Ok(out);
                }
                out.extend(version.mac);
            }
            match page.next {
                Some(next) => before = Some(next),
                None => return Ok(out),
            }
        }
    }

    /// Takes what the cloud has of one extension into its folder here.
    #[allow(clippy::too_many_arguments)]
    fn come(
        &self,
        line: &LibraryLine,
        here: Option<&Mine>,
        workspace: &str,
        known: &mut Known,
        answers: &Answers,
        clashes: &mut Vec<(Extension, Vec<pm_ext_history::Clash>)>,
        out: &mut Synced,
    ) -> Result<Came> {
        let history = self.history();
        let Some(here) = here else {
            if line.removed {
                known.missing.remove(&line.id);
                if known.present.remove(&line.id) {
                    self.mac.keep(known)?;
                }
                return Ok(Came::Here);
            }
            return self.arrive(line, workspace, known, out);
        };
        let tree = {
            let held = history.lock()?;
            let tree = history.record_folder(&here.key, &here.folder)?;
            drop(held);
            tree
        };
        if line.removed && known.present.contains(&line.id) {
            let seen = match history.line(&here.key, workspace)? {
                Some(seen) => Some(history.version(&here.key, seen)?.tree),
                None => None,
            };
            if tree == line.tree.0 || Some(tree) == seen {
                if !self.folders.quiet() {
                    out.later = true;
                    return Ok(Came::Waits);
                }
                let name = called(&here.folder, &here.name);
                self.folders.remove(here.name.as_str()).map_err(Error::Here)?;
                self.folders.changed();
                out.removed.insert(line.extension_id.clone());
                known.gone(&line.extension_id, name, false);
                known.present.remove(&line.id);
                self.mac.keep(known)?;
                return Ok(Came::Here);
            }
            // Edited since: that goes on, and puts it back.
        }
        if !self.had(&here.key, line.commit.0)? {
            self.fetch(line, &here.key, workspace)?;
            {
                let held = history.lock()?;
                history.meet(&held, &here.key, workspace)?;
                let head = history.head(&here.key)?.ok_or(Error::Unexpected)?;
                if line.removed && history.merge_base(&here.key, head.id, line.commit.0)?.is_none() {
                    // Another one of that name, which nobody has any more.
                    history.join(&held, &here.key, line.commit.0)?;
                }
            }
            match self.take(line, &here.name, &here.folder, &here.key, workspace, &answers.extensions)? {
                None => {
                    out.later = true;
                    return Ok(Came::Waits);
                }
                Some(Taken::Clashed(found)) => {
                    let extension = Extension {
                        cloud_id: line.id.clone(),
                        id: line.extension_id.clone(),
                        tree: line.tree,
                    };
                    clashes.push((extension, found));
                    return Ok(Came::Waits);
                }
                Some(Taken::Taken) => {
                    out.arrived.insert(line.extension_id.clone());
                }
                Some(Taken::Nothing) => {}
            }
        }
        if !line.removed && known.present.insert(line.id.clone()) {
            known.missing.remove(&line.id);
            self.mac.keep(known)?;
        }
        Ok(Came::Here)
    }
    /// One this Mac hasn't got: removed here, or new.
    fn arrive(
        &self,
        line: &LibraryLine,
        workspace: &str,
        known: &mut Known,
        out: &mut Synced,
    ) -> Result<Came> {
        let name = &line.extension_id;
        let folder = self.profile.join(registry::LIBRARY[1]).join(name.as_str());
        let key = format!("local~{name}");
        // The Store's of that name says nothing of this one.
        if folder.join(STORE_MARKER).is_file() {
            out.kept.insert(name.clone(), Kept::StoreHasName);
            return Ok(Came::Waits);
        }
        if known.present.contains(&line.id) && self.had(&key, line.commit.0)? {
            let deleted = self.history().head(&key)?.is_some_and(|head| head.tree == no_files());
            let now = now().as_secs();
            let since = *known.missing.entry(line.id.clone()).or_insert(now);
            // Someone may be putting other files in its place.
            if deleted || now.saturating_sub(since) >= self.still.as_secs() {
                return Ok(Came::RemovedHere);
            }
            self.mac.keep(known)?;
            out.later = true;
            return Ok(Came::Waits);
        }
        self.fetch(line, &key, workspace)?;
        // Its id first: a folder without one would be another extension.
        self.change_registry(|registry| registry.adopt(&folder, line.id.as_str()))?;
        if self.take(line, name, &folder, &key, workspace, &Choices::default())?.is_none() {
            out.later = true;
            return Ok(Came::Waits);
        }
        out.arrived.insert(name.clone());
        known.missing.remove(&line.id);
        known.present.insert(line.id.clone());
        self.mac.keep(known)?;
        Ok(Came::Here)
    }
    fn fetch(&self, line: &LibraryLine, key: &str, workspace: &str) -> Result<()> {
        let history = self.history();
        fetch_line(self.cloud, Objects::Library, workspace, &history, key, line.commit.0, self.transfer)
    }
    /// `None`: not now.
    fn take(
        &self,
        line: &LibraryLine,
        name: &ExtensionId,
        folder: &Path,
        key: &str,
        workspace: &str,
        choices: &Choices,
    ) -> Result<Option<Taken>> {
        if !self.folders.quiet() {
            return Ok(None);
        }
        let message = match &line.mac {
            Some(mac) => format!("Synced from {}", mac.name),
            None => "Synced".into(),
        };
        let taken = self.folders.take(&Take {
            root: folder.parent().unwrap_or(folder),
            id: name.as_str(),
            key,
            line: workspace,
            undone: None,
            choices,
            by: &Author::person(Some(&self.account.name)),
            message: &message,
        });
        let taken = taken.map_err(Error::Here)?;
        if matches!(taken, Taken::Taken) {
            self.folders.changed();
        }
        Ok(Some(taken))
    }

    /// Sends each extension whose files aren't the ones its line has.
    fn send(
        &self,
        mine: &[Mine],
        workspace: &str,
        known: &mut Known,
        answers: &Answers,
        out: &mut Synced,
    ) -> Step<()> {
        let mut readers = BTreeMap::new();
        for here in mine {
            let library = out.library.clone().ok_or(Error::Unexpected)?;
            let line = library.extensions.iter().find(|line| line.id == here.id);
            let (sending, tree) = match self.outgoing(here, line, workspace, out) {
                Ok(Some(sending)) => sending,
                Ok(None) => continue,
                Err(Error::Here(why)) if why == LINE_SAVED => {
                    out.later = true;
                    continue;
                }
                Err(Error::Here(why)) => {
                    out.kept.insert(here.name.clone(), Kept::Because(why));
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            // Those who read it, and whom the person was never told of.
            let new: Vec<_> = (library.readers.iter())
                .filter(|x| !x.told && x.extensions.iter().any(|x| x.id == here.id))
                .cloned()
                .collect();
            let question = Question::Readers(library.readers.iter().filter(|x| !x.told).cloned().collect()).ask();
            let told = self.person.is_some() && answers.yes.contains(&question.id);
            if !new.is_empty() && !told {
                readers.insert(question.id.clone(), question);
                continue;
            }
            self.start(here, line, &sending)?;
            let mut push = LibraryPush {
                extensions: vec![sending],
                told: new.into_iter().map(|x| x.project_id).collect(),
                ..LibraryPush::default()
            };
            let to = push.extensions[0].to;
            let mut sent = self.push(&push, out);
            if let Err(Stop::Failed(Error::Refused(refusal))) = &sent
                && let Some(SyncRefusal::NeedsYes { exposures }) = refusal.sync.as_deref()
            {
                // The guests stay on what they have.
                out.withheld.extend(exposures.clone());
                push.withhold = true;
                sent = self.push(&push, out);
            }
            match sent {
                Ok(()) => {}
                Err(Stop::Failed(Error::Refused(refusal)))
                    if refusal.status < 500 && !matches!(&*refusal.code, "plan_required" | "mac_required" | "rate_limited") =>
                {
                    let why = match refusal.sync.as_deref() {
                        Some(SyncRefusal::GuestChange { .. }) => Kept::GuestChange,
                        Some(SyncRefusal::BadExtension { .. }) => Kept::Blocked(ExtensionTree::new(&here.id, tree)),
                        _ => Kept::Because(Error::Refused(refusal).to_string()),
                    };
                    out.kept.insert(here.name.clone(), why);
                    continue;
                }
                Err(stop) => return Err(stop),
            }
            let history = self.history();
            history.line_accepted(&history.lock().map_err(Error::from)?, &here.key, workspace, to.0).map_err(Error::from)?;
            known.present.insert(here.id.clone());
            self.mac.keep(known)?;
            out.sent.insert(here.name.clone());
        }
        out.asks.extend(readers.into_values());
        Ok(())
    }
    /// The move that gives the line this folder's files, if it needs one and
    /// they may leave, and its files' tree.
    fn outgoing(
        &self,
        here: &Mine,
        line: Option<&LibraryLine>,
        workspace: &str,
        out: &mut Synced,
    ) -> Result<Option<(LineMove, Sha1)>> {
        let history = self.history();
        let files = read_folder(&here.folder)?;
        let tree = tree_of(&files)?;
        if line.is_some_and(|line| line.tree.0 == tree && !line.removed) {
            return Ok(None);
        }
        if !still(&here.folder, files.keys(), self.still) {
            out.later = true;
            return Ok(None);
        }
        if registry::Registry::read(self.profile)?.is_blocked(&here.folder) {
            out.kept.insert(here.name.clone(), Kept::Blocked(ExtensionTree::new(&here.id, Sha1(tree))));
            return Ok(None);
        }
        let secrets = in_extension(&here.name, &files, true);
        if !secrets.is_empty() {
            out.kept.insert(here.name.clone(), Kept::Secrets(secrets.into_iter().collect()));
            return Ok(None);
        }
        let from = line.map(|line| line.commit);
        let to = match line.filter(|line| line.tree.0 == tree) {
            // Only put back.
            Some(line) => line.commit.0,
            None => {
                let held = history.lock()?;
                if history.record_folder(&here.key, &here.folder)? != tree {
                    return Err(Error::Here(LINE_SAVED.into()));
                }
                // Only the files as they are: what they were in between
                // stays here.
                let change = LineChange { tree, merged: None };
                let made = history.line_commits(&held, &here.key, workspace, &here.folder, &[change])?;
                *made.last().ok_or(Error::Unexpected)?
            }
        };
        let sending = LineMove {
            id: here.id.clone(),
            extension_id: here.name.clone(),
            from,
            to: Sha1(to),
        };
        Ok(Some((sending, Sha1(tree))))
    }
    /// Uploads what a move needs.
    fn start(&self, here: &Mine, line: Option<&LibraryLine>, sending: &LineMove) -> Result<()> {
        if line.is_some_and(|line| line.commit == sending.to) {
            return Ok(());
        }
        let history = self.history();
        let objects = history.objects_of(&here.key, &[sending.to.0])?;
        let load = |id| Ok(history.object(&here.key, id)?);
        send_objects(self.cloud, Objects::Library, &objects, &load, self.transfer)
    }
    fn push(&self, push: &LibraryPush, out: &mut Synced) -> Step<()> {
        match self.transfer.ask(|_| self.cloud.push_library(push)) {
            Ok(library) => {
                out.library = Some(library);
                Ok(())
            }
            Err(error) => Err(match error.code() {
                Some("library_moved" | "new_readers" | "not_forward") => Stop::Moved,
                _ => Stop::Failed(error),
            }),
        }
    }

    /// The Store's extensions here and the list of them.
    fn store(&self, known: &mut Known, out: &mut Synced) -> Step<()> {
        let list = out.library.as_ref().ok_or(Error::Unexpected)?.store.clone();
        let (here, unlisted) = self.installed()?;
        let theirs: Vec<_> = (list.items.iter())
            .filter(|item| !unlisted.contains(&item.repo_id))
            .cloned()
            .collect();
        let plan = plan(&known.store, &here.values().cloned().collect::<Vec<_>>(), &theirs);
        let mut now = here.clone();
        let folders = own_folders(self.profile);
        for (name, item) in &here {
            if !plan.remove.contains(&item.repo_id) {
                continue;
            }
            if !self.folders.quiet() {
                out.later = true;
                return Ok(());
            }
            let title = folders.get(name.as_str()).map_or_else(|| name.to_string(), |folder| called(folder, name));
            self.folders.remove(name.as_str()).map_err(Error::Here)?;
            self.folders.changed();
            out.removed.insert(name.clone());
            known.gone(name, title, true);
            now.remove(name);
        }
        if let Some(mut items) = plan.list {
            items.extend(list.items.iter().filter(|item| unlisted.contains(&item.repo_id)).cloned());
            let store = Some(StoreMove { from: list.revision, items });
            self.push(&LibraryPush { store, ..LibraryPush::default() }, out)?;
        }
        out.install = plan.install;
        let now: Vec<_> = now.into_values().collect();
        if known.store != now {
            known.store = now;
            self.mac.keep(known)?;
        }
        Ok(())
    }
    /// The Store's extensions on this Mac by name, and the listings of those
    /// that don't say which release they are.
    fn installed(&self) -> Result<(BTreeMap<ExtensionId, StoreItem>, BTreeSet<Uuid>)> {
        let (history, mut out, mut unlisted) = (self.history(), BTreeMap::new(), BTreeSet::new());
        for (name, folder) in own_folders(self.profile) {
            let Ok(marker) = fs::read(folder.join(STORE_MARKER)) else {
                continue;
            };
            let marker: serde_json::Value = serde_json::from_slice(&marker).unwrap_or_default();
            let id = |field: &str| marker[field].as_str().and_then(Uuid::new);
            let (Some(repo_id), Some(name)) = (id("repoId"), ExtensionId::new(name)) else {
                continue;
            };
            let Some(release) = id("releaseId") else {
                unlisted.insert(repo_id);
                continue;
            };
            let key = pm_ext_history::key(&folder, name.as_str());
            let releases = history.release_trees(&key).unwrap_or_default();
            let tree = read_folder(&folder).and_then(|files| tree_of(&files));
            let edited = !releases.is_empty() && tree.is_ok_and(|tree| !releases.contains_key(&tree));
            out.insert(name, StoreItem { repo_id, release, edited });
        }
        Ok((out, unlisted))
    }
}
/// The most lines one push names.
const LINES: usize = 200;

/// Whether nothing in a folder was written in the last `long`.
fn still<'f>(folder: &Path, files: impl Iterator<Item = &'f String>, long: Duration) -> bool {
    files.into_iter().all(|file| {
        let written = fs::metadata(folder.join(file)).and_then(|meta| meta.modified());
        // A time to come is a clock that was set back.
        written.is_ok_and(|at| at.elapsed().map_or(true, |past| past >= long))
    })
}
