//! What a client was sent is a version too: the edit as it was when Send was
//! pressed, saved or not. A name of its own holds it, so it is there after the
//! shared history was started again.
use crate::{Author, Files, ObjectId, ProjectHistory, Result, SAVED, past::{Past, listed}, plain};

pub(crate) const SENT: &str = "refs/local/sent/";

impl ProjectHistory {
    /// Keeps `files`, the edit as it is open, as what the video `video` was
    /// made from: the newest version where that holds the same, or else one
    /// beside it. The newest stays what the project's file is. The same again
    /// for the same video.
    pub fn keep_sent(&self, video: &str, files: Files, author: &Author) -> Result<ObjectId> {
        let _held = self.lock()?;
        let repo = self.existing()?;
        let name = format!("{SENT}{video}");
        if let Some(kept) = repo.named(&name)? {
            return Ok(kept);
        }
        let head = repo.named(&self.main()?)?;
        let tree = repo.store(&plain(files))?;
        let beside = repo.names_under(SENT)?.into_iter().map(|(_, id)| id);
        let mut same = None;
        for id in head.into_iter().chain(beside) {
            let version = repo.version(id)?;
            if version.tree == tree && (Some(id) == head || version.parent == head) {
                same = Some(id);
                break;
            }
        }
        let kept = match same {
            Some(same) => same,
            None => {
                let without = head.map(|head| Past::of(&repo)?.without(head)).transpose()?.unwrap_or_default();
                let commit = repo.commit(tree, head.as_slice(), author, SAVED, &[], &listed(&without))?;
                repo.flush(tree, head, commit)?;
                commit
            }
        };
        repo.point(&name, kept, None)?;
        Ok(kept)
    }
}
