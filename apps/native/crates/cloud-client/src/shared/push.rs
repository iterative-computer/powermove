//! A push: everything a version of the project needs goes up first, then the
//! project and every extension line it touches move together, or nothing
//! does. What a person has to decide is asked before anything is sent that
//! they could say no to.
use super::{
    Answers, Link, Loaded, Shared, Step, Stop, Uses,
    ask::{Conflicts, Extension, FromHere, OldFile, Question, Reply},
    lines::{Outgoing, author},
    lock::Lock,
    media::{Kind, Named, Places, named},
    secrets,
    small::{self, Goes},
};
use crate::{
    Error, Result,
    person::Action,
    transfer::{Phase, Source, send_files, send_objects},
    wire::{
        ExtensionCloudId, Sha1, Sha256, Uuid,
        sync::{self, DriveMedia, Exposure, ExtensionTree, MISSING, Missing, NewToTeam, Newest, Refs, SyncRefusal},
    },
};
use pm_ext_history::{Choices, HELD, ObjectId, registry::{Place, Registry}};
use pm_model::shared_tree;
use pm_project_history::{At, Unasked, Unsent};
use std::collections::{BTreeMap, BTreeSet};

/// How often a push starts over because something moved meanwhile.
const TRIES: usize = 5;

/// What the person said to a push.
#[derive(Clone, Copy, Debug)]
pub struct Push<'a> {
    pub answers: &'a Answers,
    /// Where the project goes the first time it is shared.
    pub workspace: Option<&'a Uuid>,
}
#[derive(Clone, Debug)]
pub enum Pushed {
    /// The cloud has everything already.
    Nothing,
    Done(Sent),
    /// What to ask the person; push again with the answer.
    Ask(super::Asked),
    /// Others changed the project, or an extension in a way that clashes.
    PullFirst,
}
#[derive(Clone, Debug, Default)]
pub struct Sent {
    pub versions: usize,
    /// What the title bar said would go ([`super::State::ahead`]).
    pub changes: usize,
    /// Extensions others changed, whose changes this Mac took in on the way.
    pub brought: Vec<(Extension, sync::Stamp)>,
    /// What guests can't read until a member lets them.
    pub withheld: Vec<Exposure>,
    /// Team copies to keep together with the person's own that aren't yet
    /// ([`Shared::keep_together`]).
    pub apart: Vec<ExtensionCloudId>,
}
enum Round {
    Done(Pushed),
    Again,
}
/// An extension the project's workspace doesn't know.
pub(super) struct Newcomer<'u> {
    pub extension: Extension,
    pub loaded: &'u Loaded,
    /// It is another library's: here it needs an id of its own.
    pub elsewhere: bool,
}
/// What the versions going out hold.
struct Going {
    /// The version the project is at after it. One saved while this is sent
    /// is looked at by the next push, like any other.
    to: ObjectId,
    versions: Vec<(Unsent, Lock)>,
    lines: Vec<Outgoing>,
    /// Extension versions the workspace may lack, by the history that has
    /// them.
    trees: BTreeMap<Extension, String>,
    files: BTreeMap<Sha256, Named>,
    /// Those of `files` that stay on the person's drive. True for one that
    /// has no small copy either.
    stay: BTreeMap<Sha256, bool>,
    /// What stayed only because the workspace took nothing but small copies,
    /// and it takes the originals now.
    give: Vec<Sha256>,
}
impl Going {
    /// The extension the cloud means: one whose line starts here, or one only
    /// held in a version going out.
    fn new_to_team(&self, new: &NewToTeam) -> Option<Extension> {
        let starts = |line: &&Outgoing| line.moves.id == new.id && line.moves.to == new.at;
        if let Some(line) = self.lines.iter().find(starts) {
            return Some(line.extension.clone());
        }
        let mut entries = self.versions.iter().filter_map(|(_, lock)| lock.entries.get(&new.id));
        let entry = entries.find(|entry| entry.hold.is_some() && entry.tree == new.at)?;
        Some(Extension {
            cloud_id: new.id.clone(),
            id: entry.id.clone(),
            tree: entry.tree,
        })
    }
}

impl Shared<'_> {
    pub fn push(&self, push: Push<'_>) -> Result<Pushed> {
        let mut brought = vec![];
        for _ in 0..TRIES {
            match self.push_once(push, &mut brought) {
                Ok(Round::Done(Pushed::Done(mut sent))) => {
                    sent.brought = brought;
                    return Ok(Pushed::Done(sent));
                }
                Ok(Round::Done(pushed)) => return Ok(pushed),
                Ok(Round::Again) => {}
                Err(Stop::Ask(asked)) => return Ok(Pushed::Ask(*asked)),
                Err(Stop::Failed(error)) => return Err(error),
            }
        }
        Err(Error::Here("Others keep changing this. Try again in a moment.".into()))
    }
    fn push_once(
        &self,
        push: Push<'_>,
        brought: &mut Vec<(Extension, sync::Stamp)>,
    ) -> Step<Round> {
        self.transfer.phase(Phase::Preparing);
        self.still_on()?;
        if self.history.pull_waiting() {
            return Err(pm_project_history::Error::PullUnfinished.into());
        }
        let (link, refs) = self.refs_if_shared()?;
        if refs.project.is_none() && !self.history.branch()?.is_main() {
            return Err(Error::Here("Push Main first: it is what everyone starts from.".into()).into());
        }
        if let Some(link) = &link {
            let links = self.links(link, &refs)?;
            if refs.project.is_none() {
                self.follow_links(link, &refs, push.answers)?;
            } else if !links.new.is_empty() || !links.ended.is_empty() {
                // It changes the person's own Library.
                return Ok(Round::Done(Pushed::PullFirst));
            }
        }
        let uses = self.save(&refs)?;
        let head = self.history.head()?.ok_or(pm_project_history::Error::Storage)?;
        if let Some(cloud) = &refs.project {
            let undone = self.undone(self.mac.pulled().map_err(Error::Here)?)?;
            if !self.has(cloud.commit.0)? || !undone.is_empty() {
                return Ok(Round::Done(Pushed::PullFirst));
            }
            if self.there(&refs)? {
                self.history.set_cloud_head(cloud.commit.0)?;
            }
        }
        if let Some(link) = &link
            && let Some(round) = self.take_lines(link, &refs, &uses, brought)?
        {
            return Ok(round);
        }
        let Some(link) = link else {
            // Asked before the cloud hears of the project at all.
            let workspace = push.workspace.ok_or_else(|| {
                Error::Here("Choose where to share this project first.".into())
            })?;
            let going = self.first(&uses, head)?;
            self.ask_from_here(&named(&going.versions[0].0.files)?, push)?;
            self.ask_first(&going, push, &refs, &uses)?;
            self.start_sharing(workspace, push.answers.reviews)?;
            return Ok(Round::Again);
        };
        if self.joins(&link, &refs, &uses, push)? {
            return Ok(Round::Again);
        }
        self.make_small()?;
        self.transfer.phase(Phase::Preparing);
        if refs.project.is_none() {
            // The others never see what came before it was shared, nor what
            // was saved since a first push that didn't get there.
            self.history.start_shared(&self.author(), "Shared")?;
            self.history.send_latest_only(&self.author(), "Shared")?;
        }
        let going = self.going(&link, &refs, &uses)?;
        if going.versions.is_empty() && going.lines.is_empty() {
            if !self.there(&refs)? {
                // Everyone gets the branch, as it was made.
                return Ok(Round::Done(match self.give_branch(&link, &refs)? {
                    true => Pushed::Done(Sent::default()),
                    false => Pushed::PullFirst,
                }));
            }
            if going.give.is_empty() {
                return self.still_withheld(&link, &refs, push);
            }
        }
        if self.ask_from_here(&going.files, push)? {
            // The newest version names them, or says how they stay.
            self.mac.save_again().map_err(Error::Here)?;
            return Ok(Round::Again);
        }
        if self.ask_first(&going, push, &refs, &uses)? {
            self.history.send_latest_only(&self.author(), "Saved")?;
            return Ok(Round::Again);
        }
        match self.send(&link, &going) {
            Err(Error::Refused(refusal)) if self.is_footage(&refusal, &going)? => return Ok(Round::Again),
            sent => sent?,
        }
        self.moving(&link, &refs, &uses, &going, push)
    }

    /// The lines others moved: taken in when they merge by themselves.
    fn take_lines(
        &self,
        link: &Link,
        refs: &Refs,
        uses: &Uses,
        brought: &mut Vec<(Extension, sync::Stamp)>,
    ) -> Step<Option<Round>> {
        let (now, history) = (Lock::of(&uses.lock)?, self.extensions());
        let mut took = false;
        for line in &refs.extensions {
            let held = now.entries.get(&line.id).is_some_and(|entry| entry.hold.is_some());
            let loaded = uses.loaded.iter().find(|x| x.cloud_id == line.id.as_str());
            let Some(loaded) = loaded.filter(|_| !held) else {
                continue;
            };
            let commit = line.commit.0;
            self.fetch_line(link, &loaded.key, commit)?;
            let head = history.head(&loaded.key)?.map(|head| head.id);
            if let Some(head) = head
                && history.contains(&loaded.key, head, commit)?
            {
                continue;
            }
            let (workspace, by) = (link.workspace.as_str(), author(&line.by));
            let clashes =
                self.take_line(loaded, workspace, line.tree.0, &by, &Choices::default())?;
            if clashes.is_some() {
                return Ok(Some(Round::Done(Pushed::PullFirst)));
            }
            // A folder that had these files already says it has the line now.
            let extension = Extension {
                cloud_id: line.id.clone(),
                id: line.extension_id.clone(),
                tree: line.tree,
            };
            if loaded.tree != line.tree.0 {
                took = true;
                brought.push((extension, line.by.clone()));
            }
        }
        Ok(took.then_some(Round::Again))
    }

    /// What a first push would send: the project and its extensions as they
    /// are now.
    fn first(&self, uses: &Uses, head: ObjectId) -> Result<Going> {
        let lock = Lock::of(&uses.lock)?;
        let files = self.history.files(head)?;
        let mut trees = BTreeMap::new();
        for (id, entry) in &lock.entries {
            if let Some(key) = self.key_of(id, uses)? {
                let extension = Extension {
                    cloud_id: id.clone(),
                    id: entry.id.clone(),
                    tree: entry.tree,
                };
                trees.insert(extension, key);
            }
        }
        let version = self.history.version(head)?;
        let all = Unsent {
            version,
            parents: vec![],
            made: true,
            files,
        };
        Ok(Going {
            to: head,
            versions: vec![(all, lock)],
            lines: vec![],
            trees,
            files: BTreeMap::new(),
            stay: BTreeMap::new(),
            give: vec![],
        })
    }
    fn going(&self, link: &Link, refs: &Refs, uses: &Uses) -> Result<Going> {
        let mut versions = vec![];
        for unsent in self.history.unsent_changes()? {
            let lock = self.lock_of(Some(unsent.version.id))?;
            versions.push((unsent, lock));
        }
        let lines = self.outgoing_lines(link.workspace.as_str(), refs, uses, &versions)?;
        let mut trees = BTreeMap::new();
        for (id, entry) in versions.iter().flat_map(|(_, lock)| &lock.entries) {
            let extension = Extension {
                cloud_id: id.clone(),
                id: entry.id.clone(),
                tree: entry.tree,
            };
            // A version of another branch's may be the copy's alone. One this
            // Mac never had is the cloud's already.
            let keys = self.key_of(id, uses)?.into_iter().chain([self.own_copy(id, &entry.id)?.key]);
            for key in keys {
                if self.extensions().lacks(&key, &[entry.tree.0])?.is_empty() {
                    trees.insert(extension, key);
                    break;
                }
            }
        }
        for line in &lines {
            for commit in &line.commits {
                let tree = Sha1(self.extensions().version(&line.key, *commit)?.tree);
                trees.insert(Extension { tree, ..line.extension.clone() }, line.key.clone());
            }
        }
        let mut files = BTreeMap::new();
        for (unsent, _) in &versions {
            files.extend(named(&unsent.files)?);
        }
        let owed = self.owed(refs)?;
        let give = owed.keys().cloned().collect();
        files.extend(owed);
        let stay = self.staying(refs, &versions, &files)?;
        let newest = versions.last().map(|(unsent, _)| unsent.version.id);
        let to = newest.or(refs.project.as_ref().map(|project| project.commit.0));
        let mut going = Going {
            to: to.ok_or(Error::Unexpected)?,
            versions,
            lines,
            trees,
            files,
            stay,
            give,
        };
        // Only what the cloud doesn't have is anybody's to say yes to.
        let lacking = self.lacking(
            link,
            going.trees.keys().map(|x| x.tree.0),
            going.files.keys().cloned(),
        )?;
        let objects: BTreeSet<_> = lacking.objects.into_iter().collect();
        let media: BTreeSet<_> = lacking.media.into_iter().collect();
        going.trees.retain(|x, _| objects.contains(&x.tree));
        going.files.retain(|sha256, _| media.contains(sha256));
        Ok(going)
    }
    fn lacking(
        &self,
        link: &Link,
        objects: impl Iterator<Item = ObjectId>,
        media: impl Iterator<Item = Sha256>,
    ) -> Result<Missing> {
        let objects: Vec<_> = objects.map(Sha1).collect::<BTreeSet<_>>().into_iter().collect();
        let media: Vec<_> = media.collect();
        let mut out = Missing::default();
        let half = MISSING / 2;
        let rounds = objects.len().max(media.len()).div_ceil(half);
        for n in 0..rounds {
            let part = |len: usize| (n * half).min(len)..((n + 1) * half).min(len);
            let named = Missing {
                objects: objects[part(objects.len())].to_vec(),
                media: media[part(media.len())].to_vec(),
            };
            let lacks = self.transfer.ask(|_| self.cloud.missing((&link.project).into(), &named))?;
            out.objects.extend(lacks.objects);
            out.media.extend(lacks.media);
        }
        Ok(out)
    }

    /// A file leaves this Mac because its person put it in the project. One
    /// that only the project names, in its own words or among `files`, waits
    /// for a yes here. True when there was one.
    fn ask_from_here(&self, files: &BTreeMap<Sha256, Named>, push: Push<'_>) -> Step<bool> {
        let mut found = self.history.unasked()?;
        if let Some(fonts) = self.mac.fonts().map_err(Error::Here)? {
            found.extend(self.history.unasked_fonts(&fonts)?);
        }
        let open = self.mac.open().map_err(Error::Here)?;
        let places = Places::look(self.profile, &self.history, &open.project)?;
        for (sha256, file) in files {
            let asked = found.iter().any(|one| one.at.key() == sha256.as_str());
            if asked || places.ours(sha256) || places.left(sha256) {
                continue;
            }
            if let Some((source, size)) = places.somewhere(sha256) {
                let path = match source {
                    Source::File(path) | Source::Within { path, .. } => path,
                    Source::Bytes(_) => continue,
                };
                found.push(Unasked {
                    name: file.name.clone(),
                    path,
                    size,
                    at: match file.kind {
                        Kind::Font => At::Font(sha256.to_string()),
                        _ => At::Original(sha256.to_string()),
                    },
                });
            }
        }
        if found.is_empty() {
            return Ok(false);
        }
        let shown = found.iter().map(|file| FromHere {
            name: crate::wire::shown(&file.name),
            path: Some(file.path.clone()).filter(|path| !path.starts_with(self.profile)),
            size: file.size,
            font: matches!(file.at, At::Font(_)),
            names: file.at.key(),
        });
        let question = Question::FromHere(shown.collect());
        let reply = push.answers.reply(question.clone())?;
        if self.person.is_none() || !matches!(reply, Reply::Yes | Reply::Withhold) {
            return Err(question.ask().into());
        }
        self.history.bring(|brought| {
            for file in found {
                match reply {
                    Reply::Yes => file.at.allow(brought),
                    _ => _ = brought.left.insert(file.at.key()),
                }
            }
        })?;
        Ok(true)
    }

    /// Asks what has to be asked before anything is sent. True when the
    /// person wants only the newest version sent.
    fn ask_first(
        &self,
        going: &Going,
        push: Push<'_>,
        refs: &Refs,
        uses: &Uses,
    ) -> Step<bool> {
        let Some((newest, lock)) = going.versions.last() else {
            // Only lines move: their newest versions are all there is.
            self.ask_secrets(going, push, &BTreeSet::new())?;
            return Ok(false);
        };
        let newest_files = self.history.files(newest.version.id)?;
        let mut last: BTreeSet<_> = lock.entries.values().map(|entry| entry.tree.0).collect();
        last.extend(uses.loaded.iter().map(|loaded| loaded.tree));
        let older = going.versions.len() > 1 && refs.project.is_some();
        if self.ask_secrets(going, push, &last)? {
            return Ok(true);
        }
        if older {
            let used = named(&newest_files)?;
            let old: Vec<_> = (going.files.iter())
                .filter(|(sha256, file)| {
                    file.kind != Kind::Small
                        && !used.contains_key(*sha256)
                        && !going.stay.contains_key(*sha256)
                })
                .map(|(sha256, file)| OldFile {
                    sha256: sha256.clone(),
                    name: file.name.clone(),
                    size: file.size.unwrap_or(0),
                })
                .collect();
            if !old.is_empty()
                && push.answers.reply(Question::OldFiles(old))? == Reply::LatestOnly
            {
                return Ok(true);
            }
        }
        if refs.proxies_only {
            let told = self.told()?;
            let mut without = small::without(&newest_files)?;
            without.retain(|sha256, _| {
                going.files.contains_key(sha256) && !told.contains(sha256.as_str())
            });
            if !without.is_empty() {
                let hashes = without.keys().map(|sha256| sha256.to_string()).collect();
                let files = without.into_iter().map(|(sha256, file)| OldFile {
                    sha256,
                    name: file.name,
                    size: file.size.unwrap_or(0),
                });
                push.answers.reply(Question::NoSmallCopy(files.collect()))?;
                self.tell(hashes)?;
            }
        }
        let open = self.mac.open().map_err(Error::Here)?;
        let mut unknown = shared_tree::split(&open.project).map_err(super::media::here)?.unknown;
        let told = self.told()?;
        unknown.retain(|field| !told.contains(field));
        if !unknown.is_empty() {
            push.answers.reply(Question::StaysHere(unknown.clone()))?;
            self.tell(unknown)?;
        }
        let lacks = self.lacks(uses, lock)?;
        if !lacks.is_empty() {
            push.answers.reply(Question::Lacks(lacks.clone()))?;
            self.tell_lacks(lacks)?;
        }
        let out = self.history.taken_out(&open.project)?;
        if let Some(out) = out.filter(|out| !told.contains(&out.restore)) {
            let restore = out.restore.clone();
            push.answers.reply(Question::TakesOut(out))?;
            self.tell(vec![restore])?;
        }
        Ok(false)
    }
    /// Nothing leaves this Mac while the newest version holds a password.
    fn ask_secrets(
        &self,
        going: &Going,
        push: Push<'_>,
        last: &BTreeSet<ObjectId>,
    ) -> Step<bool> {
        let mut found = BTreeSet::new();
        for (extension, key) in &going.trees {
            let latest = last.contains(&extension.tree.0) || going.versions.len() < 2;
            let files = self.extensions().files(key, extension.tree.0)?;
            found.extend(secrets::in_extension(&extension.id, &files, latest));
        }
        let newest = going.versions.last().map(|(v, _)| v.version.id);
        for (unsent, _) in &going.versions {
            for mut secret in secrets::in_project(&unsent.files) {
                secret.latest = Some(unsent.version.id) == newest;
                found.insert(secret);
            }
        }
        let used: BTreeSet<_> = match newest {
            Some(newest) => named(&self.history.files(newest)?)?.into_keys().collect(),
            // Only what the newest version, sent already, left here.
            None => going.give.iter().cloned().collect(),
        };
        let files = going.files.iter().filter(|(sha256, _)| !going.stay.contains_key(*sha256));
        found.extend(self.secrets_in_files(files, &used)?);
        // An older version's that the newest one still has is the newest's.
        if let Some(newest) = newest.filter(|_| found.iter().any(|s| s.extension.is_none())) {
            let still = secrets::in_project(&self.history.files(newest)?);
            found = (found.into_iter())
                .map(|mut secret| {
                    secret.latest |= still.iter().any(|s| s.file == secret.file && s.kind == secret.kind);
                    secret
                })
                .collect();
        }
        if found.is_empty() {
            return Ok(false);
        }
        let clean = found.iter().all(|secret| !secret.latest);
        let question = Question::Secrets(found.into_iter().collect());
        match push.answers.reply(question.clone())? {
            Reply::LatestOnly if clean => Ok(true),
            _ => Err(question.ask().into()),
        }
    }
    /// Those of `files` that stay on the person's own drive: what they keep
    /// there or didn't want to share, and where the workspace takes only small
    /// copies the originals one stands in for, attached to a comment or not.
    /// True for one without.
    fn staying(
        &self,
        refs: &Refs,
        versions: &[(Unsent, Lock)],
        files: &BTreeMap<Sha256, Named>,
    ) -> Result<BTreeMap<Sha256, bool>> {
        let kept = self.on_drive()?;
        let brought = self.history.brought();
        let left = |sha256: &Sha256| {
            brought.left.contains(sha256.as_str()) && !brought.files.contains(sha256.as_str())
        };
        let attached = files.values().any(|file| file.kind == Kind::Comment);
        let was = self.sidecar_list("wasFootage")?;
        let mut goes = BTreeMap::new();
        for (unsent, _) in versions {
            // What it changed doesn't say what else the project has.
            let all = if attached { self.history.files(unsent.version.id)? } else { unsent.files.clone() };
            for (sha256, how) in small::goes(&all)? {
                let known = goes.entry(sha256).or_insert(how);
                *known = how.max(*known);
            }
        }
        let stays = files.iter().filter(|(sha256, file)| {
            let goes = goes.get(*sha256).map(|goes| *goes == Goes::Whole);
            let whole = match file.kind {
                Kind::Footage => goes == Some(true),
                Kind::Comment => goes.unwrap_or(!was.contains(sha256.as_str())),
                _ => true,
            };
            kept.contains(*sha256) || left(sha256) || refs.proxies_only && !whole
        });
        let without = |sha256| goes.get(sha256) != Some(&Goes::AsSmall);
        Ok(stays.map(|(sha256, _)| (sha256.clone(), without(sha256))).collect())
    }
    /// Whether `refusal` is of files attached to a comment, for having been the
    /// project's footage once: only the cloud still knows. They stay here too.
    fn is_footage(&self, refusal: &crate::http::Refusal, going: &Going) -> Result<bool> {
        let Some(SyncRefusal::ProxiesOnly { files }) = refusal.sync.as_deref() else {
            return Ok(false);
        };
        let attached = |sha256: &Sha256| {
            let file = going.files.get(sha256).filter(|_| !going.stay.contains_key(sha256));
            file.is_some_and(|file| file.kind == Kind::Comment)
        };
        if files.is_empty() || !files.iter().all(|file| attached(&file.sha256)) {
            return Ok(false);
        }
        self.add_to_sidecar("wasFootage", files.iter().map(|file| file.sha256.to_string()))?;
        Ok(true)
    }
    /// What the project still uses of the originals an earlier push left here
    /// for its workspace's sake alone, once that takes them.
    fn owed(&self, refs: &Refs) -> Result<BTreeMap<Sha256, Named>> {
        let (waiting, Some(head)) = (self.waiting()?, self.history.head()?) else {
            return Ok(BTreeMap::new());
        };
        if waiting.is_empty() || refs.proxies_only || refs.role.is_guest() {
            return Ok(BTreeMap::new());
        }
        let (kept, brought) = (self.on_drive()?, self.history.brought());
        let open = self.mac.open().map_err(Error::Here)?;
        let places = Places::look(self.profile, &self.history, &open.project)?;
        let mut files = named(&self.history.files(head)?)?;
        files.retain(|sha256, _| {
            waiting.contains(sha256)
                && !kept.contains(sha256)
                && (!brought.left.contains(sha256.as_str()) || brought.files.contains(sha256.as_str()))
                && places.ours(sha256)
                && places.find(sha256).is_some()
        });
        Ok(files)
    }
    fn waiting(&self) -> Result<BTreeSet<Sha256>> {
        let sidecar = self.history.sidecar()?;
        let list = sidecar.other.get("waiting").and_then(serde_json::Value::as_array);
        Ok(list.into_iter().flatten().filter_map(|v| Sha256::new(v.as_str()?)).collect())
    }
    /// Notes what the push that got there left here, and what it gave.
    fn note_waiting(&self, refs: &Refs, going: &Going) -> Result<()> {
        let mut waiting = self.waiting()?;
        let before = waiting.clone();
        waiting.retain(|sha256| !going.give.contains(sha256));
        if refs.proxies_only {
            waiting.extend(going.stay.keys().cloned());
        }
        if waiting != before {
            self.history.update_sidecar(|sidecar| {
                sidecar.other.insert("waiting".into(), serde_json::json!(waiting));
            })?;
        }
        Ok(())
    }
    /// Which files of the project are sent to nobody: others see them
    /// missing and relink them.
    pub fn on_drive(&self) -> Result<BTreeSet<Sha256>> {
        let sidecar = self.history.sidecar()?;
        let list = sidecar.other.get("onDrive").and_then(serde_json::Value::as_array);
        Ok(list.into_iter().flatten().filter_map(|v| Sha256::new(v.as_str()?)).collect())
    }
    pub fn keep_on_drive(&self, sha256: &Sha256, keep: bool) -> Result<()> {
        let mut kept = self.on_drive()?;
        if keep {
            kept.insert(sha256.clone());
        } else {
            kept.remove(sha256);
        }
        self.history.update_sidecar(|sidecar| {
            sidecar.other.insert("onDrive".into(), serde_json::json!(kept));
        })?;
        Ok(())
    }
    /// Extensions the project uses that aren't on this Mac and that nobody
    /// sent: `lock`, the list it has now, names none that provides them. Those
    /// the person was told of aren't among them.
    pub(super) fn lacks(&self, uses: &Uses, lock: &Lock) -> Result<Vec<String>> {
        let told = self.sidecar_list("lacks")?;
        let of = |definition: &str, id: &str| definition.split('.').next() == Some(id);
        let sent = |id: &str| {
            let mut entries = lock.entries.values();
            entries.any(|entry| entry.id.as_str() == id || entry.provides.iter().any(|x| of(x, id)))
        };
        let lacks: BTreeSet<_> = uses.missing.iter().filter(|id| !told.contains(*id) && !sent(id)).cloned().collect();
        Ok(lacks.into_iter().collect())
    }
    pub(super) fn tell_lacks(&self, extensions: Vec<String>) -> Result<()> {
        self.add_to_sidecar("lacks", extensions)
    }
    /// The fields the person was told stay on this Mac.
    pub(super) fn told(&self) -> Result<BTreeSet<String>> {
        self.sidecar_list("staysHere")
    }
    pub(super) fn tell(&self, fields: Vec<String>) -> Result<()> {
        self.add_to_sidecar("staysHere", fields)
    }
    fn sidecar_list(&self, name: &str) -> Result<BTreeSet<String>> {
        let sidecar = self.history.sidecar()?;
        let list = sidecar.other.get(name).and_then(serde_json::Value::as_array);
        Ok(list.into_iter().flatten().filter_map(|v| Some(v.as_str()?.to_owned())).collect())
    }
    fn add_to_sidecar(&self, name: &str, more: impl IntoIterator<Item = String>) -> Result<()> {
        let mut list = self.sidecar_list(name)?;
        list.extend(more);
        self.history.update_sidecar(|sidecar| {
            sidecar.other.insert(name.into(), serde_json::json!(list));
        })?;
        Ok(())
    }

    /// Extensions of the project its workspace doesn't know.
    pub(super) fn newcomers<'u>(
        &self,
        link: &Link,
        refs: &Refs,
        lock: &Lock,
        uses: &'u Uses,
    ) -> Result<Vec<Newcomer<'u>>> {
        let mut new: Vec<_> = (lock.entries.iter())
            .filter(|(id, _)| {
                !refs.extensions.iter().any(|line| line.id == **id)
                    && !refs.held.iter().any(|version| version.id == **id)
            })
            .filter_map(|(id, entry)| {
                let loaded = uses.loaded.iter().find(|x| x.cloud_id == id.as_str())?;
                let extension = Extension {
                    cloud_id: id.clone(),
                    id: entry.id.clone(),
                    tree: Sha1(loaded.tree),
                };
                Some(Newcomer { extension, loaded, elsewhere: false })
            })
            .collect();
        if new.is_empty() {
            return Ok(new);
        }
        let registry = self.registry()?;
        for new in &mut new {
            let Some(found) = registry.find(&new.loaded.folder) else {
                continue;
            };
            let workspace = link.workspace.as_str();
            new.elsewhere = match found.place {
                // Kept together with this library's, it is this library's.
                Place::Library => match in_team(&registry, workspace, &found.cloud_id) {
                    Some(team) => team != new.loaded.cloud_id,
                    None => {
                        found.cloud_id != new.loaded.cloud_id
                            || registry.home(&found.cloud_id) != Some(workspace)
                    }
                },
                Place::Team { workspace: of } => of != workspace,
                // A copy held here goes by the id of what it is a copy of.
                Place::Project { .. } => match registry.workspace(self.id()) {
                    Some(of) if registry.team(of, &found.cloud_id).is_some() => of != workspace,
                    _ => {
                        registry.library_folder(None, &found.cloud_id).is_some()
                            && registry.home(&found.cloud_id) != Some(workspace)
                    }
                },
            };
        }
        Ok(new)
    }
    /// Extensions this library hasn't: each goes there as a copy of its own,
    /// for its members to read from then on, which waits for a yes. One a guest
    /// brings stays the project's alone. True when anything did.
    fn joins(&self, link: &Link, refs: &Refs, uses: &Uses, push: Push<'_>) -> Step<bool> {
        if uses.joining.is_empty() {
            self.use_instead(link, &[])?;
            return Ok(false);
        }
        let registry = self.registry()?;
        let mut new = self.newcomers(link, refs, &Lock::of(&uses.lock)?, uses)?;
        // One of the person's own that is in this library already only gets
        // the id it has there.
        let there = |loaded: &Loaded| {
            registry.find(&loaded.folder).is_some_and(|found| {
                found.place == Place::Library
                    && in_team(&registry, link.workspace.as_str(), &found.cloud_id).is_some()
            })
        };
        new.retain(|new| !new.elsewhere || !there(new.loaded));
        let held = refs.role.is_guest();
        if !held && !new.is_empty() {
            let all = new.iter().map(|new| new.extension.clone()).collect();
            push.answers.reply(self.joining(link, all)?)?;
        }
        let mut instead = vec![];
        for Newcomer { extension, loaded, .. } in new.into_iter().filter(|new| new.elsewhere) {
            // Under an id of its own it would pass for another version.
            if registry.is_blocked(&loaded.folder) {
                return Err(blocked(&loaded.id).into());
            }
            instead.push(if held || registry.copy(self.id(), &loaded.cloud_id).is_some() {
                self.hold_here(loaded)?
            } else {
                let together = push.answers.together.contains(&extension.id);
                self.copy_to_team(link, loaded, together)?
            });
        }
        self.use_instead(link, &instead)?;
        self.mac.extensions_changed();
        Ok(true)
    }
    /// The library already has an extension of this name.
    fn exists(
        &self,
        link: &Link,
        going: &Going,
        (existing, newest): (&ExtensionCloudId, &Newest),
        name: &crate::wire::ExtensionId,
        uses: &Uses,
        push: Push<'_>,
    ) -> Step<Round> {
        let mine = going.lines.iter().find(|line| line.extension.id == *name);
        let mine = mine.ok_or(Error::Unexpected)?;
        let question = Question::Exists {
            extension: mine.extension.clone(),
            existing: existing.clone(),
        };
        let loaded = uses.loaded.iter().find(|x| x.cloud_id == mine.extension.cloud_id.as_str());
        let loaded = loaded.ok_or(Error::Unexpected)?;
        match push.answers.reply(question.clone())? {
            Reply::Theirs => self.use_library(link, existing, newest, loaded)?,
            Reply::Merge => {
                self.fetch_line(link, &loaded.key, newest.commit.0)?;
                let (workspace, by) = (link.workspace.as_str(), self.author());
                let choices = &push.answers.extensions;
                let clashes = self.take_line(loaded, workspace, newest.tree.0, &by, choices)?;
                if let Some(clashes) = clashes {
                    let extensions = vec![(mine.extension.clone(), clashes)];
                    let conflicts = Conflicts { extensions, ..Conflicts::default() };
                    return Err(Question::Conflicts(conflicts).ask().into());
                }
                self.change_registry(|registry| {
                    registry.adopt(&loaded.folder, existing.as_str())
                })?;
            }
            _ => return Err(question.ask().into()),
        }
        self.mac.extensions_changed();
        Ok(Round::Again)
    }

    fn send(&self, link: &Link, going: &Going) -> Result<()> {
        let (project, transfer) = (&link.project, self.transfer);
        let open = self.mac.open().map_err(Error::Here)?;
        let places = Places::look(self.profile, &self.history, &open.project)?;
        let files: Vec<_> = (going.files.iter())
            .filter(|(sha256, _)| !going.stay.contains_key(*sha256))
            .map(|(sha256, file)| places.outgoing(sha256, file))
            .collect::<Result<_>>()?;
        send_files(self.cloud, project.into(), &files, transfer)?;
        let extensions = self.extensions();
        let mut by_key: BTreeMap<&str, Vec<ObjectId>> = BTreeMap::new();
        for (extension, key) in &going.trees {
            by_key.entry(key).or_default().push(extension.tree.0);
        }
        let mut objects: BTreeMap<&str, Vec<ObjectId>> = BTreeMap::new();
        for (key, trees) in by_key {
            objects.insert(key, extensions.objects_in(key, &trees)?);
        }
        for line in &going.lines {
            objects.entry(&line.key).or_default().extend(&line.commits);
        }
        for (key, ids) in objects {
            let load = |id| Ok(extensions.object(key, id)?);
            send_objects(self.cloud, project.into(), &ids, &load, transfer)?;
        }
        let load = |id| Ok(self.history.object(id)?);
        send_objects(self.cloud, project.into(), &self.history.unsent_objects(going.to)?, &load, transfer)
    }

    /// Moves the refs, and records here that they did.
    fn moving(
        &self,
        link: &Link,
        refs: &Refs,
        uses: &Uses,
        going: &Going,
        push: Push<'_>,
    ) -> Step<Round> {
        let drive = going.stay.iter().filter_map(|(sha256, without)| {
            Some((sha256, going.files.get(sha256)?, *without))
        });
        let mut request = sync::Push {
            from: refs.project.as_ref().map(|project| project.commit),
            to: Sha1(going.to),
            extensions: going.lines.iter().map(|line| line.moves.clone()).collect(),
            drive_media: drive
                .map(|(sha256, file, no_proxy)| DriveMedia {
                    sha256: sha256.clone(),
                    size: file.size.unwrap_or(0),
                    no_proxy,
                })
                .collect(),
            give_media: going.give.clone(),
            withhold: false,
        };
        let mut withheld = vec![];
        let mut expose = false;
        let mut again = true;
        let mut yes = None;
        let branch = Uuid::new(self.history.branch()?.as_str());
        if !self.there(refs)? && !self.give_branch(link, refs)? {
            return Ok(Round::Done(Pushed::PullFirst));
        }
        let moved = loop {
            // One whose answer got lost needs no second yes: it landed.
            let answer = self.transfer.ask(|_| match &branch {
                Some(branch) => self.cloud.push_branch(&link.project, branch, &request, yes.take()),
                None => self.cloud.push(&link.project, &request, yes.take()),
            });
            let refused = match answer {
                Ok(refs) => break refs,
                Err(Error::Refused(refusal)) => refusal,
                Err(error) => return Err(error.into()),
            };
            match refused.sync.as_deref() {
                Some(SyncRefusal::NeedsYes { exposures }) if !request.withhold => {
                    match push.answers.reply(Question::GuestsRead(exposures.clone()))? {
                        // Without a person there is nobody whose yes it is.
                        Reply::Yes if self.person.is_some() => expose = true,
                        Reply::Withhold => {}
                        _ => return Err(Question::GuestsRead(exposures.clone()).ask().into()),
                    }
                    withheld.clone_from(exposures);
                    request.withhold = true;
                }
                // Between asking what is missing and this, cleanup took it.
                Some(SyncRefusal::ObjectsMissing { .. }) if again => {
                    again = false;
                    self.send_missing(link, refs, going, uses)?;
                }
                Some(SyncRefusal::Moved { .. }) => return Ok(Round::Again),
                Some(SyncRefusal::ExtensionExists { extension_id, existing, newest }) => {
                    let existing = (existing, newest);
                    return self.exists(link, going, existing, extension_id, uses, push);
                }
                Some(SyncRefusal::NotForward { reason: sync::NotForward::Restarted, .. }) => {
                    return Ok(Round::Done(Pushed::PullFirst));
                }
                Some(SyncRefusal::GuestChange { extensions }) => {
                    let first = extensions.first().ok_or(Error::Unexpected)?;
                    return Err(self.guest_change(link, refs, first)?.into());
                }
                Some(SyncRefusal::BadExtension { extensions }) => {
                    let registry = self.registry()?;
                    let theirs = uses.loaded.iter().find(|loaded| {
                        extensions.iter().any(|id| id.as_str() == loaded.cloud_id)
                            && registry.is_blocked(&loaded.folder)
                    });
                    let why = theirs.map(|loaded| blocked(&loaded.id));
                    return Err(why.unwrap_or(Error::Refused(refused)).into());
                }
                // Everything else about it is right by now.
                Some(SyncRefusal::PersonRequired { extensions }) => {
                    let new = extensions.iter().map(|new| going.new_to_team(new));
                    // Nobody signs for what this push doesn't send.
                    let new = new.collect::<Option<_>>().ok_or(Error::Unexpected)?;
                    let question = self.joining(link, new)?;
                    push.answers.reply(question.clone())?;
                    if self.person.is_none() {
                        return Err(question.ask().into());
                    }
                    let action = Action::ShareExtensions {
                        workspace: link.workspace.clone(),
                        extensions: extensions.clone(),
                    };
                    yes = Some(self.signed(&action, "add extensions to the workspace’s library")?);
                }
                _ if refused.code == "waiting" => {
                    return Err(Error::Here(
                        "A member has to let guests read the newest version before you can push."
                            .into(),
                    )
                    .into());
                }
                _ => return Err(Error::Refused(refused).into()),
            }
        };
        self.accepted(link, &moved, uses, going)?;
        self.note_waiting(refs, going)?;
        if expose {
            // The versions are there; the guests' reading them is a yes of
            // its own, which one no longer the same is asked for again.
            for exposure in std::mem::take(&mut withheld) {
                if let Err(error) = self.expose(&exposure) {
                    eprintln!("[cloud] guests can't read the newest version yet: {error}");
                    withheld.push(exposure);
                }
            }
        }
        Ok(Round::Done(Pushed::Done(Sent {
            versions: going.versions.len(),
            changes: (going.versions.iter().filter(|(unsent, _)| unsent.made).count() + going.lines.len()).max(1),
            brought: vec![],
            withheld,
            apart: self.link_joined(push.answers).unwrap_or_default(),
        })))
    }
    /// Makes the branch this Mac is on in the cloud. False when what it was
    /// made from went with a history started again.
    fn give_branch(&self, link: &Link, refs: &Refs) -> Result<bool> {
        let from = refs.project.as_ref().ok_or(Error::Unexpected)?.commit;
        match self.start_branch(link, from) {
            Err(Error::Refused(no)) if matches!(no.sync.as_deref(), Some(SyncRefusal::NotForward { .. })) => Ok(false),
            Err(error) => Err(error),
            Ok(()) => {
                self.history.set_cloud_head(from.0)?;
                Ok(true)
            }
        }
    }
    /// With nothing left to send, a push is for what an earlier one withheld
    /// from the guests.
    fn still_withheld(&self, link: &Link, refs: &Refs, push: Push<'_>) -> Step<Round> {
        let nothing = Ok(Round::Done(Pushed::Nothing));
        if refs.role.is_guest() {
            return nothing;
        }
        let exposure = self.transfer.ask(|_| self.cloud.exposure(&link.project))?;
        if exposure.guests.is_empty() || exposure.extensions.is_empty() {
            return nothing;
        }
        let question = Question::GuestsRead(vec![exposure.clone()]);
        match push.answers.reply(question.clone())? {
            Reply::Withhold => return nothing,
            Reply::Yes if self.person.is_some() => self.expose(&exposure)?,
            _ => return Err(question.ask().into()),
        }
        Ok(Round::Done(Pushed::Done(Sent::default())))
    }
    /// Lets the guests named in `exposure` read what it names. The person
    /// signs for exactly that.
    pub fn expose(&self, exposure: &Exposure) -> Result<()> {
        let guests: Vec<_> = exposure.guests.iter().map(|who| who.id.clone()).collect();
        let versions: Vec<ExtensionTree> = exposure.extensions.iter().map(Into::into).collect();
        let action = Action::WidenGuestReading {
            project: exposure.project_id.clone(),
            guests: guests.clone(),
            extensions: versions.clone(),
        };
        let yes = self.signed(&action, "let guests read extensions of a shared project")?;
        self.cloud.expose(&exposure.project_id, &guests, &versions, yes)?;
        Ok(())
    }
    /// Sends everything again that the cloud says it lacks now.
    fn send_missing(&self, link: &Link, refs: &Refs, going: &Going, uses: &Uses) -> Result<()> {
        let mut all = Going {
            to: going.to,
            versions: vec![],
            lines: vec![],
            trees: BTreeMap::new(),
            files: self.owed(refs)?,
            stay: going.stay.clone(),
            give: going.give.clone(),
        };
        for (unsent, lock) in &going.versions {
            all.files.extend(named(&unsent.files)?);
            for (id, entry) in &lock.entries {
                if let Some(key) = self.key_of(id, uses)?
                    && self.extensions().lacks(&key, &[entry.tree.0])?.is_empty()
                {
                    let extension = Extension {
                        cloud_id: id.clone(),
                        id: entry.id.clone(),
                        tree: entry.tree,
                    };
                    all.trees.insert(extension, key);
                }
            }
        }
        let lacks = self.lacking(link, std::iter::empty(), all.files.keys().cloned())?;
        all.files.retain(|sha256, _| lacks.media.contains(sha256));
        self.send(link, &all)?;
        for line in &going.lines {
            let load = |id| Ok(self.extensions().object(&line.key, id)?);
            let mut ids = line.commits.clone();
            for commit in &line.commits {
                let tree = self.extensions().version(&line.key, *commit)?.tree;
                ids.extend(self.extensions().objects_in(&line.key, &[tree])?);
            }
            send_objects(self.cloud, (&link.project).into(), &ids, &load, self.transfer)?;
        }
        Ok(())
    }
    /// Records what the cloud took. Each step is found done again when the
    /// app quits in between: the refs say it.
    fn accepted(&self, link: &Link, refs: &Refs, uses: &Uses, going: &Going) -> Result<()> {
        self.history.set_cloud_head(going.to)?;
        let history = self.extensions();
        let held = history.lock()?;
        for line in &going.lines {
            history.line_accepted(&held, &line.key, link.workspace.as_str(), line.moves.to.0)?;
        }
        for version in &refs.held {
            if let Some(loaded) = uses.loaded.iter().find(|x| x.cloud_id == version.id.as_str())
                && loaded.tree == version.tree.0
            {
                let base = version.base.map(|base| base.0);
                let commit =
                    history.follow_tree(&held, &loaded.key, HELD, &[], loaded.tree, base)?;
                history.join(&held, &loaded.key, commit)?;
            }
        }
        drop(held);
        self.history.pending_media().release_sent()?;
        self.note_uses(uses)?;
        self.note_blocked(link, refs)?;
        Ok(())
    }
    /// A shared project loads what it uses by what it is, not by name.
    pub(super) fn note_uses(&self, uses: &Uses) -> Result<()> {
        let lock = Lock::of(&uses.lock)?;
        self.change_registry(|registry| {
            let mut all = registry.uses(self.id()).cloned().unwrap_or_default();
            all.retain(|_, name| !lock.entries.values().any(|entry| entry.id.as_str() == name));
            all.extend(lock.entries.iter().map(|(id, e)| (id.to_string(), e.id.to_string())));
            all.extend(lock.store().into_iter().map(|x| (format!("store:{}", x.repo), x.id)));
            registry.set_uses(self.id(), all)
        })
    }
    fn guest_change(
        &self,
        link: &Link,
        refs: &Refs,
        change: &sync::GuestChange,
    ) -> Result<super::Asked> {
        let held = refs.held.iter().find(|x| x.id == change.id && x.tree == change.tree);
        let readers = self.cloud.exposure(&link.project)?.guests;
        let id = held.map(|held| held.extension_id.clone());
        let id = id.or_else(|| {
            let line = refs.extensions.iter().find(|line| line.id == change.id)?;
            Some(line.extension_id.clone())
        });
        Ok(Question::GuestChange {
            extension: Extension {
                cloud_id: change.id.clone(),
                id: id.ok_or(Error::Unexpected)?,
                tree: change.tree,
            },
            by: held.map(|held| held.guests.clone()).unwrap_or_default(),
            guests: readers,
            brought: refs.extensions.iter().all(|line| line.id != change.id),
        }
        .ask())
    }
}
/// Why extension `id` isn't pushed.
fn blocked(id: &str) -> Error {
    Error::Here(format!(
        "An owner blocked “{id}”, or the version yours was made from. It can be pushed once an owner lets it run."
    ))
}
/// What the team in `workspace` calls the person's own extension `own`, where
/// the two are kept together.
fn in_team<'a>(registry: &'a Registry, workspace: &'a str, own: &str) -> Option<&'a str> {
    let mut together = registry.together(workspace);
    together.find(|(_, with)| *with == own).map(|(team, _)| team)
}
