//! The fonts a project carries: the `fonts` member of the file's envelope,
//! and one media record per font file (`font/<sha256>`). Versions of the app
//! that know neither keep both as they are.
//!
//! The kernel reads no font. The application attaches a host that says which
//! ones a project uses; without one a save keeps what the file has.
use crate::history::History;
use crate::project_io::save::HistoryToWrite;
use crate::project_io::{MediaEntry, MediaSource, MediaTable, SavePlan};
use pm_model::Document;
use pm_model::json::{Map, Value};
pub use pm_text::font::Axis;
pub use pm_text::project_fonts::{FontNotice, FontReport, MAX_FONT_BYTES, Problem};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::{fmt, sync::Arc};

/// The envelope member.
pub const MEMBER: &str = "fonts";
/// How the record of a font file is named, before its SHA-256.
pub const RECORD: &str = "font/";

pub fn is_font_record(id: &str) -> bool {
    id.starts_with(RECORD)
}

/// What a project carries, as its file holds it.
#[derive(Clone, Default)]
pub struct CarriedFonts {
    /// The envelope member; `None` when the project carries no font.
    pub member: Option<Value>,
    /// Each font file by its SHA-256.
    pub files: BTreeMap<String, Arc<[u8]>>,
    /// Every font the project is set in, Apple's too, which no file carries:
    /// what its history keeps.
    pub lock: Option<Value>,
}

/// The fonts of an earlier version, coming back with it.
#[derive(Clone, Debug)]
pub struct RestoredFonts {
    /// The lock the version was saved with.
    pub lock: Value,
    /// Where each of its font files is, by SHA-256.
    pub files: BTreeMap<String, PathBuf>,
}

/// The fonts on either side of an undo step that changed them, as the
/// member holds them.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FontStep {
    pub(crate) before: Option<Value>,
    pub(crate) after: Option<Value>,
}
impl FontStep {
    /// As the undo history and the journal write it.
    pub(crate) fn to_value(&self) -> Value {
        let mut out = Map::new();
        for (side, fonts) in [("before", &self.before), ("after", &self.after)] {
            if let Some(fonts) = fonts {
                out.insert(side, fonts.clone());
            }
        }
        Value::Object(out)
    }
    pub(crate) fn from_value(value: &Value) -> Self {
        Self {
            before: value.get("before").cloned(),
            after: value.get("after").cloned(),
        }
    }
    /// The steps of `run`, oldest first, as one.
    pub(crate) fn joined<'a>(run: impl Iterator<Item = &'a Arc<Self>>) -> Option<Arc<Self>> {
        run.cloned().reduce(|first, last| {
            Arc::new(Self {
                before: first.before.clone(),
                after: last.after.clone(),
            })
        })
    }
}

/// The font files a member names.
fn hashes(member: &Value, out: &mut BTreeSet<String>) {
    match member {
        Value::Object(members) => {
            for (key, value) in members.iter() {
                match value.as_str() {
                    Some(hash) if key.as_str() == Some("sha256") => {
                        out.insert(hash.to_owned());
                    }
                    _ => hashes(value, out),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|v| hashes(v, out)),
        _ => {}
    }
}

pub trait ProjectFonts: Send + Sync {
    /// `doc_id` is open, or a step changed its fonts: it draws with what
    /// `member` says from now on. `file` reads one of the font files it
    /// names, by its SHA-256.
    fn opened(
        &self,
        doc_id: u64,
        member: Option<&Value>,
        file: &dyn Fn(&str) -> Option<Vec<u8>>,
    );
    /// The fonts `document` uses, for the save that writes it; `None` when
    /// they could not be asked for (the file keeps what it has). `undo`: the
    /// project has steps to go back to, and what they were set in stays.
    /// Blocks on the font registry.
    fn carried(&self, doc_id: u64, document: &Arc<Document>, undo: bool) -> Option<CarriedFonts>;
    /// What an open project draws with, as a member holds it.
    fn now(&self, doc_id: u64) -> Option<Value>;
    /// A font file the application still has.
    fn file(&self, sha256: &str) -> Option<Vec<u8>>;
    fn closed(&self, doc_id: u64);
    /// Looks at what `document`, an open project, is set in: the fonts
    /// missing or different here, and what is drawn. Blocks on the registry.
    fn look(&self, doc_id: u64, document: &Document) -> Result<FontReport, String>;
    /// What the last look or save found.
    fn report(&self, doc_id: u64) -> FontReport;
    /// The families whose files an open project carries.
    fn families(&self, doc_id: u64) -> Vec<String>;
    /// The person takes `family` as this Mac has it.
    fn accept(&self, doc_id: u64, family: &str);
    /// What a family the project carries offers for variation: `None` for
    /// one it does not carry, and none for a static one.
    fn axes(&self, doc_id: u64, family: &str) -> Option<Vec<Axis>>;
}

#[derive(Clone)]
pub struct SharedProjectFonts(pub Arc<dyn ProjectFonts>);
impl fmt::Debug for SharedProjectFonts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SharedProjectFonts")
    }
}

/// The fonts of one open project, for a save of it or of a copy.
#[derive(Clone, Debug)]
pub struct FontsOf {
    pub host: SharedProjectFonts,
    pub doc_id: u64,
}

/// Reads a font file a project file holds.
pub(crate) fn read(media: &MediaTable, sha256: &str) -> Option<Vec<u8>> {
    let entry = media.get(&format!("{RECORD}{sha256}"))?;
    if entry.length() > pm_text::project_fonts::MAX_FONT_BYTES as u64 {
        return None;
    }
    entry.read().ok()
}

/// Reads a font file kept on this Mac.
pub(crate) fn read_file(path: &std::path::Path) -> Option<Vec<u8>> {
    let size = std::fs::metadata(path).ok()?.len();
    if size > pm_text::project_fonts::MAX_FONT_BYTES as u64 {
        return None;
    }
    std::fs::read(path).ok()
}

/// Puts `written`'s fonts in place of the ones `extra` and `media` had.
pub(crate) fn adopt(extra: &mut Map, media: &mut MediaTable, written: &Written) {
    set_member(extra, written.member.clone());
    let gone: Vec<String> = (media.iter())
        .filter_map(|m| m.id.as_str().filter(|id| is_font_record(id)))
        .map(str::to_owned)
        .collect();
    for id in gone {
        media.remove(&id);
    }
    for record in &written.records {
        media.insert(record.clone());
    }
}

/// The member a recovered project opens with, `extra` being its file's and
/// `saved` the undo history there: a step that changed the fonts since that
/// save is ahead of it.
pub(crate) fn recover_member(extra: &mut Map, saved: &History, recovered: &History) {
    if saved.font_steps() != recovered.font_steps()
        && let Some(now) = recovered.fonts_now()
    {
        set_member(extra, now.clone());
    }
}

pub(crate) fn set_member(extra: &mut Map, member: Option<Value>) {
    match member {
        Some(member) => {
            extra.insert(MEMBER, member);
        }
        None => {
            extra.remove(MEMBER);
        }
    }
}

/// The fonts a finished save left in the file.
#[derive(Clone, Debug, Default)]
pub(crate) struct Written {
    pub(crate) member: Option<Value>,
    pub(crate) records: Vec<MediaEntry>,
}

impl SavePlan {
    /// The file this writes carries the fonts of the open project `doc_id`.
    pub fn carry_fonts(&mut self, host: Option<SharedProjectFonts>, doc_id: u64) {
        self.options.fonts = host.map(|host| FontsOf { host, doc_id });
    }

    /// The fonts its document uses now, with the files any step of its undo
    /// history goes back or forward to. Blocks on the font registry.
    pub(crate) fn fonts_now(&self) -> Option<CarriedFonts> {
        let of = self.options.fonts.as_ref()?;
        let host = &of.host.0;
        let mut fonts = host.carried(of.doc_id, &self.document, self.history.has_steps())?;
        let mut stepped = BTreeSet::new();
        if let HistoryToWrite::Session(history) = &self.history {
            for step in history.records().iter().filter_map(|r| r.fonts.as_ref()) {
                for side in [&step.before, &step.after].into_iter().flatten() {
                    hashes(side, &mut stepped);
                }
            }
        }
        for sha256 in stepped {
            if !fonts.files.contains_key(&sha256) {
                let id = format!("{RECORD}{sha256}");
                let held = self.media.iter().find(|m| m.id.as_str() == Some(&id));
                let bytes = held.and_then(|m| m.read().ok());
                if let Some(bytes) = bytes.or_else(|| host.file(&sha256)) {
                    // Undo-only files can come from the original media
                    // table without going through the open project's set.
                    #[cfg(target_os = "linux")]
                    if pm_text::project_fonts::apple_file(&bytes) {
                        continue;
                    }
                    fonts.files.insert(sha256, bytes.into());
                }
            }
        }
        Some(fonts)
    }

    /// Something beside the document changed: it is written even where
    /// nothing else is new.
    pub(crate) fn write_anyway(&mut self) {
        if self.unchanged.take().is_some() {
            // Frozen as it is in memory: nothing was going to be written.
            self.document = crate::model::without_derived_key_ids(&self.document);
        }
    }

    /// This plan with `fonts`, when they are not the ones it has.
    pub(crate) fn with_fonts(&self, fonts: &CarriedFonts) -> Option<SavePlan> {
        let had: Vec<&str> = (self.media.iter())
            .filter_map(|m| m.id.as_str().filter(|id| is_font_record(id)))
            .collect();
        if self.extra.get(MEMBER) == fonts.member.as_ref()
            && had.len() == fonts.files.len()
            && (had.iter()).all(|id| fonts.files.contains_key(&id[RECORD.len()..]))
        {
            return None;
        }
        let mut plan = self.clone();
        plan.write_anyway();
        set_member(&mut plan.extra, fonts.member.clone());
        plan.media.retain(|m| {
            let id = m.id.as_str().filter(|id| is_font_record(id));
            id.is_none_or(|id| fonts.files.contains_key(&id[RECORD.len()..]))
        });
        for (sha256, bytes) in &fonts.files {
            let id = format!("{RECORD}{sha256}");
            if !plan.media.iter().any(|m| m.id.as_str() == Some(&id)) {
                plan.media.push(MediaEntry {
                    id: id.as_str().into(),
                    media_type: "font/sfnt".into(),
                    revision: sha256.as_str().into(),
                    source: MediaSource::Memory(bytes.clone()),
                });
            }
        }
        Some(plan)
    }

    /// What this plan leaves in the file, once its records are ranges of it.
    pub(crate) fn fonts_written(&self, media: &MediaTable) -> Written {
        Written {
            member: self.extra.get(MEMBER).cloned(),
            records: (media.iter())
                .filter(|m| m.id.as_str().is_some_and(is_font_record))
                .cloned()
                .collect(),
        }
    }
}
