//! One round of a sync. Each extension goes by itself: one that waits for an
//! answer, or that the cloud won't take, keeps no other back.
use pm_environment::here;
use super::{
    Answers, Asked, Kept, Question, Standing, Step, Stop, Synced, Syncing, TRIES, known::{Known, now}, own_folders,
    store::plan,
};
use crate::{
    Error, Refusal, Result,
    api::Objects,
    person::{Action, Proof},
    shared::{Extension, SHELF, Take, Taken, fetch_line, in_extension},
    transfer::send_objects,
    wire::{
        ExtensionCloudId, ExtensionId, Sha1, Uuid,
        library::{Library, LibraryLine, LibraryPeople, LibraryPush, Mover, RemovedLine, StoreItem, StoreMove},
        sync::{ExtensionTree, LineMove, NewToTeam, SyncRefusal},
    },
};
use pm_ext_history::{
    Author, Choices, LINE_SAVED, LineChange, ObjectId, STORE_MARKER, no_files, read_folder,
    registry::{self, tree_of},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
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
    /// As this Library calls it.
    id: ExtensionCloudId,
    name: ExtensionId,
    folder: PathBuf,
    key: String,
}
/// A version of a line that may come here.
#[derive(Clone, Copy)]
struct Wanted {
    commit: Sha1,
    tree: Sha1,
}
/// What Macs that nobody vouched for moved.
#[derive(Default)]
struct Unknown {
    /// The lines that wait for the person's yes, and those that have it.
    waits: BTreeSet<ExtensionCloudId>,
    taken: BTreeSet<ExtensionCloudId>,
    /// The Store list waits too.
    store: bool,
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
    /// `moved`: see [`Syncing::of_a_pair`]; kept while a sync starts over.
    pub(super) fn round(
        &self,
        me: Option<&Uuid>,
        known: &mut Known,
        answers: &Answers,
        moved: &mut BTreeSet<ExtensionCloudId>,
        out: &mut Synced,
    ) -> Step<()> {
        let library = out.library.clone().ok_or(Error::Unexpected)?;
        let on = out.standing == Standing::On;
        // An unreadable folder is no removal of everything in it.
        let [came_with, own] = registry::LIBRARY.map(|root| fs::read_dir(self.profile.join(root)).err());
        // Only someone who had the shipped app has the first.
        let unreadable = own.or(came_with.filter(|error| error.kind() != ErrorKind::NotFound));
        if !known.present.is_empty() && unreadable.is_some() {
            return Err(Error::Here("Your extensions folder can’t be read.".into()).into());
        }
        let mut mine = self.mine(&library, answers, on)?;
        let pairs = matches!(out.standing, Standing::Off | Standing::Elsewhere);
        if pairs {
            moved.extend(self.of_a_pair(&mine)?);
        }
        let unknown = match on {
            true => self.from_unknown_macs(me, &library, &mine, known, answers, out)?,
            false => Unknown::default(),
        };
        let (mut removed, mut held, mut clashes) = (vec![], BTreeSet::new(), vec![]);
        for line in &library.extensions {
            let here = mine.iter().find(|x| x.id == line.id);
            let wanted = self.wanted(line, answers, on, unknown.taken.contains(&line.id));
            let came = if unknown.waits.contains(&line.id) {
                Came::Waits
            } else {
                match self.come(line, here, wanted, known, answers, &mut clashes, out) {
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
        if pairs {
            let there = |id: &ExtensionCloudId| library.extensions.iter().any(|line| line.id == *id && line.removed.is_none());
            mine.retain(|x| moved.contains(&x.id) && there(&x.id) && !held.contains(&x.id));
            return match self.send(&mine, known, answers, out) {
                // The change stays in the other copy until there is a plan, or
                // this Mac is approved.
                Err(Stop::Failed(error)) if matches!(error.code(), Some("plan_required" | "mac_required")) => Ok(()),
                done => done,
            };
        }
        if !on {
            return Ok(());
        }
        for removed in removed.chunks(LINES) {
            let push = LibraryPush { removed: removed.to_vec(), ..LibraryPush::default() };
            self.push(&push, None, out)?;
            for gone in removed {
                known.present.remove(&gone.id);
                known.missing.remove(&gone.id);
            }
            self.mac.keep(known)?;
        }
        // Those that arrived just now are the same on both sides.
        mine = self.mine(&library, answers, on)?;
        if me.is_some() {
            self.stand_for(&mine, out)?;
        }
        mine.retain(|x| !held.contains(&x.id));
        self.send(&mine, known, answers, out)?;
        // It runs on all their Macs: only one of those has a say.
        if self.store && me.is_some() && !unknown.store {
            self.store(known, out)?;
        }
        Ok(())
    }
    /// This Mac, now approved, stands for what the person moved with their
    /// sign-in alone and it has: their other Macs take it from then on.
    fn stand_for(&self, mine: &[Mine], out: &mut Synced) -> Step<()> {
        let library = out.library.as_ref().ok_or(Error::Unexpected)?;
        let mut moves = vec![];
        for line in library.extensions.iter().filter(|line| line.removed.is_none()) {
            if let Some(yours) = line.yours.as_ref().filter(|yours| yours.mac.is_none())
                && let Some(here) = mine.iter().find(|x| x.id == line.id)
                && matches!(self.had(&here.key, yours.commit.0), Ok(true))
            {
                moves.push(LineMove {
                    id: line.id.clone(),
                    extension_id: line.extension_id.clone(),
                    from: Some(yours.commit),
                    to: yours.commit,
                });
            }
        }
        for moves in moves.chunks(LINES) {
            self.push(&LibraryPush { extensions: moves.to_vec(), ..LibraryPush::default() }, None, out)?;
        }
        Ok(())
    }
    /// Those of `mine` that are kept together with a copy in another workspace
    /// and hold nothing but what one of the two has in the cloud. The person
    /// signed for a change to either to reach the other, whether they sync the
    /// workspaces or not; what they only did on this Mac stays on it.
    fn of_a_pair(&self, mine: &[Mine]) -> Result<Vec<ExtensionCloudId>> {
        let (registry, history) = (registry::Registry::read(self.profile)?, self.history());
        let mut out = vec![];
        for x in mine {
            let workspace = self.workspace.as_str();
            let own = registry.together(workspace).find(|(copy, _)| *copy == x.id.as_str());
            let own = own.map_or(x.id.as_str(), |(_, own)| own);
            let copies = registry.all_together().filter(|(.., with)| *with == own).map(|(of, ..)| of);
            let mut all: BTreeSet<_> = copies.collect();
            if all.is_empty() {
                continue;
            }
            all.extend(registry.home(own));
            let Ok(files) = read_folder(&x.folder) else { continue };
            let tree = tree_of(&files)?;
            for of in all {
                if let Some(line) = history.line(&x.key, of)?
                    && history.version(&x.key, line)?.tree == tree
                {
                    out.push(x.id.clone());
                    break;
                }
            }
        }
        Ok(out)
    }
    /// The version of `line` that comes here in this sync: the newest one
    /// where the person took it, else the newest their own Macs made.
    fn wanted(&self, line: &LibraryLine, answers: &Answers, on: bool, taken: bool) -> Option<Wanted> {
        if self.person.is_some() && answers.take.get(&line.id) == Some(&line.commit) {
            return Some(Wanted { commit: line.commit, tree: line.tree });
        }
        let yours = line.yours.as_ref().filter(|yours| on && (yours.mac.is_some() || taken));
        yours.map(|yours| Wanted { commit: yours.commit, tree: yours.tree })
    }

    /// What this Mac has of this Library, each under the id it has there: one
    /// at home here, or kept together with a copy that is. A Library holds
    /// one extension of a name, whichever Mac brought it first; another
    /// person's of that name is only there to be taken.
    fn mine(&self, library: &Library, answers: &Answers, on: bool) -> Result<Vec<Mine>> {
        let (lines, workspace) = (&library.extensions, self.workspace.as_str());
        self.change_registry(|registry| {
            let mut out = vec![];
            for (name, folder) in own_folders(self.profile) {
                let own = registry.record(&folder)?.and_then(ExtensionCloudId::new);
                let (Some(own), Some(name)) = (own, ExtensionId::new(name)) else {
                    // The Store's.
                    continue;
                };
                let copy = registry.together(workspace).find(|(_, with)| *with == own.as_str());
                let copy = copy.and_then(|(copy, _)| ExtensionCloudId::new(copy));
                let key = pm_ext_history::key(&folder, name.as_str());
                if let Some(id) = copy {
                    out.push(Mine { id, name, folder, key });
                    continue;
                }
                if registry.home(own.as_str()) != Some(workspace) {
                    continue;
                }
                let line = lines.iter().find(|line| line.extension_id == name);
                let same = |line: &LibraryLine| {
                    on && (line.yours.is_some() || line.removed.is_some()) || answers.take.contains_key(&line.id)
                };
                let id = match line {
                    Some(line) if line.id == own => own.clone(),
                    Some(line) if same(line) => line.id.clone(),
                    Some(line) => {
                        out.push(Mine { id: line.id.clone(), name, folder, key });
                        continue;
                    }
                    // Called something else before: another one from here on.
                    None if lines.iter().any(|line| line.id == own) => {
                        ExtensionCloudId::new(registry::new_id()?).unwrap_or(own.clone())
                    }
                    None => own.clone(),
                };
                if id != own {
                    registry.adopt(&folder, id.as_str())?;
                    registry.set_home(id.as_str(), Some(workspace));
                }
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

    /// What waits for a yes to the Mac that moved it, asked once for each such
    /// Mac. What one that isn't approved did waits until this one is, and only
    /// that is said ([`Synced::approve`]).
    fn from_unknown_macs(
        &self,
        me: Option<&Uuid>,
        library: &Library,
        mine: &[Mine],
        known: &mut Known,
        answers: &Answers,
        out: &mut Synced,
    ) -> Result<Unknown> {
        let mut asking: BTreeMap<Option<Uuid>, (String, Vec<&LibraryLine>, bool)> = BTreeMap::new();
        let unknown = |by: &Mover| by.asks && me != Some(&by.id) && !known.accepted.contains(&by.id);
        for line in library.extensions.iter().filter(|line| line.removed.is_none()) {
            let here = mine.iter().find(|x| x.id == line.id);
            let unsigned = line.yours.as_ref().filter(|yours| yours.mac.is_none() && !known.away.contains(&line.id));
            if let Some(yours) = unsigned {
                if !here.map_or(Ok(false), |here| self.had(&here.key, yours.commit.0))? {
                    match me {
                        Some(_) => asking.entry(None).or_default().1.push(line),
                        None => {
                            out.approve = true;
                            out.waits.insert(line.extension_id.clone());
                        }
                    }
                }
                continue;
            }
            for by in self.movers(line, here)?.into_iter().filter(unknown) {
                let (_, lines, _) = asking.entry(Some(by.id)).or_insert((by.name, vec![], false));
                if lines.last().is_none_or(|last| last.id != line.id) {
                    lines.push(line);
                }
            }
        }
        if let Some(by) = library.store.mac.clone().filter(unknown) {
            asking.entry(Some(by.id)).or_insert((by.name, vec![], false)).2 = true;
        }
        let mut all = Unknown::default();
        for (mac, (name, lines, store)) in asking {
            let question = Question::FromMac {
                mac: mac.clone(),
                name,
                extensions: lines.iter().map(|line| line.extension_id.clone()).collect(),
                store,
            }
            .ask();
            if self.person.is_some() && answers.yes.contains(&question.id) {
                match mac {
                    Some(mac) => {
                        known.accepted.insert(mac);
                        self.mac.keep(known)?;
                    }
                    None => all.taken.extend(lines.iter().map(|line| line.id.clone())),
                }
                continue;
            }
            all.waits.extend(lines.iter().map(|line| line.id.clone()));
            all.store |= store;
            out.asks.push(question);
        }
        Ok(all)
    }
    /// The person's Macs that made what `line` has of theirs and this one
    /// never took.
    fn movers(&self, line: &LibraryLine, here: Option<&Mine>) -> Result<Vec<Mover>> {
        let had = |commit: Sha1| here.map_or(Ok(false), |here| self.had(&here.key, commit.0));
        let Some(yours) = &line.yours else { return Ok(vec![]) };
        if had(yours.commit)? {
            return Ok(vec![]);
        }
        let (mut out, mut before, mut theirs) = (vec![], None, false);
        loop {
            let page = self.transfer.ask(|_| self.cloud.library_history(self.workspace, &line.id, before))?;
            for version in page.commits {
                theirs |= version.commit == yours.commit;
                if !theirs {
                    continue;
                }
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

    /// Takes `wanted` of one extension into its folder here.
    #[allow(clippy::too_many_arguments)]
    fn come(
        &self,
        line: &LibraryLine,
        here: Option<&Mine>,
        wanted: Option<Wanted>,
        known: &mut Known,
        answers: &Answers,
        clashes: &mut Vec<(Extension, Vec<pm_ext_history::Clash>)>,
        out: &mut Synced,
    ) -> Result<Came> {
        let (history, workspace) = (self.history(), self.workspace.as_str());
        let on = out.standing == Standing::On;
        let asked = answers.take.contains_key(&line.id);
        let Some(here) = here else {
            return self.missing(line, wanted, asked, known, answers, clashes, out);
        };
        if line.removed.is_some() && !on {
            return Ok(Came::Here);
        }
        let tree = {
            let held = history.lock()?;
            let tree = history.record_folder(&here.key, &here.folder)?;
            drop(held);
            tree
        };
        if let Some(by) = &line.removed
            && known.present.contains(&line.id)
        {
            let own = by.user.as_ref().is_some_and(|who| who.id == self.account.id);
            if !own && !asked {
                out.kept.insert(line.extension_id.clone(), Kept::TakenOut);
                return Ok(Came::Waits);
            }
            let seen = match history.line(&here.key, workspace)? {
                Some(seen) => Some(history.version(&here.key, seen)?.tree),
                None => None,
            };
            if own && (tree == line.tree.0 || Some(tree) == seen) {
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
            // Edited since, or wanted back: that goes on, and puts it back.
        }
        if !self.had(&here.key, line.commit.0)? {
            // One nobody has any more is only gone on from.
            let wanted = match (wanted, &line.removed) {
                (None, Some(_)) => Some(Wanted { commit: line.commit, tree: line.tree }),
                (wanted, _) => wanted,
            };
            let Some(wanted) = wanted else {
                out.changed.insert(line.id.clone());
                return Ok(Came::Waits);
            };
            if !self.had(&here.key, wanted.commit.0)? {
                self.fetch(wanted, &here.key)?;
                {
                    let held = history.lock()?;
                    history.meet(&held, &here.key, workspace)?;
                    let head = history.head(&here.key)?.ok_or(Error::Unexpected)?;
                    let apart = history.merge_base(&here.key, head.id, wanted.commit.0)?.is_none();
                    if line.removed.is_some() && (apart || line.yours.is_none()) {
                        history.join(&held, &here.key, wanted.commit.0)?;
                    }
                }
                let taken = self.take(line, &here.name, &here.folder, &here.key, workspace, &answers.extensions)?;
                if let Some(came) = self.taken(line, wanted, taken, clashes, out) {
                    return Ok(came);
                }
            }
        }
        if let Some(came) = self.from_shelf(line, here, answers, clashes, out)? {
            return Ok(came);
        }
        if on && line.removed.is_none() && known.present.insert(line.id.clone()) {
            known.missing.remove(&line.id);
            self.mac.keep(known)?;
        }
        if !self.had(&here.key, line.commit.0)? {
            out.changed.insert(line.id.clone());
            return Ok(Came::Waits);
        }
        Ok(Came::Here)
    }
    /// Notes what a take came to. `Some`: this one waits.
    fn taken(
        &self,
        line: &LibraryLine,
        wanted: Wanted,
        taken: Option<Taken>,
        clashes: &mut Vec<(Extension, Vec<pm_ext_history::Clash>)>,
        out: &mut Synced,
    ) -> Option<Came> {
        match taken {
            None => {
                out.later = true;
                return Some(Came::Waits);
            }
            Some(Taken::Clashed(found)) => {
                let extension = Extension {
                    cloud_id: line.id.clone(),
                    id: line.extension_id.clone(),
                    tree: wanted.tree,
                };
                clashes.push((extension, found));
                return Some(Came::Waits);
            }
            Some(Taken::Taken) => {
                out.arrived.insert(line.extension_id.clone());
            }
            Some(Taken::Nothing) => {}
        }
        None
    }
    /// What was done here to the copy a project of the workspace loaded,
    /// before the Library had it on this Mac, goes on in the Library's.
    fn from_shelf(
        &self,
        line: &LibraryLine,
        here: &Mine,
        answers: &Answers,
        clashes: &mut Vec<(Extension, Vec<pm_ext_history::Clash>)>,
        out: &mut Synced,
    ) -> Result<Option<Came>> {
        let Some(tree) = crate::shared::from_shelf(self.profile, self.workspace, &line.id, &line.extension_id, &here.key)?
        else {
            return Ok(None);
        };
        let taken = self.take(line, &here.name, &here.folder, &here.key, SHELF, &answers.extensions)?;
        Ok(self.taken(line, Wanted { commit: line.commit, tree: Sha1(tree) }, taken, clashes, out))
    }
    /// One this Mac hasn't got: removed here, on the person's other Macs, or
    /// only in the Library, where the person can add it from.
    #[allow(clippy::too_many_arguments)]
    fn missing(
        &self,
        line: &LibraryLine,
        wanted: Option<Wanted>,
        asked: bool,
        known: &mut Known,
        answers: &Answers,
        clashes: &mut Vec<(Extension, Vec<pm_ext_history::Clash>)>,
        out: &mut Synced,
    ) -> Result<Came> {
        let name = &line.extension_id;
        if line.removed.is_some() {
            known.missing.remove(&line.id);
            if known.present.remove(&line.id) | known.away.remove(&line.id) {
                self.mac.keep(known)?;
            }
            return Ok(Came::Here);
        }
        let folder = self.profile.join(registry::LIBRARY[1]).join(name.as_str());
        let key = format!("local~{name}");
        // Another of that name says nothing of this one.
        let mut there = registry::LIBRARY.iter().rev().map(|root| self.profile.join(root).join(name.as_str()));
        if let Some(folder) = there.find(|folder| folder.exists()) {
            if folder.join(STORE_MARKER).is_file() {
                if wanted.is_some() {
                    out.kept.insert(name.clone(), Kept::StoreHasName);
                }
            } else if asked {
                let why = here!("Another extension of this name is on this Mac, from another workspace.");
                out.kept.insert(name.clone(), Kept::Because(why.into()));
            }
            out.elsewhere.insert(line.id.clone());
            return Ok(Came::Waits);
        }
        let had = match &line.yours {
            Some(yours) => self.had(&key, yours.commit.0)?,
            None => true,
        };
        if known.present.contains(&line.id) && had && !asked {
            let deleted = self.history().head(&key)?.is_some_and(|head| head.tree == no_files());
            let now = now().as_secs();
            let since = *known.missing.entry(line.id.clone()).or_insert(now);
            // Someone may be putting other files in its place.
            if !deleted && now.saturating_sub(since) < self.still.as_secs() {
                self.mac.keep(known)?;
                out.later = true;
                return Ok(Came::Waits);
            }
            if out.library.as_ref().is_some_and(|library| library.people.is_empty()) {
                return Ok(Came::RemovedHere);
            }
            // Others use it: it leaves this Mac alone.
            known.present.remove(&line.id);
            known.missing.remove(&line.id);
            known.away.insert(line.id.clone());
            self.mac.keep(known)?;
        }
        let wanted = wanted.filter(|_| asked || !known.away.contains(&line.id));
        let Some(wanted) = wanted else {
            out.elsewhere.insert(line.id.clone());
            return Ok(Came::Waits);
        };
        self.fetch(wanted, &key)?;
        // Its id first: a folder without one would be another extension.
        self.change_registry(|registry| {
            registry.adopt(&folder, line.id.as_str())?;
            registry.set_home(line.id.as_str(), Some(self.workspace.as_str()));
            Ok(())
        })?;
        let taken = self.take(line, name, &folder, &key, self.workspace.as_str(), &Choices::default())?;
        if let Some(came) = self.taken(line, wanted, taken, clashes, out) {
            return Ok(came);
        }
        out.arrived.insert(name.clone());
        if out.standing == Standing::On {
            known.missing.remove(&line.id);
            known.away.remove(&line.id);
            known.present.insert(line.id.clone());
            self.mac.keep(known)?;
        }
        let here = Mine { id: line.id.clone(), name: name.clone(), folder, key };
        if let Some(came) = self.from_shelf(line, &here, answers, clashes, out)? {
            return Ok(came);
        }
        if wanted.commit != line.commit {
            out.changed.insert(line.id.clone());
            return Ok(Came::Waits);
        }
        Ok(Came::Here)
    }
    fn fetch(&self, wanted: Wanted, key: &str) -> Result<()> {
        let (whose, workspace) = (Objects::Library(self.workspace), self.workspace.as_str());
        fetch_line(self.cloud, whose, workspace, &self.history(), key, wanted.commit.0, self.transfer)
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
        let from = line.yours.as_ref().filter(|yours| yours.commit == line.commit);
        let (by, message) = match from.and_then(|yours| yours.mac.as_ref()) {
            Some(mac) => (Author::person(Some(&self.account.name)), format!("Synced from {}", mac.name)),
            None => (crate::shared::author(&line.by), "Pulled".into()),
        };
        let taken = self.folders.take(&Take {
            root: folder.parent().unwrap_or(folder),
            id: name.as_str(),
            key,
            line: workspace,
            undone: None,
            choices,
            by: &by,
            message: &message,
        });
        let taken = taken.map_err(Error::Here)?;
        if matches!(taken, Taken::Taken) {
            self.folders.changed();
        }
        Ok(Some(taken))
    }

    /// Gives the Library the extension in `folder` as `id`: the question it
    /// waits for, if it does.
    pub(super) fn add(
        &self,
        id: &ExtensionCloudId,
        name: &ExtensionId,
        folder: &Path,
        answers: &Answers,
        out: &mut Synced,
    ) -> Result<Option<Asked>> {
        let key = pm_ext_history::key(folder, name.as_str());
        let here = Mine { id: id.clone(), name: name.clone(), folder: folder.to_owned(), key };
        let mut known = self.mac.known()?;
        for _ in 0..TRIES {
            let library = out.library.as_ref().ok_or(Error::Unexpected)?;
            let line = library.extensions.iter().find(|line| line.id == *id);
            if line.is_some_and(|line| line.removed.is_none()) {
                break;
            }
            if let Some(line) = line
                && !self.had(&here.key, line.commit.0)?
            {
                // It was there, and taken out: this one goes on from it.
                self.fetch(Wanted { commit: line.commit, tree: line.tree }, &here.key)?;
                let history = self.history();
                history.join(&history.lock()?, &here.key, line.commit.0)?;
            }
            match self.send(std::slice::from_ref(&here), &mut known, answers, out) {
                Ok(()) => break,
                Err(Stop::Moved) => out.library = Some(self.get()?),
                Err(Stop::Failed(error)) => return Err(error),
            }
        }
        match (out.kept.remove(name), out.asks.pop()) {
            (Some(Kept::Because(why)), _) => Err(Error::Here(why)),
            (Some(why), _) => Err(Error::Here(why.words().into())),
            (None, asked) => Ok(asked),
        }
    }
    /// Sends each extension whose files aren't the ones its line has.
    fn send(
        &self,
        mine: &[Mine],
        known: &mut Known,
        answers: &Answers,
        out: &mut Synced,
    ) -> Step<()> {
        let (mut readers, mut new_here) = (BTreeMap::new(), vec![]);
        for here in mine {
            let library = out.library.clone().ok_or(Error::Unexpected)?;
            let line = library.extensions.iter().find(|line| line.id == here.id);
            let (sending, tree) = match self.outgoing(here, line, out) {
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
            if line.is_none_or(|line| line.removed.is_some()) && !library.people.is_empty() {
                new_here.push((here, line.cloned(), sending, tree));
                continue;
            }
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
            let mut sent = self.push(&push, None, out);
            if let Err(Stop::Failed(Error::Refused(refusal))) = &sent
                && let Some(SyncRefusal::NeedsYes { exposures }) = refusal.sync.as_deref()
            {
                // The guests stay on what they have.
                out.withheld.extend(exposures.clone());
                push.withhold = true;
                sent = self.push(&push, None, out);
            }
            match sent {
                Ok(()) => {}
                // Someone came to the workspace just now.
                Err(Stop::Failed(Error::Refused(refusal))) if refusal.code == "person_required" => {
                    return Err(Stop::Moved);
                }
                Err(Stop::Failed(Error::Refused(refusal)))
                    if refusal.status < 500 && !matches!(&*refusal.code, "plan_required" | "mac_required" | "rate_limited") =>
                {
                    out.kept.insert(here.name.clone(), refused(refusal, &here.id, tree));
                    continue;
                }
                Err(stop) => return Err(stop),
            }
            self.accepted(here, to, known, out)?;
        }
        out.asks.extend(readers.into_values());
        self.share(new_here, known, answers, out)
    }
    /// Sends those the others in the workspace could never use before, all at
    /// once: the person says yes to them, and signs, in one go.
    fn share(
        &self,
        mut new: Vec<(&Mine, Option<LibraryLine>, LineMove, Sha1)>,
        known: &mut Known,
        answers: &Answers,
        out: &mut Synced,
    ) -> Step<()> {
        if new.is_empty() {
            return Ok(());
        }
        let library = out.library.clone().ok_or(Error::Unexpected)?;
        let extension = |(here, _, _, tree): &(&Mine, _, LineMove, Sha1)| Extension {
            cloud_id: here.id.clone(),
            id: here.name.clone(),
            tree: *tree,
        };
        let question = Question::Share {
            extensions: new.iter().map(extension).collect(),
            people: LibraryPeople {
                workspace_id: self.workspace.clone(),
                name: self.name.into(),
                people: library.people,
            },
        }
        .ask();
        if self.person.is_none() || !answers.yes.contains(&question.id) {
            out.asks.push(question);
            return Ok(());
        }
        for (here, line, sending, _) in &new {
            self.start(here, line.as_ref(), sending)?;
        }
        let mut yes = None;
        while !new.is_empty() {
            let push = LibraryPush {
                extensions: new.iter().map(|(_, _, sending, _)| sending.clone()).collect(),
                ..LibraryPush::default()
            };
            let refusal = match self.push(&push, yes.take(), out) {
                Ok(()) => {
                    for (here, _, sending, _) in new {
                        self.accepted(here, sending.to, known, out)?;
                    }
                    return Ok(());
                }
                Err(Stop::Failed(Error::Refused(refusal))) if refusal.status < 500 => refusal,
                Err(stop) => return Err(stop),
            };
            let named: Vec<_> = match refusal.sync.as_deref() {
                Some(SyncRefusal::PersonRequired { extensions }) => {
                    // Nobody signs for what this doesn't send.
                    let sent = |new: &NewToTeam| push.extensions.iter().any(|x| x.id == new.id && x.to == new.at);
                    if !extensions.iter().all(sent) {
                        return Err(Error::Unexpected.into());
                    }
                    let action = Action::ShareExtensions {
                        workspace: self.workspace.clone(),
                        extensions: extensions.clone(),
                    };
                    yes = Some(self.signed(&action, "let everyone in the workspace use your extensions")?);
                    continue;
                }
                Some(SyncRefusal::GuestChange { extensions }) => extensions.iter().map(|x| x.id.clone()).collect(),
                Some(SyncRefusal::BadExtension { extensions }) => extensions.clone(),
                _ => vec![],
            };
            if named.is_empty() {
                return Err(Error::Refused(refusal).into());
            }
            new.retain(|(here, _, _, tree)| {
                let goes = !named.contains(&here.id);
                if !goes {
                    out.kept.insert(here.name.clone(), refused(refusal.clone(), &here.id, *tree));
                }
                goes
            });
        }
        Ok(())
    }
    /// Notes that the line of `here` is at `to` now.
    fn accepted(&self, here: &Mine, to: Sha1, known: &mut Known, out: &mut Synced) -> Result<()> {
        let history = self.history();
        history.line_accepted(&history.lock()?, &here.key, self.workspace.as_str(), to.0)?;
        if known.on {
            known.present.insert(here.id.clone());
            self.mac.keep(known)?;
        }
        out.sent.insert(here.name.clone());
        Ok(())
    }
    /// The move that gives the line this folder's files, if it needs one and
    /// they may leave, and its files' tree.
    fn outgoing(
        &self,
        here: &Mine,
        line: Option<&LibraryLine>,
        out: &mut Synced,
    ) -> Result<Option<(LineMove, Sha1)>> {
        let (history, workspace) = (self.history(), self.workspace.as_str());
        let files = read_folder(&here.folder)?;
        let tree = tree_of(&files)?;
        if line.is_some_and(|line| line.tree.0 == tree && line.removed.is_none()) {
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
        send_objects(self.cloud, Objects::Library(self.workspace), &objects, &load, self.transfer)
    }
    fn push(&self, push: &LibraryPush, mut yes: Option<Proof>, out: &mut Synced) -> Step<()> {
        match self.transfer.ask(|_| self.cloud.push_library(self.workspace, push, yes.take())) {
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
            self.push(&LibraryPush { store, ..LibraryPush::default() }, None, out)?;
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
/// Why the cloud doesn't take `tree` of `id`.
fn refused(refusal: Refusal, id: &ExtensionCloudId, tree: Sha1) -> Kept {
    match refusal.sync.as_deref() {
        Some(SyncRefusal::GuestChange { .. }) => Kept::GuestChange,
        Some(SyncRefusal::BadExtension { .. }) => Kept::Blocked(ExtensionTree::new(id, tree)),
        _ => Kept::Because(Error::Refused(refusal).to_string()),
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
