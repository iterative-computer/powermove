//! A change to one extension folder that finishes even across a quit: the
//! target version is stored and journaled before any file moves, and the next
//! holder of the profile lock finishes it.
use crate::{Author, Error, Files, History, ObjectId, Result, apply, read_folder};
use serde_json::{Value, json};
use std::{fs, path::Path};

const PREFIX: &str = ".updating-";

impl History {
    /// Makes `folder` hold exactly `to` (recorded files only) and records it
    /// as `author`'s version. Call with the profile lock held.
    pub fn update(
        &self,
        key: &str,
        folder: &Path,
        to: &Files,
        author: &Author,
        message: &str,
    ) -> Result<()> {
        let tree = self.store(key, folder, to)?;
        let journal = self.root().join(format!("{PREFIX}{key}.json"));
        let temp = journal.with_extension("writing");
        fs::write(
            &temp,
            json!({"key":key,"folder":folder,"tree":tree.to_string(),
                "name":author.name,"email":author.email,"message":message})
            .to_string(),
        )?;
        fs::File::open(&temp)?.sync_all()?;
        fs::rename(&temp, &journal)?;
        self.finish(&journal)
    }
    /// Finishes every update a quit interrupted. Call with the lock held.
    pub fn finish_updates(&self) -> Result<()> {
        let mut journals: Vec<_> = fs::read_dir(self.root())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name().is_some_and(|n| {
                    let n = n.to_string_lossy();
                    n.starts_with(PREFIX) && n.ends_with(".json")
                })
            })
            .collect();
        journals.sort();
        for journal in journals {
            self.finish(&journal)?;
        }
        Ok(())
    }
    fn finish(&self, journal: &Path) -> Result<()> {
        let bad = || Error("An unfinished extension update could not be read.".into());
        let v: Value = serde_json::from_slice(&fs::read(journal)?).map_err(|_| bad())?;
        let (Some(key), Some(folder), Some(tree), Some(message)) = (
            v["key"].as_str(),
            v["folder"].as_str(),
            v["tree"]
                .as_str()
                .and_then(|t| ObjectId::from_hex(t.as_bytes()).ok()),
            v["message"].as_str(),
        ) else {
            return Err(bad());
        };
        let author = Author {
            name: v["name"].as_str().unwrap_or("Powermove").into(),
            email: v["email"].as_str().unwrap_or("app@local.powermove").into(),
        };
        let folder = Path::new(folder);
        let to: Files = self.files(key, tree)?;
        apply(folder, &read_folder(folder)?, &to)?;
        self.commit(key, folder, tree, &author, message, false)?;
        fs::remove_file(journal)?;
        Ok(())
    }
}
