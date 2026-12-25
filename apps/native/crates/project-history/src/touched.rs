//! Who changed one thing of a project: a layer's file, or any other.
use crate::{ObjectId, ProjectHistory, Result, Version};
use pm_model::shared_tree::encode_name;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

/// How far back one question reads.
const FAR: usize = 5_000;

/// A version that changed a file.
#[derive(Clone, Debug)]
pub struct Touched {
    pub version: Version,
    /// The file before it; `None`: it made it.
    pub before: Option<Vec<u8>>,
    /// `None`: it removed it.
    pub after: Option<Vec<u8>>,
}

/// Whose doing a version by `author` is: an agent's is the person's it works for.
pub fn person(author: &str) -> &str {
    author.strip_suffix(crate::keeper::S_AGENT).unwrap_or(author)
}

impl ProjectHistory {
    /// What this Mac had before the merge `id`; `None` when it isn't one.
    pub fn own_side(&self, id: ObjectId) -> Result<Option<ObjectId>> {
        let parents = self.existing()?.parents(id)?;
        Ok(parents.first().copied().filter(|_| parents.len() > 1))
    }
    /// The file the newest version has the layer `id` in.
    pub fn layer_file(&self, id: &str) -> Result<Option<String>> {
        let (Some(repo), Some(head)) = (self.repo()?, self.head()?) else {
            return Ok(None);
        };
        let name = format!("/layers/{}.json", encode_name(&id.into()));
        Ok(repo.entries(head)?.into_iter().map(|(path, _)| path).find(|path| path.ends_with(&name)))
    }
    /// Who changed each file last in the versions `to` has and `known`
    /// hasn't, by its path: whoever made the change, not who pulled it, and
    /// for what their agent did the person it did it for.
    pub fn authors(&self, known: Option<ObjectId>, to: ObjectId) -> Result<BTreeMap<String, String>> {
        let repo = self.existing()?;
        let mut out = BTreeMap::new();
        for id in repo.since_in_order(Some(to), known)? {
            let files = |id| Ok::<BTreeMap<_, _>, crate::Error>(repo.entries(id)?.into_iter().collect());
            let is = files(id)?;
            let before = repo.parents(id)?.into_iter().map(files).collect::<Result<Vec<_>>>()?;
            let author = person(&repo.version(id)?.author).to_owned();
            let paths = is.keys().chain(before.iter().flat_map(|was| was.keys())).collect::<BTreeSet<_>>();
            // What one side of a merge had already is that side's.
            let new = |path: &&String| before.iter().all(|was| was.get(*path) != is.get(*path));
            out.extend(paths.into_iter().filter(new).map(|path| (path.clone(), author.clone())));
        }
        Ok(out)
    }
    /// When everybody who made one of those versions made their last, in Unix
    /// seconds, by name.
    pub fn last_by(&self, known: Option<ObjectId>, to: ObjectId) -> Result<BTreeMap<String, i64>> {
        let repo = self.existing()?;
        let mut out = BTreeMap::new();
        for id in repo.since_in_order(Some(to), known)? {
            let version = repo.version(id)?;
            // Bringing others' work in is no news of one's own.
            if repo.parents(id)?.len() < 2 {
                let at = out.entry(person(&version.author).to_owned()).or_insert(version.time);
                *at = version.time.max(*at);
            }
        }
        Ok(out)
    }
    /// The newest `limit` versions that changed the file at `path`, everyone's:
    /// a pull names whoever made the change, not who pulled it.
    pub fn touched(&self, path: &str, limit: usize) -> Result<Vec<Touched>> {
        let Some(repo) = self.repo()? else {
            return Ok(vec![]);
        };
        let mut heap = BinaryHeap::new();
        let mut seen = BTreeSet::<ObjectId>::new();
        // What came before it was shared goes on from the first shared one.
        let mut earlier = None;
        if let Some(head) = self.head()? {
            earlier = self.before_share(&repo, head)?;
            seen.insert(head);
            heap.push((repo.version(head)?.time, head));
        }
        let mut out = vec![];
        for _ in 0..FAR {
            let Some((_, id)) = heap.pop().filter(|_| out.len() < limit) else {
                break;
            };
            let after = repo.file(id, path)?;
            let mut parents = repo.parents(id)?;
            if parents.is_empty() {
                parents.extend(earlier.take().filter(|earlier| *earlier != id));
            }
            let mut before = None;
            let mut same = None;
            for (n, parent) in parents.iter().enumerate() {
                let file = repo.file(*parent, path)?;
                if file == after {
                    same = Some(*parent);
                    break;
                }
                if n == 0 {
                    before = file;
                }
            }
            match same {
                // It came from there; the other sides only had it older.
                Some(parent) => parents = vec![parent],
                None if after == before => {}
                None => out.push(Touched { version: repo.version(id)?, before, after }),
            }
            for parent in parents {
                if seen.insert(parent) {
                    heap.push((repo.version(parent)?.time, parent));
                }
            }
        }
        Ok(out)
    }
}
