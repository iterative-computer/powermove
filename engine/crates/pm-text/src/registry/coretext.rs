use super::{
    FaceSource, FallbackManifest, MANIFEST_SAMPLES, ManifestFace, ProjectDescriptors,
    ScriptFallback, content_key, select_face, source_key, web_synthesis,
};
use crate::font::{FaceFacts, FaceId, FaceInfo, FontBytes, FontDesc, FontResolver, WebDescriptors};
use crate::host::FontOrigin;
use crate::project_fonts::{FontSet, SetAnswer};
use crate::san_francisco::{self, Cut};
use crate::sfnt::build_sfnt;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSFont, NSFontManager};
use objc2_core_foundation::{
    CFArray, CFCharacterSet, CFData, CFDictionary, CFNumber, CFRange, CFRetained, CFString, CFType,
    CFURL,
};
use objc2_core_text::{
    CTFont, CTFontCollection, CTFontDescriptor, CTFontManagerCopyAvailableFontFamilyNames,
    CTFontManagerCreateFontDescriptorFromData, CTFontSymbolicTraits, CTFontTableOptions,
    CTFontUIFontType, kCTFontCascadeListAttribute, kCTFontDisplayNameAttribute,
    kCTFontFamilyNameAttribute, kCTFontFamilyNameKey, kCTFontNameAttribute,
    kCTFontStyleNameAttribute, kCTFontSymbolicTrait, kCTFontTraitsAttribute, kCTFontURLAttribute,
    kCTFontVariationAttribute, kCTFontVariationAxisIdentifierKey,
    kCTFontVariationAxisMaximumValueKey, kCTFontVariationAxisMinimumValueKey, kCTFontWeightTrait,
};
use objc2_foundation::{NSArray, NSNumber, NSString};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const TRAIT_ITALIC: u32 = 1 << 0;
const TRAIT_BOLD: u32 = 1 << 1;
const TRAIT_EXPANDED: u32 = 1 << 5;
const TRAIT_CONDENSED: u32 = 1 << 6;
const IMPORTANT_TRAITS: u32 = TRAIT_ITALIC | TRAIT_BOLD | TRAIT_CONDENSED | TRAIT_EXPANDED;

const NORMAL_WEIGHT: i32 = 400;
const BOLD_THRESHOLD: f32 = 600.0;

/// `ToCSSFontWeight` (font_matcher_mac.mm).
fn to_css_weight(ct: f32) -> i32 {
    const W: [(f32, f32, i32); 9] = [
        (-1.0, -0.70, 100),
        (-0.70, -0.45, 200),
        (-0.45, -0.10, 300),
        (-0.10, 0.10, 400),
        (0.10, 0.27, 500),
        (0.27, 0.35, 600),
        (0.35, 0.50, 700),
        (0.50, 0.60, 800),
        (0.60, 1.0, 900),
    ];
    for (lo, hi, css) in W {
        if lo <= ct && ct <= hi {
            return css;
        }
    }
    NORMAL_WEIGHT
}

/// `ToCTFontWeight`.
fn to_ct_weight(css: i32) -> f32 {
    if css <= 50 || css >= 950 {
        return 0.0;
    }
    const W: [f32; 9] = [-0.80, -0.60, -0.40, 0.0, 0.23, 0.30, 0.40, 0.56, 0.62];
    W[((css - 50) / 100) as usize]
}

/// `AppKitToCSSFontWeight`.
fn appkit_to_css_weight(w: i32) -> i32 {
    if w < 0 {
        return NORMAL_WEIGHT;
    }
    if w < 7 {
        ((w - 1) * 100).max(100)
    } else {
        ((w - 2) * 100).min(900)
    }
}

fn better_weight_match(desired: i32, chosen: i32, candidate: i32, lower: i32, upper: i32) -> bool {
    if desired > upper {
        let ca = chosen >= desired;
        let na = candidate >= desired;
        if ca != na {
            return na;
        }
    } else if desired < lower {
        let cb = chosen <= desired;
        let nb = candidate <= desired;
        if cb != nb {
            return nb;
        }
    } else {
        let prio = |w: i32| {
            if w >= desired && w <= upper {
                0
            } else if w < desired {
                1
            } else {
                2
            }
        };
        let (cp, np) = (prio(chosen), prio(candidate));
        if cp != np {
            return np < cp;
        }
    }
    (candidate - desired).abs() < (chosen - desired).abs()
}

/// `BetterChoiceCT`.
fn better_choice_ct(
    desired_traits: u32,
    desired_weight: i32,
    chosen_traits: u32,
    chosen_weight: i32,
    cand_traits: u32,
    cand_weight: i32,
) -> bool {
    for mask in [TRAIT_CONDENSED, TRAIT_EXPANDED, TRAIT_ITALIC] {
        let desired = desired_traits & mask != 0;
        let chosen_unwanted = desired != (chosen_traits & mask != 0);
        let cand_unwanted = desired != (cand_traits & mask != 0);
        if !cand_unwanted && chosen_unwanted {
            return true;
        }
        if !chosen_unwanted && cand_unwanted {
            return false;
        }
    }
    better_weight_match(desired_weight, chosen_weight, cand_weight, 400, 500)
}

fn cfstr(s: &str) -> CFRetained<CFString> {
    CFString::from_str(s)
}

fn num_f32(v: &CFType) -> Option<f32> {
    v.downcast_ref::<CFNumber>()
        .and_then(|n| n.as_f64())
        .map(|f| f as f32)
}

fn num_i64(v: &CFType) -> Option<i64> {
    v.downcast_ref::<CFNumber>().and_then(|n| n.as_i64())
}

/// (symbolic traits, CSS weight) from a traits dictionary.
fn traits_of(dict: &CFDictionary) -> (Option<u32>, Option<f32>) {
    // SAFETY: the traits dictionary maps CFString keys to CFNumber values.
    let dict: &CFDictionary<CFString, CFType> = unsafe { dict.cast_unchecked() };
    let sym = dict
        .get(unsafe { kCTFontSymbolicTrait })
        .and_then(|v| num_i64(&v))
        .map(|v| v as u32);
    let weight = dict
        .get(unsafe { kCTFontWeightTrait })
        .and_then(|v| num_f32(&v));
    (sym, weight)
}

fn descriptor_traits(d: &CTFontDescriptor) -> (Option<u32>, Option<f32>) {
    let Some(t) = (unsafe { d.attribute(kCTFontTraitsAttribute) }) else {
        return (None, None);
    };
    match t.downcast::<CFDictionary>() {
        Ok(dict) => traits_of(&dict),
        Err(_) => (None, None),
    }
}

fn ct_font_weight(f: &CTFont) -> f32 {
    let dict = unsafe { f.traits() };
    traits_of(&dict).1.unwrap_or(0.0)
}

fn symbolic(f: &CTFont) -> u32 {
    unsafe { f.symbolic_traits() }.0
}

/// A typeface the registry has handed out.
struct Face {
    info: FaceInfo,
    ct: CFRetained<CTFont>,
}

/// A project font face: a `FontFace` the project registers under a family
/// name. The bytes are sanitized as Blink sanitizes web fonts.
struct ProjectFace {
    family: String,
    descriptors: ProjectDescriptors,
    data: FontBytes,
    blob: String,
    ct: CFRetained<CTFont>,
}

/// An open project's own fonts, and what the registry made of them. All of it
/// goes when the set does.
struct LoadedSet {
    set: Arc<FontSet>,
    /// `faces` slots this set's faces fill, by face of the set and synthesis.
    faces: HashMap<(usize, bool, bool), FaceId>,
    variable: HashMap<usize, Option<FaceId>>,
    /// Every blob those faces read, with the file a sanitized one is of.
    blobs: HashMap<String, (FontBytes, Option<FontBytes>)>,
}

/// Errors from registering fonts with the registry.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("the data is not a font CoreText and the web font sanitizer accept")]
    NotAFont,
    #[error("unknown face {0}")]
    UnknownFace(u32),
    #[error("unknown font blob {0}")]
    UnknownBlob(String),
    #[error("font blob {blob} has no face {index}: {source}")]
    Subset {
        blob: String,
        index: u32,
        source: read_fonts::ReadError,
    },
}

pub struct CoreTextRegistry {
    fm: Retained<NSFontManager>,
    /// By id; a forgotten project's are empty and their ids never reused.
    faces: Vec<Option<Face>>,
    by_key: HashMap<String, FaceId>,
    unavailable: HashSet<String>,
    /// Without SF Pro and SF Mono where they are not installed, as Chrome is.
    like_chrome: bool,
    family_cache: HashMap<(String, u32, bool, u32), Option<FaceId>>,
    /// Installed font files read so far, with their blob keys.
    files: HashMap<PathBuf, (FontBytes, String)>,
    /// Fonts CoreText serves only as tables, by PostScript name.
    table_fonts: HashMap<String, (FontBytes, String)>,
    /// Every blob a face reads, by key.
    blobs: HashMap<String, FontBytes>,
    em_advances: HashMap<(FaceId, u32), Option<f32>>,
    sbix_metrics: HashMap<(FaceId, u32, u32), Option<[f64; 4]>>,
    variable: HashMap<String, Option<FaceId>>,
    project: Vec<ProjectFace>,
    /// `PM.fontSource(family)` sources a family is given without a face of
    /// its own ([`Self::set_font_source`]).
    sources: HashMap<String, (FontBytes, String)>,
    /// The projects' own fonts in use, by [`FontSet::version`].
    sets: HashMap<u64, LoadedSet>,
    /// The set questions are asked with now.
    current: Option<u64>,
    /// Blobs of macOS's own files.
    system_blobs: HashSet<String>,
    /// The files sanitized variable sources were made of, by the copy's blob.
    variable_files: HashMap<String, (FontBytes, bool)>,
    subsets: HashMap<(String, u32), Arc<Vec<u8>>>,
    manifests: HashMap<String, FallbackManifest>,
    generation: u64,
    /// The installed-font epoch its lookups were made under
    /// ([`crate::system_fonts::epoch`]).
    system_epoch: u64,
}

/// Byte lengths of font payloads retained by this registry. The category
/// totals can overlap because a `FontBytes` value is shared across maps;
/// `unique_full_bytes` counts each backing value once by its stable identity.
/// Mapped file lengths describe mappings, not resident physical pages.
#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FontMemoryUsage {
    pub files: usize,
    pub file_bytes: u64,
    pub table_fonts: usize,
    pub table_font_bytes: u64,
    pub blobs: usize,
    pub blob_bytes: u64,
    pub sources: usize,
    pub source_bytes: u64,
    pub project_faces: usize,
    pub project_face_bytes: u64,
    pub faces: usize,
    pub face_bytes: u64,
    pub subsets: usize,
    pub subset_bytes: u64,
    pub unique_full_bytes: u64,
    pub total_unique_payload_bytes: u64,
}

fn unique_font_bytes<'a>(fonts: impl IntoIterator<Item = &'a FontBytes>) -> u64 {
    let mut seen = HashSet::new();
    fonts
        .into_iter()
        .filter(|data| seen.insert(data.id()))
        .map(|data| data.as_slice().len() as u64)
        .sum()
}

impl CoreTextRegistry {
    /// Must run on the main thread (AppKit's shared font manager); Electron
    /// main's JavaScript thread is the process's main thread.
    pub fn new() -> Self {
        Self::try_new().expect("CoreTextRegistry must be created on the main thread")
    }

    /// `new`, or `None` off the main thread.
    pub fn try_new() -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        Some(CoreTextRegistry {
            fm: NSFontManager::sharedFontManager(mtm),
            faces: Vec::new(),
            by_key: HashMap::new(),
            unavailable: HashSet::new(),
            like_chrome: false,
            family_cache: HashMap::new(),
            files: HashMap::new(),
            table_fonts: HashMap::new(),
            blobs: HashMap::new(),
            em_advances: HashMap::new(),
            sbix_metrics: HashMap::new(),
            variable: HashMap::new(),
            project: Vec::new(),
            sources: HashMap::new(),
            sets: HashMap::new(),
            current: None,
            system_blobs: HashSet::new(),
            variable_files: HashMap::new(),
            subsets: HashMap::new(),
            manifests: HashMap::new(),
            generation: 0,
            system_epoch: {
                crate::system_fonts::watch();
                crate::system_fonts::epoch()
            },
        })
    }

    /// Finds SF Pro and SF Mono only where they are installed, as Chrome
    /// does: for what v1 drew and measured.
    pub fn like_chrome(mut self) -> Self {
        self.like_chrome = true;
        self
    }

    /// Installed font files read so far, with their sizes.
    pub fn files_read(&self) -> Vec<(PathBuf, u64)> {
        let mut out: Vec<(PathBuf, u64)> = self
            .files
            .iter()
            .map(|(p, (d, _))| (p.clone(), d.as_slice().len() as u64))
            .collect();
        out.sort();
        out
    }

    /// Only counts and byte lengths; paths, blob keys and font contents are
    /// deliberately omitted from the status report.
    pub fn memory_usage(&self) -> FontMemoryUsage {
        let mut usage = FontMemoryUsage {
            files: self.files.len(),
            table_fonts: self.table_fonts.len(),
            blobs: self.blobs.len(),
            sources: self.sources.len(),
            project_faces: self.project.len() + self.set_faces().count(),
            faces: self.faces.iter().flatten().count(),
            subsets: self.subsets.len(),
            ..FontMemoryUsage::default()
        };
        let bytes = |data: &FontBytes| data.as_slice().len() as u64;
        usage.file_bytes = self.files.values().map(|(data, _)| bytes(data)).sum();
        usage.table_font_bytes = self.table_fonts.values().map(|(data, _)| bytes(data)).sum();
        usage.blob_bytes = self.blobs.values().map(bytes).sum();
        usage.source_bytes = self.sources.values().map(|(data, _)| bytes(data)).sum();
        usage.project_face_bytes = self
            .project
            .iter()
            .map(|face| &face.data)
            .chain(self.set_faces())
            .map(bytes)
            .sum();
        usage.face_bytes = (self.faces.iter().flatten())
            .map(|face| bytes(&face.info.data))
            .sum();
        usage.subset_bytes = self.subsets.values().map(|bytes| bytes.len() as u64).sum();
        usage.unique_full_bytes = unique_font_bytes(
            self.files
                .values()
                .map(|(data, _)| data)
                .chain(self.table_fonts.values().map(|(data, _)| data))
                .chain(self.blobs.values())
                .chain(self.sources.values().map(|(data, _)| data))
                .chain(self.project.iter().map(|face| &face.data))
                .chain(self.set_faces())
                .chain(self.faces.iter().flatten().map(|face| &face.info.data)),
        );
        usage.total_unique_payload_bytes = usage.unique_full_bytes + usage.subset_bytes;
        usage
    }

    fn set_faces(&self) -> impl Iterator<Item = &FontBytes> {
        let sets = self.sets.values();
        sets.flat_map(|s| s.set.faces().iter().map(|f| &f.data))
    }

    /// Increments whenever project fonts or sources change, and with every
    /// change of the installed fonts. Answers given under an older
    /// generation may be stale (a family that resolved to an installed font
    /// may now resolve to a project font; one that fell back may be
    /// installed now); hosts drop them.
    pub fn generation(&self) -> u64 {
        self.generation.wrapping_add(crate::system_fonts::epoch())
    }

    /// Before any lookup: after a change of the installed fonts, everything
    /// resolved before it is retired (which family is available, which face
    /// a family and style gave, files read by path, fallback manifests).
    /// Faces already handed out stay: their ids are positions.
    fn sync_system(&mut self) {
        let epoch = crate::system_fonts::epoch();
        if epoch == self.system_epoch {
            return;
        }
        self.system_epoch = epoch;
        self.by_key.clear();
        self.unavailable.clear();
        self.family_cache.clear();
        self.files.clear();
        self.table_fonts.clear();
        self.variable.clear();
        self.manifests.clear();
    }

    /// Answers what follows with `project`'s own fonts beside the installed
    /// ones, or with the installed ones alone. Every other set that nothing
    /// but this registry holds is forgotten: its faces, bytes and answers.
    pub fn use_fonts(&mut self, project: Option<&Arc<FontSet>>) {
        self.current = project.map(|p| p.version());
        if let Some(set) = project {
            self.sets.entry(set.version()).or_insert_with(|| LoadedSet {
                set: set.clone(),
                faces: HashMap::new(),
                variable: HashMap::new(),
                blobs: HashMap::new(),
            });
        }
        let current = self.current;
        let dead: Vec<u64> = (self.sets.iter())
            .filter(|(v, s)| Some(**v) != current && Arc::strong_count(&s.set) == 1)
            .map(|(v, _)| *v)
            .collect();
        for version in dead {
            let gone = self.sets.remove(&version).expect("listed above");
            let ids: HashSet<FaceId> = (gone.faces.values().copied())
                .chain(gone.variable.values().copied().flatten())
                .collect();
            for id in &ids {
                self.faces[*id as usize] = None;
            }
            self.em_advances.retain(|(id, _), _| !ids.contains(id));
            self.sbix_metrics.retain(|(id, _, _), _| !ids.contains(id));
        }
    }

    fn face_of(&self, id: FaceId) -> &Face {
        self.faces[id as usize]
            .as_ref()
            .expect("a face of fonts still in use")
    }

    fn current_set(&self) -> Option<&LoadedSet> {
        self.sets.get(&self.current?)
    }

    /// The face the project's lock records for a request, or `None`.
    fn recorded_face(&mut self, family: &str, desc: &FontDesc) -> Option<FaceId> {
        let set = &self.current_set()?.set;
        let answer = set.asked(family, desc.weight, desc.italic)?;
        self.set_face(answer)
    }

    /// A style of a family the project carries that its lock does not
    /// record: the project's face, or the installed one when that is nearer
    /// the style asked for (a bold the project never used).
    fn unrecorded_face(&mut self, family: &str, desc: &FontDesc) -> Option<FaceId> {
        let set = &self.current_set()?.set;
        let face = set.nearest(family, desc.weight, desc.italic)?;
        let d = &set.faces()[face].file.descriptors;
        let distance = |italic: bool, weight: f32| (italic != desc.italic, (weight - desc.weight).abs());
        let ours = distance(d.italic, d.weight);
        if ours != (false, 0.0)
            && let Some(installed) = self.get_font_data(family, desc, false)
        {
            let ct = &self.face_of(installed).ct;
            let theirs = distance(
                symbolic(ct) & TRAIT_ITALIC != 0,
                to_css_weight(ct_font_weight(ct)) as f32,
            );
            if theirs < ours {
                return Some(installed);
            }
        }
        let ct = self.set_ct(face)?;
        let traits = symbolic(&ct);
        self.set_face(SetAnswer {
            face,
            synthetic_bold: desc.weight > 500.0 && traits & TRAIT_BOLD == 0,
            synthetic_italic: desc.italic && traits & TRAIT_ITALIC == 0,
        })
    }

    /// The CTFont of a face of the current set: made from the sanitized
    /// face, at the lock's variation.
    fn set_ct(&self, face: usize) -> Option<CFRetained<CTFont>> {
        let f = &self.current_set()?.set.faces()[face];
        let (_, _, ct) = sanitized_web_font(f.data.as_slice(), f.file.face_index).ok()?;
        let coords = f.file.descriptors.coords();
        Some(if coords.is_empty() {
            ct
        } else {
            varied(&ct, 16.0, &coords)
        })
    }

    /// A face of the current set, as the installed font it was collected
    /// from: the file's own bytes, at the index, name and variation the lock
    /// records.
    fn set_face(&mut self, answer: SetAnswer) -> Option<FaceId> {
        let key = (answer.face, answer.synthetic_bold, answer.synthetic_italic);
        let loaded = self.current_set()?;
        if let Some(id) = loaded.faces.get(&key) {
            return Some(*id);
        }
        let f = &loaded.set.faces()[answer.face];
        let (data, file) = (f.data.clone(), f.file.clone());
        let ct = self.set_ct(answer.face)?;
        let ps = file.descriptors.postscript_name.clone();
        let coords = file.descriptors.coords();
        let index = file.face_index;
        let blob = file.sha256[..32].to_owned();
        let info = FaceInfo {
            index,
            blob: blob.clone(),
            synthetic_bold: answer.synthetic_bold,
            synthetic_italic: answer.synthetic_italic,
            custom: false,
            web: None,
            synthesized_hyphens: synthesized_hyphens(&ct, data.as_slice(), index),
            typeface_key: format!("{ps}|{coords:?}file:{blob}:{index}"),
            fallback_key: (!ps.is_empty()).then(|| ps.clone()),
            postscript_name: ps,
            coords,
            cut: None,
            facts: FaceFacts::of(data.as_slice(), index),
            data: data.clone(),
        };
        let id = self.faces.len() as FaceId;
        self.faces.push(Some(Face { info, ct }));
        let loaded = self.sets.get_mut(&self.current?)?;
        loaded.faces.insert(key, id);
        loaded.blobs.insert(blob, (data, None));
        Some(id)
    }

    /// Apple's font the project's lock names for `ch`, when macOS picked
    /// another here (it picks by the languages a person reads).
    fn locked_substitute(
        &self,
        desc: &FontDesc,
        ch: u32,
        primary: FaceId,
        picked: &CTFont,
    ) -> Option<CFRetained<CTFont>> {
        let set = &self.current_set()?.set;
        let of = &self.face_of(primary).info.postscript_name;
        let name = set.system_fallback(of, desc.weight, desc.italic, char::from_u32(ch)?)?;
        let is_named = |ct: &CTFont| unsafe { ct.post_script_name() }.to_string() == name;
        if is_named(picked) || name.starts_with('.') {
            return None;
        }
        let size = f64::from(desc.size);
        let ct = unsafe { CTFont::with_name(&cfstr(name), size, std::ptr::null()) };
        let covers = unsafe { ct.character_set() }.is_long_character_member(ch);
        (is_named(&ct) && covers).then_some(ct)
    }

    /// The variable font of `family` among the project's own.
    fn set_variable_face(&mut self, family: &str) -> Option<FaceId> {
        let loaded = self.current_set()?;
        let face = loaded.set.variable(family)?;
        if let Some(id) = loaded.variable.get(&face) {
            return *id;
        }
        let file = loaded.set.faces()[face].data.clone();
        // Face 0 of the file, as `installed_variable_source` reads it.
        let id = sanitized_web_font(file.as_slice(), 0)
            .ok()
            .map(|(data, blob, ct)| {
                let info = face_info(
                    &ct,
                    Custom {
                        data: data.clone(),
                        index: 0,
                        blob: blob.clone(),
                        web: None,
                    },
                );
                let id = self.faces.len() as FaceId;
                self.faces.push(Some(Face { info, ct }));
                (id, blob, data)
            });
        let loaded = self.sets.get_mut(&self.current?)?;
        let id = id.map(|(id, blob, data)| {
            loaded.blobs.insert(blob, (data, Some(file)));
            id
        });
        loaded.variable.insert(face, id);
        id
    }


    /// Registers a project font face under `family` (a `FontFace(family,
    /// data, descriptors)` added to the document). Project families take
    /// precedence over installed families of the same name, and the face is
    /// the family's variable-font source (`PM.fontSource`) as in player.ts.
    pub fn add_project_font(
        &mut self,
        family: &str,
        data: &[u8],
        index: u32,
        descriptors: ProjectDescriptors,
    ) -> Result<(), RegistryError> {
        let (data, blob, ct) = sanitized_web_font(data, index)?;
        self.blobs.insert(blob.clone(), data.clone());
        self.project.push(ProjectFace {
            family: family.to_string(),
            descriptors,
            data,
            blob,
            ct,
        });
        self.changed();
        Ok(())
    }

    /// Sets the variable-font source for `family` without registering a
    /// family (the `packagedSource` hook of `createVariableFontRenderer`).
    pub fn set_font_source(&mut self, family: &str, data: &[u8]) -> Result<(), RegistryError> {
        let (data, blob, _) = sanitized_web_font(data, 0)?;
        self.blobs.insert(blob.clone(), data.clone());
        self.sources.insert(family.to_string(), (data, blob));
        self.changed();
        Ok(())
    }

    /// The variable-font source `family` was given: its own, or that of the
    /// last of its project faces that varies (the last of them when none
    /// does), whatever other faces the family has.
    fn variable_source(&self, family: &str) -> Option<(FontBytes, String)> {
        if let Some(source) = self.sources.get(family) {
            return Some(source.clone());
        }
        let mut faces = self.project.iter().rev().filter(|p| p.family == family);
        let last = faces.clone().next()?;
        let varies = |p: &&ProjectFace| !crate::font::axes(p.data.as_slice(), 0).is_empty();
        let face = faces.find(varies).unwrap_or(last);
        Some((face.data.clone(), face.blob.clone()))
    }

    fn changed(&mut self) {
        self.variable.clear();
        self.generation += 1;
    }

    /// `FontFaceCache::Get`: the project face for `family` at `desc`.
    fn project_face(&mut self, family: &str, desc: &FontDesc) -> Option<FaceId> {
        let candidates: Vec<usize> = (0..self.project.len())
            .filter(|&i| self.project[i].family.eq_ignore_ascii_case(family))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        // Later faces with equal capabilities shadow earlier ones (the last
        // added face of a segmented face is tried first).
        let descriptors: Vec<ProjectDescriptors> = candidates
            .iter()
            .rev()
            .map(|&i| self.project[i].descriptors)
            .collect();
        let chosen = candidates[candidates.len() - 1 - select_face(&descriptors, desc)?];
        let (bold, italic) = web_synthesis(&self.project[chosen].descriptors, desc);
        let p = &self.project[chosen];
        let (ct, data, blob, web) = (
            p.ct.clone(),
            p.data.clone(),
            p.blob.clone(),
            p.descriptors.web(),
        );
        Some(self.intern(
            ct,
            bold,
            italic,
            Some(Custom {
                data,
                index: 0,
                blob,
                web: Some(web),
            }),
        ))
    }


    /// Installed families (`CTFontManagerCopyAvailableFontFamilyNames`)
    /// followed by project families not already listed, in order.
    pub fn family_names(&self) -> Vec<String> {
        let families = unsafe { CTFontManagerCopyAvailableFontFamilyNames() };
        // SAFETY: the array holds CFStrings.
        let families: CFRetained<CFArray<CFString>> =
            unsafe { CFRetained::cast_unchecked(families) };
        let mut out: Vec<String> = families.iter().map(|s| s.to_string()).collect();
        san_francisco::list(&mut out);
        let mut seen: HashSet<String> = out.iter().map(|s| s.to_lowercase()).collect();
        let carried = self.current_set().map(|s| s.set.faces());
        let families = (self.project.iter().map(|p| &p.family))
            .chain(carried.into_iter().flatten().map(|f| &f.family));
        for family in families {
            if seen.insert(family.to_lowercase()) {
                out.push(family.clone());
            }
        }
        out
    }

    /// The faces of `family` as font sources, for level 2 layout: a project
    /// family's faces, or the installed family's members. A hidden family
    /// CoreText does not list (the system UI font) contributes the faces
    /// Blink's matching picks for it, upright and italic.
    pub fn family_faces(&mut self, family: &str) -> Vec<FaceSource> {
        self.sync_system();
        let project: Vec<FaceSource> = self
            .project
            .iter()
            .filter(|p| p.family.eq_ignore_ascii_case(family))
            .map(|p| FaceSource {
                blob: p.blob.clone(),
                index: 0,
                postscript_name: unsafe { p.ct.post_script_name() }.to_string(),
            })
            .collect();
        if !project.is_empty() {
            return project;
        }
        let mut fonts: Vec<CFRetained<CTFont>> = Vec::new();
        let all = unsafe { CTFontCollection::from_available_fonts(None) };
        if let Some(list) =
            unsafe { all.matching_font_descriptors_for_family(&cfstr(family), None) }
        {
            // SAFETY: the array holds CTFontDescriptors.
            let list: CFRetained<CFArray<CTFontDescriptor>> =
                unsafe { CFRetained::cast_unchecked(list) };
            fonts.extend(
                list.iter()
                    .map(|d| unsafe { CTFont::with_font_descriptor(&d, 16.0, std::ptr::null()) }),
            );
        }
        if fonts.is_empty() {
            for italic in [false, true] {
                let desc = FontDesc {
                    weight: 400.0,
                    italic,
                    size: 16.0,
                };
                let found = if family == "system-ui" {
                    self.match_system_ui(&desc)
                } else {
                    self.match_font_family(family, &desc)
                };
                fonts.extend(found);
            }
        }
        let mut out: Vec<FaceSource> = Vec::new();
        for ct in fonts {
            let (_, index, blob) = self.font_bytes(&ct);
            let source = FaceSource {
                blob,
                index,
                postscript_name: unsafe { ct.post_script_name() }.to_string(),
            };
            if !out
                .iter()
                .any(|f| f.blob == source.blob && f.index == source.index)
            {
                out.push(source);
            }
        }
        out
    }

    /// The fallback order level 2 layout gives Parley, built from CoreText's
    /// substitutes for `MANIFEST_SAMPLES` with `base_family` as the font
    /// being substituted (`system-ui` for the system UI font).
    ///
    /// Building one costs about 0.6 s (CoreText loads every substitute), so
    /// manifests are cached per base family; they depend only on installed
    /// fonts.
    pub fn fallback_manifest(&mut self, base_family: &str) -> FallbackManifest {
        self.sync_system();
        if let Some(m) = self.manifests.get(base_family) {
            return m.clone();
        }
        let manifest = self.build_fallback_manifest(base_family);
        self.manifests
            .insert(base_family.to_string(), manifest.clone());
        manifest
    }

    fn build_fallback_manifest(&mut self, base_family: &str) -> FallbackManifest {
        let mut manifest = FallbackManifest {
            base_family: base_family.to_string(),
            ..Default::default()
        };
        // Regular and bold bases, so the manifest carries both weights of
        // each substitute.
        let mut bases = Vec::new();
        for weight in [400.0, 700.0] {
            let desc = FontDesc {
                weight,
                italic: false,
                size: 16.0,
            };
            let base = if base_family == "system-ui" {
                self.match_system_ui(&desc)
            } else {
                self.match_font_family(base_family, &desc)
            };
            bases.extend(base);
        }
        let Some(first) = bases.first().cloned() else {
            return manifest;
        };
        let base_name = unsafe { first.family_name() }.to_string();
        let mut faces: Vec<ManifestFace> = Vec::new();
        let mut add_face = |reg: &mut Self, family: &str, ct: &CTFont| {
            let (_, index, blob) = reg.font_bytes(ct);
            let source = FaceSource {
                blob,
                index,
                postscript_name: unsafe { ct.post_script_name() }.to_string(),
            };
            let face = ManifestFace {
                family: family.to_string(),
                source,
            };
            if !faces.contains(&face) {
                faces.push(face);
            }
        };
        for base in &bases {
            add_face(self, base_family, base);
        }
        for (script, language, sample) in MANIFEST_SAMPLES {
            let string = cfstr(sample);
            let range = CFRange {
                location: 0,
                length: string.length(),
            };
            let lang = language.map(cfstr);
            let mut entry: Option<ScriptFallback> = None;
            for base in &bases {
                let font =
                    unsafe { base.for_string_with_language(&string, range, lang.as_deref()) };
                let mut family = unsafe { font.family_name() }.to_string();
                if family.is_empty()
                    || unsafe { font.post_script_name() }.to_string() == "LastResort"
                {
                    continue;
                }
                // The base covers the script itself: name it as the caller
                // does (a hidden system family has no public name).
                if family == base_name {
                    family = base_family.to_string();
                } else {
                    add_face(self, &family, &font);
                }
                entry.get_or_insert_with(|| ScriptFallback {
                    script: script.to_string(),
                    language: language.map(str::to_string),
                    families: Vec::new(),
                });
                let e = entry.as_mut().expect("entry");
                if !e.families.contains(&family) {
                    e.families.push(family);
                }
            }
            if let Some(e) = entry.filter(|e| !manifest.scripts.contains(e)) {
                manifest.scripts.push(e);
            }
        }
        for weight in [400.0, 700.0] {
            let desc = FontDesc {
                weight,
                italic: false,
                size: 16.0,
            };
            if let Some(f) = self.match_font_family("Apple Color Emoji", &desc) {
                let family = unsafe { f.family_name() }.to_string();
                add_face(self, &family, &f);
                manifest.emoji = Some(family);
            }
        }
        manifest.last_resort = self
            .match_font_family(
                "Times",
                &FontDesc {
                    weight: 400.0,
                    italic: false,
                    size: 16.0,
                },
            )
            .map(|f| unsafe { f.family_name() }.to_string());
        manifest.faces = faces;
        manifest
    }


    /// Answers a batch of resolver queries (a replay's misses, or the
    /// families a document names on open) with the records of every face
    /// they name. Queries naming a face this registry never handed out are
    /// refused: face ids are only meaningful to the registry that made them.
    pub fn answer(
        &mut self,
        queries: &[crate::answers::Query],
    ) -> Result<crate::answers::Answers, RegistryError> {
        use crate::answers::Query;
        self.sync_system();
        for q in queries {
            if let Query::Fallback { primary: id, .. }
            | Query::EmAdvance { face: id, .. }
            | Query::SbixMetric { face: id, .. } = q
                && !self.faces.get(*id as usize).is_some_and(Option::is_some)
            {
                return Err(RegistryError::UnknownFace(*id));
            }
        }
        Ok(crate::answers::answer_batch(self, queries))
    }


    /// The bytes of a blob a face reads.
    pub fn blob(&self, key: &str) -> Option<FontBytes> {
        let carried = self.current_set().and_then(|s| s.blobs.get(key));
        carried.map(|(data, _)| data).or_else(|| self.blobs.get(key)).cloned()
    }

    /// Where a blob came from.
    pub fn origin(&self, key: &str) -> FontOrigin {
        if let Some((_, file)) = self.current_set().and_then(|s| s.blobs.get(key)) {
            return FontOrigin {
                system: false,
                file: file.clone(),
            };
        }
        match self.variable_files.get(key) {
            Some((file, system)) => FontOrigin {
                system: *system,
                file: Some(file.clone()),
            },
            None => FontOrigin {
                system: self.system_blobs.contains(key),
                file: None,
            },
        }
    }

    /// The metrics-and-shaping subset of face `index` of blob `key` (cached).
    pub fn subset(&mut self, key: &str, index: u32) -> Result<Arc<Vec<u8>>, RegistryError> {
        if let Some(s) = self.subsets.get(&(key.to_string(), index)) {
            return Ok(s.clone());
        }
        let data = self
            .blob(key)
            .ok_or_else(|| RegistryError::UnknownBlob(key.to_string()))?;
        let (bytes, _) =
            crate::subset::metrics_subset(data.as_slice(), index).map_err(|source| {
                RegistryError::Subset {
                    blob: key.to_string(),
                    index,
                    source,
                }
            })?;
        let bytes = Arc::new(bytes);
        self.subsets.insert((key.to_string(), index), bytes.clone());
        Ok(bytes)
    }

    fn file_bytes(&mut self, path: &std::path::Path) -> Option<(FontBytes, String)> {
        if let Some(f) = self.files.get(path) {
            return Some(f.clone());
        }
        let meta = std::fs::metadata(path).ok()?;
        let version = crate::file_version::FileVersion::read(&meta);
        // One blob per version of the file: a rewrite in place that keeps
        // its length and puts its modification time back is another font.
        let changed = (version.changed.0 as u128) * 1_000_000_000 + version.changed.1 as u128;
        let key = source_key(
            &path.to_string_lossy(),
            version.len,
            (changed << 64) | u128::from(version.modified),
        );
        // System fonts and root-owned fonts only an administrator can write
        // (`/Library/Fonts`: SF Pro alone is 26 MB) are mapped, clean pages
        // macOS can drop; other files are read, so a font the user's own
        // tools rewrite in place cannot fault a mapping under the registry.
        let data = if mappable_font_file(path, &meta) {
            let file = std::fs::File::open(path).ok()?;
            // SAFETY: the sealed system volume is read-only, and the other
            // mapped files can only be changed by root (see above).
            let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
            FontBytes::from_shared(Arc::new(MappedFont(map)))
        } else {
            font_file_snapshot(path, &meta)?
        };
        self.blobs.insert(key.clone(), data.clone());
        if path.starts_with("/System/") {
            self.system_blobs.insert(key.clone());
        }
        self.files
            .insert(path.to_path_buf(), (data.clone(), key.clone()));
        // Whoever holds work to these bytes sees the file change under them
        // (`system_fonts::refresh`, `system_fonts::Fence`).
        crate::system_fonts::note_read(path, version);
        Some((data, key))
    }

    fn font_bytes(&mut self, ct: &CTFont) -> (FontBytes, u32, String) {
        objc2::rc::autoreleasepool(|_| {
            let ps = unsafe { ct.post_script_name() }.to_string();
            let cg_ps = unsafe { ct.graphics_font(std::ptr::null_mut()) };
            let cg_ps = objc2_core_graphics::CGFont::post_script_name(Some(&cg_ps))
                .map(|s| s.to_string())
                .unwrap_or_default();
            let url = unsafe { ct.attribute(kCTFontURLAttribute) }
                .and_then(|u| u.downcast::<CFURL>().ok())
                .and_then(|u| u.to_file_path());
            if let Some(path) = &url
                && let Some((data, key)) = self.file_bytes(path)
                && let Some(index) = face_index(data.as_slice(), &[&ps, &cg_ps])
            {
                return (data, index, key);
            }
            // No file (or no matching face in it): rebuild an sfnt from the
            // tables CoreText serves, as Skia does for HarfBuzz on macOS. The
            // tables are of the font's file as it is now: its version is
            // recorded as a read, so whoever holds work to the fonts read
            // holds it to this file too.
            if let Some(path) = &url
                && !self.files.contains_key(path.as_path())
                && let Some(version) = crate::file_version::FileVersion::of(path)
            {
                crate::system_fonts::note_read(path, version);
            }
            if let Some((d, key)) = self.table_fonts.get(&ps) {
                return (d.clone(), 0, key.clone());
            }
            let bytes = sfnt_from_tables(ct);
            let key = content_key(&bytes);
            // A font with no file is one macOS makes up, like its last resort.
            if url.is_none_or(|path| path.starts_with("/System/")) {
                self.system_blobs.insert(key.clone());
            }
            let d = FontBytes::new(bytes);
            self.blobs.insert(key.clone(), d.clone());
            self.table_fonts.insert(ps, (d.clone(), key.clone()));
            (d, 0, key)
        })
    }

    fn intern(
        &mut self,
        ct: CFRetained<CTFont>,
        synthetic_bold: bool,
        synthetic_italic: bool,
        custom: Option<Custom>,
    ) -> FaceId {
        self.intern_cut(ct, synthetic_bold, synthetic_italic, custom, None)
    }

    fn intern_cut(
        &mut self,
        ct: CFRetained<CTFont>,
        synthetic_bold: bool,
        synthetic_italic: bool,
        custom: Option<Custom>,
        cut: Option<Cut>,
    ) -> FaceId {
        let (ps, coords) = (unsafe { ct.post_script_name() }.to_string(), variation(&ct));
        let mut custom_key = custom.as_ref().map(Custom::key).unwrap_or_default();
        if let Some(cut) = cut {
            custom_key += &format!("{cut:?}");
        }
        let typeface_key = format!("{ps}|{coords:?}{custom_key}");
        let key = format!("{typeface_key}|{synthetic_bold}|{synthetic_italic}");
        if let Some(&id) = self.by_key.get(&key) {
            return id;
        }
        let info = match custom {
            Some(custom) => face_info(&ct, custom),
            None => {
                let (data, index, blob) = self.font_bytes(&ct);
                FaceInfo {
                    custom: false,
                    ..face_info(
                        &ct,
                        Custom {
                            data,
                            index,
                            blob,
                            web: None,
                        },
                    )
                }
            }
        };
        let info = FaceInfo {
            synthetic_bold,
            synthetic_italic,
            typeface_key,
            cut,
            ..info
        };
        let id = self.faces.len() as FaceId;
        self.faces.push(Some(Face { info, ct }));
        self.by_key.insert(key, id);
        id
    }

    /// `FontCache::CreateFontPlatformData` for a family name.
    fn create_platform_data(&mut self, family: &str, desc: &FontDesc) -> Option<FaceId> {
        if family.starts_with('.') {
            return None;
        }
        let ct = if family == "system-ui" {
            self.match_system_ui(desc)
        } else {
            self.match_font_family(family, desc)
        }?;
        let traits = symbolic(&ct);
        let cut = cut(family, &ct);
        let synthetic_bold = desc.weight > 500.0 && traits & TRAIT_BOLD == 0 && cut.is_none();
        let synthetic_italic = desc.italic && traits & TRAIT_ITALIC == 0;
        Some(self.intern_cut(ct, synthetic_bold, synthetic_italic, None, cut))
    }

    /// `FontPlatformDataCache::GetOrCreateFontPlatformData` with alternates.
    fn get_font_data(
        &mut self,
        family: &str,
        desc: &FontDesc,
        allow_alternate: bool,
    ) -> Option<FaceId> {
        let key = (
            family.to_string(),
            desc.weight.to_bits(),
            desc.italic,
            desc.size.to_bits(),
        );
        if let Some(r) = self.family_cache.get(&key)
            && (r.is_some() || !allow_alternate)
        {
            return *r;
        }
        let mut result = self.create_platform_data(family, desc);
        self.family_cache.insert(key.clone(), result);
        if result.is_none()
            && allow_alternate
            && let Some(alt) = alternate_family(family)
        {
            result = self.get_font_data(alt, desc, false);
            if result.is_some() {
                self.family_cache.insert(key, result);
            }
        }
        result
    }

    /// The installed variable-font source `inspectFont(family)` finds: the
    /// local fonts whose family, full name, or PostScript name equals
    /// `family` (trimmed, unquoted, case-insensitive), in PostScript-name
    /// order with "Regular" faces first; the first whose file has an `fvar`
    /// table. The whole file is the `FontFace` source (face 0 of a collection).
    fn installed_variable_source(
        &mut self,
        family: &str,
    ) -> Option<(FontBytes, String, CFRetained<CTFont>)> {
        for path in installed_family_files(family) {
            if self.like_chrome && path == Path::new(san_francisco::FILE) {
                continue;
            }
            let Some((whole, whole_blob)) = self.file_bytes(&path) else {
                continue;
            };
            let file = match read_fonts::FileRef::new(whole.as_slice()) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let variable = file
                .fonts()
                .enumerate()
                .any(|(i, _)| !crate::font::axes(whole.as_slice(), i as u32).is_empty());
            if !variable {
                continue;
            }
            let Ok((data, blob, ct)) = sanitized_web_font(whole.as_slice(), 0) else {
                continue;
            };
            let system = self.system_blobs.contains(&whole_blob);
            self.variable_files.insert(blob.clone(), (whole, system));
            return Some((data, blob, ct));
        }
        None
    }


    /// `BestStyleMatchForFamilyNS`.
    fn best_style_match_ns(
        &self,
        family: &str,
        desired_traits: u32,
        desired_weight: i32,
        size: f64,
    ) -> Option<CFRetained<CTFont>> {
        let fonts: Option<Retained<NSArray<NSArray>>> = self
            .fm
            .availableMembersOfFontFamily(&NSString::from_str(family));
        let fonts = match fonts {
            Some(f) if f.count() > 0 => f,
            _ => return self.best_style_match_ct(family, desired_traits, desired_weight, size),
        };
        let mut matched: Option<String> = None;
        let mut chosen_traits = 0u32;
        let mut chosen_weight = 0i32;
        for info in fonts.iter() {
            let Some(name) = info.objectAtIndex(0).downcast::<NSString>().ok() else {
                continue;
            };
            let name = name.to_string();
            let mut cand_weight = NORMAL_WEIGHT;
            let mut cand_traits = 0u32;
            let mut got = false;
            let desc = unsafe { CTFontDescriptor::with_name_and_size(&cfstr(&name), 0.0) };
            let (sym, weight) = descriptor_traits(&desc);
            if let Some(w) = weight {
                cand_weight = to_css_weight(w);
                if let Some(s) = sym {
                    cand_traits = s & IMPORTANT_TRAITS;
                }
                got = true;
            }
            if !got {
                if let Ok(w) = info.objectAtIndex(2).downcast::<NSNumber>() {
                    cand_weight = appkit_to_css_weight(w.intValue());
                }
                if let Ok(t) = info.objectAtIndex(3).downcast::<NSNumber>() {
                    cand_traits = (t.intValue() as u32) & IMPORTANT_TRAITS;
                }
            }
            if matched.is_none()
                || better_choice_ct(
                    desired_traits,
                    desired_weight,
                    chosen_traits,
                    chosen_weight,
                    cand_traits,
                    cand_weight,
                )
            {
                matched = Some(name);
                chosen_traits = cand_traits;
                chosen_weight = cand_weight;
                if chosen_weight == desired_weight
                    && (chosen_traits & IMPORTANT_TRAITS) == (desired_traits & IMPORTANT_TRAITS)
                {
                    break;
                }
            }
        }
        let name = matched?;
        Some(unsafe { CTFont::with_name(&cfstr(&name), size, std::ptr::null()) })
    }

    /// `BestStyleMatchForFamily` (CoreText collection path).
    fn best_style_match_ct(
        &self,
        family: &str,
        desired_traits: u32,
        desired_weight: i32,
        size: f64,
    ) -> Option<CFRetained<CTFont>> {
        let all = unsafe { CTFontCollection::from_available_fonts(None) };
        let list = unsafe { all.matching_font_descriptors_for_family(&cfstr(family), None) }?;
        // SAFETY: the array holds CTFontDescriptors.
        let list: CFRetained<CFArray<CTFontDescriptor>> =
            unsafe { CFRetained::cast_unchecked(list) };
        if list.is_empty() {
            return None;
        }
        let mut matched: Option<CFRetained<CTFont>> = None;
        let (mut chosen_traits, mut chosen_weight) = (0u32, 0i32);
        for desc in list.iter() {
            let (sym, weight) = descriptor_traits(&desc);
            let cand_traits = sym.unwrap_or(0);
            let cand_weight = weight.map(to_css_weight).unwrap_or(NORMAL_WEIGHT);
            if matched.is_none()
                || better_choice_ct(
                    desired_traits,
                    desired_weight,
                    chosen_traits,
                    chosen_weight,
                    cand_traits,
                    cand_weight,
                )
            {
                matched =
                    Some(unsafe { CTFont::with_font_descriptor(&desc, size, std::ptr::null()) });
                chosen_traits = cand_traits;
                chosen_weight = cand_weight;
                if chosen_weight == desired_weight
                    && (chosen_traits & IMPORTANT_TRAITS) == (desired_traits & IMPORTANT_TRAITS)
                {
                    return matched;
                }
            }
        }
        matched
    }

    /// `MatchByPostscriptNameNS`.
    /// Compares in AppKit as Chromium does (`caseInsensitiveCompare:`), with
    /// no Rust string per installed font.
    fn match_by_postscript_ns(&self, family: &str, size: f64) -> Option<Retained<NSFont>> {
        let desired = NSString::from_str(family);
        for name in self.fm.availableFonts().iter() {
            if desired.caseInsensitiveCompare(&name) == objc2_foundation::NSComparisonResult::Same {
                return NSFont::fontWithName_size(&name, size);
            }
        }
        None
    }

    fn desired_traits(desc: &FontDesc) -> u32 {
        let mut t = 0;
        if desc.weight >= BOLD_THRESHOLD {
            t |= TRAIT_BOLD;
        }
        if desc.italic {
            t |= TRAIT_ITALIC;
        }
        t
    }

    fn match_font_family(&mut self, family: &str, desc: &FontDesc) -> Option<CFRetained<CTFont>> {
        self.match_installed_family(family, desc).or_else(|| {
            if self.like_chrome {
                return None;
            }
            // AppKit excludes its UI monospaced font from available families.
            // An installed SF Mono family takes precedence over this alias.
            if family.eq_ignore_ascii_case("SF Mono") || family.eq_ignore_ascii_case("ui-monospace") {
                return Some(system_monospace(desc));
            }
            Cut::of(family)?;
            let wanted = desc.weight as i32;
            let nearer = |a: (i32, f32), b: (i32, f32)| {
                if better_weight_match(wanted, a.0, b.0, 400, 500) { b } else { a }
            };
            let (_, weight) = san_francisco::STYLES.into_iter().reduce(nearer)?;
            self.match_system_ui(&FontDesc { weight, ..*desc })
        })
    }

    /// `MatchFontFamily` with the feature flags Chromium 152 ships with
    /// (AppKit style matching and AppKit PostScript matching).
    fn match_installed_family(
        &mut self,
        family: &str,
        desc: &FontDesc,
    ) -> Option<CFRetained<CTFont>> {
        if family.is_empty() || self.unavailable.contains(family) {
            return None;
        }
        if family.eq_ignore_ascii_case("LastResort") {
            return None;
        }
        let size = desc.size as f64;
        let desired_traits = Self::desired_traits(desc);
        let desired_weight = desc.weight as i32;
        let mut found = self.best_style_match_ns(family, desired_traits, desired_weight, size);
        if found.is_none()
            && let Some(ps) = self.match_by_postscript_ns(family, size)
        {
            // NSFontTraitMask: italic 1, bold 2 (same bits as CoreText for these).
            let desired_ns = desired_traits & (TRAIT_ITALIC | TRAIT_BOLD);
            let traits = self.fm.traitsOfFont(&ps).0 as u32;
            if traits & desired_ns == desired_ns {
                let converted = self
                    .fm
                    .convertFont_toHaveTrait(&ps, objc2_app_kit::NSFontTraitMask(desired_ns as _));
                return Some(nsfont_to_ct(&converted));
            }
            let fam = ps.familyName().map(|s| s.to_string()).unwrap_or_default();
            return self.best_style_match_ns(&fam, desired_traits, desired_weight, size);
        }
        if found.is_none() {
            self.unavailable.insert(family.to_string());
        }
        found.take()
    }

    /// `MatchSystemUIFont`.
    fn match_system_ui(&self, desc: &FontDesc) -> Option<CFRetained<CTFont>> {
        let size = desc.size as f64;
        let mut font =
            unsafe { CTFont::new_ui_font_for_language(CTFontUIFontType::System, size, None) }?;
        let mut traits = 0u32;
        if desc.italic {
            traits |= TRAIT_ITALIC;
        }
        if desc.weight >= BOLD_THRESHOLD {
            traits |= TRAIT_BOLD;
        }
        if traits != 0
            && let Some(f) = unsafe {
                font.copy_with_symbolic_traits(
                    size,
                    std::ptr::null(),
                    CTFontSymbolicTraits(traits),
                    CTFontSymbolicTraits(traits),
                )
            }
        {
            font = f;
        }
        let mut weight = desc.weight;
        if weight == NORMAL_WEIGHT as f32 {
            return Some(font);
        }
        // ClampVariationValuesToFontAcceptableRange (weight only; width is normal).
        if let Some(axes) = unsafe { font.variation_axes() } {
            let axes: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
                unsafe { CFRetained::cast_unchecked(axes) };
            for axis in axes.iter() {
                let id = axis
                    .get(unsafe { kCTFontVariationAxisIdentifierKey })
                    .and_then(|v| num_i64(&v));
                let min = axis
                    .get(unsafe { kCTFontVariationAxisMinimumValueKey })
                    .and_then(|v| num_f32(&v));
                let max = axis
                    .get(unsafe { kCTFontVariationAxisMaximumValueKey })
                    .and_then(|v| num_f32(&v));
                if let (Some(id), Some(min), Some(max)) = (id, min, max)
                    && id as u32 == u32::from_be_bytes(*b"wght")
                {
                    weight = weight.clamp(min, max);
                }
            }
        }
        Some(varied(&font, size, &[(crate::font::WGHT, weight)]))
    }

    /// `GetAlternateFontPlatformData` and `GetSubstituteFont`.
    fn alternate_for_char(&mut self, desc: &FontDesc, ch: u32, primary: FaceId) -> Option<FaceId> {
        // Blink builds the query string with CFStringCreateWithBytes(UTF-32),
        // which rejects surrogate code points; CTFontCreateForString then
        // returns NULL and there is no substitute.
        if (0xD800..=0xDFFF).contains(&ch) || ch > 0x10FFFF {
            return None;
        }
        let size = desc.size as f64;
        let base = self.face_of(primary).ct.clone();
        let base_info = &self.face_of(primary).info;
        let (base_bold, base_italic) = (base_info.synthetic_bold, base_info.synthetic_italic);
        let string = char_string(ch);
        let range = CFRange {
            location: 0,
            length: string.length(),
        };
        let mut substitute = unsafe { base.for_string(&string, range) };
        if let Some(named) = self.locked_substitute(desc, ch, primary, &substitute) {
            substitute = named;
        }
        if unsafe { substitute.post_script_name() }.to_string() == "LastResort" {
            return None;
        }
        let fam = unsafe { substitute.name(kCTFontFamilyNameKey) }
            .map(|s| s.to_string())
            .unwrap_or_default();
        let is_color_emoji = fam.eq_ignore_ascii_case("Apple Color Emoji")
            || fam.eq_ignore_ascii_case(".Apple Color Emoji UI");
        if is_color_emoji && crate::blink::chars::is_emoji(ch) {
            let langs: CFRetained<CFArray<CFString>> =
                CFArray::from_retained_objects(&[cfstr("en")]);
            if let Some(cascade) =
                unsafe { substitute.default_cascade_list_for_languages(Some(langs.as_opaque())) }
            {
                let name = cfstr("Apple Symbols");
                let attrs: CFRetained<CFDictionary<CFString, CFType>> = CFDictionary::from_slices(
                    &[unsafe { kCTFontNameAttribute }, unsafe {
                        kCTFontCascadeListAttribute
                    }],
                    &[name.as_ref() as &CFType, cascade.as_ref() as &CFType],
                );
                let mono_desc = unsafe { CTFontDescriptor::with_attributes(attrs.as_opaque()) };
                let mono =
                    unsafe { CTFont::with_font_descriptor(&mono_desc, size, std::ptr::null()) };
                substitute = unsafe { mono.for_string(&string, range) };
            }
        }
        let mut traits = symbolic(&base);
        if base_bold {
            traits |= TRAIT_BOLD;
        }
        if base_italic {
            traits |= TRAIT_ITALIC;
        }
        let weight = to_ct_weight(desc.weight as i32);
        let mut sub_traits = symbolic(&substitute);
        let sub_weight = ct_font_weight(&substitute);
        let mask = IMPORTANT_TRAITS;
        if ((traits & mask) != (sub_traits & mask) || weight != sub_weight)
            && let Some(best) = copy_with_traits_and_weight(&substitute, traits, weight, size)
        {
            let best_traits = symbolic(&best);
            let best_weight = ct_font_weight(&best);
            let charset: CFRetained<CFCharacterSet> = unsafe { best.character_set() };
            if (best_traits != sub_traits || best_weight != sub_weight)
                && charset.is_long_character_member(ch)
            {
                substitute = best;
                sub_traits = symbolic(&substitute);
            }
        }
        let synthetic_bold = traits & TRAIT_BOLD != 0 && sub_traits & TRAIT_BOLD == 0;
        let synthetic_italic = traits & TRAIT_ITALIC != 0 && sub_traits & TRAIT_ITALIC == 0;
        Some(self.intern(substitute, synthetic_bold, synthetic_italic, None))
    }
}

/// A face registered from bytes (a project font or a variable `FontFace`).
struct Custom {
    data: FontBytes,
    index: u32,
    blob: String,
    web: Option<WebDescriptors>,
}

impl Custom {
    fn key(&self) -> String {
        format!("custom:{}:{}:{:?}", self.blob, self.index, self.web)
    }
}

/// The variation dictionary of a platform typeface, by axis tag.
fn variation(ct: &CTFont) -> Vec<(u32, f32)> {
    let mut coords: Vec<(u32, f32)> = Vec::new();
    if let Some(var) = unsafe { ct.variation() } {
        let var: CFRetained<CFDictionary<CFNumber, CFNumber>> =
            unsafe { CFRetained::cast_unchecked(var) };
        let (keys, values) = var.to_vecs();
        for (k, v) in keys.iter().zip(values.iter()) {
            if let (Some(k), Some(v)) = (k.as_i64(), v.as_f64()) {
                coords.push((k as u32, v as f32));
            }
        }
        coords.sort_by_key(|c| c.0);
    }
    coords
}

/// A face made from bytes, upright and unsynthesized.
fn face_info(ct: &CTFont, from: Custom) -> FaceInfo {
    let (ps, coords) = (unsafe { ct.post_script_name() }.to_string(), variation(ct));
    let typeface_key = format!("{ps}|{coords:?}{}", from.key());
    FaceInfo {
        synthesized_hyphens: synthesized_hyphens(ct, from.data.as_slice(), from.index),
        fallback_key: fallback_identifier(ct),
        facts: FaceFacts::of(from.data.as_slice(), from.index),
        data: from.data,
        index: from.index,
        blob: from.blob,
        coords,
        synthetic_bold: false,
        synthetic_italic: false,
        custom: true,
        web: from.web,
        postscript_name: ps,
        typeface_key,
        cut: None,
    }
}

/// `font` at `coords`.
fn varied(font: &CTFont, size: f64, coords: &[(u32, f32)]) -> CFRetained<CTFont> {
    let tags: Vec<_> = coords
        .iter()
        .map(|c| CFNumber::new_i64(i64::from(c.0)))
        .collect();
    let values: Vec<_> = coords.iter().map(|c| CFNumber::new_f32(c.1)).collect();
    let variations: CFRetained<CFDictionary<CFNumber, CFNumber>> = CFDictionary::from_slices(
        &tags.iter().map(|t| &**t).collect::<Vec<_>>(),
        &values.iter().map(|v| &**v).collect::<Vec<_>>(),
    );
    let attrs: CFRetained<CFDictionary<CFString, CFType>> = CFDictionary::from_slices(
        &[unsafe { kCTFontVariationAttribute }],
        &[variations.as_ref() as &CFType],
    );
    let desc = unsafe { CTFontDescriptor::with_attributes(attrs.as_opaque()) };
    unsafe { font.copy_with_attributes(size, std::ptr::null(), Some(&desc)) }
}

/// A copied font file can serve multiple registries without copying it again.
/// A replacement or in-place edit gets a new snapshot. Keep at most 16 MiB
/// between users; active registries retain their own immutable references.
#[derive(Clone, PartialEq, Eq)]
struct FontFileStamp {
    path: PathBuf,
    version: crate::file_version::FileVersion,
}
impl FontFileStamp {
    fn new(path: &std::path::Path, meta: &std::fs::Metadata) -> Self {
        Self {
            path: path.into(),
            version: crate::file_version::FileVersion::read(meta),
        }
    }
}
#[derive(Default)]
struct FontFiles {
    entries: std::collections::VecDeque<(FontFileStamp, FontBytes)>,
    bytes: usize,
}
fn font_file_snapshot(path: &std::path::Path, meta: &std::fs::Metadata) -> Option<FontBytes> {
    const LIMIT: usize = 8 * 1024 * 1024;
    static FILES: std::sync::OnceLock<std::sync::Mutex<FontFiles>> = std::sync::OnceLock::new();
    let files = FILES.get_or_init(Default::default);
    let stamp = FontFileStamp::new(path, meta);
    {
        let mut files = files.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = files.entries.iter().position(|(s, _)| *s == stamp) {
            let entry = files.entries.remove(index).expect("located snapshot");
            let data = entry.1.clone();
            files.entries.push_back(entry);
            return Some(data);
        }
    }
    let data = FontBytes::new(std::fs::read(path).ok()?);
    // Do not cache a snapshot when the file changed during the read.
    if data.as_slice().len() > LIMIT
        || FontFileStamp::new(path, &std::fs::metadata(path).ok()?) != stamp
    {
        return Some(data);
    }
    let mut files = files.lock().unwrap_or_else(|e| e.into_inner());
    // Another caller may have read it while this one was outside the lock.
    if let Some((_, existing)) = files.entries.iter().find(|(s, _)| *s == stamp) {
        return Some(existing.clone());
    }
    let mut i = 0;
    while i < files.entries.len() {
        if files.entries[i].0.path == stamp.path {
            let (_, old) = files.entries.remove(i).expect("old snapshot");
            files.bytes -= old.as_slice().len();
        } else {
            i += 1;
        }
    }
    while files.entries.len() >= 64 || files.bytes + data.as_slice().len() > LIMIT {
        let (_, old) = files.entries.pop_front().expect("cache has retained bytes");
        files.bytes -= old.as_slice().len();
    }
    files.bytes += data.as_slice().len();
    files.entries.push_back((stamp, data.clone()));
    Some(data)
}

/// Whether a font file is mapped rather than read: on the sealed system
/// volume, or owned by root with no group or other write permission. Such a
/// file changes only through an administrator's install, which replaces it.
fn mappable_font_file(path: &std::path::Path, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    path.starts_with("/System/") || (meta.is_file() && meta.uid() == 0 && meta.mode() & 0o022 == 0)
}

/// A read-only mapping of a system or root-owned font file.
struct MappedFont(memmap2::Mmap);

impl AsRef<[u8]> for MappedFont {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// Sanitizes web font data as Blink does (OTS table selection), and creates
/// the CTFont Blink's platform data would hold for it.
fn sanitized_web_font(
    data: &[u8],
    index: u32,
) -> Result<(FontBytes, String, CFRetained<CTFont>), RegistryError> {
    let clean = crate::sanitize::sanitize(data, index).ok_or(RegistryError::NotAFont)?;
    let cfdata = CFData::from_bytes(&clean);
    let desc = unsafe { CTFontManagerCreateFontDescriptorFromData(&cfdata) }
        .ok_or(RegistryError::NotAFont)?;
    let ct = unsafe { CTFont::with_font_descriptor(&desc, 16.0, std::ptr::null()) };
    let blob = content_key(&clean);
    Ok((FontBytes::new(clean), blob, ct))
}

/// Whether CoreText reads a sanitized face.
pub(crate) fn accepts(clean: &[u8]) -> bool {
    let data = CFData::from_bytes(clean);
    unsafe { CTFontManagerCreateFontDescriptorFromData(&data) }.is_some()
}

impl Default for CoreTextRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl FontResolver for CoreTextRegistry {
    fn face(&self, id: FaceId) -> &FaceInfo {
        &self.face_of(id).info
    }

    fn family(&mut self, family: &str, desc: &FontDesc) -> Option<FaceId> {
        self.sync_system();
        self.project_face(family, desc)
            .or_else(|| self.recorded_face(family, desc))
            .or_else(|| self.unrecorded_face(family, desc))
            .or_else(|| self.get_font_data(family, desc, true))
    }

    fn standard(&mut self, desc: &FontDesc) -> Option<FaceId> {
        self.sync_system();
        // Chrome's macOS default standard font (locale_settings_mac.grd).
        self.recorded_face("Times", desc)
            .or_else(|| self.get_font_data("Times", desc, true))
    }

    fn fallback_for_char(
        &mut self,
        desc: &FontDesc,
        ch: u32,
        primary: FaceId,
        emoji_presentation: bool,
    ) -> Option<FaceId> {
        // A character the project's own font drew for this one.
        let carried = |r: &mut Self, any: bool| {
            let ch = char::from_u32(ch)?;
            let of = &r.face_of(primary).info.postscript_name;
            let set = &r.current_set()?.set;
            let answer = if any {
                set.any_fallback(ch)
            } else {
                set.fallback(of, desc.weight, desc.italic, ch)
            };
            r.set_face(answer?)
        };
        if let Some(f) = carried(self, false) {
            return Some(f);
        }
        let installed = if emoji_presentation {
            match self.get_font_data("Apple Color Emoji", desc, true) {
                Some(f) => Some(f),
                None => self.alternate_for_char(desc, ch, primary),
            }
        } else {
            self.alternate_for_char(desc, ch, primary)
        };
        installed.or_else(|| carried(self, true))
    }

    fn last_resort(&mut self, desc: &FontDesc) -> Option<FaceId> {
        self.sync_system();
        self.recorded_face("Times", desc)
            .or_else(|| self.get_font_data("Times", desc, true))
            .or_else(|| self.get_font_data("Lucida Grande", desc, true))
    }

    fn variable_face(&mut self, family: &str) -> Option<FaceId> {
        self.sync_system();
        if let Some(face) = self.set_variable_face(family) {
            return Some(face);
        }
        if let Some(v) = self.variable.get(family) {
            return *v;
        }
        let source = match self.variable_source(family) {
            Some((data, blob)) => {
                let cfdata = CFData::from_bytes(data.as_slice());
                unsafe { CTFontManagerCreateFontDescriptorFromData(&cfdata) }.map(|desc| {
                    (data, blob, unsafe {
                        CTFont::with_font_descriptor(&desc, 16.0, std::ptr::null())
                    })
                })
            }
            None => self.installed_variable_source(family),
        };
        let face = source.map(|(data, blob, ct)| {
            self.blobs.insert(blob.clone(), data.clone());
            let cut = cut(family, &ct);
            let custom = Custom {
                data,
                index: 0,
                blob,
                web: None,
            };
            self.intern_cut(ct, false, false, Some(custom), cut)
        });
        self.variable.insert(family.to_string(), face);
        face
    }

    fn em_advance(&mut self, face: FaceId, size: f32) -> Option<f32> {
        let key = (face, size.to_bits());
        if let Some(v) = self.em_advances.get(&key) {
            return *v;
        }
        let f = self.face_of(face);
        let v = sbix_em_advance(&f.ct, f.info.data.as_slice(), f.info.index, size);
        self.em_advances.insert(key, v);
        v
    }

    fn sbix_metric_rect(&mut self, face: FaceId, glyph: u32, size: f32) -> Option<[f64; 4]> {
        let key = (face, glyph, size.to_bits());
        if let Some(v) = self.sbix_metrics.get(&key) {
            return *v;
        }
        let f = self.face_of(face);
        let v = if f.info.facts.has_sbix {
            sbix_metric_rect(&f.ct, glyph, size)
        } else {
            None
        };
        self.sbix_metrics.insert(key, v);
        v
    }
}

/// `BuildIdentifierKey` (character_fallback_cache.mm).
fn fallback_identifier(ct: &CTFont) -> Option<String> {
    let ps = unsafe { ct.post_script_name() }.to_string();
    if ps.is_empty() {
        return None;
    }
    if !ps.starts_with('.') {
        return Some(ps);
    }
    let desc = unsafe { ct.font_descriptor() };
    let attrs = unsafe { desc.attributes() };
    let attrs: &CFDictionary<CFString, CFType> = unsafe { attrs.cast_unchecked() };
    let usage = attrs
        .get(&cfstr("NSCTFontUIUsageAttribute"))?
        .downcast::<CFString>()
        .ok()?
        .to_string();
    let lang = attrs
        .get(&cfstr("CTFontDescriptorLanguageAttribute"))?
        .downcast::<CFString>()
        .ok()?
        .to_string();
    Some(format!("UIFONTUSAGE:{usage}-LANG:{lang}"))
}

/// CoreText's advance for a full-em glyph of a color (`sbix`) font, created
/// the way Skia's scaler creates its CTFont (`SkCTFontCreateExactCopy`:
/// optical size = the base font's size, tracking off).
fn sbix_em_advance(ct: &CTFont, data: &[u8], index: u32, size: f32) -> Option<f32> {
    use read_fonts::{FontRef, TableProvider};
    let font = FontRef::from_index(data, index).ok()?;
    let upem = font.head().ok()?.units_per_em();
    let hmtx = font.hmtx().ok()?;
    // A glyph whose advance is exactly one em.
    let n = font.maxp().ok()?.num_glyphs();
    let glyph =
        (0..n).find(|&g| hmtx.advance(read_fonts::types::GlyphId::new(g as u32)) == Some(upem))?;
    let exact = skia_exact_copy(ct, size);
    let glyphs = [glyph];
    let mut adv = [objc2_core_foundation::CGSize {
        width: 0.0,
        height: 0.0,
    }];
    unsafe {
        exact.advances_for_glyphs(
            objc2_core_text::CTFontOrientation::Horizontal,
            std::ptr::NonNull::new(glyphs.as_ptr() as *mut u16).unwrap(),
            adv.as_mut_ptr(),
            1,
        )
    };
    Some(adv[0].width as f32)
}

/// `CTFontGetBoundingRectsForGlyphs` for a glyph CoreText has no path for
/// (`CTFontCreatePathForGlyph` is null: Skia's `getPath` fails and Blink
/// falls back to the glyph's metrics), on the exact copy Skia's scaler
/// makes. `None` when CoreText has a path.
fn sbix_metric_rect(ct: &CTFont, glyph: u32, size: f32) -> Option<[f64; 4]> {
    let glyph = u16::try_from(glyph).ok()?;
    let exact = skia_exact_copy(ct, size);
    if unsafe { exact.path_for_glyph(glyph, std::ptr::null()) }.is_some() {
        return None;
    }
    let glyphs = [glyph];
    let rect = unsafe {
        exact.bounding_rects_for_glyphs(
            objc2_core_text::CTFontOrientation::Horizontal,
            std::ptr::NonNull::new(glyphs.as_ptr() as *mut u16).unwrap(),
            std::ptr::null_mut(),
            1,
        )
    };
    Some([
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    ])
}

/// `SkCTFontCreateExactCopy` as Skia's scaler uses it: optical size = the
/// base font's size, tracking off.
fn skia_exact_copy(ct: &CTFont, size: f32) -> CFRetained<CTFont> {
    let base = unsafe { ct.copy_with_attributes(size as f64, std::ptr::null(), None) };
    let opsz = CFNumber::new_f64(size as f64);
    let zero = CFNumber::new_i32(0);
    let attrs: CFRetained<CFDictionary<CFString, CFType>> = CFDictionary::from_slices(
        &[
            &*cfstr("NSCTFontOpticalSizeAttribute"),
            &*cfstr("NSCTFontUnscaledTrackingAttribute"),
        ],
        &[opsz.as_ref() as &CFType, zero.as_ref() as &CFType],
    );
    let desc = unsafe { CTFontDescriptor::with_attributes(attrs.as_opaque()) };
    unsafe { base.copy_with_attributes(size as f64, std::ptr::null(), Some(&desc)) }
}

/// The SF Pro family `ct` stands for: none when an installed one answered.
fn cut(family: &str, ct: &CTFont) -> Option<Cut> {
    let name = unsafe { ct.post_script_name() }.to_string();
    Cut::of(family).filter(|_| name.starts_with('.'))
}

fn system_monospace(desc: &FontDesc) -> CFRetained<CTFont> {
    let size = f64::from(desc.size);
    let weight = f64::from(to_ct_weight(desc.weight.clamp(100., 900.) as i32));
    let font = nsfont_to_ct(&NSFont::monospacedSystemFontOfSize_weight(size, weight));
    if desc.italic {
        let italic = CTFontSymbolicTraits::TraitItalic;
        if let Some(face) =
            unsafe { font.copy_with_symbolic_traits(size, std::ptr::null(), italic, italic) }
        {
            return face;
        }
    }
    font
}

fn nsfont_to_ct(f: &NSFont) -> CFRetained<CTFont> {
    // NSFont is toll-free bridged to CTFont.
    let ptr = f as *const NSFont as *const CTFont;
    // SAFETY: toll-free bridging; retain to produce an owned reference.
    unsafe { CFRetained::retain(std::ptr::NonNull::new_unchecked(ptr as *mut CTFont)) }
}

fn alternate_family(family: &str) -> Option<&'static str> {
    let f = family.to_ascii_lowercase();
    match f.as_str() {
        "courier" => Some("Courier New"),
        "courier new" => Some("Courier"),
        "times" => Some("Times New Roman"),
        "times new roman" => Some("Times"),
        "arial" => Some("Helvetica"),
        "helvetica" => Some("Arial"),
        _ => None,
    }
}

fn char_string(ch: u32) -> CFRetained<CFString> {
    let s = char::from_u32(ch)
        .map(|c| c.to_string())
        .unwrap_or_else(|| "\u{FFFD}".to_string());
    cfstr(&s)
}

/// `CreateCopyWithTraitsAndWeightFromFont`.
fn copy_with_traits_and_weight(
    font: &CTFont,
    traits: u32,
    weight: f32,
    size: f64,
) -> Option<CFRetained<CTFont>> {
    let family = unsafe { font.family_name() };
    if family.length() == 0 {
        return None;
    }
    let sym = CFNumber::new_i64(traits as i64);
    let w = CFNumber::new_f32(weight);
    let traits_dict: CFRetained<CFDictionary<CFString, CFType>> = CFDictionary::from_slices(
        &[unsafe { kCTFontSymbolicTrait }, unsafe {
            kCTFontWeightTrait
        }],
        &[sym.as_ref() as &CFType, w.as_ref() as &CFType],
    );
    let attrs: CFRetained<CFDictionary<CFString, CFType>> = CFDictionary::from_slices(
        &[unsafe { kCTFontFamilyNameAttribute }, unsafe {
            kCTFontTraitsAttribute
        }],
        &[family.as_ref() as &CFType, traits_dict.as_ref() as &CFType],
    );
    let desc = unsafe { CTFontDescriptor::with_attributes(attrs.as_opaque()) };
    Some(unsafe { CTFont::with_font_descriptor(&desc, size, std::ptr::null()) })
}

/// Index of the face whose PostScript name (name ID 6) matches one of `names`.
fn face_index(data: &[u8], names: &[&str]) -> Option<u32> {
    use read_fonts::{FileRef, TableProvider};
    let file = FileRef::new(data).ok()?;
    let fonts: Vec<_> = file.fonts().collect();
    for (i, f) in fonts.iter().enumerate() {
        let Ok(f) = f else { continue };
        let Ok(name) = f.name() else { continue };
        for rec in name.name_record() {
            if rec.name_id().to_u16() != 6 {
                continue;
            }
            if let Ok(s) = rec.string(name.string_data()) {
                let s = s.to_string();
                if names.iter().any(|n| *n == s) {
                    return Some(i as u32);
                }
            }
        }
    }
    if fonts.len() == 1 { Some(0) } else { None }
}

fn synthesized_hyphens(ct: &CTFont, data: &[u8], index: u32) -> [Option<u16>; 2] {
    [0x2010, 0x2011].map(|ch| hyphen_glyph(ct, data, index, ch))
}

/// The glyph CoreText maps a hyphen code point to when the cmap lacks it
/// (Skia's `unicharToGlyph`), or `None` when the cmap has it.
fn hyphen_glyph(ct: &CTFont, data: &[u8], index: u32, ch: u32) -> Option<u16> {
    use read_fonts::{FontRef, TableProvider};
    let font = FontRef::from_index(data, index).ok()?;
    if font
        .cmap()
        .ok()
        .and_then(|c| c.map_codepoint(ch))
        .is_some_and(|g| g.to_u32() != 0)
    {
        return None;
    }
    let units = [ch as u16];
    let mut glyph = [0u16; 1];
    let ok = unsafe {
        ct.glyphs_for_characters(
            std::ptr::NonNull::new(units.as_ptr() as *mut u16).unwrap(),
            std::ptr::NonNull::new(glyph.as_mut_ptr()).unwrap(),
            1,
        )
    };
    if ok && glyph[0] != 0 {
        Some(glyph[0])
    } else {
        None
    }
}

/// Builds an sfnt from `CTFontCopyTable` for every available table.
fn sfnt_from_tables(ct: &CTFont) -> Vec<u8> {
    let tags = unsafe { ct.available_tables(objc2_core_text::CTFontTableOptions(0)) };
    let mut tables: Vec<(u32, Vec<u8>)> = Vec::new();
    if let Some(tags) = tags {
        for i in 0..tags.len() {
            // The array stores tags as raw integers, not CF objects.
            let raw = unsafe { tags.value_at_index(i as isize) } as usize as u32;
            if let Some(data) = unsafe { ct.table(raw, CTFontTableOptions(0)) } {
                tables.push((raw, data.to_vec()));
            }
        }
    }
    build_sfnt(&mut tables)
}

#[cfg(test)]
mod memory_usage_tests {
    use super::{FontBytes, unique_font_bytes};

    #[test]
    fn shared_font_payload_is_counted_once_across_registry_views() {
        let system_file = FontBytes::new(vec![0; 10]);
        let blob_view = system_file.clone();
        let separate_font = FontBytes::new(vec![0; 7]);
        assert_eq!(
            unique_font_bytes([&system_file, &blob_view, &separate_font]),
            17
        );
    }
}

#[cfg(test)]
mod snapshot_tests {
    #[test]
    fn only_files_no_user_can_rewrite_are_mapped() {
        let system = std::path::Path::new("/System/Library/Fonts/Helvetica.ttc");
        if let Ok(meta) = system.metadata() {
            assert!(super::mappable_font_file(system, &meta));
        }
        // A root-owned file nobody else may write.
        let root = std::path::Path::new("/etc/hosts");
        let meta = root.metadata().unwrap();
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            super::mappable_font_file(root, &meta),
            meta.uid() == 0 && meta.mode() & 0o022 == 0
        );
        // The user's own files are read into memory.
        let path = std::env::temp_dir().join(format!("pm-font-mappable-{}", std::process::id()));
        std::fs::write(&path, b"user font").unwrap();
        assert!(!super::mappable_font_file(&path, &path.metadata().unwrap()));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn registries_share_copies_but_file_replacement_keeps_old_bytes_immutable() {
        let path = std::env::temp_dir().join(format!("pm-font-snapshot-{}", std::process::id()));
        std::fs::write(&path, b"original font snapshot").unwrap();
        let first = super::font_file_snapshot(&path, &path.metadata().unwrap()).unwrap();
        let shared = super::font_file_snapshot(&path, &path.metadata().unwrap()).unwrap();
        assert_eq!(first.id(), shared.id());
        let replacement = path.with_extension("replacement");
        std::fs::write(&replacement, b"replaced font snapshot").unwrap();
        std::fs::rename(replacement, &path).unwrap();
        let next = super::font_file_snapshot(&path, &path.metadata().unwrap()).unwrap();
        assert_ne!(first.id(), next.id());
        assert_eq!(first.as_slice(), b"original font snapshot");
        assert_eq!(next.as_slice(), b"replaced font snapshot");
        std::fs::remove_file(path).unwrap();
    }
}

/// Files of the installed faces whose family, display or PostScript name is
/// `family`, Regular faces first, then by PostScript name.
fn installed_family_files(family: &str) -> Vec<PathBuf> {
    objc2::rc::autoreleasepool(|_| {
        let normalize = |s: &str| {
            s.trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .to_lowercase()
        };
        let key = normalize(family);
        if key.is_empty() {
            return vec![];
        }
        let all = unsafe { CTFontCollection::from_available_fonts(None) };
        let Some(list) = (unsafe { all.matching_font_descriptors() }) else {
            return vec![];
        };
        // SAFETY: the array holds CTFontDescriptors.
        let list: CFRetained<CFArray<CTFontDescriptor>> = unsafe { CFRetained::cast_unchecked(list) };
        let mut candidates: Vec<(String, bool, PathBuf)> = Vec::new();
        for desc in list.iter() {
            let string = |k: &CFString| {
                unsafe { desc.attribute(k) }
                    .and_then(|v| v.downcast::<CFString>().ok())
                    .map(|s| s.to_string())
            };
            let ps = string(unsafe { kCTFontNameAttribute }).unwrap_or_default();
            let names = [
                string(unsafe { kCTFontFamilyNameAttribute }),
                string(unsafe { kCTFontDisplayNameAttribute }),
                Some(ps.clone()),
            ];
            if !names.iter().flatten().any(|n| normalize(n) == key) {
                continue;
            }
            let style = string(unsafe { kCTFontStyleNameAttribute })
                .or_else(|| string(unsafe { kCTFontDisplayNameAttribute }))
                .unwrap_or_default();
            let Some(path) = unsafe { desc.attribute(kCTFontURLAttribute) }
                .and_then(|u| u.downcast::<CFURL>().ok())
                .and_then(|u| u.to_file_path())
            else {
                continue;
            };
            candidates.push((ps, style.to_lowercase().contains("regular"), path));
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0));
        candidates.sort_by_key(|c| !c.1);
        if candidates.is_empty() && Cut::of(&key) == Some(Cut::Pro) {
            return vec![san_francisco::FILE.into()];
        }
        candidates.into_iter().map(|(_, _, path)| path).collect()
    })
}

/// What an installed family offers for variation (`inspectFont`): `None` when
/// no installed face has that family, else the axes of its first variable
/// face (empty for a static family).
pub fn installed_family_axes(family: &str) -> Option<Vec<crate::font::Axis>> {
    let files = installed_family_files(family);
    if files.is_empty() {
        // Styles of the Mac's own, each of them fixed.
        let system = Cut::of(family).is_some() || family.trim().eq_ignore_ascii_case("SF Mono");
        return system.then(Vec::new);
    }
    for path in files {
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let Ok(file) = read_fonts::FileRef::new(data.as_slice()) else {
            continue;
        };
        for i in 0..file.fonts().count() {
            let axes = crate::font::axes(data.as_slice(), i as u32);
            if !axes.is_empty() {
                return Some(if path == Path::new(san_francisco::FILE) {
                    Cut::Pro.axes(axes)
                } else {
                    axes
                });
            }
        }
    }
    Some(vec![])
}

#[cfg(test)]
mod family_axes_tests {
    #[test]
    fn installed_families_report_their_variation_axes() {
        // Skia ships variable with macOS; Helvetica is static.
        let skia = super::installed_family_axes("Skia").expect("Skia is installed");
        let tags: Vec<u32> = skia.iter().map(|a| a.tag).collect();
        assert!(tags.contains(&crate::font::WGHT), "{tags:x?}");
        assert!(super::installed_family_axes("Helvetica").is_some_and(|a| a.is_empty()));
        assert!(super::installed_family_axes("No Such Family 7f3a").is_none());
        // Apple's own are here whether or not its download was installed.
        let tags = |family: &str| {
            let axes = super::installed_family_axes(family).expect(family);
            axes.iter().map(|a| (a.tag, a.max)).collect::<Vec<_>>()
        };
        assert!(tags("SF Pro").contains(&(crate::font::OPSZ, 28.0)), "{:?}", tags("SF Pro"));
        assert_eq!(tags("SF Pro").len(), 3);
        assert!(tags("SF Pro Display").is_empty() && tags("SF Mono").is_empty());
    }
}
