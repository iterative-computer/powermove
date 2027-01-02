//! Taking what a workspace's line brought in ([`History::incoming`]) into an
//! extension's folder, by the writer everything else uses ([`ext_write`]): a
//! crash leaves the folder as it was or as it should be, and its history
//! joins the two only when the folder has them.
use crate::ext_write::{self, After, Commit, Finished, Version, Who};
use pm_ext_history::{Author, Choices, Clash, History, Lock, ObjectId, STORE_MARKER};
use pm_runtime_v8::{Error, Result};
use std::{fs, path::Path};

/// What a pull says when the folder changed under it: nothing was written.
pub const SAVED_MEANWHILE: &str = "The extension was saved while it was being updated. Try again.";

/// The line to take in, and where to.
pub struct Pull<'a> {
    pub root: &'a Path,
    pub id: &'a str,
    /// The folder's history.
    pub key: &'a str,
    pub workspace: &'a str,
    /// The files the line's replace whole ([`History::incoming_over`]).
    pub undone: Option<ObjectId>,
    /// The person's answers to an earlier pull's clashes.
    pub choices: &'a Choices,
    /// Who made what it brings, as the workspace says, and what the version
    /// it makes here is called: the line's own commits name nobody.
    pub by: &'a Author,
    pub message: &'a str,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Pulled {
    /// The folder already has all of it.
    Nothing,
    /// These have to be settled first; nothing changed.
    Clashed(Vec<Clash>),
    Taken(Finished),
}

/// Records the folder's own edits, then gives it what the fetched line has
/// that it doesn't. A folder that isn't here (new, or removed before) gets
/// the line's newest files.
pub fn pull(history: &History, held: &Lock, pull: &Pull<'_>) -> Result<Pulled> {
    let said = |e: pm_ext_history::Error| Error::Host(e.0);
    let Pull { root, id, key, .. } = *pull;
    let target = root.join(id);
    let present = fs::symlink_metadata(&target).is_ok();
    let (from, theirs, tree) = if present {
        history
            .record(key, &target, &Author::person(None), pm_ext_history::EDITED)
            .map_err(said)?;
        let incoming = history
            .incoming_over(held, key, pull.workspace, pull.undone, pull.choices)
            .map_err(said)?;
        let Some(incoming) = incoming else {
            return Ok(Pulled::Nothing);
        };
        let Some(tree) = incoming.merge.tree else {
            return Ok(Pulled::Clashed(incoming.merge.clashes));
        };
        (incoming.ours, incoming.theirs, tree)
    } else {
        let Some(theirs) = history.line(key, pull.workspace).map_err(said)? else {
            return Ok(Pulled::Nothing);
        };
        let tree = history.version(key, theirs).map_err(said)?.tree;
        let from = history.head(key).map_err(said)?.map(|v| v.id);
        (from, theirs, tree)
    };
    let parents: Vec<_> = from.into_iter().chain([theirs]).collect();
    let version = history
        .commit_aside(key, &target, tree, &parents, pull.by, pull.message)
        .map_err(said)?;
    let put = Put { root, id, key, from, version, tree, parents: &parents, message: pull.message };
    put.write(history, held).map(Pulled::Taken)
}

/// A version that takes the place of a folder's files.
pub struct Put<'a> {
    /// The folder its folder is in.
    pub root: &'a Path,
    pub id: &'a str,
    pub key: &'a str,
    /// The newest version, which must hold the folder's files as they are.
    pub from: Option<ObjectId>,
    /// The next one, with its files and what it was made from.
    pub version: ObjectId,
    pub tree: ObjectId,
    pub parents: &'a [ObjectId],
    pub message: &'a str,
}
impl Put<'_> {
    /// What the versions don't keep stays in the folder.
    pub fn write(&self, history: &History, held: &Lock) -> Result<ext_write::Finished> {
        let said = |e: pm_ext_history::Error| Error::Host(e.0);
        let Put { root, id, key, from, tree, .. } = *self;
        let target = root.join(id);
        let present = fs::symlink_metadata(&target).is_ok();
        let recorded = match from {
            Some(from) if present => Some(history.version(key, from).map_err(said)?.tree),
            _ => None,
        };
        let fill = |staging: &Path| -> std::io::Result<()> {
            let other = |e: pm_ext_history::Error| std::io::Error::other(e.0);
            history.write_tree(key, tree, staging).map_err(other)?;
            if present {
                pm_ext_history::carry_untracked(&target, staging).map_err(other)?;
                let marker = target.join(STORE_MARKER);
                if marker.is_file() {
                    fs::copy(marker, staging.join(STORE_MARKER))?;
                }
            }
            Ok(())
        };
        let after = After {
            key: key.to_owned(),
            version: Some(Version::Release {
                commit: self.version,
                tree,
                parents: self.parents.to_vec(),
                from,
                who: Who::Person,
                message: self.message.to_owned(),
            }),
            ..After::default()
        };
        ext_write::stage(history, held, root, id, Commit::Swap, Some(&fill), Some(after))
            .map_err(ext_write::unchanged)?
            .complete(held, |replaced| {
                // The folder replaced must be the one just recorded.
                let now = replaced
                    .and_then(|folder| pm_ext_history::read_folder(folder).ok())
                    .and_then(|files| history.store(key, &target, &files).ok());
                if now != recorded {
                    return Err(Error::Host(SAVED_MEANWHILE.into()));
                }
                Ok(())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext_write::{KILLED, crash};
    use pm_ext_history::{Choice, LineChange};
    use std::{collections::HashSet, path::PathBuf};

    const KEY: &str = "local~tool";
    const WS: &str = "team";

    /// A Mac with a shared tool it edited, and a line someone else moved on.
    struct Mac {
        _dir: tempfile::TempDir,
        history: History,
        root: PathBuf,
        theirs: ObjectId,
    }
    impl Mac {
        fn new(clash: bool) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let teammate = History::new(&dir.path().join("teammate"));
            let folder = dir.path().join("teammate/extensions/tool");
            fs::create_dir_all(&folder).unwrap();
            let push = |files: &[(&str, &str)]| {
                for (path, text) in files {
                    fs::write(folder.join(path), text).unwrap();
                }
                let you = Author::person(None);
                teammate.record(KEY, &folder, &you, "Edited").unwrap();
                let change = LineChange {
                    tree: teammate.head(KEY).unwrap().unwrap().tree,
                    merged: None,
                };
                let held = teammate.lock().unwrap();
                let made = teammate
                    .line_commits(&held, KEY, WS, &folder, &[change])
                    .unwrap();
                teammate.line_accepted(&held, KEY, WS, made[0]).unwrap();
                let ids = teammate.objects_of(KEY, &made).unwrap();
                (made[0], teammate.frames(KEY, &ids).unwrap())
            };
            let mac = |theirs| Self {
                history: History::new(&dir.path().join("mac")),
                root: dir.path().join("mac/extensions"),
                theirs,
                _dir: dir,
            };
            let first = push(&[("index.tsx", "1\n2\n3\n4\n5\n"), ("a.md", "a\n")]);
            let next = push(&[("index.tsx", "one\n2\n3\n4\n5\n"), ("a.md", "b\n")]);
            let mac = mac(next.0);
            mac.fetch(&first);
            assert_eq!(mac.pull().unwrap(), Pulled::Taken(Finished::Recorded));
            fs::create_dir_all(mac.folder().join("node_modules/x")).unwrap();
            fs::write(mac.folder().join("node_modules/x/i.js"), "x").unwrap();
            fs::write(mac.folder().join(STORE_MARKER), r#"{"repoId":"r"}"#).unwrap();
            let mine = if clash { "uno" } else { "1" };
            mac.write("index.tsx", &format!("{mine}\n2\n3\n4\nfive\n"));
            mac.fetch(&next);
            mac
        }
        fn folder(&self) -> PathBuf {
            self.root.join("tool")
        }
        fn write(&self, path: &str, text: &str) {
            fs::write(self.folder().join(path), text).unwrap();
        }
        fn text(&self, path: &str) -> String {
            fs::read_to_string(self.folder().join(path)).unwrap()
        }
        fn fetch(&self, (head, frames): &(ObjectId, Vec<u8>)) {
            let held = self.history.lock().unwrap();
            let none = HashSet::new();
            let moved = self
                .history
                .import_line(&held, KEY, WS, frames, *head, &none);
            assert!(moved.unwrap());
        }
        fn pull(&self) -> Result<Pulled> {
            self.pull_with(&Choices::new())
        }
        fn pull_with(&self, choices: &Choices) -> Result<Pulled> {
            let held = ext_write::hold(&self.history).unwrap();
            let request = Pull {
                root: &self.root,
                id: "tool",
                key: KEY,
                workspace: WS,
                undone: None,
                choices,
                by: &Author::person(Some("Ada")),
                message: "Pulled",
            };
            pull(&self.history, &held, &request)
        }
        /// The merged folder, its own leftovers in it, joined to the line.
        fn has_both(&self) {
            assert_eq!(self.text("index.tsx"), "one\n2\n3\n4\nfive\n");
            assert_eq!(self.text("a.md"), "b\n");
            assert_eq!(self.text("node_modules/x/i.js"), "x");
            assert!(self.folder().join(STORE_MARKER).is_file());
            let head = self.history.head(KEY).unwrap().unwrap();
            assert_eq!(
                (head.message.as_str(), head.author.as_str()),
                ("Pulled", "Ada")
            );
            assert!(self.history.contains(KEY, head.id, self.theirs).unwrap());
            let files = pm_ext_history::read_folder(&self.folder()).unwrap();
            assert_eq!(files, self.history.files(KEY, head.tree).unwrap());
            assert_eq!(self.pull().unwrap(), Pulled::Nothing);
        }
        fn journals(&self) -> usize {
            fs::read_dir(self.history.root().join(".journal")).map_or(0, |d| d.count())
        }
    }

    #[test]
    fn a_pull_gives_the_folder_both_sides() {
        let mac = Mac::new(false);
        assert_eq!(mac.pull().unwrap(), Pulled::Taken(Finished::Recorded));
        mac.has_both();
    }

    #[test]
    fn a_pull_cut_off_at_any_step_is_whole_and_ends_the_same() {
        for step in ["exchanged", "swap 1", "swapped", "committed", "history"] {
            let mac = Mac::new(false);
            crash::at(Some(step));
            let cut = mac.pull();
            crash::at(None);
            match step {
                "history" => {
                    assert_eq!(cut.unwrap(), Pulled::Taken(Finished::HistoryPending));
                }
                _ => assert!(matches!(cut, Err(Error::Host(m)) if m == KILLED), "{step}"),
            }
            // The next launch, before anything reads the folder.
            drop(ext_write::hold(&mac.history).unwrap());
            assert_eq!(mac.journals(), 0, "{step}");
            let index = mac.text("index.tsx");
            let before = ("1\n2\n3\n4\nfive\n", "a\n");
            let after = ("one\n2\n3\n4\nfive\n", "b\n");
            let now = (index.as_str(), &*mac.text("a.md"));
            assert!(now == before || now == after, "{step}: {now:?}");
            if now == before {
                assert!(matches!(mac.pull().unwrap(), Pulled::Taken(_)), "{step}");
            }
            mac.has_both();
        }
    }

    #[test]
    fn a_clash_changes_nothing_until_it_is_settled() {
        let mac = Mac::new(true);
        let Pulled::Clashed(clashes) = mac.pull().unwrap() else {
            panic!("the first line clashes");
        };
        assert_eq!(clashes.len(), 1);
        assert_eq!(mac.text("index.tsx"), "uno\n2\n3\n4\nfive\n");
        assert_eq!(mac.text("a.md"), "a\n");
        let settled = Choice::File(Some(pm_ext_history::File {
            data: b"one\n2\n3\n4\nfive\n".to_vec(),
            executable: false,
        }));
        let choices = Choices::from([(clashes[0].id.clone(), settled)]);
        let pulled = mac.pull_with(&choices).unwrap();
        assert_eq!(pulled, Pulled::Taken(Finished::Recorded));
        mac.has_both();
    }

    #[test]
    fn a_removed_folder_comes_back_as_the_line_has_it() {
        let mac = Mac::new(false);
        mac.pull().unwrap();
        fs::remove_dir_all(mac.folder()).unwrap();
        let you = Author::person(None);
        mac.history
            .record_removed(KEY, &mac.folder(), &you, "Deleted", false)
            .unwrap();
        assert_eq!(mac.pull().unwrap(), Pulled::Taken(Finished::Recorded));
        assert_eq!(mac.text("index.tsx"), "one\n2\n3\n4\n5\n");
        let head = mac.history.head(KEY).unwrap().unwrap();
        let line = mac.history.version(KEY, mac.theirs).unwrap();
        assert_eq!(head.tree, line.tree);
        assert_eq!(mac.pull().unwrap(), Pulled::Nothing);
    }
}
