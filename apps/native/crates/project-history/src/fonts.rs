//! The fonts a project's versions are set in: `fonts.lock` in every version,
//! and the font files it names in the project's `fonts/` folder. Every
//! version is kept, so every one of these files is.
use crate::media::{bring, cut_out, hashes, is_hash, keep_in};
use crate::{FOLDER, Files, ProjectHistory, Result, all, keeper::put_lock, storage};
use pm_kernel::project_fonts::{MAX_FONT_BYTES, RECORD, RestoredFonts};
use pm_model::container::MediaRecord;
use pm_model::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// The shared file.
pub(crate) const LOCK: &str = "fonts.lock";

/// The font files the profile has for every project, each named by its hash.
const PROFILES: &str = "font-cache";
/// What those nothing on this Mac names may come to.
pub(crate) const LIMIT: u64 = 1_000_000_000;
/// One used this lately stays: what named it may not be written yet.
const LATELY: Duration = Duration::from_secs(24 * 60 * 60);

/// A project's `fonts/` folder.
pub struct KeptFonts<'a>(pub(crate) &'a ProjectHistory);

impl KeptFonts<'_> {
    fn dir(&self) -> PathBuf {
        self.0.dir().join("fonts")
    }
    /// The font file whose SHA-256 is `sha256`: the one kept here, or the one
    /// the profile has for every project.
    pub fn path(&self, sha256: &str) -> Option<PathBuf> {
        if !is_hash(sha256) {
            return None;
        }
        let kept = self.dir().join(sha256);
        let shared = self.of_profile(sha256);
        [Some(kept), shared].into_iter().flatten().find(|p| p.is_file())
    }
    fn of_profile(&self, sha256: &str) -> Option<PathBuf> {
        let profile = self.0.dir().ancestors().nth(2)?;
        Some(profile.join(PROFILES).join(sha256))
    }
    /// Keeps the bytes of `source`, which must hash to `sha256`: a file of a
    /// version made elsewhere, before that version is named.
    pub fn keep(&self, sha256: &str, source: &Path) -> Result<()> {
        if !is_hash(sha256) {
            return Err(storage("not a hash"));
        }
        keep_in(&self.dir(), sha256, |to| bring(source, to)).map(drop)
    }
    /// Keeps every file `lock` names, from the profile's or from the project
    /// file `file` that holds them as `records`. One that is nowhere is
    /// logged: the version names it all the same, and restoring it says so.
    fn keep_all(&self, lock: &Value, file: &fs::File, records: &[&MediaRecord]) {
        for sha256 in files(lock).into_keys() {
            if self.dir().join(sha256).is_file() {
                continue;
            }
            let shared = self.of_profile(sha256).filter(|p| p.is_file());
            if shared.is_some_and(|path| self.keep(sha256, &path).is_ok()) {
                continue;
            }
            let id = format!("{RECORD}{sha256}");
            let record = records.iter().find(|r| r.id.as_str() == Some(&id));
            let kept = match record.filter(|r| is_hash(sha256) && r.length <= MAX_FONT_BYTES as u64)
            {
                Some(r) => keep_in(&self.dir(), sha256, |to| {
                    cut_out(file, r.offset, r.length, to)
                })
                .map(drop),
                None => Err(storage("it isn’t on this Mac")),
            };
            if kept.is_err() {
                eprintln!("[project history] the font {sha256} could not be kept");
            }
        }
    }
}

impl ProjectHistory {
    /// The font files its versions name.
    pub fn fonts(&self) -> KeptFonts<'_> {
        KeptFonts(self)
    }
    /// The fonts of a version, and the families whose files are gone. `None`
    /// for one that says nothing of fonts.
    pub(crate) fn fonts_of(
        &self,
        files_of: &Files,
    ) -> Result<Option<(RestoredFonts, BTreeSet<String>)>> {
        let Some(bytes) = files_of.get(LOCK) else {
            return Ok(None);
        };
        let lock = json::parse_bytes(bytes).map_err(|_| storage(LOCK))?;
        let (mut found, mut gone) = (BTreeMap::new(), BTreeSet::new());
        for (sha256, family) in files(&lock) {
            match self.fonts().path(sha256) {
                Some(path) => {
                    found.insert(sha256.to_owned(), path);
                }
                None => {
                    gone.insert(family.to_owned());
                }
            }
        }
        Ok(Some((RestoredFonts { lock, files: found }, gone)))
    }
}

/// Takes files from the profile's fonts, those used longest ago first, until
/// the ones nothing on this Mac names come to no more than `limit`. A
/// version of any project, a pull that isn't finished, the work a crash left
/// and an export that waits each keep the files they name; when one of them
/// can't be read, every file stays.
pub(crate) fn tidy(profile: &Path, limit: u64, now: SystemTime) -> Result<()> {
    let mut files = vec![];
    for entry in here(fs::read_dir(profile.join(PROFILES)))?.into_iter().flatten() {
        let (entry, name) = entry.map(|e| (e.path(), e.file_name()))?;
        let name = name.to_string_lossy().into_owned();
        let Some(used) = used(&entry)?.filter(|(_, used)| {
            now.duration_since(*used).is_ok_and(|since| since > LATELY)
        }) else {
            continue;
        };
        if is_hash(&name) {
            files.push((used, name, entry));
        } else if name.starts_with('.') {
            // A copy that was never finished.
            fs::remove_file(entry)?;
        }
    }
    let size = |files: &[((u64, SystemTime), String, PathBuf)]| -> u64 {
        files.iter().map(|((size, _), ..)| size).sum()
    };
    if size(&files) <= limit {
        return Ok(());
    }
    let named = named(profile)?;
    files.retain(|(_, name, _)| !named.contains(name));
    files.sort_by_key(|((_, used), ..)| *used);
    let mut left = size(&files);
    for (was, _, path) in files {
        if left <= limit {
            break;
        }
        // Used meanwhile, it stays.
        if used(&path)? == Some(was) {
            fs::remove_file(path)?;
        }
        left -= was.0;
    }
    Ok(())
}
/// The size of the file at `path` and when it was last used.
fn used(path: &Path) -> Result<Option<(u64, SystemTime)>> {
    let Some(meta) = here(fs::symlink_metadata(path))?.filter(|meta| meta.is_file()) else {
        return Ok(None);
    };
    Ok(Some((meta.len(), meta.modified()?)))
}
/// `None` where there is nothing.
fn here<T>(found: std::io::Result<T>) -> Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
/// The files anything on this Mac names, of all projects.
fn named(profile: &Path) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    here(fs::read_dir(profile.join(FOLDER)))?;
    for history in all(profile) {
        let Some(repo) = history.repo()? else {
            continue;
        };
        let pull = history.pull()?.map(|pull| [Some(pull.to), pull.cloud].into_iter().flatten().collect());
        for version in repo.versions(pull.unwrap_or_default())? {
            if let Some(lock) = repo.file(version, LOCK)? {
                hashes(&lock, &mut out);
            }
        }
    }
    for folder in ["journals", "render-jobs"] {
        written(&profile.join(folder), &mut out)?;
    }
    Ok(out)
}
/// Everything the files in `folder` say that could be a hash.
fn written(folder: &Path, out: &mut BTreeSet<String>) -> Result<()> {
    for entry in here(fs::read_dir(folder))?.into_iter().flatten() {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            written(&entry.path(), out)?;
        } else if let Some(text) = here(fs::read(entry.path()))? {
            let hex = |b: &u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
            let words = text.split(|b| !hex(b)).filter(|word| word.len() == 64);
            out.extend(words.map(|word| String::from_utf8_lossy(word).into_owned()));
        }
    }
    Ok(())
}

/// Puts the `fonts.lock` of a project file in `locks`, which holds the one
/// before it: what the save that wrote it `found`, what the file carries, or,
/// where neither says, what was said before of the fonts no project file
/// carries. Its font files are kept first.
pub(crate) fn of_file(
    history: &ProjectHistory,
    locks: &mut Files,
    found: Option<&Value>,
    carried: Option<&Value>,
    file: &fs::File,
    records: &[&MediaRecord],
) -> Result<()> {
    let lock = match (found.or(carried), locks.get(LOCK)) {
        (Some(lock), _) => shared(lock),
        (None, Some(before)) => {
            let before = json::parse_bytes(before).map_err(|_| storage(LOCK))?;
            only_fonts(&before, |face| face.get("sha256").is_none())
        }
        (None, None) => return Ok(()),
    };
    history.fonts().keep_all(&lock, file, records);
    put_lock(locks, LOCK, &lock);
    Ok(())
}
/// `lock` as a version holds it.
pub(crate) fn shared(lock: &Value) -> Value {
    only_fonts(lock, |_| true)
}
/// The faces of `lock` that `keep` keeps, and nothing beside them: what undo
/// steps need belongs to this Mac.
fn only_fonts(lock: &Value, keep: impl Fn(&Value) -> bool) -> Value {
    let mut fonts = Map::new();
    for (family, styles) in faces(lock) {
        let mut kept = Map::new();
        for (style, face) in styles.iter().filter(|(_, face)| keep(face)) {
            kept.insert(style.clone(), face.clone());
        }
        if kept.iter().next().is_some() {
            fonts.insert(family.clone(), Value::Object(kept));
        }
    }
    let mut out = Map::new();
    out.insert("fonts", Value::Object(fonts));
    Value::Object(out)
}
fn faces(lock: &Value) -> impl Iterator<Item = (&pm_model::JsString, &Map)> {
    let families = lock.get("fonts").and_then(Value::as_object);
    let families = families.into_iter().flat_map(|f| f.iter());
    families.filter_map(|(family, styles)| Some((family, styles.as_object()?)))
}
/// The font files `lock` names, each with a family it draws.
fn files(lock: &Value) -> BTreeMap<&str, &str> {
    let mut out = BTreeMap::new();
    for (family, styles) in faces(lock) {
        for (_, face) in styles.iter() {
            if let Some(sha256) = face.get("sha256").and_then(Value::as_str) {
                out.insert(sha256, family.as_str().unwrap_or("Untitled"));
            }
        }
    }
    out
}
