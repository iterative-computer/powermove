//! What a push sends of a history and a pull adds to it.
use crate::{Author, BEFORE_SHARE, Error, Files, LIMITS, ObjectId, ProjectHistory, Result, Sidecar, Version, storage};
use pm_ext_history::repo::Repo;
use pm_model::shared_tree::LOCKS;
use std::collections::{BTreeSet, HashMap, HashSet};

/// The sidecar's member for [`ProjectHistory::not_ours`].
const NOT_OURS: &str = "notOurs";

/// A version the cloud doesn't have.
#[derive(Clone, Debug)]
pub struct Unsent {
    pub version: Version,
    pub parents: Vec<ObjectId>,
    /// Somebody changed something in it.
    pub made: bool,
    /// What it changed: the files as it has them.
    pub files: Files,
}

/// The newest of the versions `one` was sent in place of.
pub(crate) fn squashed(one: ObjectId) -> String {
    format!("refs/local/squashed/{one}")
}
/// `log` with the versions each one was sent in place of after it.
pub(crate) fn with_squashed(repo: &Repo, log: Vec<Version>, limit: usize) -> Result<Vec<Version>> {
    let mut out: Vec<Version> = vec![];
    for version in log {
        let whole = repo.named(&squashed(version.id))?;
        let parent = version.parent;
        out.push(version);
        for old in repo.log(whole, limit)? {
            if Some(old.id) == parent {
                break;
            }
            out.push(old);
        }
    }
    out.truncate(limit);
    Ok(out)
}

/// Whether somebody changed something in version `id`: a pull's own version,
/// and one that only notes which extensions and fonts are used, are no change.
fn made(repo: &Repo, id: ObjectId) -> Result<bool> {
    let files = |id| -> Result<HashMap<String, ObjectId>> {
        let mut files: HashMap<_, _> = repo.entries(id)?.into_iter().collect();
        files.retain(|name, _| !LOCKS.contains(&name.as_str()));
        Ok(files)
    };
    Ok(match repo.parents(id)?[..] {
        [] => true,
        [parent] => files(id)? != files(parent)?,
        _ => false,
    })
}

fn listed(sidecar: &Sidecar) -> BTreeSet<String> {
    let list = sidecar.other.get(NOT_OURS).and_then(serde_json::Value::as_array);
    list.into_iter().flatten().filter_map(|v| Some(v.as_str()?.to_owned())).collect()
}

impl ProjectHistory {
    /// The versions the cloud doesn't have, each after those it follows.
    pub fn unsent_versions(&self) -> Result<Vec<Version>> {
        let Some(repo) = self.repo()? else {
            return Ok(vec![]);
        };
        repo.since_in_order(self.head()?, self.sent()?)?
            .into_iter()
            .map(|id| Ok(repo.version(id)?))
            .collect()
    }
    /// How many of the versions the cloud doesn't have somebody changed
    /// something in, and whether there are any.
    pub fn unsent_made(&self) -> Result<(usize, bool)> {
        let Some(repo) = self.repo()? else {
            return Ok((0, false));
        };
        let (head, sent) = (self.head()?, self.sent()?);
        let unsent = repo.since_in_order(head, sent)?;
        // What was undone and pulled again: they come to what everyone has.
        // That another branch was merged is still news, whatever came of it.
        if let (Some(head), Some(sent)) = (head, sent)
            && repo.version(head)?.tree == repo.version(sent)?.tree
        {
            let mut merged = false;
            for id in &unsent {
                merged |= repo.parents(*id)?.iter().skip(1).any(|parent| unsent.contains(parent));
            }
            return Ok((0, merged));
        }
        let mut changes = 0;
        for id in &unsent {
            changes += usize::from(made(&repo, *id)?);
        }
        Ok((changes, !unsent.is_empty()))
    }
    /// The versions the cloud doesn't have, as [`ProjectHistory::unsent_versions`],
    /// each with its parents and the files none of them has.
    pub fn unsent_changes(&self) -> Result<Vec<Unsent>> {
        let Some(repo) = self.repo()? else {
            return Ok(vec![]);
        };
        let mut known: HashMap<ObjectId, HashSet<(String, ObjectId)>> = HashMap::new();
        let mut out = vec![];
        for id in repo.since_in_order(self.head()?, self.sent()?)? {
            let parents = repo.parents(id)?;
            for id in parents.iter().chain([&id]) {
                if !known.contains_key(id) {
                    known.insert(*id, repo.entries(*id)?.into_iter().collect());
                }
            }
            let mut files = Files::new();
            for entry in &known[&id] {
                if !parents.iter().any(|parent| known[parent].contains(entry)) {
                    files.insert(entry.0.clone(), repo.blob(entry.1)?);
                }
            }
            known.retain(|kept, _| *kept == id);
            out.push(Unsent {
                version: repo.version(id)?,
                made: made(&repo, id)?,
                parents,
                files,
            });
        }
        Ok(out)
    }
    /// Whether the cloud's newest version here has asset `id`.
    pub fn cloud_has_asset(&self, id: &str) -> Result<bool> {
        let (Some(repo), Some(cloud)) = (self.repo()?, self.cloud_head()?) else {
            return Ok(false);
        };
        let name = pm_model::shared_tree::encode_name(&id.into());
        Ok(repo.file(cloud, &format!("assets/{name}.json"))?.is_some())
    }
    /// Whether everything the cloud's newest version has is in this Mac's.
    pub fn has_cloud(&self) -> Result<bool> {
        match (self.head()?, self.sent()?) {
            (Some(head), Some(cloud)) => Ok(self.existing()?.contains(head, cloud)?),
            (None, Some(_)) => Ok(false),
            (_, None) => Ok(true),
        }
    }
    /// Makes one version of all the cloud doesn't have, holding the newest
    /// one's files: what is sent when an older one must not leave this Mac.
    /// Those stay here, and [`ProjectHistory::log`] still lists them.
    /// Refused while the cloud has something this Mac hasn't pulled.
    pub fn send_latest_only(&self, author: &Author, message: &str) -> Result<ObjectId> {
        let _held = self.lock()?;
        if self.pull_waiting() {
            return Err(Error::PullUnfinished);
        }
        let repo = self.existing()?;
        let main = self.main()?;
        let head = repo
            .named(&main)?
            .ok_or_else(|| storage("nothing to send"))?;
        let cloud = self.sent()?;
        if let Some(cloud) = cloud
            && !repo.contains(head, cloud)?
        {
            return Err(Error::Moved);
        }
        if repo.since(Some(head), cloud)?.len() < 2 {
            return Ok(head);
        }
        let tree = repo.version(head)?.tree;
        let one = repo.commit(tree, cloud.as_slice(), author, message)?;
        repo.flush(tree, Some(head), one)?;
        let kept = squashed(one);
        match repo.named(&kept)? {
            Some(old) if old == head => {}
            old => repo.point(&kept, head, old)?,
        }
        repo.point(&main, one, Some(head))?;
        Ok(one)
    }
    /// Makes the version the shared history starts again from: the files of
    /// `from`, with nothing before it. It is to be sent; this Mac goes on
    /// from it by pulling it, as the others do.
    pub fn restart_from(&self, from: ObjectId, author: &Author, message: &str) -> Result<ObjectId> {
        let _held = self.lock()?;
        let repo = self.existing()?;
        let tree = repo.version(from)?.tree;
        let one = repo.commit(tree, &[], author, message)?;
        repo.flush(tree, Some(from), one)?;
        Ok(one)
    }

    /// Says that `one` holds what `whole` came to, whose own past stays on
    /// this Mac.
    pub fn stands_for(&self, one: ObjectId, whole: ObjectId) -> Result<()> {
        let _held = self.lock()?;
        let repo = self.existing()?;
        let kept = squashed(one);
        Ok(repo.point(&kept, whole, repo.named(&kept)?)?)
    }
    /// The version two others part at, and whether both were made from it.
    /// Where the past of one went to the others as a version of its own, that
    /// was made from the other's.
    pub fn parting(&self, ours: ObjectId, theirs: ObjectId) -> Result<Option<(ObjectId, bool)>> {
        let repo = self.existing()?;
        if let Some(base) = repo.merge_base(ours, theirs)? {
            return Ok(Some((base, true)));
        }
        for (shared, own) in [(theirs, ours), (ours, theirs)] {
            for one in repo.since_in_order(Some(shared), None)?.into_iter().rev() {
                let first = repo.parents(one)?.is_empty();
                let whole = match repo.named(&squashed(one))? {
                    None if first => repo.named(BEFORE_SHARE)?,
                    whole => whole,
                };
                if let Some(whole) = whole
                    && let Some(base) = repo.merge_base(own, whole)?
                {
                    return Ok(Some((base, false)));
                }
            }
        }
        Ok(None)
    }

    /// What the versions up to `to` that the cloud doesn't have hold, for a
    /// push. A save made while it goes on waits for the next one.
    pub fn unsent_objects(&self, to: ObjectId) -> Result<Vec<ObjectId>> {
        Ok(self.existing()?.new_objects(to, self.sent()?)?)
    }
    /// An object as the cloud takes it: a loose Git object.
    pub fn object(&self, id: ObjectId) -> Result<Vec<u8>> {
        Ok(self.existing()?.loose(id)?)
    }
    /// Those of `ids` that aren't here.
    pub fn lacks(&self, ids: &[ObjectId]) -> Result<Vec<ObjectId>> {
        Ok(match self.repo()? {
            Some(repo) => ids.iter().copied().filter(|id| !repo.has(*id)).collect(),
            None => ids.to_vec(),
        })
    }
    /// Keeps objects a pull fetched. Nothing names them until
    /// [`ProjectHistory::received`] has found them whole.
    pub fn receive(&self, frames: &[u8]) -> Result<()> {
        let _held = self.lock()?;
        Repo::open_or_create(&self.dir.join("history"))?.receive(frames)?;
        Ok(())
    }
    /// Checks that `commit` and all it follows are here and whole, and that
    /// its files can be read.
    pub fn received(&self, commit: ObjectId) -> Result<()> {
        const CHECKED: &str = "refs/local/received";
        let repo = self.existing()?;
        let checked = repo.named(CHECKED)?;
        if checked == Some(commit) {
            return Ok(());
        }
        repo.check(commit, self.sent()?)?;
        repo.files(commit, LIMITS)?;
        let _held = self.lock()?;
        // Another look may have been quicker.
        let _ = repo.point(CHECKED, commit, checked);
        Ok(())
    }
    /// The newest of `cloud` and the versions before it that holds the project
    /// as `version` does. Its extensions and fonts are looked at apart.
    pub fn same_files(&self, version: ObjectId, cloud: ObjectId) -> Result<Option<ObjectId>> {
        let repo = self.existing()?;
        let project = |id| -> Result<BTreeSet<(String, ObjectId)>> {
            let files = repo.entries(id)?.into_iter();
            Ok(files.filter(|(path, _)| !LOCKS.contains(&path.as_str())).collect())
        };
        let wanted = project(version)?;
        for id in repo.since_in_order(Some(cloud), None)?.into_iter().rev() {
            if project(id)? == wanted {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }
    /// Has this Mac's versions go on from `shared`, a version others read
    /// that holds the project as the newest one here does. Those so far stay
    /// on this Mac, as when it was shared from here.
    pub fn follow_shared(&self, shared: ObjectId) -> Result<()> {
        let _held = self.lock()?;
        if self.pull_waiting() {
            return Err(Error::PullUnfinished);
        }
        let repo = self.existing()?;
        let main = self.main()?;
        let head = repo
            .named(&main)?
            .ok_or_else(|| storage("nothing to connect"))?;
        if repo.contains(head, shared)? {
            return Ok(());
        }
        if self.same_files(head, shared)? != Some(shared) {
            return Err(Error::Moved);
        }
        let before = repo.named(BEFORE_SHARE)?;
        if before != Some(head) {
            repo.point(BEFORE_SHARE, head, before)?;
        }
        repo.point(&main, shared, Some(head))?;
        Ok(())
    }
    /// Files the project names that the cloud didn't give as this project's,
    /// by SHA-256. This Mac may have one for another reason: it is never
    /// used here, or the next push would hand it to whoever named it.
    pub fn not_ours(&self) -> Result<BTreeSet<String>> {
        Ok(listed(&self.sidecar()?))
    }
    /// Only by what is added and what goes: two can be at it at once.
    pub(crate) fn change_not_ours(&self, add: &BTreeSet<String>, remove: &BTreeSet<String>) -> Result<()> {
        self.update_sidecar(|sidecar| {
            let mut files = listed(sidecar);
            files.extend(add.iter().cloned());
            files.retain(|sha256| !remove.contains(sha256));
            if files.is_empty() {
                sidecar.other.remove(NOT_OURS);
            } else {
                sidecar.other.insert(NOT_OURS.into(), serde_json::json!(files));
            }
        })?;
        Ok(())
    }
    /// What stays on this Mac for a project whose own such values are `now`:
    /// those, then what earlier versions said of media.
    pub fn with_local(&self, now: &pm_model::Value) -> Result<pm_model::Value> {
        Ok(crate::with_earlier(now, &self.local()?))
    }
}
