//! What the project said in each version of the pulls and merges it held and of
//! the version it was brought back to ([`PULLED`], [`MERGED_IN`],
//! [`RESTORED`]), and which list of extensions it loaded ([`LOADS`]). What is
//! shared doesn't have it, and it stays on this Mac: a line of `said.jsonl` for
//! each version made since there was something to say, the last one counting. A
//! branch opens with what its newest version said, and one made from an old
//! version starts with what that did.
use crate::{
    BranchId, ObjectId, ProjectHistory, Result,
    loads::LOADS,
    past::Past,
    pull::id,
    storage,
    undone::{MERGED_IN, PULLED, RESTORED},
};
use pm_ext_history::repo::Repo;
use pm_model::Value;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fs, io::{Read, Seek, SeekFrom, Write}};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Said {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pulled: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restored: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loads: Option<String>,
    /// The last pull there had been, undone or not...
    #[serde(with = "id::option", skip_serializing_if = "Option::is_none")]
    pub last: Option<ObjectId>,
    /// ...among those of this branch.
    #[serde(skip_serializing_if = "BranchId::is_main")]
    pub branch: BranchId,
}
#[derive(Serialize, Deserialize)]
struct Line {
    #[serde(with = "id")]
    version: ObjectId,
    #[serde(flatten)]
    said: Said,
}
impl Said {
    fn nothing(&self) -> bool {
        [&self.pulled, &self.merged, &self.restored, &self.loads].iter().all(|said| said.is_none()) && self.last.is_none()
    }
    pub fn of(&self, member: &str) -> Option<&String> {
        match member {
            PULLED => self.pulled.as_ref(),
            MERGED_IN => self.merged.as_ref(),
            RESTORED => self.restored.as_ref(),
            _ => self.loads.as_ref(),
        }
    }
}

impl ProjectHistory {
    /// What `project`, this branch's, says now.
    pub(crate) fn says(&self, project: &Value) -> Result<Said> {
        let of = |member: &str| project.get(member).and_then(Value::as_str).map(str::to_owned);
        Ok(Said {
            pulled: of(PULLED),
            merged: of(MERGED_IN),
            restored: of(RESTORED),
            loads: of(LOADS),
            last: self.pulls()?.last().map(|pull| pull.to),
            branch: self.branch()?,
        })
    }
    /// Notes what `version` said, before anything names it.
    pub(crate) fn note_said(&self, version: ObjectId, said: &Said) -> Result<()> {
        let path = self.dir().join("said.jsonl");
        if said.nothing() && !path.exists() {
            return Ok(());
        }
        let line = serde_json::to_string(&Line { version, said: said.clone() }).map_err(storage)?;
        let mut file = fs::OpenOptions::new().read(true).append(true).create(true).open(&path)?;
        // One that was cut short ends here.
        let mut last = [b'\n'];
        if file.seek(SeekFrom::End(0))? > 0 {
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
        }
        let start = if last == [b'\n'] { "" } else { "\n" };
        file.write_all(format!("{start}{line}\n").as_bytes())?;
        file.sync_all()?;
        fs::File::open(self.dir())?.sync_all()?;
        Ok(())
    }
    /// What `version` said: as noted, or for one that was never open here as
    /// the one it was made from.
    pub(crate) fn said_in(&self, repo: &Repo, version: ObjectId) -> Result<Said> {
        let lines = match fs::read(self.dir().join("said.jsonl")) {
            Ok(lines) => lines,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Said::default()),
            Err(e) => return Err(e.into()),
        };
        let lines = lines.split(|byte| *byte == b'\n').filter_map(|line| serde_json::from_slice::<Line>(line).ok());
        let mut said: HashMap<_, _> = lines.map(|line| (line.version, line.said)).collect();
        let (past, mut next) = (Past::of(repo)?, Some(version));
        while let Some(id) = next {
            if let Some(said) = said.remove(&id) {
                return Ok(said);
            }
            next = past.before(id)?.first().copied();
        }
        Ok(Said::default())
    }
}
