//! The fonts a project's versions are set in: `fonts.lock` in every version,
//! and the font files it names in the project's `fonts/` folder. Every
//! version is kept, so every one of these files is.
use pm_environment::here;
use crate::media::{bring, cut_out, hashes, is_hash, keep_in};
use crate::{
    At, FOLDER, Files, ProjectHistory, Result, SAVED_OUTSIDE, Unasked, all, keeper::put_lock,
    storage,
};
use pm_kernel::project_fonts::{MAX_FONT_BYTES, RECORD, RestoredFonts};
use pm_model::container::MediaRecord;
use pm_model::{Map, Value, json};
use pm_text::project_fonts::{FileFace, FontsLock, LockedFace};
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
                None => Err(storage(here!("it isn’t on this Mac"))),
            };
            if kept.is_err() {
                eprintln!("[project history] the font {sha256} could not be kept");
            }
        }
    }
}

/// What others wrote of a project: the version the cloud has, and what came
/// in a file from elsewhere.
struct Others {
    fonts: Vec<FontsLock>,
    text: Vec<String>,
}
impl Others {
    fn of(history: &ProjectHistory, made_here: bool) -> Result<Self> {
        let log = history.log(usize::MAX)?;
        let mut versions: BTreeSet<_> = history.cloud_head()?.into_iter().collect();
        versions.extend(log.iter().filter(|v| v.message.trim() == SAVED_OUTSIDE).map(|v| v.id));
        versions.extend(log.last().filter(|_| !made_here).map(|v| v.id));
        let mut out = Self { fonts: vec![], text: vec![] };
        for files in versions.into_iter().map(|id| history.files(id)) {
            for (name, bytes) in files? {
                if name == LOCK {
                    let lock = serde_json::from_slice(&bytes).unwrap_or_default();
                    out.fonts.push(FontsLock::from_value(&lock).0);
                } else {
                    out.text.push(String::from_utf8_lossy(&bytes).to_lowercase());
                }
            }
        }
        Ok(out)
    }
    fn carry(&self, sha256: &str) -> bool {
        self.fonts.iter().any(|lock| lock.hashes().contains(sha256))
    }
    /// Whether they say `family` anywhere, as a word of its own.
    fn say(&self, family: &str) -> bool {
        let written = json::to_canonical_string(&Value::from(family)).to_lowercase();
        let family = written.trim_matches('"');
        let apart = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        self.text.iter().any(|text| {
            text.match_indices(family).any(|(at, _)| {
                apart(text[..at].chars().next_back())
                    && apart(text[at + family.len()..].chars().next())
            })
        })
    }
    /// Whether none of them asked for what `face` draws, and a text did.
    fn left_to_us(&self, face: &FileFace) -> bool {
        let drawn = &face.descriptors;
        let mut names = drawn.asked.iter().map(|asked| &asked.family).chain(&drawn.variable).peekable();
        !drawn.by_extension && names.peek().is_some() && names.all(|name| !self.say(name))
    }
}

impl ProjectHistory {
    /// The font files `lock` names that this Mac gave only because someone
    /// else, or an extension, asked for a font by its name; each with a
    /// family. One this person set text in is theirs to share from then on,
    /// and one that came with the project is the project's.
    fn others_fonts(&self, lock: &FontsLock) -> Result<BTreeMap<String, String>> {
        let brought = self.brought();
        let mut new: BTreeMap<&str, Vec<(&str, &FileFace)>> = BTreeMap::new();
        for (family, _, face) in lock.files() {
            if !brought.files.contains(&face.sha256) {
                new.entry(&face.sha256).or_default().push((family, face));
            }
        }
        let (mut theirs, mut ours) = (BTreeMap::new(), BTreeSet::new());
        if new.is_empty() {
            return Ok(theirs);
        }
        let others = Others::of(self, brought.made_here == Some(true))?;
        for (sha256, faces) in new {
            let left = brought.left.contains(sha256);
            if !left && (others.carry(sha256) || faces.iter().any(|(_, face)| others.left_to_us(face))) {
                ours.insert(sha256.to_owned());
            } else {
                theirs.insert(sha256.to_owned(), faces[0].0.to_owned());
            }
        }
        if !ours.is_empty() {
            self.bring(|brought| brought.files.extend(ours))?;
        }
        Ok(theirs)
    }
    /// `lock` as a version others get names it: without the fonts of this
    /// Mac's that nobody here chose to share. They see those missing.
    pub fn fonts_to_share(&self, mut lock: FontsLock) -> Result<FontsLock> {
        let theirs = self.others_fonts(&lock)?;
        lock.fonts.retain(|_, styles| {
            styles.retain(|_, face| !matches!(face, LockedFace::File(f) if theirs.contains_key(&f.sha256)));
            !styles.is_empty()
        });
        Ok(lock)
    }
    /// Those left out that nobody was asked about yet.
    pub fn unasked_fonts(&self, lock: &FontsLock) -> Result<Vec<Unasked>> {
        let left = self.brought().left;
        let theirs = self.others_fonts(lock)?.into_iter().filter(|(sha256, _)| !left.contains(sha256));
        Ok(theirs
            .map(|(sha256, name)| {
                let path = self.fonts().path(&sha256).unwrap_or_default();
                let size = path.metadata().map_or(0, |meta| meta.len());
                Unasked { name, path, size, at: At::Font(sha256) }
            })
            .collect())
    }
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
        let pull = history.pull()?.map(|pull| pull.cloud.into_iter().chain([pull.to]).collect());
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
        (Some(lock), _) => shared(history, lock)?,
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
pub(crate) fn shared(history: &ProjectHistory, lock: &Value) -> Result<Value> {
    let theirs = match history.sidecar()?.cloud_project {
        Some(_) => {
            let lock = serde_json::from_str(&json::to_canonical_string(lock)).map_err(storage)?;
            history.others_fonts(&FontsLock::from_value(&lock).0)?
        }
        None => BTreeMap::new(),
    };
    Ok(only_fonts(lock, |face| {
        let sha256 = face.get("sha256").and_then(Value::as_str);
        !sha256.is_some_and(|sha256| theirs.contains_key(sha256))
    }))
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
