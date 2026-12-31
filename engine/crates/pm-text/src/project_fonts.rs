//! The fonts a project carries.
//!
//! A project's lock ([`FontsLock`], `fonts.lock`) names every face its text
//! uses, by family and style: a font file by its SHA-256, the face in it and
//! the requests it answered, or one of Apple's own by version and
//! fingerprint. Font files travel with the project; Apple's never do.
//!
//! [`FontSet`] is a project's own files ready to draw with. The registry
//! draws a project with its set ([`crate::host::FontBroker::for_project`])
//! and answers a request the lock records with the face, synthesis and
//! variation it was answered with where the project was made, so the text is
//! the same with the font installed, not installed, or installed in another
//! version.
//!
//! The files come from other people. A file is used only when it has the
//! hash its lock names, is within [`MAX_FONT_BYTES`], and its face passes
//! the web font gate ([`crate::sanitize`]).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use read_fonts::{FontRef, TableProvider};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::font::{FaceInfo, FontBytes, Name, WGHT, names};

/// The largest font file a project carries: more than any single family's
/// collection (Noto Sans CJK's is about 120 MB).
pub const MAX_FONT_BYTES: usize = 128 << 20;
/// The most faces one project names.
pub const MAX_FACES: usize = 1024;
/// How many times its size a file's faces are checked for in all. The faces
/// of a collection share tables, and each is checked with all of its own:
/// Noto Sans CJK's come to about eight times the file.
const MAX_CHECKED: usize = 32;

/// The lock's file name in a shared project.
pub const LOCK_FILE: &str = "fonts.lock";

/// `fonts.lock`: every face a project's text uses, by family and style.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FontsLock {
    pub fonts: BTreeMap<String, BTreeMap<String, LockedFace>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LockedFace {
    /// One of Apple's own fonts, which every Mac has or gets from Apple.
    #[serde(rename_all = "camelCase")]
    System {
        system: SystemFont,
        /// The characters it draws for fonts that lack them, and the name
        /// macOS finds it by: which font macOS picks for a character depends
        /// on the languages a person reads.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        fallback: Vec<Fallback>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        postscript_name: String,
    },
    File(FileFace),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemFont {
    pub version: String,
    /// Two of one version can differ; see [`fingerprint`].
    pub fingerprint: String,
}

/// A face of a font file the project carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileFace {
    pub sha256: String,
    pub face_index: u32,
    pub descriptors: Descriptors,
}

/// What the face is and what it answered.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Descriptors {
    pub postscript_name: String,
    pub weight: f32,
    pub italic: bool,
    /// A variable font's coordinates for this style.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub variation: BTreeMap<String, f32>,
    /// The requests of the project's text it answers.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub asked: Vec<Asked>,
    /// The families it is the variable font of (text with axis values).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variable: Vec<String>,
    /// The characters it draws for fonts that lack them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fallback: Vec<Fallback>,
    /// Only an extension's own drawing asked for it: the project's text does
    /// not say when it is no longer used.
    #[serde(skip_serializing_if = "is_false")]
    pub by_extension: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asked {
    pub family: String,
    pub weight: f32,
    pub italic: bool,
    /// Drawn bolder or slanted because the face has no such style.
    #[serde(default, skip_serializing_if = "is_false")]
    pub synthetic_bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub synthetic_italic: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fallback {
    /// PostScript name of the font that lacks them.
    pub of: String,
    pub weight: f32,
    pub italic: bool,
    /// Sorted, each once.
    pub characters: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub synthetic_bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub synthetic_italic: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// A family and style, as a lock keys them.
pub type FaceKey = (String, String);

impl FontsLock {
    pub fn is_empty(&self) -> bool {
        self.fonts.is_empty()
    }

    /// Whether the project carries a font file.
    pub fn has_files(&self) -> bool {
        self.files().next().is_some()
    }

    pub fn faces(&self) -> impl Iterator<Item = (&str, &str, &LockedFace)> {
        self.fonts.iter().flat_map(|(family, styles)| {
            styles
                .iter()
                .map(move |(style, face)| (family.as_str(), style.as_str(), face))
        })
    }

    pub fn files(&self) -> impl Iterator<Item = (&str, &str, &FileFace)> {
        self.faces().filter_map(|(family, style, face)| match face {
            LockedFace::File(file) => Some((family, style, file)),
            LockedFace::System { .. } => None,
        })
    }

    /// The hashes of the files it names.
    pub fn hashes(&self) -> BTreeSet<&str> {
        self.files().map(|(_, _, f)| f.sha256.as_str()).collect()
    }

    pub fn get(&self, family: &str, style: &str) -> Option<&LockedFace> {
        self.fonts.get(family)?.get(style)
    }

    /// Adds a face beside another of the same names, if there is one: the
    /// style then ends in its hash.
    pub fn insert_beside(&mut self, family: &str, style: &str, file: FileFace) {
        let same = |face: &LockedFace| match face {
            LockedFace::File(f) => (&f.sha256, f.face_index) == (&file.sha256, file.face_index),
            LockedFace::System { .. } => false,
        };
        if self.get(family, style).is_some_and(|face| !same(face)) {
            let style = format!("{style} {}", &file.sha256[..8.min(file.sha256.len())]);
            self.insert(family, &style, LockedFace::File(file));
        } else {
            self.insert(family, style, LockedFace::File(file));
        }
    }

    pub fn insert(&mut self, family: &str, style: &str, face: LockedFace) {
        self.fonts
            .entry(family.to_owned())
            .or_default()
            .insert(style.to_owned(), face);
    }

    pub fn remove(&mut self, family: &str, style: &str) {
        if let Some(styles) = self.fonts.get_mut(family) {
            styles.remove(style);
            if styles.is_empty() {
                self.fonts.remove(family);
            }
        }
    }

    /// The lock in `value`. An entry that is not one (a damaged file, or a
    /// kind of a later version) is left out and named, never the whole lock.
    pub fn from_value(value: &serde_json::Value) -> (Self, Vec<FaceKey>) {
        let mut lock = FontsLock::default();
        let mut unread = Vec::new();
        for (family, styles) in value["fonts"].as_object().into_iter().flatten() {
            for (style, face) in styles.as_object().into_iter().flatten() {
                match LockedFace::deserialize(face) {
                    Ok(LockedFace::File(f)) if !is_sha256(&f.sha256) => {
                        unread.push((family.clone(), style.clone()));
                    }
                    Ok(face) => lock.insert(family, style, face),
                    Err(_) => unread.push((family.clone(), style.clone())),
                }
            }
        }
        (lock, unread)
    }

    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).expect("a lock is plain data")
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A lowercase SHA-256, so a hash in a lock is safe as a file name.
pub fn is_sha256(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A family and style two sides changed to different files.
#[derive(Clone, Debug, PartialEq)]
pub struct Clash {
    pub family: String,
    pub style: String,
    pub ours: LockedFace,
    pub theirs: LockedFace,
}

/// Joins two sides' locks. A face one side changed takes that side's; the
/// same file on both answers what either asked of it. Two different files
/// for one style are a clash for the person to settle, with ours in the
/// lock meanwhile. A face one side dropped and the other changed stays: the
/// next save drops what nothing uses.
pub fn merge(base: &FontsLock, ours: &FontsLock, theirs: &FontsLock) -> (FontsLock, Vec<Clash>) {
    let mut out = ours.clone();
    let mut clashes = Vec::new();
    let keys: BTreeSet<(&str, &str)> = base
        .faces()
        .chain(theirs.faces())
        .map(|(family, style, _)| (family, style))
        .collect();
    for (family, style) in keys {
        let (b, o, t) = (
            base.get(family, style),
            ours.get(family, style),
            theirs.get(family, style),
        );
        if t == b || t == o {
            continue;
        }
        if o == b {
            match t {
                Some(t) => out.insert(family, style, t.clone()),
                None => out.remove(family, style),
            }
            continue;
        }
        let (Some(o), Some(t)) = (o, t) else {
            if let Some(t) = t {
                out.insert(family, style, t.clone());
            }
            continue;
        };
        match (o, t) {
            (LockedFace::File(a), LockedFace::File(b))
                if a.sha256 == b.sha256
                    && a.face_index == b.face_index
                    && a.descriptors.variation == b.descriptors.variation =>
            {
                let mut joined = a.clone();
                joined.descriptors.join(&b.descriptors);
                out.insert(family, style, LockedFace::File(joined));
            }
            // Each side's own Mac, not a choice: the later version, so both
            // sides settle on the same.
            (
                LockedFace::System {
                    system: a,
                    fallback,
                    postscript_name,
                },
                LockedFace::System {
                    system: b,
                    fallback: more,
                    ..
                },
            ) => {
                let later = std::cmp::max_by(a, b, |a, b| {
                    (&a.version, &a.fingerprint).cmp(&(&b.version, &b.fingerprint))
                });
                let mut fallback = fallback.clone();
                for f in more {
                    add_fallback(&mut fallback, f.clone());
                }
                let joined = LockedFace::System {
                    system: later.clone(),
                    fallback,
                    postscript_name: postscript_name.clone(),
                };
                out.insert(family, style, joined);
            }
            _ => clashes.push(Clash {
                family: family.to_owned(),
                style: style.to_owned(),
                ours: o.clone(),
                theirs: t.clone(),
            }),
        }
    }
    (out, clashes)
}

impl Descriptors {
    /// What a face is, from its own tables: `(family, style, descriptors)`.
    pub fn of(info: &FaceInfo) -> Option<(String, String, Self)> {
        let font = FontRef::from_index(info.data.as_slice(), info.index).ok()?;
        let mut names = face_names(&font, |id| matches!(id, 1 | 2 | 16 | 17));
        let mut name = |id: u16| names.remove(&id);
        let family = name(16)
            .or_else(|| name(1))
            .unwrap_or_else(|| info.postscript_name.clone());
        let mut style = name(17)
            .or_else(|| name(2))
            .unwrap_or_else(|| "Regular".into());
        if !info.coords.is_empty() {
            style = instance_name(&font, &info.coords).unwrap_or_else(|| {
                let at: Vec<String> = info
                    .coords
                    .iter()
                    .map(|(tag, v)| format!("{} {v}", tag_name(*tag)))
                    .collect();
                at.join(", ")
            });
        }
        let os2 = font.os2().ok();
        let wght = info.coords.iter().find(|(tag, _)| *tag == WGHT);
        let weight = wght.map_or_else(
            || os2.as_ref().map_or(400.0, |t| f32::from(t.us_weight_class())),
            |(_, v)| *v,
        );
        let italic = os2
            .as_ref()
            .is_some_and(|t| t.fs_selection().bits() & (1 | 1 << 9) != 0)
            || font
                .head()
                .is_ok_and(|t| t.mac_style().bits() & (1 << 1) != 0);
        let descriptors = Descriptors {
            postscript_name: info.postscript_name.clone(),
            weight,
            italic,
            variation: info
                .coords
                .iter()
                .map(|(tag, v)| (tag_name(*tag), *v))
                .collect(),
            ..Default::default()
        };
        Some((family, style, descriptors))
    }

    pub fn coords(&self) -> Vec<(u32, f32)> {
        let mut coords: Vec<(u32, f32)> = self
            .variation
            .iter()
            .map(|(tag, v)| (crate::font::tag(tag), *v))
            .collect();
        coords.sort_by_key(|c| c.0);
        coords
    }

    pub fn ask(&mut self, asked: Asked) {
        let key = |a: &Asked| (a.family.clone(), a.weight.to_bits(), a.italic);
        if !self.asked.iter().any(|a| key(a) == key(&asked)) {
            self.asked.push(asked);
            self.asked.sort_by_key(key);
        }
    }

    pub fn vary(&mut self, family: &str) {
        if let Err(at) = self.variable.binary_search_by(|f| f.as_str().cmp(family)) {
            self.variable.insert(at, family.to_owned());
        }
    }

    pub fn fall_back(&mut self, fallback: Fallback) {
        add_fallback(&mut self.fallback, fallback);
    }

    fn join(&mut self, other: &Descriptors) {
        for asked in &other.asked {
            self.ask(asked.clone());
        }
        for family in &other.variable {
            self.vary(family);
        }
        for fallback in &other.fallback {
            self.fall_back(fallback.clone());
        }
    }
}

/// Adds characters a face draws for another, joining those it has.
pub fn add_fallback(list: &mut Vec<Fallback>, fallback: Fallback) {
    let key = |f: &Fallback| {
        (
            f.of.clone(),
            f.weight.to_bits(),
            f.italic,
            f.synthetic_bold,
            f.synthetic_italic,
        )
    };
    match list.iter_mut().find(|f| key(f) == key(&fallback)) {
        Some(f) => {
            let all: BTreeSet<char> = (f.characters.chars())
                .chain(fallback.characters.chars())
                .collect();
            f.characters = all.into_iter().collect();
        }
        None => {
            list.push(fallback);
            list.sort_by_key(key);
        }
    }
}

fn tag_name(tag: u32) -> String {
    read_fonts::types::Tag::from_u32(tag).to_string()
}

/// The names of the face under the ids `of` takes, in English where it has
/// them.
fn face_names(font: &FontRef<'_>, of: impl Fn(u16) -> bool) -> BTreeMap<u16, String> {
    let mut out: BTreeMap<u16, (bool, String)> = BTreeMap::new();
    for Name { id, english, text } in names(font, of) {
        let text = text.trim();
        if !text.is_empty() && out.get(&id).is_none_or(|(had, _)| english && !had) {
            out.insert(id, (english, text.to_owned()));
        }
    }
    out.into_iter().map(|(id, (_, text))| (id, text)).collect()
}

/// The named instance at `coords`, axes it leaves out being at their default.
fn instance_name(font: &FontRef<'_>, coords: &[(u32, f32)]) -> Option<String> {
    let fvar = font.fvar().ok()?;
    let axes = fvar.axes().ok()?;
    let at: Vec<f32> = axes
        .iter()
        .map(|axis| {
            let tag = u32::from_be_bytes(axis.axis_tag().to_be_bytes());
            coords
                .iter()
                .find(|c| c.0 == tag)
                .map_or(axis.default_value().to_f32(), |c| c.1)
        })
        .collect();
    let instances = fvar.instances().ok()?;
    let there: Vec<u16> = (instances.iter().filter_map(Result::ok))
        .filter(|i| {
            i.coordinates.len() == at.len()
                && i.coordinates
                    .iter()
                    .zip(&at)
                    .all(|(a, b)| (a.get().to_f32() - b).abs() < 0.01)
        })
        .map(|i| i.subfamily_name_id.to_u16())
        .collect();
    let ids: HashSet<u16> = there.iter().copied().collect();
    let mut names = face_names(font, |id| ids.contains(&id));
    there.iter().find_map(|id| names.remove(id))
}

/// Whether a face is one of Apple's own, by what the font says of itself:
/// Apple's vendor code, Apple as its maker or only copyright holder, or a
/// version only Apple's builds have (`21.0d3e1`: also on the fonts Apple
/// licenses for macOS). Files in the system's own folders are Apple's
/// wherever they came from; the registry knows those
/// ([`crate::host::FontOrigin`]).
///
/// A font wrongly taken for Apple's is reported missing on another Mac; the
/// other mistake would hand Apple's font out. So any one of them is enough.
pub fn is_apples(data: &[u8], index: u32) -> bool {
    let Ok(font) = FontRef::from_index(data, index) else {
        return false;
    };
    if font
        .os2()
        .is_ok_and(|t| t.ach_vend_id().to_be_bytes() == *b"APPL")
    {
        return true;
    }
    let of_its_maker = names(&font, |id| matches!(id, 0 | 5 | 8 | 11 | 14));
    of_its_maker.iter().any(|name| {
        let text = name.text.to_lowercase();
        match name.id {
            0 => only_apple_holds(&text),
            5 => apple_build(&text),
            8 => names_apple(&text),
            _ => text
                .split("//")
                .last()
                .and_then(|host| host.split('/').next())
                .is_some_and(|host| host == "apple.com" || host.ends_with(".apple.com")),
        }
    })
}

/// A project carries whole files. An Apple face anywhere in a collection
/// rules out the whole collection, even when the requested face is another.
#[cfg(target_os = "linux")]
pub(crate) fn apple_file(data: &[u8]) -> bool {
    let Ok(file) = read_fonts::FileRef::new(data) else { return false };
    file.fonts().enumerate().any(|(i, face)| {
        i >= MAX_FACES || face.is_err() || is_apples(data, i as u32)
    })
}

fn names_apple(text: &str) -> bool {
    text.trim() == "apple" || text.contains("apple inc") || text.contains("apple computer")
}

/// Every holder a copyright line names is Apple. Meslo's names Apple among
/// others: it is made from Apple's open Menlo, and anyone may pass it on.
fn only_apple_holds(text: &str) -> bool {
    let text = text.replace("(c)", "©").replace("copyright", "©");
    let mut holders = text
        .split('©')
        .filter(|part| part.chars().any(char::is_alphabetic))
        .peekable();
    holders.peek().is_some() && holders.all(names_apple)
}

/// `13.0d1e10`: a version, a `d`, `a`, `b` or `f` build and an `e` number.
fn apple_build(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .any(|word| {
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            let Some((version, build)) = word.split_once(['d', 'a', 'b', 'f']) else {
                return false;
            };
            let Some((build, e)) = build.split_once('e') else {
                return false;
            };
            version
                .split_once('.')
                .is_some_and(|(major, minor)| digits(major) && digits(minor))
                && digits(build)
                && digits(e)
        })
}

/// Tables no picture depends on: names, signatures, and hinting, which macOS
/// does not use. `head` counts by its units per em; the rest of it is dates.
const NOT_DRAWN: [&[u8; 4]; 15] = [
    b"name", b"meta", b"STAT", b"DSIG", b"post", b"head", b"gasp", b"hdmx", b"VDMX", b"LTSH",
    b"cvt ", b"cvar", b"fpgm", b"prep", b"FFTM",
];

/// An installed Apple font as a lock records it. The fingerprint is a hash
/// of the face's table directory, whose per-table checksums change with any
/// table: a font that draws differently is noticed without reading a file of
/// 100 MB, and one that only says another version is not.
pub fn system_font(data: &[u8], index: u32) -> Option<SystemFont> {
    let font = FontRef::from_index(data, index).ok()?;
    let mut tables: Vec<[u8; 12]> = font
        .table_directory()
        .table_records()
        .iter()
        .filter(|t| !NOT_DRAWN.contains(&&t.tag().to_be_bytes()))
        .map(|t| {
            let mut row = [0; 12];
            row[..4].copy_from_slice(&t.tag().to_be_bytes());
            row[4..8].copy_from_slice(&t.checksum().to_be_bytes());
            row[8..].copy_from_slice(&t.length().to_be_bytes());
            row
        })
        .collect();
    let mut em = [0; 12];
    em[..4].copy_from_slice(b"head");
    em[4..6].copy_from_slice(&font.head().ok()?.units_per_em().to_be_bytes());
    tables.push(em);
    tables.sort();
    let version = face_names(&font, |id| id == 5)
        .remove(&5)
        .map(|v| {
            let v = v.strip_prefix("Version ").unwrap_or(&v);
            v.split(';').next().unwrap_or(v).trim().to_owned()
        })
        .filter(|v| !v.is_empty())
        .or_else(|| Some(format!("{}", font.head().ok()?.font_revision())))?;
    Some(SystemFont {
        version,
        fingerprint: sha256_hex(tables.as_flattened())[..32].to_owned(),
    })
}

/// Why a font file a lock names is not used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    /// The project does not have the file.
    Absent,
    /// The bytes are not the ones the lock names.
    Changed,
    TooLarge,
    /// Not a font the gate accepts, or an entry that says nothing readable.
    Unreadable,
    TooMany,
}

/// The fonts of a project that are not the ones it was made with.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FontReport {
    pub fonts: Vec<FontNotice>,
}

/// One such font.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontNotice {
    pub family: String,
    pub style: String,
    pub problem: Problem,
    /// The layers set in it, by name.
    pub layers: Vec<String>,
    /// The font they are drawn with meanwhile.
    pub drawn: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Problem {
    /// Neither in the project nor on this Mac.
    Missing,
    /// The project names a file it does not have whole and readable.
    Refused(Refusal),
    /// One of Apple's fonts, in a version that draws differently here.
    Different,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub family: String,
    pub style: String,
    pub why: Refusal,
}

/// A face of a project's own fonts, ready to draw with.
pub struct SetFace {
    pub family: String,
    pub style: String,
    pub file: FileFace,
    pub data: FontBytes,
    /// `file.descriptors.fallback`'s characters.
    fallback: Vec<HashSet<char>>,
}

/// How a request the set answers is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetAnswer {
    /// Into [`FontSet::faces`].
    pub face: usize,
    pub synthetic_bold: bool,
    pub synthetic_italic: bool,
}

/// A project's own fonts. One is never changed: a project whose fonts change
/// gets another, and what was drawn with the old one is told apart by
/// [`Self::version`], which no other set in the process ever has.
pub struct FontSet {
    version: u64,
    digest: String,
    lock: FontsLock,
    faces: Vec<SetFace>,
    /// Apple's fonts the lock names for characters other fonts lack, by
    /// PostScript name.
    system: Vec<(String, Vec<(Fallback, HashSet<char>)>)>,
}

impl std::fmt::Debug for FontSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontSet")
            .field("version", &self.version)
            .field("faces", &self.faces.len())
            .finish()
    }
}

impl FontSet {
    /// The files `lock` names, from `bytes` by hash, each checked before it
    /// is ever drawn with. No set when the project carries none that can be
    /// used. Reads and hashes whole files: call it off the main thread.
    pub fn load(
        lock: &FontsLock,
        mut bytes: impl FnMut(&str) -> Option<FontBytes>,
    ) -> (Option<Self>, Vec<Refused>) {
        static VERSIONS: AtomicU64 = AtomicU64::new(1);
        let mut files: BTreeMap<String, Result<FontBytes, Refusal>> = BTreeMap::new();
        let mut faces: Vec<SetFace> = Vec::new();
        let mut refused = Vec::new();
        let mut read: BTreeMap<(&str, u32), Result<(), Refusal>> = BTreeMap::new();
        let mut checked_of: BTreeMap<&str, usize> = BTreeMap::new();
        let mut usable = lock.clone();
        for (family, style, file) in lock.files() {
            let checked = if faces.len() >= MAX_FACES {
                Err(Refusal::TooMany)
            } else {
                files
                    .entry(file.sha256.clone())
                    .or_insert_with(|| {
                        let data = bytes(&file.sha256).ok_or(Refusal::Absent)?;
                        if data.as_slice().len() > MAX_FONT_BYTES {
                            return Err(Refusal::TooLarge);
                        }
                        if sha256_hex(data.as_slice()) != file.sha256 {
                            return Err(Refusal::Changed);
                        }
                        #[cfg(target_os = "linux")]
                        if apple_file(data.as_slice()) {
                            return Err(Refusal::Unreadable);
                        }
                        Ok(data)
                    })
                    .clone()
                    .and_then(|data| {
                        let gate = || {
                            let bytes = data.as_slice();
                            let checked = checked_of.entry(&file.sha256).or_default();
                            if *checked > bytes.len() * MAX_CHECKED {
                                return Err(Refusal::TooMany);
                            }
                            let (size, good) = readable(bytes, file.face_index);
                            *checked += size;
                            good.then_some(()).ok_or(Refusal::Unreadable)
                        };
                        (*read.entry((&file.sha256, file.face_index)).or_insert_with(gate))
                            .map(|()| data)
                    })
            };
            match checked {
                Ok(data) => faces.push(SetFace {
                    family: family.to_owned(),
                    style: style.to_owned(),
                    fallback: file
                        .descriptors
                        .fallback
                        .iter()
                        .map(|f| f.characters.chars().collect())
                        .collect(),
                    file: file.clone(),
                    data,
                }),
                Err(why) => {
                    usable.remove(family, style);
                    refused.push(Refused {
                        family: family.to_owned(),
                        style: style.to_owned(),
                        why,
                    });
                }
            }
        }
        let system: Vec<_> = lock
            .faces()
            .filter_map(|(_, _, face)| match face {
                LockedFace::System {
                    fallback,
                    postscript_name,
                    ..
                } if !fallback.is_empty() => {
                    let with_chars =
                        |f: &Fallback| (f.clone(), f.characters.chars().collect::<HashSet<_>>());
                    let fallback: Vec<_> = fallback.iter().map(with_chars).collect();
                    Some((postscript_name.clone(), fallback))
                }
                _ => None,
            })
            .collect();
        if faces.is_empty() && system.is_empty() {
            return (None, refused);
        }
        let mut digest = Sha256::new();
        for (name, fallback) in &system {
            let fallback: Vec<_> = fallback.iter().map(|(f, _)| f).collect();
            digest.update(serde_json::to_vec(&(name, fallback)).expect("plain data"));
        }
        for f in &faces {
            let row = (&f.family, &f.style, &f.file);
            digest.update(serde_json::to_vec(&row).expect("plain data"));
        }
        let digest = digest.finalize()[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let set = FontSet {
            version: VERSIONS.fetch_add(1, Ordering::Relaxed),
            digest,
            lock: usable,
            faces,
            system,
        };
        (Some(set), refused)
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// The same for two sets that draw the same, in this process or another.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Names the font files alone, for pictures kept on disk: which requests
    /// each answered follows from the document they are of.
    pub fn identity(&self) -> String {
        let mut files: Vec<String> = (self.faces.iter())
            .map(|f| {
                let varied = &f.file.descriptors.variation;
                format!("{} {} {varied:?}\n", f.file.sha256, f.file.face_index)
            })
            .collect();
        files.sort();
        files.dedup();
        sha256_hex(files.concat().as_bytes())
    }

    /// The faces of the lock it was loaded from that it has.
    pub fn lock(&self) -> &FontsLock {
        &self.lock
    }

    pub fn faces(&self) -> &[SetFace] {
        &self.faces
    }

    /// The face the lock records for a request.
    pub fn asked(&self, family: &str, weight: f32, italic: bool) -> Option<SetAnswer> {
        self.faces.iter().enumerate().find_map(|(face, f)| {
            let a = f.file.descriptors.asked.iter().find(|a| {
                a.weight == weight && a.italic == italic && a.family.eq_ignore_ascii_case(family)
            })?;
            Some(SetAnswer {
                face,
                synthetic_bold: a.synthetic_bold,
                synthetic_italic: a.synthetic_italic,
            })
        })
    }

    /// The project's face nearest a style of `family` the lock does not
    /// record.
    pub fn nearest(&self, family: &str, weight: f32, italic: bool) -> Option<usize> {
        let of_family = self.faces.iter().enumerate().filter(|(_, f)| {
            let d = &f.file.descriptors;
            f.family.eq_ignore_ascii_case(family)
                || d.postscript_name.eq_ignore_ascii_case(family)
                || d.asked
                    .iter()
                    .any(|a| a.family.eq_ignore_ascii_case(family))
        });
        of_family
            .min_by(|(_, a), (_, b)| {
                let rank = |f: &SetFace| {
                    let d = &f.file.descriptors;
                    (d.italic != italic, (d.weight - weight).abs())
                };
                let (a, b) = (rank(a), rank(b));
                a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
            })
            .map(|(i, _)| i)
    }

    /// The face that draws `ch` for a font that lacks it.
    pub fn fallback(&self, of: &str, weight: f32, italic: bool, ch: char) -> Option<SetAnswer> {
        self.fallback_where(ch, |f| {
            f.of == of && f.weight == weight && f.italic == italic
        })
    }

    /// The name of Apple's font that drew `ch` for a font that lacks it.
    pub fn system_fallback(
        &self,
        of: &str,
        weight: f32,
        italic: bool,
        ch: char,
    ) -> Option<&str> {
        let drew = |(f, chars): &(Fallback, HashSet<char>)| {
            chars.contains(&ch) && f.of == of && f.weight == weight && f.italic == italic
        };
        self.system
            .iter()
            .find(|(_, fallback)| fallback.iter().any(drew))
            .map(|(name, _)| name.as_str())
    }

    /// The same, whatever the font: for a font the lock does not have it for.
    pub fn any_fallback(&self, ch: char) -> Option<SetAnswer> {
        self.fallback_where(ch, |_| true)
    }

    fn fallback_where(&self, ch: char, of: impl Fn(&Fallback) -> bool) -> Option<SetAnswer> {
        self.faces.iter().enumerate().find_map(|(face, f)| {
            let recorded = f.file.descriptors.fallback.iter().zip(&f.fallback);
            let (hit, _) = recorded
                .into_iter()
                .find(|(r, chars)| chars.contains(&ch) && of(r))?;
            Some(SetAnswer {
                face,
                synthetic_bold: hit.synthetic_bold,
                synthetic_italic: hit.synthetic_italic,
            })
        })
    }

    /// The variable font of `family`.
    pub fn variable(&self, family: &str) -> Option<usize> {
        let named = |f: &SetFace| f.file.descriptors.variable.iter().any(|v| v == family);
        self.faces.iter().position(named).or_else(|| {
            self.faces.iter().position(|f| {
                f.family.eq_ignore_ascii_case(family)
                    && !crate::font::axes(f.data.as_slice(), f.file.face_index).is_empty()
            })
        })
    }
}

/// The gate a project's font passes before anything draws with it: the web
/// font sanitizer, the platform's own reader, and the tables layout reads.
/// With it, how much there was to check.
fn readable(data: &[u8], index: u32) -> (usize, bool) {
    std::panic::catch_unwind(|| {
        let Some(clean) = crate::sanitize::sanitize(data, index) else {
            return (data.len(), false);
        };
        let _ = crate::font::FaceFacts::of(data, index);
        let _ = crate::font::axes(data, index);
        #[cfg(all(target_os = "macos", feature = "system"))]
        let good = crate::registry::accepts(&clean);
        #[cfg(not(all(target_os = "macos", feature = "system")))]
        let good = !clean.is_empty();
        (clean.len(), good)
    })
    .unwrap_or((data.len(), false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(hash: char, asked: &[f32]) -> LockedFace {
        let mut descriptors = Descriptors::default();
        for weight in asked {
            descriptors.ask(Asked {
                family: "Inter".into(),
                weight: *weight,
                italic: false,
                synthetic_bold: false,
                synthetic_italic: false,
            });
        }
        LockedFace::File(FileFace {
            sha256: hash.to_string().repeat(64),
            face_index: 0,
            descriptors,
        })
    }

    fn system(version: &str) -> LockedFace {
        LockedFace::System {
            system: SystemFont {
                version: version.into(),
                fingerprint: "f".into(),
            },
            fallback: Vec::new(),
            postscript_name: String::new(),
        }
    }

    fn lock(faces: &[(&str, LockedFace)]) -> FontsLock {
        let mut lock = FontsLock::default();
        for (style, face) in faces {
            lock.insert("Inter", style, face.clone());
        }
        lock
    }

    #[test]
    fn sides_join_and_only_two_files_for_one_style_clash() {
        let base = lock(&[("Regular", file('a', &[400.])), ("Thin", file('b', &[100.]))]);
        let ours = lock(&[("Regular", file('a', &[400., 450.])), ("Bold", file('c', &[700.]))]);
        let theirs = lock(&[
            ("Regular", file('a', &[400., 500.])),
            ("Thin", file('b', &[100.])),
            ("Black", file('d', &[900.])),
        ]);
        let joined = lock(&[
            ("Regular", file('a', &[400., 450., 500.])),
            ("Bold", file('c', &[700.])),
            ("Black", file('d', &[900.])),
        ]);
        assert_eq!(merge(&base, &ours, &theirs), (joined.clone(), vec![]));
        assert_eq!(merge(&base, &theirs, &ours), (joined, vec![]));

        // One side's new version of a font is taken; two versions are asked
        // about, with ours kept meanwhile.
        let v2 = lock(&[("Regular", file('e', &[400.]))]);
        let v3 = lock(&[("Regular", file('f', &[400.]))]);
        let base = lock(&[("Regular", file('a', &[400.]))]);
        assert_eq!(merge(&base, &base, &v2), (v2.clone(), vec![]));
        let (kept, clashes) = merge(&base, &v2, &v3);
        assert_eq!(kept, v2);
        assert_eq!(clashes.len(), 1);
        assert_eq!(clashes[0].theirs, file('f', &[400.]));

        // Two Macs' own versions of Apple's font settle on one, not a clash.
        let base = lock(&[("Regular", system("1"))]);
        let (a, b) = (lock(&[("Regular", system("2"))]), lock(&[("Regular", system("3"))]));
        assert_eq!(merge(&base, &a, &b), (b.clone(), vec![]));
        assert_eq!(merge(&base, &b, &a), (b, vec![]));
    }

    #[test]
    fn a_lock_is_the_shape_the_shared_project_names() {
        let mut faces = lock(&[("Regular", file('a', &[400.]))]);
        faces.insert("SF Pro Display", "Bold", system("21.0d3e1"));
        assert_eq!(
            faces.to_value(),
            serde_json::json!({ "fonts": {
                "Inter": { "Regular": {
                    "sha256": "a".repeat(64),
                    "faceIndex": 0,
                    "descriptors": {
                        "postscriptName": "", "weight": 0.0, "italic": false,
                        "asked": [{ "family": "Inter", "weight": 400.0, "italic": false }],
                    },
                } },
                "SF Pro Display": { "Bold": {
                    "system": { "version": "21.0d3e1", "fingerprint": "f" },
                } },
            } })
        );
        assert_eq!(FontsLock::from_value(&faces.to_value()), (faces, vec![]));
    }

    #[test]
    fn apples_own_words_are_known() {
        assert!(apple_build("21.0d3e1") && apple_build("version 13.0d1e10; 2019"));
        assert!(!apple_build("version 5.01.2x") && !apple_build("2.000;goog;noto-source:20181019:f8f3770"));
        assert!(!apple_build("version 1.0f") && !apple_build("3.019;git-0a5106e0b"));
        assert!(only_apple_holds("© 2015-2024 apple inc. all rights reserved."));
        assert!(only_apple_holds("copyright (c) 2016 apple computer, inc."));
        // Meslo's, made from the Menlo Apple gave away.
        assert!(!only_apple_holds(
            "copyright © 2009 apple inc. copyright © 2006 by tavmjong bah. copyright © 2003 by bitstream"
        ));
        assert!(!only_apple_holds("© 2020 pineapple type") && !only_apple_holds(""));
    }

    /// A font whose directories, one per face, name places in `body` as they
    /// are given: `(tag, offset, length)`.
    fn font(faces: &[&[(&[u8; 4], usize, usize)]], body: &[u8]) -> Vec<u8> {
        let header = if faces.len() > 1 { 12 + 4 * faces.len() } else { 0 };
        let directories: usize = faces.iter().map(|f| 12 + 16 * f.len()).sum();
        let mut out = Vec::new();
        if header > 0 {
            out.extend(b"ttcf\x00\x01\x00\x00");
            out.extend((faces.len() as u32).to_be_bytes());
            let mut at = header;
            for face in faces {
                out.extend((at as u32).to_be_bytes());
                at += 12 + 16 * face.len();
            }
        }
        for face in faces {
            out.extend([0, 1, 0, 0]);
            out.extend((face.len() as u16).to_be_bytes());
            out.extend([0; 6]);
            for (tag, offset, length) in *face {
                out.extend(*tag);
                out.extend([0; 4]);
                out.extend(((header + directories + offset) as u32).to_be_bytes());
                out.extend((*length as u32).to_be_bytes());
            }
        }
        out.extend(body);
        out
    }
    const HEAD: (&[u8; 4], usize, usize) = (b"head", 0, 54);

    fn info(data: Vec<u8>) -> FaceInfo {
        FaceInfo {
            data: FontBytes::new(data),
            index: 0,
            blob: String::new(),
            coords: Vec::new(),
            synthetic_bold: false,
            synthetic_italic: false,
            custom: false,
            web: None,
            synthesized_hyphens: [None; 2],
            postscript_name: "None".into(),
            typeface_key: String::new(),
            fallback_key: None,
            cut: None,
            facts: Default::default(),
        }
    }

    #[test]
    fn a_table_listed_again_is_taken_once() {
        let size = 1 << 20;
        let mut tables = vec![(b"glyf", 0, size); 200];
        tables.push(HEAD);
        let data = font(&[&tables], &vec![0; size]);
        let clean = crate::sanitize::sanitize(&data, 0).unwrap();
        assert!(clean.len() <= data.len(), "{} of {}", clean.len(), data.len());
        // Of a collection too, whatever its other faces are.
        let pair = font(&[&tables, &[HEAD]], &vec![0; size]);
        let whole = crate::subset::whole_face(&pair, 0).unwrap();
        assert!(whole.len() <= pair.len(), "{} of {}", whole.len(), pair.len());
        let (subset, _) = crate::subset::metrics_subset(&data, 0).unwrap();
        assert!(subset.len() <= data.len());
    }

    #[test]
    fn tables_that_come_to_more_than_their_file_are_not_a_font() {
        let size = 1 << 20;
        let all = [HEAD, (b"glyf", 0, size), (b"CFF ", 0, size), (b"gvar", 0, size)];
        let data = font(&[&all], &vec![0; size]);
        assert!(crate::sanitize::sanitize(&data, 0).is_none());
        let pair = font(&[&all, &[HEAD]], &vec![0; size]);
        assert!(crate::subset::whole_face(&pair, 0).is_err());
        assert!(crate::sanitize::sanitize(&pair, 1).is_some());
    }

    /// Thousands of names under `id`, none in English, each a long text from
    /// another place on: the records' own bytes.
    fn many_names(id: u16) -> Vec<u8> {
        let count = 20_000u16;
        let mut table = [0, count, 6].map(u16::to_be_bytes).concat();
        for n in 0..count {
            table.extend([3, 1, 0x407, id, 60_000, n].map(u16::to_be_bytes).concat());
        }
        let mut body = vec![0; 54];
        body.extend(&table);
        font(&[&[HEAD, (b"name", 54, table.len())]], &body)
    }

    #[test]
    fn names_that_share_their_text_are_not_read_over_and_over() {
        let (of_apples, family) = (many_names(0), many_names(1));
        let started = std::time::Instant::now();
        assert!(!is_apples(&of_apples, 0));
        assert!(Descriptors::of(&info(family)).is_some());
        assert!(started.elapsed().as_secs() < 2, "{:?}", started.elapsed());
    }

    #[test]
    fn a_face_is_found_without_looking_at_those_before_it() {
        let tags: Vec<[u8; 4]> = (0..4_000u32).map(|n| (0x4141_0000 + n).to_be_bytes()).collect();
        let long: Vec<_> = tags.iter().map(|tag| (tag, 0, 54)).collect();
        let one = font(&[&long, &[HEAD]], &[0; 54]);
        // The same first face, listed again and again.
        let first = u32::from_be_bytes(one[12..16].try_into().unwrap());
        let count = 1_000_000u32;
        let moved = 4 * (count - 2);
        let mut data = [&one[..8], &count.to_be_bytes()].concat();
        for _ in 0..count - 1 {
            data.extend((first + moved).to_be_bytes());
        }
        let last = u32::from_be_bytes(one[16..20].try_into().unwrap());
        data.extend((last + moved).to_be_bytes());
        data.extend(&one[20..]);
        let started = std::time::Instant::now();
        let _ = crate::sanitize::sanitize(&data, count - 1);
        let _ = crate::subset::metrics_subset(&data, count - 1);
        assert!(started.elapsed().as_secs() < 1, "{:?}", started.elapsed());
    }

    #[test]
    fn one_files_faces_are_checked_within_its_size() {
        let size = 1 << 20;
        let face: &[_] = &[HEAD, (b"glyf", 0, size)];
        let data = font(&vec![face; 200], &vec![0; size]);
        let mut lock = FontsLock::default();
        for index in 0..200 {
            let mut face = file('0', &[400.]);
            if let LockedFace::File(f) = &mut face {
                (f.sha256, f.face_index) = (sha256_hex(&data), index);
            }
            lock.insert("Inter", &format!("{index:03}"), face);
        }
        let data = FontBytes::new(data);
        let (_, refused) = FontSet::load(&lock, |_| Some(data.clone()));
        let too_many = refused.iter().filter(|r| r.why == Refusal::TooMany).count();
        assert!((100..200).contains(&too_many), "{too_many}");
    }
}
