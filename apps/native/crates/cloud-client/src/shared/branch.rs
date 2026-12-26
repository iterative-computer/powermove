//! Branches of the open project: going from one to another, merging one into
//! another, and their names. All of it works on this Mac alone; what the
//! cloud has of a branch is told to it too.
//!
//! Going to another branch saves first and asks nothing. It is a pull from
//! this Mac's own history: completely or not at all
//! (`pm_project_history::pull`).
use super::{
    Answers, Arrived, Behind, Link, Pull, Pulled, Shared, Step, Stop,
    ask::{Conflicts, Question, Sides},
    lines::author,
    lock::{EXTENSIONS, FONTS, Lock, canonical},
    media,
    pull::{Done, Finish, NotHere, Writes, changing, joined, said, settle_fonts, without_locks},
};
use crate::{
    Error, Result,
    wire::{
        Sha1, Sha256, Time, Uuid,
        sync::{self, ProjectRef, Refs, RemovedBranch, SyncRefusal},
    },
};
use pm_ext_history::ObjectId;
use pm_kernel::project_merge;
use pm_model::{Value, shared_tree::{self, Files}};
use pm_project_history::{
    BranchId, InCloud, MERGED, ProjectHistory, With, Without,
    loads::{List, Says},
    pull::{CROSSED, Pull as Journal},
    undone::{Brought, Held},
};
use pm_text::project_fonts::{self, FontsLock};
use std::{collections::BTreeMap, path::PathBuf};

const TRIES: usize = 5;

/// The project of another branch, in place of this one's.
pub struct Cross<'a> {
    /// The two branches, and the version each is at.
    pub from: (BranchId, ObjectId),
    pub to: (BranchId, ObjectId),
    pub project: Value,
    pub fonts: &'a FontsLock,
    /// What is merged into that branch right away, in one undo step of that
    /// name.
    pub merged: Option<(Value, &'a FontsLock, &'a str)>,
    pub at: (u64, u64),
}
/// A branch that was taken away and can be put back.
#[derive(Clone, Debug, PartialEq)]
pub struct Removed {
    pub id: BranchId,
    pub name: String,
    /// Its newest version, where that is on this Mac.
    pub newest: Option<ObjectId>,
    /// Who took it away for everyone, and until when it can come back.
    /// `None`: only this Mac had it.
    pub by: Option<(String, Time)>,
}
enum Round {
    Done(Pulled),
    Again,
}
/// What a merge brings together: what the project's history calls ours is the
/// branch it goes into.
struct Both {
    ours: ObjectId,
    to: ObjectId,
    label: String,
    files: Files,
}

impl Shared<'_> {
    /// Goes on with `to`, the newest version there is of it here. What this
    /// branch has is saved on it first.
    pub fn switch(&self, to: &BranchId) -> Result<Pulled> {
        let new = self.history.branches()?.iter().any(|b| b.id == *to && !b.was_here);
        let done = self.go(&Answers::default(), &|answers| self.switch_once(to, answers))?;
        let Pulled::Done(mut arrived) = done else {
            return Ok(done);
        };
        // Its extensions may not be on this Mac yet. What it can't bring now
        // comes with the next pull.
        if new && self.signed_in() && self.link()?.is_some() {
            // Of the branch that is open now, not the one this was asked on.
            let there = Shared {
                on: Some(to.clone()),
                history: ProjectHistory::open(self.profile, self.id())?,
                ..*self
            };
            match there.pull(Pull { answers: &Answers::default() }) {
                Ok(Pulled::Done(more)) => {
                    arrived.extensions = more.extensions;
                    (arrived.store, arrived.missing) = (more.store, more.missing);
                    arrived.went = arrived.went.zip(more.went).map(|(had, has)| (had.0, has.1));
                    arrived.files.extend(more.files);
                }
                Ok(_) => {}
                Err(error) => arrived.rest = Some(error),
            }
        }
        Ok(Pulled::Done(arrived))
    }
    /// Makes a branch called `name` that starts at `from`, or at what is open
    /// now, and says which it is. This Mac stays where it is.
    pub fn make_branch(&self, name: &str, from: Option<ObjectId>) -> Result<BranchId> {
        let from = match from {
            Some(from) => from,
            None => {
                self.still_on()?;
                self.saved()?.0
            }
        };
        Ok(self.history.make_branch(name, from)?)
    }
    /// Merges `from` into `into`, which this Mac is on after it: one version
    /// there, and one undo step. The answers' "ours" is `into`.
    pub fn merge(&self, from: &BranchId, into: &BranchId, answers: &Answers) -> Result<Pulled> {
        self.go(answers, &|answers| self.merge_once(from, into, answers))
    }
    fn go(&self, answers: &Answers, once: &dyn Fn(&Answers) -> Step<Round>) -> Result<Pulled> {
        for _ in 0..TRIES {
            match once(answers) {
                Ok(Round::Done(pulled)) => return Ok(pulled),
                Ok(Round::Again) => {}
                Err(Stop::Ask(asked)) => return Ok(Pulled::Ask(*asked)),
                Err(Stop::Failed(error)) => return Err(error),
            }
        }
        Err(changing())
    }

    fn switch_once(&self, to: &BranchId, answers: &Answers) -> Step<Round> {
        let finished = self.finish(answers)?;
        if self.history.branch()? == *to {
            return Ok(Round::Done(finished.map_or(Pulled::Nothing, Pulled::Done)));
        }
        let (from, at) = self.saved()?;
        self.bring_copies(to)?;
        let newest = self.history.newest_on(to)?.ok_or(pm_project_history::Error::NoBranch)?;
        let files = self.readable(newest)?;
        let label = format!("Switched to {}", self.name_of(to)?);
        self.change_to(from, at, &files, Some(to), None, newest, &label, answers)
    }
    fn merge_once(&self, from: &BranchId, into: &BranchId, answers: &Answers) -> Step<Round> {
        let finished = self.finish(answers)?;
        let (head, at) = self.saved()?;
        self.bring_copies(from)?;
        self.bring_copies(into)?;
        let newest = |branch: &BranchId| -> Result<ObjectId> {
            Ok(self.history.newest_on(branch)?.ok_or(pm_project_history::Error::NoBranch)?)
        };
        let (ours, theirs) = (newest(into)?, newest(from)?);
        let Some(both) = self.bring_together((into, ours), (from, theirs), answers)? else {
            return Ok(Round::Done(finished.map_or(Pulled::Nothing, Pulled::Done)));
        };
        let elsewhere = (self.history.branch()? != *into).then_some(into);
        let onto = elsewhere.map(|_| both.ours);
        self.change_to(head, at, &both.files, elsewhere, onto, both.to, &both.label, answers)
    }
    /// The version that has the branch `from`, at `theirs`, merged into `into`,
    /// at `ours`; `None` when that has all of it.
    fn bring_together(
        &self,
        (into, ours): (&BranchId, ObjectId),
        (from, theirs): (&BranchId, ObjectId),
        answers: &Answers,
    ) -> Step<Option<Both>> {
        let open = self.mac.open().map_err(Error::Here)?.project;
        let (into_side, mut from_side) = (self.history.side(ours)?, self.history.side(theirs)?);
        let undone = self.history.undone_on(from, &open)?;
        self.history.again(&mut from_side, &undone)?;
        let (base, without) = self.base(&into_side, &from_side, With::Branch)?;
        let base = base.ok_or_else(|| Error::Here("These two branches have nothing in common.".into()))?;
        if base == theirs {
            return Ok(None);
        }
        let name = self.name_of(from)?;
        let mut conflicts = Conflicts::default();
        let mut sides = Sides { base: Some(base), ours, theirs };
        let (mut was, mine, mut other) = (self.history.files(base)?, self.readable(ours)?, self.readable(theirs)?);
        // A pull that was undone isn't pulled there; it doesn't take out here
        // what it brought.
        if !undone.is_empty() {
            let (mut new, mut had) = (vec![], vec![]);
            for pull in &undone {
                new.extend((!self.history.has_pulled(ours, pull)?).then_some(pull));
                had.extend(self.history.holds(base, pull.to)?.then(|| pull.clone()));
            }
            if !new.is_empty() {
                let mut brings = Behind::default();
                brings.again(&new);
                let Behind { changes, by, .. } = brings;
                let by = by.into_iter().map(|who| who.name).collect();
                answers.reply(Question::Undone { branch: name.clone(), into: self.name_of(into)?, changes, by })?;
            }
            other = self.again(&other, &undone, answers, &mut conflicts)?;
            // As the last merge of the two had it.
            was = self.again(&was, &had, &Answers::default(), &mut Conflicts::default())?;
            let shown = |files: &Files, of| self.history.commit_merge(files.clone(), [of], None, Without::new(), &self.author(), "Pulled again");
            (sides.base, sides.theirs) = (Some(shown(&was, base)?), shown(&other, theirs)?);
        }
        let merged = project_merge::merge(&was, &mine, &other, &answers.project).map_err(media::here)?;
        conflicts.project.extend(merged.conflicts);
        conflicts.sides = Some(sides);
        let faces = |files: &Files| media::fonts(files);
        let (fonts, clashes) = project_fonts::merge(&faces(&was)?, &faces(&mine)?, &faces(&other)?);
        let fonts = settle_fonts(fonts, clashes, answers, &mut conflicts);
        let lock = |files: &Files| Lock::read(files.get(EXTENSIONS).map(Vec::as_slice));
        let (was_lock, mine_lock, theirs_lock) = (lock(&was)?, lock(&mine)?, lock(&other)?);
        let mut lock = Lock::merge(&was_lock, &mine_lock, &theirs_lock);
        self.merge_copies(&was_lock, &mine_lock, &theirs_lock, &mut lock, answers, &mut conflicts)?;
        if !conflicts.is_empty() {
            return Err(Question::Conflicts(conflicts).ask().into());
        }
        let mut files = merged.files;
        files.insert(EXTENSIONS.into(), lock.bytes());
        files.insert(FONTS.into(), canonical(&fonts.to_value()));
        let label = format!("{MERGED}{name}");
        // The others never see what came before the project was shared.
        let related = self.history.merge_base(ours, theirs)?.is_some();
        let (parents, whole) = if related { (vec![ours, theirs], None) } else { (vec![ours], Some(theirs)) };
        let to = self.history.commit_merge(files.clone(), parents, whole, without, &self.author(), &label)?;
        if let Some(out) = self.history.taken_out_by(from, &open, to, ours)? {
            let told = format!("{} {into}", out.restore);
            if !self.told()?.contains(&told) {
                answers.reply(Question::MergeTakesOut { branch: name, into: self.name_of(into)?, out })?;
                self.tell(vec![told])?;
            }
        }
        Ok(Some(Both { ours, to, label, files }))
    }
    /// Has the project be `files`, version `to`, on `branch` if that is
    /// another one than this.
    #[allow(clippy::too_many_arguments)]
    fn change_to(
        &self,
        from: ObjectId,
        at: (u64, u64),
        files: &Files,
        branch: Option<&BranchId>,
        onto: Option<ObjectId>,
        to: ObjectId,
        label: &str,
        answers: &Answers,
    ) -> Step<Round> {
        let (arrived, not_here) = self.files_of(&self.history.files(from)?, files)?;
        let stage = self.history.stage()?;
        if self.history.head()? != Some(from) || self.mac.open().map_err(Error::Here)?.at != at {
            return Ok(Round::Again);
        }
        let writes = serde_json::to_value(Writes::here(arrived, onto.map(Sha1))).map_err(media::here)?;
        let ready = match branch {
            Some(branch) => stage.switch(branch, to, label, writes),
            None => {
                let held = Held::by(&self.mac.open().map_err(Error::Here)?.project);
                let brought = Brought { before: held.pulled, merged: held.merged, ..Brought::default() };
                stage.ready(to, None, label, brought, writes)
            }
        };
        match ready {
            Err(pm_project_history::Error::Moved) => return Ok(Round::Again),
            ready => _ = ready?,
        }
        if self.finish(answers)?.is_none() {
            return Ok(Round::Again);
        }
        Ok(Round::Done(Pulled::Done(Arrived {
            label: label.to_owned(),
            went: Some((from, to)),
            files: not_here,
            store: self.lock_of(Some(to))?.store(),
            missing: self.not_here(&self.lock_of(Some(to))?)?,
            ..Arrived::default()
        })))
    }
    /// The version what is open was saved as, and what is something else once
    /// that changes.
    pub(super) fn saved(&self) -> Result<(ObjectId, (u64, u64))> {
        for _ in 0..TRIES {
            let held = Held::by(&self.mac.open().map_err(Error::Here)?.project);
            self.loads_follow()?;
            self.mac.save().map_err(Error::Here)?;
            self.keep_copies()?;
            let open = self.mac.open().map_err(Error::Here)?;
            if Held::by(&open.project) == held {
                let head = self.history.head()?;
                return Ok((head.ok_or_else(|| Error::Here("Save the project first.".into()))?, open.at));
            }
            // Undone or redone in between: the newest version may not say so.
        }
        Err(changing())
    }
    /// The files of `version`, which this version of the app can open.
    fn readable(&self, version: ObjectId) -> Result<Files> {
        let files = self.history.files(version)?;
        shared_tree::check_format(&files).map_err(media::here)?;
        Ok(files)
    }
    /// Footage and fonts `files` has and `ours` hasn't, where this Mac lacks
    /// them. A branch opens without those the cloud can't give now.
    fn files_of(&self, ours: &Files, files: &Files) -> Result<(BTreeMap<Sha256, PathBuf>, Vec<NotHere>)> {
        let Some(link) = self.link()? else {
            return Ok(Default::default());
        };
        let error = match self.signed_in().then(|| self.bring_files(&link, ours, files)) {
            Some(Err(error)) if error.passes() => error,
            Some(brought) => return brought,
            None => Error::SignedOut,
        };
        eprintln!("[cloud] footage of the branch isn't here yet: {error}");
        // They come to these places later ([`Shared::fetch_rest`]). Until the
        // cloud gave one, a file here of the same hash isn't the project's.
        let mut new = media::named(files)?;
        for left in self.left_here(ours)? {
            let known = media::named(&left)?;
            new.retain(|sha256, file| file.kind != media::Kind::Small && !known.contains_key(sha256));
        }
        media::keep(&self.history, new.keys())?;
        self.history.came(&Default::default(), &new.keys().map(ToString::to_string).collect())?;
        new.retain(|_, file| matches!(file.kind, media::Kind::Footage | media::Kind::Comment));
        let at = |(sha256, file): (Sha256, media::Named)| {
            let to = media::footage(self.profile, &sha256, &file.name);
            (sha256, to)
        };
        Ok((new.into_iter().map(at).collect(), vec![]))
    }
    pub(super) fn signed_in(&self) -> bool {
        !self.account.id.is_empty()
    }
    pub(super) fn name_of(&self, branch: &BranchId) -> Result<String> {
        let all = self.history.branches()?;
        let found = all.into_iter().find(|known| known.id == *branch);
        Ok(found.ok_or(pm_project_history::Error::NoBranch)?.name)
    }

    pub fn rename_branch(&self, branch: &BranchId, name: &str) -> Result<()> {
        let name = pm_project_history::label(name).ok_or_else(|| Error::Here("A branch needs a name.".into()))?;
        if let Some((link, id)) = self.in_cloud(branch)? {
            self.transfer.ask(|_| self.cloud.rename_branch(&link.project, &id, &name)).map_err(taken)?;
        }
        Ok(self.history.rename_branch(branch, &name)?)
    }
    /// Takes a branch away, for everyone who has it. Its versions stay in the
    /// history, and [`Shared::restore_branch`] puts it back.
    pub fn remove_branch(&self, branch: &BranchId) -> Result<()> {
        if branch.is_main() || *branch == self.history.branch()? {
            return Err(pm_project_history::Error::OnBranch.into());
        }
        if let Some((link, id)) = self.in_cloud(branch)? {
            let seen = self.history.branches()?.into_iter().find(|b| b.id == *branch).and_then(|b| b.cloud);
            let refs = self.learn(&link, || self.transfer.ask(|_| self.cloud.refs(&link.project)))?;
            let now = refs.branches.iter().flatten().find(|b| b.id == id).map(|b| b.newest.commit);
            if now.is_some_and(|now| Some(now.0) != seen) {
                return Err(Error::Here("Somebody worked on this branch meanwhile. Look at it again first.".into()));
            }
            if let Some(now) = now {
                // An answer that is lost leaves it to the next look.
                self.history.note_removing(branch, true)?;
                let gone = self.transfer.ask(|_| self.cloud.remove_branch(&link.project, &id, &now));
                if let Err(Error::Refused(_)) = &gone {
                    self.history.note_removing(branch, false)?;
                }
                gone?;
            }
        }
        Ok(self.history.remove_branch(branch)?)
    }
    /// Those that can be put back, as far as this Mac can tell now.
    pub fn removed_branches(&self) -> Result<Vec<Removed>> {
        let mut out = vec![];
        if let Some(link) = self.link()?.filter(|_| self.signed_in()) {
            for branch in self.transfer.ask(|_| self.cloud.removed_branches(&link.project))? {
                let RemovedBranch { id, name, commit, removed_by, gone_at } = branch;
                let Some(id) = BranchId::new(id.as_str()) else { continue };
                let by = removed_by.user.map_or_else(|| "Someone".to_owned(), |who| who.name);
                let newest = self.history.lacks(&[commit.0])?.is_empty().then_some(commit.0);
                out.push(Removed { id, name, newest, by: Some((by, gone_at)) });
            }
        }
        for (id, name, newest) in self.history.removed_branches()? {
            if !out.iter().any(|known| known.id == id) {
                out.push(Removed { id, name, newest: Some(newest.id), by: None });
            }
        }
        Ok(out)
    }
    pub fn restore_branch(&self, branch: &Removed) -> Result<()> {
        if branch.by.is_some() {
            let link = self.linked()?;
            let id = Uuid::new(branch.id.as_str()).ok_or(Error::Unexpected)?;
            let mut name = None;
            self.free_name(&branch.name, |other| {
                name = (other != branch.name).then(|| other.to_owned());
                self.transfer.ask(|_| self.cloud.restore_branch(&link.project, &id, name.as_deref()))
            })?;
            self.learn(&link, || self.transfer.ask(|_| self.cloud.refs(&link.project)))?;
        }
        match self.history.restore_branch(&branch.id) {
            // This Mac never had it.
            Err(pm_project_history::Error::NoBranch) if branch.by.is_some() => Ok(()),
            done => Ok(done?),
        }
    }
    /// Names a version, for everyone in the project once the cloud has it, or
    /// takes its name away.
    pub fn name_version(&self, version: ObjectId, name: Option<&str>) -> Result<()> {
        self.history.name_version(version, name)?;
        let Some(link) = self.link()?.filter(|_| self.signed_in()) else {
            return Ok(());
        };
        match self.send_names(&link) {
            // The next look sends it.
            Err(error) if error.passes() => Ok(()),
            sent => sent,
        }
    }
    fn send_names(&self, link: &Link) -> Result<()> {
        for (version, name) in self.history.unsent_names()? {
            let name = name.as_deref();
            self.transfer.ask(|_| self.cloud.name_version(&link.project, &Sha1(version), name))?;
            self.history.sent_name(version, name)?;
        }
        Ok(())
    }

    // ── What the cloud has ──────────────────────────────────────────────────

    /// The project and the branch's id there, for one the cloud has.
    fn in_cloud(&self, branch: &BranchId) -> Result<Option<(Link, Uuid)>> {
        let there = self.history.branches()?.iter().any(|b| b.id == *branch && b.cloud.is_some());
        let id = Uuid::new(branch.as_str()).filter(|_| there);
        Ok(id.map(|id| Ok::<_, Error>((self.linked()?, id))).transpose()?)
    }
    /// Whether the cloud has the branch this Mac is on.
    pub(super) fn there(&self, refs: &Refs) -> Result<bool> {
        let branch = self.history.branch()?;
        Ok(branch.is_main() || has(refs, &branch))
    }
    /// The refs of the branch this Mac is on. For one the cloud doesn't have
    /// ([`Shared::there`]) its newest version is the one there that this
    /// branch was made from.
    pub(super) fn stand(&self, link: &Link) -> Result<Refs> {
        let project = &link.project;
        let branch = self.history.branch()?;
        let id = Uuid::new(branch.as_str());
        let ask = |id: &Uuid| self.transfer.ask(|_| self.cloud.branch_refs(project, id));
        if let Some(id) = &id
            && self.history.cloud_head()?.is_some()
        {
            match ask(id) {
                // Taken away since, or gone with a history started again.
                Err(Error::Refused(no)) if matches!(&*no.code, "branch_removed" | "not_found") => {}
                refs => return refs,
            }
        }
        let since = self.history.changes()?;
        let mut refs = self.transfer.ask(|_| self.cloud.refs(project))?;
        let Some(id) = &id else {
            return Ok(refs);
        };
        if has(&refs, &branch) {
            return ask(id);
        }
        if let Some(main) = refs.project.take() {
            self.know(link, &refs, since)?;
            let from = match self.history.sent()? {
                Some(sent) => sent,
                // Made before the project was shared: it goes on from what
                // that started with.
                None => {
                    self.fetch_project(link, main.commit.0)?;
                    self.history.first(main.commit.0)?
                }
            };
            refs.project = Some(ProjectRef { commit: Sha1(from), waiting: false, ..main });
        }
        Ok(refs)
    }
    /// Asks what the cloud has and has this Mac know it: again when something
    /// went there from here meanwhile, which the answer may be from before.
    pub(super) fn learn(&self, link: &Link, ask: impl Fn() -> Result<Refs>) -> Result<Refs> {
        for _ in 1..TRIES {
            let since = self.history.changes()?;
            let refs = ask()?;
            if self.know(link, &refs, since)? {
                return Ok(refs);
            }
        }
        // The next look knows it.
        ask()
    }
    /// Has this Mac know every branch the cloud has, with its newest version,
    /// and what people called versions. False when what `refs` say may be from
    /// before something that went there after `since`
    /// ([`pm_project_history::InCloud`]).
    fn know(&self, link: &Link, refs: &Refs, since: u64) -> Result<bool> {
        let Some(branches) = &refs.branches else {
            return Ok(true);
        };
        let main = refs.main.iter().map(|main| (BranchId::default(), String::new(), main.commit.0));
        let id = |b: &sync::Branch| BranchId::new(b.id.as_str());
        let others = branches.iter().filter_map(|b| Some((id(b)?, b.name.clone(), b.newest.commit.0)));
        let says = InCloud {
            since,
            branches: main.chain(others).collect(),
            makers: branches.iter().filter_map(|b| Some((id(b)?, author(&b.made_by).name))).collect(),
            names: refs.names.iter().flatten().map(|named| (named.commit.0, named.name.clone())).collect(),
        };
        for (.., newest) in &says.branches {
            self.fetch_project(link, *newest)?;
        }
        let known = self.history.note_cloud(&says)?;
        if known {
            // `refs` are from before those that are sent now.
            self.send_names(link)?;
        }
        Ok(known)
    }
    /// Makes the branch this Mac is on in the cloud, at `from`.
    pub(super) fn start_branch(&self, link: &Link, from: Sha1) -> Result<()> {
        let branch = self.history.branch()?;
        let id = Uuid::new(branch.as_str()).ok_or(Error::Unexpected)?;
        let name = self.name_of(&branch)?;
        self.free_name(&name, |other| {
            if other != name {
                self.history.rename_branch(&branch, other)?;
            }
            self.transfer.ask(|_| self.cloud.make_branch(&link.project, &id, other, &from))
        })
        .map_err(|error| match error {
            Error::Refused(no) if no.code == "branch_removed" => Error::Here(format!(
                "“{name}” was removed for everyone. Put it back, or merge it into another branch."
            )),
            error => error,
        })?;
        Ok(())
    }
    /// `name`, or `name 2`, whichever nobody else gave a branch.
    fn free_name(&self, name: &str, mut give: impl FnMut(&str) -> Result<Refs>) -> Result<Refs> {
        let short = pm_project_history::cut(name, pm_project_history::LABEL - 4);
        let mut tried = give(name);
        for n in 2..100 {
            if !is_taken(&tried) {
                break;
            }
            tried = give(&format!("{short} {n}"));
        }
        tried
    }
}
fn has(refs: &Refs, branch: &BranchId) -> bool {
    refs.branches.iter().flatten().any(|b| b.id.as_str() == branch.as_str())
}
fn is_taken<T>(tried: &Result<T>) -> bool {
    matches!(tried, Err(Error::Refused(no)) if matches!(no.sync.as_deref(), Some(SyncRefusal::BranchExists { .. })))
}
fn taken(error: Error) -> Error {
    if is_taken::<()>(&Err(error.clone())) {
        return Error::Here("This project has a branch of that name already.".into());
    }
    error
}

impl Finish<'_, '_> {
    /// Whether the copies are what was saved, which is what is merged or left:
    /// with one edited since, nothing is changed and it starts over.
    pub(super) fn copies_as(&mut self, from: ObjectId) -> Done<()> {
        self.shared.loads_follow().map_err(said)?;
        if self.shared.copies_since(from).map_err(said)?.is_none() {
            return Ok(());
        }
        self.back = true;
        Err("An extension changed in the meantime.".into())
    }
    /// Puts another branch's document in place, from exactly what was saved on
    /// this one: with anything done here since, nothing is changed and it
    /// starts over. Once it is in place it is finished, whatever is done to it
    /// then.
    pub(super) fn cross(&mut self, pull: &Journal) -> Done<()> {
        let (shared, writes) = (self.shared, self.writes(pull)?);
        let history = &shared.history;
        let open = shared.mac.open()?;
        if pull.crossed(&open.project) {
            return Ok(());
        }
        let from = pull.from.ok_or("There is nothing to switch from.")?;
        let branch = pull.switch.as_ref().ok_or("There is nowhere to switch to.")?;
        let onto = writes.onto.map_or(pull.to, |onto| onto.0);
        let of = |version| history.files(version).map_err(said);
        let (was, there, to) = (of(from)?, of(onto)?, of(pull.to)?);
        let (fonts_there, fonts) = (media::fonts(&there).map_err(said)?, media::fonts(&to).map_err(said)?);
        let (was, there, to) = (without_locks(was), without_locks(there), without_locks(to));
        let live = shared_tree::split_known(&open.project, &was).map_err(|e| e.to_string())?;
        if live.files != was {
            self.back = true;
            return Err("The project changed in the meantime.".into());
        }
        self.copies_as(from)?;
        let local = history.with_local(&live.local).map_err(said)?;
        let list = |at| {
            let lock = shared.lock_of(Some(at)).map_err(said)?.value();
            Ok::<_, String>(List { at, lock, label: None })
        };
        let (left, onto_list, to_list) = (list(from)?, list(onto)?, list(pull.to)?);
        let project = |files: &Files, merged: bool| -> Done<Value> {
            let mut project = joined(shared, files, &local, &open.project, Held::default(), &writes.files).map_err(said)?;
            history.come_back(branch, &mut project).map_err(said)?;
            if merged {
                Held { merged: Some(pull.to), ..Held::by(&project) }.put(&mut project);
            }
            if let (Some(members), Some(crossing)) = (project.as_object_mut(), &pull.crossing) {
                members.insert(CROSSED, crossing.as_str().into());
            }
            Ok(project)
        };
        let mut merged = (onto != pull.to).then(|| project(&to, true)).transpose()?;
        let opened = project(&there, false)?;
        let (leaves, goes) = (Says::by(history.branch().map_err(said)?, &open.project), Says::by(branch.clone(), &opened));
        let into = merged.as_mut().filter(|_| onto_list.lock != to_list.lock).map(|merged| goes.say(merged, &pull.to.to_string()));
        history
            .change_loads(|loads| {
                loads.leave(&leaves, left);
                // As it was left, with what was edited on the way out.
                if loads.list(&goes).is_none_or(|list| list.at != onto) {
                    loads.keep(&goes, onto_list);
                }
                if let Some(into) = &into {
                    loads.keep(into, to_list);
                }
            })
            .map_err(said)?;
        let cross = Cross {
            from: (leaves.branch, from),
            to: (goes.branch, onto),
            project: opened,
            fonts: &fonts_there,
            merged: merged.map(|merged| (merged, &fonts, &*pull.label)),
            at: open.at,
        };
        if shared.mac.cross(cross)? {
            return Ok(());
        }
        self.back = true;
        Err("The project changed in the meantime.".into())
    }
}
