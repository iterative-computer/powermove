//! The fonts a project carries: the `fonts` member of the file's envelope,
//! and one media record per font file (`font/<sha256>`). Versions of the app
//! that know neither keep both as they are.
//!
//! The kernel reads no font. The application attaches a host that says which
//! ones a project uses; without one a save keeps what the file has.
use crate::project_io::{MediaEntry, MediaSource, MediaTable, SavePlan};
use pm_model::Document;
use pm_model::json::{Map, Value};
pub use pm_text::font::Axis;
pub use pm_text::project_fonts::{FontNotice, FontReport, Problem};
use std::collections::BTreeMap;
use std::{fmt, sync::Arc};

/// The envelope member.
pub const MEMBER: &str = "fonts";
const RECORD: &str = "font/";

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
}

pub trait ProjectFonts: Send + Sync {
    /// `doc_id` is open, and draws with what it carries from now on. `file`
    /// reads one of the font files its project file holds, by its SHA-256.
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

    /// This plan with the fonts its document uses now, when they are not the
    /// ones it has.
    pub(crate) fn with_fonts(&self) -> Option<SavePlan> {
        let of = self.options.fonts.as_ref()?;
        let fonts = (of.host.0).carried(of.doc_id, &self.document, self.history.has_steps())?;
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
        if plan.unchanged.take().is_some() {
            // Frozen as it is in memory: nothing was going to be written.
            plan.document = crate::model::without_derived_key_ids(&plan.document);
        }
        set_member(&mut plan.extra, fonts.member);
        plan.media.retain(|m| {
            let id = m.id.as_str().filter(|id| is_font_record(id));
            id.is_none_or(|id| fonts.files.contains_key(&id[RECORD.len()..]))
        });
        for (sha256, bytes) in fonts.files {
            let id = format!("{RECORD}{sha256}");
            if !plan.media.iter().any(|m| m.id.as_str() == Some(&id)) {
                plan.media.push(MediaEntry {
                    id: id.as_str().into(),
                    media_type: "font/sfnt".into(),
                    revision: sha256.as_str().into(),
                    source: MediaSource::Memory(bytes),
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
