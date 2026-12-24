//! The fonts a project's versions are set in: `fonts.lock` in every version,
//! and the font files it names in the project's `fonts/` folder. Every
//! version is kept, so every one of these files is.
use crate::media::{bring, cut_out, is_hash, keep_in};
use crate::{ObjectId, ProjectHistory, Result, storage};
use pm_kernel::project_fonts::{MAX_FONT_BYTES, RECORD, RestoredFonts};
use pm_model::container::MediaRecord;
use pm_model::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// The shared file.
pub(crate) const LOCK: &str = "fonts.lock";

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
        Some(profile.join("font-cache").join(sha256))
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
        files_of: &crate::Files,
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

/// The `fonts.lock` of a project file: what the save that wrote it `found`,
/// what the file carries, or, where neither says, what `head` says of the
/// fonts no project file carries. Its font files are kept first.
pub(crate) fn of_file(
    history: &ProjectHistory,
    head: Option<ObjectId>,
    found: Option<&Value>,
    carried: Option<&Value>,
    file: &fs::File,
    records: &[&MediaRecord],
) -> Result<Option<Vec<u8>>> {
    let before = match head {
        Some(head) => history.file(head, LOCK)?,
        None => None,
    };
    let named = before.is_some();
    let lock = match (found.or(carried), before) {
        (Some(lock), _) => lock.clone(),
        (None, Some(before)) => {
            let before = json::parse_bytes(&before).map_err(|_| storage(LOCK))?;
            only_fonts(&before, |face| face.get("sha256").is_none())
        }
        (None, None) => return Ok(None),
    };
    history.fonts().keep_all(&lock, file, records);
    Ok(as_file(&lock, named))
}
/// `lock` as a version holds it. A project without a font has no such file,
/// unless the version before it `had` one.
pub(crate) fn as_file(lock: &Value, had: bool) -> Option<Vec<u8>> {
    let lock = only_fonts(lock, |_| true);
    (had || faces(&lock).next().is_some())
        .then(|| (json::to_canonical_string(&lock) + "\n").into_bytes())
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
