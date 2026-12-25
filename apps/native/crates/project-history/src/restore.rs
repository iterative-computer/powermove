//! "Restore This Version": an earlier version comes back as an edit of the
//! open project, one undo step, and becomes a version of its own at the next
//! save. What the project is on this Mac stays: its id, the comments people
//! made since, notes and paths. What can't come back exactly is named first.
use crate::keeper::linked;
use crate::{loads::LOADS, pull::CROSSED, undone::{MERGED_IN, PULLED, RESTORED}};
use crate::{Files, ObjectId, ProjectHistory, Result, storage};
use pm_kernel::Call;
use pm_kernel::media_archive::sampled_fingerprint;
use pm_kernel::project_files::RESTORE;
use pm_kernel::project_fonts::RestoredFonts;
use pm_kernel::project_io::{MediaSource, MediaTable};
use pm_model::shared_tree::{self, Media};
use pm_model::{Map, Value};
use std::{collections::{BTreeMap, BTreeSet}, ffi::CStr, path::Path};

/// An earlier version, ready to bring back.
#[derive(Clone, Debug)]
pub struct Restore {
    /// The whole project as it will be.
    pub project: Value,
    /// The fonts it was set in; `None` for a version that doesn't say, which
    /// takes the project's as they are.
    pub fonts: Option<RestoredFonts>,
    /// The undo step's name, and what its version will say.
    pub label: String,
    /// What won't be as it was then, to show before anything happens.
    pub inexact: Vec<Inexact>,
}
/// Something a restore can't bring back as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inexact {
    /// The version uses a file that isn't there any more.
    MediaMissing { name: String },
    /// The file is there and was changed since.
    MediaChanged { name: String },
    /// A font the version is set in isn't on this Mac any more, so its text
    /// is drawn with another.
    FontMissing { family: String },
}
impl std::fmt::Display for Inexact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MediaMissing { name } => write!(f, "“{name}” can’t be found."),
            Self::MediaChanged { name } => write!(f, "“{name}” was changed since then."),
            Self::FontMissing { family } => write!(f, "The font “{family}” can’t be found."),
        }
    }
}
impl Restore {
    /// The edit itself, refused if the project changed since it was read.
    pub fn call(self, expected_revision: u64, expected_document: u64) -> Call {
        Call::Restore {
            project: self.project,
            label: self.label,
            fonts: self.fonts,
            expected_revision,
            expected_document,
        }
    }
}

/// A version as a whole project, with nothing said on it.
#[derive(Clone, Debug)]
pub struct Whole {
    pub project: Value,
    /// As [`Restore::fonts`].
    pub fonts: Option<RestoredFonts>,
    /// The families whose files aren't on this Mac.
    pub gone: BTreeSet<String>,
}

impl ProjectHistory {
    /// The project `files` are, with what stays on this Mac (`local`,
    /// [`Self::with_local`]), without the comments.
    pub fn whole(&self, files: &Files, local: &Value) -> Result<Whole> {
        let mut files = files.clone();
        files.retain(|path, _| !path.starts_with("comments/"));
        let project = shared_tree::join(&files, local).map_err(storage)?;
        let (fonts, gone) = self.fonts_of(&files)?.unzip();
        Ok(Whole { project, fonts, gone: gone.unwrap_or_default() })
    }
    /// Prepares bringing `commit` back into the project as it is `now`, open
    /// from `file` with the bytes in `media`. Changes nothing. Reads parts of
    /// linked files, so not on the main thread.
    pub fn restore(
        &self,
        commit: ObjectId,
        now: &Value,
        file: &Path,
        media: &MediaTable,
    ) -> Result<Restore> {
        let files = self.files(commit)?;
        let current = shared_tree::split(now).map_err(storage)?;
        let Whole { mut project, fonts, gone } = self.whole(&files, &self.with_local(&current.local)?)?;
        let members = project.as_object_mut().expect("a joined project");
        for kept in ["id", "comments", PULLED, MERGED_IN, CROSSED, LOADS] {
            match now.get(kept) {
                Some(value) => members.insert(kept, value.clone()),
                None => members.remove(kept),
            };
        }
        match self.restoring(commit)? {
            Some(restored) => members.insert(RESTORED, restored),
            None => members.remove(RESTORED),
        };
        let known = shared_tree::media(&files).map_err(storage)?;
        let mut inexact = inexact(&project, now, &known, file, media);
        inexact.extend(gone.into_iter().map(|family| Inexact::FontMissing { family }));
        Ok(Restore {
            project,
            fonts,
            label: format!("{RESTORE}{}", when(self.version(commit)?.time)),
            inexact,
        })
    }
}

/// The media of `project` whose bytes aren't at hand as they were.
fn inexact(
    project: &Value,
    now: &Value,
    known: &BTreeMap<String, Media>,
    file: &Path,
    media: &MediaTable,
) -> Vec<Inexact> {
    let assets = |of: &Value| of.get("assets").and_then(Value::as_object).cloned();
    let (then, now) = (assets(project).unwrap_or_default(), assets(now));
    let used = |of: &Map, id| of.get_key(id).map(shared_tree::descriptor);
    let mut out = vec![];
    for (id, asset) in then.iter() {
        // The same file as now is as it is now.
        if used(&then, id) == now.as_ref().and_then(|now| used(now, id)) {
            continue;
        }
        let Some(key) = id.as_str() else { continue };
        let version = asset.get("originalVersion").and_then(Value::as_str);
        let sha256 = match known.get(key) {
            Some(Media::Bytes { sha256, .. }) => Some(sha256.as_str()),
            _ => None,
        };
        let held = version
            .and_then(|v| media.get(v))
            .or_else(|| media.get(key))
            .is_some_and(|entry| match &entry.source {
                MediaSource::Embedded { sha256: has, .. }
                | MediaSource::File { sha256: has, .. } => {
                    sha256.is_none() || has.is_none() || has.as_deref() == sha256
                }
                MediaSource::Memory(_) => true,
            });
        if held || !has_media(asset) {
            continue;
        }
        let name = asset.get("name").and_then(Value::as_str);
        let name = name.unwrap_or("Untitled").to_owned();
        match linked(asset, file) {
            None => out.push(Inexact::MediaMissing { name }),
            Some(path) if !unchanged(asset, &path) => out.push(Inexact::MediaChanged { name }),
            Some(_) => {}
        }
    }
    out
}
/// Whether an asset is made of a file at all.
fn has_media(asset: &Value) -> bool {
    [
        "sourcePath",
        "path",
        "originalVersion",
        "fingerprint",
        "size",
        "storageKey",
    ]
    .iter()
    .any(|key| asset.get(key).is_some())
}
/// Whether the file an asset links to is still the one it was made from, by
/// its size and samples of it.
fn unchanged(asset: &Value, path: &Path) -> bool {
    let Ok(size) = std::fs::metadata(path).map(|m| m.len()) else {
        return false;
    };
    match asset.get("fingerprint").and_then(Value::as_str) {
        Some(was) if was.starts_with("v2:") => {
            sampled_fingerprint(path, size).is_ok_and(|is| is == was)
        }
        _ => {
            let was = asset.get("size").and_then(Value::as_f64);
            was.is_none_or(|was| was == size as f64)
        }
    }
}

/// "3 December 2026, 14:02", on this Mac's clock.
fn when(time: i64) -> String {
    let mut text = [0u8; 64];
    // SAFETY: a zeroed `tm` is a valid value for localtime_r to fill, and
    // strftime writes at most the buffer's length, ending with a NUL.
    unsafe {
        let mut at: libc::tm = std::mem::zeroed();
        libc::localtime_r(&time, &mut at);
        libc::strftime(
            text.as_mut_ptr().cast(),
            text.len(),
            c"%e %B %Y, %H:%M".as_ptr(),
            &at,
        );
    }
    let text = CStr::from_bytes_until_nul(&text).unwrap_or_default();
    text.to_string_lossy().trim().to_owned()
}
