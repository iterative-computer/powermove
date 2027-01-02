//! Linux font discovery. Fontconfig suggests script fallbacks only. A family
//! request has to match a name in the file itself, including localized names.
use super::{
    FontMemoryUsage, ProjectDescriptors, ProjectStyle, content_key, select_face, web_synthesis,
};
use crate::answers::{Answers, Query, answer_batch};
use crate::file_version::FileVersion;
use crate::font::{self, Axis, FaceFacts, FaceId, FaceInfo, FontBytes, FontDesc, FontResolver};
use crate::host::FontOrigin;
use crate::project_fonts::{FontSet, SetAnswer, apple_file};
use crate::system_fonts;
use fontique::{Collection, CollectionOptions, GenericFamily, SourceKind};
use icu_properties::{PropertyNamesShort, props::Script};
use read_fonts::{FileRef, TableProvider};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::SystemTime;

// Some advances differ between the designer’s Inter Variable and Google’s
// Inter. Keep the latter for projects so existing titles wrap as before.
const UI_INTER: &[&[u8]] = &[
    include_bytes!("../../fonts/inter/InterVariable.ttf"),
    include_bytes!("../../fonts/inter/InterVariable-Italic.ttf"),
];

/// GPUI shares the project registry's other families.
pub fn interface_fonts() -> impl Iterator<Item = &'static [u8]> {
    UI_INTER.iter().chain(&BUNDLED_FONTS[2..]).copied()
}

/// Files available for project text. A `static`, so a program holds them once:
/// a `const` is copied into every crate that names it.
pub static BUNDLED_FONTS: &[&[u8]] = &[
    include_bytes!("../../fonts/inter-project/Inter.ttf"),
    include_bytes!("../../fonts/inter-project/Inter-Italic.ttf"),
    include_bytes!("../../fonts/jetbrainsmono/JetBrainsMono.ttf"),
    include_bytes!("../../fonts/jetbrainsmono/JetBrainsMono-Italic.ttf"),
    include_bytes!("../../fonts/notosans/NotoSans.ttf"),
    include_bytes!("../../fonts/notosansarabic/NotoSansArabic.ttf"),
    include_bytes!("../../fonts/notosanshebrew/NotoSansHebrew.ttf"),
    include_bytes!("../../fonts/notosansdevanagari/NotoSansDevanagari.ttf"),
    include_bytes!("../../fonts/notosansbengali/NotoSansBengali.ttf"),
    include_bytes!("../../fonts/notosanstamil/NotoSansTamil.ttf"),
    include_bytes!("../../fonts/notosanstelugu/NotoSansTelugu.ttf"),
    include_bytes!("../../fonts/notosansthai/NotoSansThai.ttf"),
    include_bytes!("../../fonts/notosanssymbols2/NotoSansSymbols2-Regular.ttf"),
    include_bytes!("../../fonts/notocjk/NotoSansCJK-Regular.ttc"),
    include_bytes!("../../fonts/notoemoji/NotoColorEmoji.ttf"),
];

static PROCESS: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

pub(crate) fn scope_process(path: &Path, register: bool) -> Result<(), String> {
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let changed = if register {
        let data = std::fs::read(&path).map_err(|e| e.to_string())?;
        if FileRef::new(&data).is_err() || apple_file(&data) {
            return Err("Cannot register this font file".into());
        }
        PROCESS.lock().unwrap().insert(path)
    } else {
        PROCESS.lock().unwrap().remove(&path)
    };
    if changed {
        system_fonts::changed();
    }
    Ok(())
}

fn files(collection: &mut Collection) -> BTreeSet<PathBuf> {
    let mut paths = PROCESS.lock().unwrap().clone();
    let ids: Vec<_> = collection.family_ids().collect();
    for id in ids {
        if let Some(family) = collection.family(id) {
            for font in family.fonts() {
                if let SourceKind::Path(path) = font.source().kind() {
                    paths.insert(path.to_path_buf());
                }
            }
        }
    }
    paths
}

pub(crate) fn available_files() -> Vec<PathBuf> {
    files(&mut installed()).into_iter().collect()
}

/// The installed fonts as fontconfig lists them, read once and again only
/// when one of its files or font folders changed: reading takes some
/// milliseconds, and every edit, job and registry asks. A change met here
/// is told like any other ([`system_fonts::changed`]), so call it without a
/// lock a listener may want.
fn installed() -> Collection {
    static READ: Mutex<Option<(Places, Collection)>> = Mutex::new(None);
    let mut read = READ.lock().unwrap();
    if let Some((places, collection)) = read.as_ref()
        && places.iter().all(|(path, then)| changed_at(path) == *then)
    {
        return collection.clone();
    }
    // Looked at before the fonts are read: a change meanwhile is seen next time.
    let places = places();
    let collection = Collection::new(CollectionOptions::default());
    let again = read.replace((places, collection.clone())).is_some();
    drop(read);
    if again {
        system_fonts::changed();
    }
    collection
}

/// Fontconfig's own files and the folders it looks for fonts in, there or
/// not, each with when it last changed.
type Places = Vec<(PathBuf, Option<SystemTime>)>;

fn changed_at(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn places() -> Places {
    use fontconfig_sys as fc;
    let mut places = Places::new();
    // SAFETY: the configuration is ours until destroyed, each list until
    // done, and a name until the next one is asked for.
    unsafe {
        let config = fc::FcInitLoadConfigAndFonts();
        if config.is_null() {
            return places;
        }
        for list in [
            fc::FcConfigGetConfigFiles(config),
            fc::FcConfigGetFontDirs(config),
        ] {
            if list.is_null() {
                continue;
            }
            while let Some(name) = fc::FcStrListNext(list).as_ref() {
                let name = CStr::from_ptr(std::ptr::from_ref(name).cast()).to_bytes();
                let path = PathBuf::from(OsStr::from_bytes(name));
                let then = changed_at(&path);
                places.push((path, then));
            }
            fc::FcStrListDone(list);
        }
        fc::FcConfigDestroy(config);
    }
    places
}

#[derive(Clone, Hash, Eq, PartialEq)]
enum Source {
    Bundle(usize),
    File(PathBuf, FileVersion),
}

impl Source {
    fn read(&self) -> Option<FontBytes> {
        match self {
            Self::Bundle(i) => Some(FontBytes::from_shared(Arc::new(BUNDLED_FONTS[*i]))),
            Self::File(path, version) => {
                // Also when it's another file by now: that is how anyone
                // hears that the fonts changed.
                system_fonts::note_read(path, *version);
                let data = std::fs::read(path).ok()?;
                if FileVersion::of(path)? != *version {
                    return None;
                }
                Some(FontBytes::new(data))
            }
        }
    }
}

struct Entry {
    source: Source,
    index: u32,
    ps: String,
    style: ProjectDescriptors,
    axes: Vec<Axis>,
}

#[derive(Default)]
struct Index {
    entries: Vec<Entry>,
    names: HashMap<String, Vec<usize>>,
    families: BTreeSet<String>,
}

impl Index {
    fn add(&mut self, source: Source, data: &[u8]) {
        let Ok(file) = FileRef::new(data) else { return };
        if apple_file(data) {
            return;
        }
        for (index, face) in file.fonts().enumerate() {
            let Ok(face) = face else { continue };
            let names = font::names(&face, |id| matches!(id, 1 | 4 | 6 | 16 | 21));
            let Some(family) = names
                .iter()
                .filter(|n| matches!(n.id, 1 | 16))
                .max_by_key(|n| (n.id, n.english))
            else {
                continue;
            };
            let axes = font::axes(data, index as u32);
            if axes.iter().any(|a| a.min > a.max) {
                continue;
            }
            self.families.insert(family.text.clone());
            let mut unique = HashSet::new();
            for name in &names {
                let key = name.text.trim().to_lowercase();
                if !key.is_empty() && unique.insert(key.clone()) {
                    self.names.entry(key).or_default().push(self.entries.len());
                }
            }
            let os = face.os2().ok();
            let weight = os.as_ref().map_or(400., |t| t.us_weight_class() as f32);
            let italic = os.is_some_and(|t| t.fs_selection().bits() & 0x201 != 0);
            let range = |tag, default| {
                axes.iter()
                    .find(|a| a.tag == tag)
                    .map_or((default, default), |a| (a.min, a.max))
            };
            let style = ProjectDescriptors {
                weight: range(font::WGHT, weight),
                stretch: range(font::WDTH, 100.),
                style: if italic {
                    ProjectStyle::Italic
                } else {
                    ProjectStyle::Normal
                },
            };
            self.entries.push(Entry {
                source: source.clone(),
                index: index as u32,
                ps: names
                    .iter()
                    .find(|n| n.id == 6)
                    .unwrap_or(family)
                    .text
                    .clone(),
                style,
                axes,
            });
        }
    }

    fn family(&self, name: &str) -> impl Iterator<Item = &Entry> {
        self.names
            .get(&name.trim().to_lowercase())
            .into_iter()
            .flatten()
            .map(|i| &self.entries[*i])
    }
}

struct Catalog {
    epoch: u64,
    installed: Index,
    bundle: Index,
}

impl Catalog {
    fn new(collection: &mut Collection) -> Self {
        let epoch = system_fonts::epoch();
        let mut bundle = Index::default();
        for (i, data) in BUNDLED_FONTS.iter().enumerate() {
            bundle.add(Source::Bundle(i), data);
        }
        let mut installed = Index::default();
        for path in files(collection) {
            if let Some(v) = FileVersion::of(&path)
                && let Ok(bytes) = std::fs::read(&path)
                && FileVersion::of(&path) == Some(v)
            {
                installed.add(Source::File(path, v), &bytes);
            }
        }
        Self {
            epoch,
            installed,
            bundle,
        }
    }

    fn current() -> Arc<Self> {
        static CACHE: Mutex<Option<Arc<Catalog>>> = Mutex::new(None);
        let known = |cache: &Option<Arc<Catalog>>| {
            cache
                .clone()
                .filter(|catalog| catalog.epoch == system_fonts::epoch())
        };
        if let Some(catalog) = known(&CACHE.lock().unwrap()) {
            return catalog;
        }
        let mut collection = installed();
        let mut cache = CACHE.lock().unwrap();
        if let Some(catalog) = known(&cache) {
            return catalog;
        }
        let catalog = Arc::new(Self::new(&mut collection));
        *cache = Some(catalog.clone());
        catalog
    }
}

pub fn installed_family_axes(name: &str) -> Option<Vec<Axis>> {
    let catalog = Catalog::current();
    catalog
        .bundle
        .family(name)
        .chain(catalog.installed.family(name))
        .max_by_key(|f| !f.axes.is_empty())
        .map(|f| f.axes.clone())
}

#[derive(PartialEq, Eq, Hash)]
struct FaceKey {
    project: u64,
    blob: String,
    index: u32,
    coords: Vec<(u32, u32)>,
    bold: bool,
    italic: bool,
    custom: bool,
}

/// The face ids in old answers stay valid while their project is open.
pub struct LinuxRegistry {
    collection: Collection,
    catalog: Arc<Catalog>,
    project: Option<Arc<FontSet>>,
    projects: HashMap<u64, Weak<FontSet>>,
    files: HashMap<Source, (String, FontBytes)>,
    faces: BTreeMap<FaceId, FaceInfo>,
    ids: HashMap<FaceKey, FaceId>,
    next: FaceId,
}

impl LinuxRegistry {
    pub fn new() -> Self {
        Self {
            collection: installed(),
            catalog: Catalog::current(),
            project: None,
            projects: HashMap::new(),
            files: HashMap::new(),
            faces: BTreeMap::new(),
            ids: HashMap::new(),
            next: 0,
        }
    }

    pub fn generation(&self) -> u64 {
        system_fonts::epoch()
    }

    pub fn family_names(&self) -> Vec<String> {
        let catalog = Catalog::current();
        let mut names: Vec<_> = catalog
            .installed
            .families
            .union(&catalog.bundle.families)
            .cloned()
            .collect();
        names.sort_by_cached_key(|name| name.to_lowercase());
        names
    }

    pub fn use_fonts(&mut self, set: Option<&Arc<FontSet>>) {
        self.project = set.cloned();
        if let Some(set) = set {
            self.projects.insert(set.version(), Arc::downgrade(set));
        }
        let previous = self.projects.len();
        self.projects.retain(|_, weak| weak.strong_count() > 0);
        if previous == self.projects.len() {
            return;
        }
        self.ids.retain(|key, id| {
            if key.project == 0 || self.projects.contains_key(&key.project) {
                true
            } else {
                self.faces.remove(id);
                false
            }
        });
    }

    pub fn answer(&mut self, queries: &[Query]) -> Result<Answers, String> {
        for q in queries {
            if let Query::Fallback { primary: id, .. }
            | Query::EmAdvance { face: id, .. }
            | Query::SbixMetric { face: id, .. } = q
                && !self.faces.contains_key(id)
            {
                return Err(format!("unknown face {id}"));
            }
        }
        Ok(answer_batch(self, queries))
    }

    pub fn blob(&self, key: &str) -> Option<FontBytes> {
        self.faces
            .values()
            .find(|f| f.blob == key)
            .map(|f| f.data.clone())
    }

    pub fn origin(&self, _: &str) -> FontOrigin {
        FontOrigin::default()
    }

    pub fn memory_usage(&self) -> FontMemoryUsage {
        let bytes = |b: &FontBytes| b.as_slice().len() as u64;
        let mut seen = HashSet::new();
        let mut project_faces = 0;
        let mut project_face_bytes = 0;
        for project in self.projects.values().filter_map(Weak::upgrade) {
            for face in project.faces() {
                project_faces += 1;
                project_face_bytes += bytes(&face.data);
            }
        }
        let unique = self
            .faces
            .values()
            .filter(|f| seen.insert(f.data.id()))
            .map(|f| bytes(&f.data))
            .sum();
        FontMemoryUsage {
            files: self.files.len(),
            file_bytes: self.files.values().map(|(_, b)| bytes(b)).sum(),
            faces: self.faces.len(),
            face_bytes: self.faces.values().map(|f| bytes(&f.data)).sum(),
            project_faces,
            project_face_bytes,
            blobs: seen.len(),
            blob_bytes: unique,
            unique_full_bytes: unique,
            total_unique_payload_bytes: unique,
            ..Default::default()
        }
    }

    fn sync(&mut self) {
        if self.catalog.epoch != system_fonts::epoch() {
            self.collection = installed();
            self.catalog = Catalog::current();
            self.files.clear();
        }
    }

    fn intern(&mut self, project: u64, mut info: FaceInfo) -> FaceId {
        let coords = info.coords.iter().map(|(t, v)| (*t, v.to_bits())).collect();
        let key = FaceKey {
            project,
            blob: info.blob.clone(),
            index: info.index,
            coords,
            bold: info.synthetic_bold,
            italic: info.synthetic_italic,
            custom: info.custom,
        };
        *self.ids.entry(key).or_insert_with(|| {
            let id = self.next;
            self.next += 1;
            info.facts = FaceFacts::of(info.data.as_slice(), info.index);
            info.typeface_key = format!("{}:{}:{:?}", info.blob, info.index, info.coords);
            info.fallback_key = Some(info.postscript_name.clone());
            self.faces.insert(id, info);
            id
        })
    }

    fn carried(&mut self, answer: SetAnswer, custom: bool) -> Option<FaceId> {
        let set = self.project.as_ref()?;
        let f = &set.faces()[answer.face];
        let d = &f.file.descriptors;
        let info = FaceInfo {
            data: f.data.clone(),
            index: f.file.face_index,
            blob: f.file.sha256[..32].into(),
            coords: if custom { vec![] } else { d.coords() },
            synthetic_bold: answer.synthetic_bold,
            synthetic_italic: answer.synthetic_italic,
            custom,
            web: None,
            synthesized_hyphens: [None; 2],
            postscript_name: d.postscript_name.clone(),
            typeface_key: String::new(),
            fallback_key: None,
            cut: None,
            facts: Default::default(),
        };
        Some(self.intern(set.version(), info))
    }

    fn local(
        &mut self,
        name: &str,
        desc: &FontDesc,
        bundle: bool,
        variable: bool,
    ) -> Option<FaceId> {
        let index = if bundle {
            &self.catalog.bundle
        } else {
            &self.catalog.installed
        };
        let choices: Vec<_> = index
            .family(name)
            .filter(|f| !variable || !f.axes.is_empty())
            .collect();
        let styles: Vec<_> = choices.iter().map(|f| f.style).collect();
        let f = choices[select_face(&styles, desc)?];
        if !self.files.contains_key(&f.source) {
            let bytes = f.source.read()?;
            self.files
                .insert(f.source.clone(), (content_key(bytes.as_slice()), bytes));
        }
        let (blob, data) = self.files.get(&f.source)?;
        let mut coords = Vec::new();
        let (bold, mut italic) = web_synthesis(&f.style, desc);
        if !variable {
            for axis in &f.axes {
                let value = match axis.tag {
                    font::WGHT => desc.weight,
                    font::SLNT if desc.italic => {
                        italic = false;
                        -14.
                    }
                    tag if tag == font::tag("ital") && desc.italic => {
                        italic = false;
                        1.
                    }
                    _ => continue,
                };
                coords.push((axis.tag, value.clamp(axis.min, axis.max)));
            }
        }
        let info = FaceInfo {
            data: data.clone(),
            index: f.index,
            blob: blob.clone(),
            coords,
            synthetic_bold: bold,
            synthetic_italic: italic,
            custom: variable,
            web: None,
            synthesized_hyphens: [None; 2],
            postscript_name: f.ps.clone(),
            typeface_key: String::new(),
            fallback_key: None,
            cut: None,
            facts: Default::default(),
        };
        Some(self.intern(0, info))
    }
}

impl Default for LinuxRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl FontResolver for LinuxRegistry {
    fn face(&self, id: FaceId) -> &FaceInfo {
        &self.faces[&id]
    }

    fn family(&mut self, name: &str, desc: &FontDesc) -> Option<FaceId> {
        self.sync();
        if let Some(set) = &self.project {
            if let Some(answer) = set.asked(name, desc.weight, desc.italic) {
                return self.carried(answer, false);
            }
            if let Some(face) = set.nearest(name, desc.weight, desc.italic) {
                let d = &set.faces()[face].file.descriptors;
                let answer = SetAnswer {
                    face,
                    synthetic_bold: desc.weight >= 600. && d.weight < 600.,
                    synthetic_italic: desc.italic && !d.italic,
                };
                return self.carried(answer, false);
            }
        }
        self.local(name, desc, true, false)
            .or_else(|| self.local(name, desc, false, false))
    }

    fn standard(&mut self, desc: &FontDesc) -> Option<FaceId> {
        self.sync();
        self.local("Inter", desc, true, false)
    }

    fn last_resort(&mut self, desc: &FontDesc) -> Option<FaceId> {
        self.standard(desc)
    }

    fn variable_face(&mut self, name: &str) -> Option<FaceId> {
        self.sync();
        if let Some(face) = self.project.as_ref().and_then(|set| set.variable(name)) {
            return self.carried(
                SetAnswer {
                    face,
                    synthetic_bold: false,
                    synthetic_italic: false,
                },
                true,
            );
        }
        let desc = FontDesc {
            weight: 400.,
            italic: false,
            size: 16.,
        };
        self.local(name, &desc, true, true)
            .or_else(|| self.local(name, &desc, false, true))
    }

    fn fallback_for_char(
        &mut self,
        desc: &FontDesc,
        ch: u32,
        primary: FaceId,
        emoji: bool,
    ) -> Option<FaceId> {
        self.sync();
        let c = char::from_u32(ch)?;
        if let Some(set) = &self.project {
            let ps = &self.face(primary).postscript_name;
            if let Some(answer) = set
                .fallback(ps, desc.weight, desc.italic, c)
                .or_else(|| set.any_fallback(c))
            {
                return self.carried(answer, false);
            }
        }
        let emoji = emoji || crate::blink::chars::is_emoji_emoji_default(ch);
        let script =
            PropertyNamesShort::<Script>::new().get_locale_script(crate::blink::chars::script(ch));
        let mut ids = Vec::new();
        if emoji {
            ids.extend(self.collection.generic_families(GenericFamily::Emoji));
        } else if let Some(script) = script
            .as_ref()
            .and_then(|s| s.as_str().parse::<fontique::Script>().ok())
        {
            ids.extend(self.collection.fallback_families(script));
        }
        for family in ids {
            let Some(name) = self.collection.family_name(family).map(str::to_owned) else {
                continue;
            };
            if let Some(id) = self.local(&name, desc, false, false)
                && (!emoji || self.face(id).facts.has_color_table)
                && font::has_glyph(self.face(id), ch)
            {
                return Some(id);
            }
        }
        // Try the script's own family first. This also selects the right
        // regional face in the CJK collection before searching by coverage.
        let preferred = match script.as_ref().map(|s| s.as_str()) {
            _ if emoji => "Noto Color Emoji",
            Some("Hani") => "Noto Sans CJK SC",
            Some("Hang") => "Noto Sans CJK KR",
            Some("Hira" | "Kana") => "Noto Sans CJK JP",
            Some("Arab") => "Noto Sans Arabic",
            Some("Hebr") => "Noto Sans Hebrew",
            Some("Deva") => "Noto Sans Devanagari",
            Some("Beng") => "Noto Sans Bengali",
            Some("Taml") => "Noto Sans Tamil",
            Some("Telu") => "Noto Sans Telugu",
            Some("Thai") => "Noto Sans Thai",
            _ => "Noto Sans",
        };
        if let Some(id) = self.local(preferred, desc, true, false)
            && font::has_glyph(self.face(id), ch)
        {
            return Some(id);
        }
        let catalog = self.catalog.clone();
        for name in &catalog.bundle.families {
            if name != preferred
                && name.starts_with("Noto Sans")
                && let Some(id) = self.local(name, desc, true, false)
                && font::has_glyph(self.face(id), ch)
            {
                return Some(id);
            }
        }
        None
    }
}
