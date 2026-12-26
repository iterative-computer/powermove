//! A pull happens completely or not at all, even if the app quits halfway.
//!
//! 1. [`ProjectHistory::stage`] gives a folder to put everything a pull will
//!    write in. Nothing the app uses has changed.
//! 2. [`Stage::ready`] writes `pull.json`: the version to move to and what
//!    the client needs to do the rest. Until it is on the disk a crash leaves
//!    everything as it was; from then on the pull is finished, now or at the
//!    next launch.
//! 3. [`ProjectHistory::finish`] has the client do its [`Steps`], then moves
//!    the history and clears the journal.
//!
//! At launch, before any project opens and after the extension writer's own
//! recovery, [`unfinished`] names the projects with a pull to finish and
//! [`ProjectHistory::recover`] finishes one. A pull that failed twice isn't
//! tried again by itself: the person can [set it
//! aside](ProjectHistory::set_aside), and the project opens as it is.
//!
//! A step may be run again after a crash in it, or after it was done, so each
//! must come out the same when it finds its work done already.
use crate::{
    BranchId, Error, Fault, ProjectHistory, Result, SavedFile, all, fault, loads::Says, past::Past, said::Said,
    storage, undone::{Brought, Held}, write_whole,
};
use pm_ext_history::{Lock, ObjectId, repo::Repo};
use pm_model::Value;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Tries before a pull waits for the person.
const TRIES: u32 = 2;

/// A pull that is ready: what [`Steps`] are given.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pull {
    /// This Mac's newest version when the pull was prepared.
    #[serde(with = "id::option")]
    pub from: Option<ObjectId>,
    /// The version the project moves to: the cloud's, or the merge with it.
    #[serde(with = "id")]
    pub to: ObjectId,
    /// The cloud's newest version; `None` when nothing came from there: a
    /// branch was merged, or switched to.
    #[serde(default, with = "id::option")]
    pub cloud: Option<ObjectId>,
    /// The branch this Mac is on from then on, `to` being its newest version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<BranchId>,
    /// What [`CROSSED`] says from the moment this switch's document is in
    /// place: until then the project is the branch's it is left from, whatever
    /// is changed in it, and from then on the other's. Every switch has its
    /// own: two branches can be at one version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossing: Option<String>,
    /// The undo step's name ("Pulled 3 changes from Sam").
    pub label: String,
    #[serde(flatten)]
    pub brought: Brought,
    /// The client's own list of what it staged and where it goes. Paths in
    /// it are checked by the client again when it uses them.
    pub writes: serde_json::Value,
    #[serde(default)]
    tries: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure: Option<String>,
}
/// The project's member that says which switch put it in place
/// ([`Pull::crossed`]).
pub const CROSSED: &str = "crossed";
impl Pull {
    /// Whether `project`, the open one, is this switch's already.
    pub fn crossed(&self, project: &Value) -> bool {
        self.crossing.is_some() && project.get(CROSSED).and_then(Value::as_str) == self.crossing.as_deref()
    }
    /// Why the last try failed (`None`: it was cut short, or never tried).
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }
    /// It isn't tried again by itself.
    pub fn stuck(&self) -> bool {
        self.tries >= TRIES
    }
}

/// What a pull does outside the history, in this order. The app's client
/// supplies them; `pull` and the staged files in `stage` are all a step may
/// rely on, since after a crash nothing else is left. A step's error is shown
/// to the person.
pub trait Steps {
    /// Swap the staged extension folders in, through the extension writer.
    fn extensions(&mut self, pull: &Pull, stage: &Path) -> std::result::Result<(), String>;
    /// Register fonts and publish the staged media.
    fn media(&mut self, pull: &Pull, stage: &Path) -> std::result::Result<(), String>;
    /// Put the document in place: one undo step where the project is open.
    fn document(&mut self, pull: &Pull, stage: &Path) -> std::result::Result<(), String>;
    /// Save the project file, and say which file that made.
    fn save(&mut self, pull: &Pull, stage: &Path) -> std::result::Result<SavedFile, String>;
    /// The step that failed only waits for the person to decide something:
    /// that is no failure.
    fn waits(&self) -> bool {
        false
    }
    /// Asked after [`Steps::save`]: the file has more in it than what was
    /// pulled, something the person did meanwhile.
    fn edited(&self) -> bool {
        false
    }
}

/// What a launch found of a project's pull.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// There was none, or one that never became ready: nothing had changed.
    Nothing,
    /// It is finished now.
    Finished(ObjectId),
    /// It failed again, or had failed twice before and was not tried: the
    /// person decides ([`ProjectHistory::finish`] or
    /// [`ProjectHistory::set_aside`]).
    Waiting(Pull),
}

/// Where a pull puts what it will write. Dropped without
/// [`Stage::ready`], the pull never happened.
pub struct Stage<'a> {
    history: &'a ProjectHistory,
    from: Option<ObjectId>,
    _pulling: Lock,
}
impl Stage<'_> {
    /// An empty folder for the staged files.
    pub fn dir(&self) -> PathBuf {
        self.history.staged()
    }
    /// From here the pull finishes, whatever happens. Refused, changing
    /// nothing, when the history moved since the stage was made: go back to
    /// saving and merging.
    pub fn ready(
        self,
        to: ObjectId,
        cloud: impl Into<Option<ObjectId>>,
        label: &str,
        brought: Brought,
        writes: serde_json::Value,
    ) -> Result<Pull> {
        let (history, cloud) = (self.history, cloud.into());
        let _held = history.lock()?;
        let repo = history.existing()?;
        if history.head()? != self.from {
            return Err(Error::Moved);
        }
        // The moves the end makes can't be refused then: checked here.
        let forward = |of, past: Option<ObjectId>| match past {
            Some(past) => repo.contains(of, past),
            None => Ok(true),
        };
        // The cloud's history was started again: nothing of the old one leads
        // to it.
        let last = history.cloud_head()?;
        let again = match (last, cloud) {
            (Some(last), Some(cloud)) => history.merge_base(last, cloud)?.is_none(),
            _ => false,
        };
        let on = match cloud {
            Some(cloud) => forward(cloud, last)?,
            None => true,
        };
        let goes_on = match self.from {
            Some(from) => Past::of(&repo)?.holds(to, from)?,
            None => true,
        };
        if !goes_on || !forward(to, cloud)? || !again && !on {
            return Err(storage("a pull must move the history forward"));
        }
        let new = |id: ObjectId| -> Result<()> {
            Ok(repo.flush(repo.version(id)?.tree, self.from, id)?)
        };
        new(to)?;
        cloud.map(new).transpose()?;
        self.journal(to, cloud, None, label, brought, writes)
    }
    /// The same for going over to another branch: the project becomes `to`,
    /// its newest version or one that goes on from that, and the versions made
    /// from then on are on it. What was saved on this one stays its newest.
    /// Refused when either moved since.
    pub fn switch(self, branch: &BranchId, to: ObjectId, label: &str, writes: serde_json::Value) -> Result<Pull> {
        let history = self.history;
        let _held = history.lock()?;
        let repo = history.existing()?;
        let goes_on = match history.newest_on(branch)? {
            Some(newest) => repo.contains(to, newest)?,
            None => return Err(Error::NoBranch),
        };
        if history.head()? != self.from || !goes_on {
            return Err(Error::Moved);
        }
        repo.flush(repo.version(to)?.tree, self.from, to)?;
        let held = Held::said(&history.said_last(branch)?);
        let brought = Brought { before: held.pulled, merged: held.merged, ..Brought::default() };
        self.journal(to, None, Some(branch.clone()), label, brought, writes)
    }
    fn journal(
        &self,
        to: ObjectId,
        cloud: Option<ObjectId>,
        switch: Option<BranchId>,
        label: &str,
        brought: Brought,
        writes: serde_json::Value,
    ) -> Result<Pull> {
        flush_folder(&self.history.staged())?;
        let pull = Pull {
            from: self.from,
            to,
            cloud,
            crossing: switch.as_ref().map(|_| BranchId::random().to_string()),
            switch,
            label: label.to_owned(),
            brought,
            writes,
            tries: 0,
            failure: None,
        };
        fault(Fault::BeforeReady);
        self.history.write_pull(&pull)?;
        Ok(pull)
    }
}

impl ProjectHistory {
    fn journal(&self) -> PathBuf {
        self.dir().join("pull.json")
    }
    fn pulling(&self) -> PathBuf {
        self.dir().join("pull")
    }
    fn staged(&self) -> PathBuf {
        self.pulling().join("staged")
    }
    /// Whether a pull is ready and not finished.
    pub fn pull_waiting(&self) -> bool {
        fs::symlink_metadata(self.journal()).is_ok()
    }
    /// The pull that is ready and not finished.
    pub fn pull(&self) -> Result<Option<Pull>> {
        match fs::read(self.journal()) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(unreadable),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(unreadable(e)),
        }
    }
    fn write_pull(&self, pull: &Pull) -> Result<()> {
        write_whole(
            &self.journal(),
            &serde_json::to_vec_pretty(pull).map_err(storage)?,
        )
    }
    /// Starts a pull with an empty folder to stage in. What an earlier one
    /// staged and never made ready is removed.
    pub fn stage(&self) -> Result<Stage<'_>> {
        let pulling = Lock::take(&self.pulling())?;
        if self.pull_waiting() {
            return Err(Error::PullUnfinished);
        }
        remove_folder(&self.staged())?;
        fs::create_dir_all(self.staged())?;
        Ok(Stage {
            history: self,
            from: self.head()?,
            _pulling: pulling,
        })
    }
    /// Does the steps of the pull that is ready, then moves the history to
    /// it. A failure leaves it ready: finishing again starts from the first
    /// step.
    pub fn finish(&self, steps: &mut dyn Steps) -> Result<ObjectId> {
        let _pulling = Lock::take(&self.pulling())?;
        let mut pull = self.pull()?.ok_or_else(|| storage("no pull to finish"))?;
        // Counted before it is tried, so a try that takes the app down with
        // it counts too.
        pull.tries += 1;
        pull.failure = None;
        self.write_pull(&pull)?;
        let done = self.run(&pull, steps);
        if let Err(e) = &done {
            if steps.waits() {
                pull.tries -= 1;
            } else {
                pull.failure = Some(e.to_string());
            }
            self.write_pull(&pull)?;
        }
        done
    }
    fn run(&self, pull: &Pull, steps: &mut dyn Steps) -> Result<ObjectId> {
        let stage = self.staged();
        steps.extensions(pull, &stage).map_err(Error::Step)?;
        steps.media(pull, &stage).map_err(Error::Step)?;
        steps.document(pull, &stage).map_err(Error::Step)?;
        let mut file = steps.save(pull, &stage).map_err(Error::Step)?;
        if steps.edited() {
            // No version has these bytes yet: the next look makes one, also
            // when the app quits before it.
            file.sha256.clear();
        }
        self.note_journal(pull, false)?;
        fault(Fault::BeforeRefs);
        let _held = self.lock()?;
        let repo = self.existing()?;
        let mut sidecar = self.sidecar()?;
        self.said_after(&repo, pull)?;
        if let Some(branch) = &pull.switch {
            let now = repo.named(&branch.here())?;
            if now != Some(pull.to) {
                repo.point(&branch.here(), pull.to, now)?;
            }
            sidecar.branch = branch.clone();
        } else {
            self.move_refs(&repo, pull)?;
        }
        fault(Fault::BeforeSidecar);
        sidecar.file = Some(file);
        self.write_sidecar(&sidecar)?;
        fault(Fault::BeforeCleared);
        fs::remove_file(self.journal())?;
        fs::File::open(self.dir())?.sync_all()?;
        let _ = remove_folder(&self.staged());
        Ok(pull.to)
    }
    /// Notes what the version a pull or a merge puts in place says of the
    /// ones it holds, and which list it loads. One that is only gone over to
    /// said it before.
    fn said_after(&self, repo: &Repo, pull: &Pull) -> Result<()> {
        let from = match &pull.switch {
            Some(branch) => self.newest_on(branch)?,
            None => pull.from,
        };
        if from == Some(pull.to) {
            return Ok(());
        }
        let mut said = match from {
            Some(from) => self.said_in(repo, from)?,
            None => Said::default(),
        };
        if pull.brought.changes > 0 {
            said.pulled = Some(pull.to.to_string());
            (said.last, said.branch) = (self.pulls()?.last().map(|pull| pull.to), self.branch()?);
        } else {
            said.merged = Some(pull.to.to_string());
        }
        let branch = pull.switch.clone().map_or_else(|| self.branch(), Ok)?;
        let of_its_own = Says { branch, list: pull.to.to_string() };
        if self.loads()?.list(&of_its_own).is_some() {
            said.loads = Some(of_its_own.list);
        }
        self.note_said(pull.to, &said)
    }
    /// The branch this Mac is on goes to what was pulled or merged.
    fn move_refs(&self, repo: &Repo, pull: &Pull) -> Result<()> {
        let (main, name) = (self.main()?, self.cloud()?);
        if let Some(cloud) = pull.cloud
            && !self.move_cloud(repo, cloud)?
            && let Some(old) = repo.named(&name)?
            && !repo.contains(pull.to, old)?
        {
            // The cloud's history was started again.
            repo.point(&name, cloud, Some(old))?;
        }
        fault(Fault::BetweenRefs);
        // Moved already when a crash came after this.
        if self.head()? != Some(pull.to) {
            repo.point(&main, pull.to, pull.from)?;
        }
        Ok(())
    }
    /// Finishes what a crash or a failure left of a pull, once per launch.
    pub fn recover(&self, steps: &mut dyn Steps) -> Result<Recovery> {
        let Some(pull) = self.pull()? else {
            let _pulling = Lock::take(&self.pulling())?;
            remove_folder(&self.staged())?;
            return Ok(Recovery::Nothing);
        };
        if pull.tries >= TRIES {
            return Ok(Recovery::Waiting(pull));
        }
        match self.finish(steps) {
            Ok(to) => Ok(Recovery::Finished(to)),
            Err(_) => Ok(self.pull()?.map_or(Recovery::Nothing, Recovery::Waiting)),
        }
    }
    /// Gives up on a pull that can't be finished: the project opens as its
    /// file is now, and the cloud's version can be pulled again later. What
    /// steps already did stays (each is whole by itself); a file they saved
    /// is noticed at its next open and becomes a version. The journal is kept
    /// under another name. Not for a switch whose document is in place
    /// ([`Pull::crossed`]): the file would be saved on the branch it was left
    /// from. Nor for what can't be read, which may be one.
    pub fn set_aside(&self) -> Result<()> {
        let _pulling = Lock::take(&self.pulling())?;
        if let Some(pull) = self.pull()? {
            // Its undo step may be there already.
            self.note_journal(&pull, true)?;
            fs::rename(self.journal(), self.dir().join("pull-set-aside.json"))?;
            fs::File::open(self.dir())?.sync_all()?;
        }
        remove_folder(&self.staged())
    }
}

/// The projects of `profile` with something of a pull left.
pub fn unfinished(profile: &Path) -> Vec<ProjectHistory> {
    all(profile)
        .into_iter()
        .filter(|h| h.pull_waiting() || h.staged().is_dir())
        .collect()
}

fn unreadable(error: impl std::fmt::Display) -> Error {
    eprintln!("[project history] pull.json: {error}");
    Error::PullUnreadable
}
fn remove_folder(folder: &Path) -> Result<()> {
    match fs::remove_dir_all(folder) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
/// Everything staged is on the disk before the journal says so.
fn flush_folder(folder: &Path) -> Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            flush_folder(&entry.path())?;
        } else if kind.is_file() {
            fs::File::open(entry.path())?.sync_all()?;
        }
    }
    fs::File::open(folder)?.sync_all()?;
    Ok(())
}

pub(crate) mod id {
    use pm_ext_history::ObjectId;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(id: &ObjectId, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(id)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ObjectId, D::Error> {
        let hex = String::deserialize(d)?;
        ObjectId::from_hex(hex.as_bytes()).map_err(D::Error::custom)
    }
    pub mod option {
        use super::*;
        pub fn serialize<S: Serializer>(id: &Option<ObjectId>, s: S) -> Result<S::Ok, S::Error> {
            match id {
                Some(id) => super::serialize(id, s),
                None => s.serialize_none(),
            }
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<ObjectId>, D::Error> {
            Option::<String>::deserialize(d)?
                .map(|hex| ObjectId::from_hex(hex.as_bytes()).map_err(D::Error::custom))
                .transpose()
        }
    }
}
