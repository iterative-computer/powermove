//! The fonts an open project carries, and which ones it uses.
//!
//! [`ProjectFontHost`] is the one place that knows both. A project opens with
//! the font files its `.pmv` or its shared folder holds: each is checked
//! against the hash its lock names, read only through `pm_text`'s font gate,
//! kept in `<profile>/font-cache/`, and given to the font registry for that
//! project alone. When it is saved or pushed, [`ProjectFontHost::lock`] asks
//! the registry the questions its text asks and names every face that
//! answered. When it closes, all of it is forgotten.
//!
//! A project's own font file always wins over the same family installed
//! here, so its lock is the same on every Mac that has it open. One of
//! Apple's fonts keeps the version the project was made with until
//! [`ProjectFontHost::accept`], for the same reason.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use pm_eval::captions::{frame_style, measure_content};
use pm_eval::node::{array, member, string};
use pm_model::{Document, Node, NodeKind};
use pm_text::answers::{Answers, Query, ReplayResolver};
use pm_text::compat::TextContent;
use pm_text::compat::canvas::{CanvasFont, canvas_font};
use pm_text::font::{FaceId, FaceInfo, FontBytes, FontDesc, FontResolver};
use pm_text::host::{FontBroker, FontOrigin};
use pm_text::new_text::PREFERRED;
use pm_text::san_francisco::Cut;
use pm_text::project_fonts::{
    Asked, Descriptors, Fallback, FileFace, FontNotice, FontReport, FontSet, FontsLock, LockedFace,
    MAX_FONT_BYTES, Problem, Refused, add_fallback, is_apples, sha256_hex, system_font,
};
use serde_json::Value;

use crate::font_warm::candidates;

/// How long a question waits for the main thread to take it up. A save does
/// not wait longer for a busy app: it keeps the fonts it had.
const TAKE_UP: Duration = Duration::from_secs(5);
/// Layers a notice names.
const MAX_NAMED: usize = 24;
/// Distinct fonts extensions' own drawing is remembered for, per project.
const MAX_DRAWN: usize = 256;

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `<profile>/font-cache`: each font file once, named by its hash. What was
/// used longest ago goes when it grows large and nothing names it
/// (`pm-project-history`).
#[derive(Clone, Debug)]
pub struct FontCache {
    dir: PathBuf,
}

impl FontCache {
    pub fn of_profile(profile: &Path) -> Self {
        FontCache {
            dir: profile.join("font-cache"),
        }
    }

    pub fn path(&self, sha256: &str) -> PathBuf {
        self.dir.join(sha256)
    }

    /// The file, when it is there whole.
    pub fn read(&self, sha256: &str) -> Option<Vec<u8>> {
        if !pm_text::project_fonts::is_sha256(sha256) {
            return None;
        }
        let path = self.path(sha256);
        let size = std::fs::metadata(&path).ok()?.len();
        if size > MAX_FONT_BYTES as u64 {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        (sha256_hex(&bytes) == sha256).then_some(bytes)
    }

    /// Keeps `bytes`, whose hash the caller took.
    pub fn keep(&self, sha256: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
        let path = self.path(sha256);
        // Said first: one used now is not cleaned up meanwhile.
        if let Ok(file) = std::fs::File::open(&path) {
            let _ = file.set_modified(std::time::SystemTime::now());
        }
        if self.read(sha256).is_some() {
            return Ok(path);
        }
        std::fs::create_dir_all(&self.dir)?;
        let staged = self.dir.join(format!(
            ".{sha256}.{}.{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let written = std::fs::write(&staged, bytes).and_then(|()| std::fs::rename(&staged, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        written.map(|()| path)
    }
}

/// The profile's cache, which jobs read their project's fonts from.
static CACHE: Mutex<Option<FontCache>> = Mutex::new(None);

/// One font file of a project.
#[derive(Clone)]
pub struct LockedFile {
    pub sha256: String,
    /// Where the profile keeps it.
    pub path: PathBuf,
    pub bytes: FontBytes,
}

/// What a project's text is drawn with.
#[derive(Clone, Default)]
pub struct LockedFonts {
    pub lock: FontsLock,
    /// Every file the lock names, once each.
    pub files: Vec<LockedFile>,
    /// What is missing or different here, and drawn with something else.
    pub report: FontReport,
}

#[derive(Default)]
struct Project {
    /// What it carries, as last opened, pulled or saved.
    lock: FontsLock,
    /// Faces only steps to go back to use.
    undo: FontsLock,
    refused: Vec<Refused>,
    report: FontReport,
    /// Fonts extensions drew text with, and the characters.
    drawn: BTreeMap<Drawn, BTreeSet<char>>,
}

/// A font an extension or a model chose at draw time.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Drawn {
    #[cfg(all(target_os = "linux", feature = "kernel"))]
    model: Option<String>,
    family: String,
    /// `f32` bits.
    weight: u32,
    italic: bool,
}

/// The open projects' fonts.
pub struct ProjectFontHost {
    broker: FontBroker,
    cache: FontCache,
    projects: Mutex<HashMap<u64, Project>>,
    /// Font files met, by [`FontBytes::id`] and face: reading and judging
    /// one again at every save would cost its whole length.
    known: Mutex<HashMap<(u64, u32), Known>>,
}

#[derive(Clone)]
enum Known {
    Apples,
    File(String),
}

impl ProjectFontHost {
    /// `broker`: the app's own, which every renderer asks.
    pub fn new(broker: FontBroker, profile: &Path) -> Arc<Self> {
        *guard(&CACHE) = Some(FontCache::of_profile(profile));
        let host = Arc::new(ProjectFontHost {
            broker,
            cache: FontCache::of_profile(profile),
            projects: Mutex::default(),
            known: Mutex::default(),
        });
        #[cfg(all(target_os = "linux", feature = "kernel"))]
        {
            let weak = Arc::downgrade(&host);
            host.broker.set_model_text(Arc::new(move |id, code, family, weight, text| {
                let Some(host) = weak.upgrade() else { return };
                let key = Drawn {
                    model: Some(code.to_owned()),
                    family: family.unwrap_or_default().into(),
                    weight: weight.to_bits(),
                    italic: false,
                };
                host.remember(id, key, text);
            }));
        }
        host
    }

    /// The fonts missing or different in an open project, as last looked at.
    pub fn report(&self, doc_id: u64) -> FontReport {
        guard(&self.projects)
            .get(&doc_id)
            .map(|p| p.report.clone())
            .unwrap_or_default()
    }

    /// Gives an open project the fonts `lock` names, before anything draws
    /// with them; `file` reads one by its hash, and the profile's cache is
    /// asked for what it lacks. What could not be used is in the report.
    pub fn register(
        &self,
        doc_id: u64,
        lock: FontsLock,
        file: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Vec<Refused> {
        let undo = guard(&self.projects)
            .get(&doc_id)
            .map(|p| p.undo.clone())
            .unwrap_or_default();
        self.install(doc_id, lock, undo, file)
    }

    fn install(
        &self,
        doc_id: u64,
        lock: FontsLock,
        undo: FontsLock,
        file: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Vec<Refused> {
        let held = self.broker.for_project(doc_id).project_fonts();
        let whole = both(&lock, &undo);
        let same = held.as_ref().is_some_and(|set| *set.lock() == whole);
        let mut brought = BTreeSet::new();
        let bytes = |sha256: &str| {
            let held = held.iter().flat_map(|set| set.faces());
            if let Some(face) = held.into_iter().find(|f| f.file.sha256 == sha256) {
                return Some(face.data.clone());
            }
            let bytes = match file(sha256).filter(|b| sha256_hex(b) == sha256) {
                Some(bytes) => {
                    brought.insert(sha256.to_owned());
                    bytes
                }
                None => self.cache.read(sha256)?,
            };
            Some(FontBytes::new(bytes))
        };
        let (set, refused) = if same {
            (None, Vec::new())
        } else {
            FontSet::load(&whole, bytes)
        };
        // Once it is known to be a font.
        for face in set.iter().flat_map(|set| set.faces()) {
            if brought.remove(&face.file.sha256) {
                let _ = self.cache.keep(&face.file.sha256, face.data.as_slice());
            }
        }
        {
            let mut projects = guard(&self.projects);
            let project = projects.entry(doc_id).or_default();
            project.lock = lock;
            project.undo = undo;
            project.refused = refused.clone();
        }
        if !same {
            self.broker.set_project_fonts(doc_id, set.map(Arc::new));
        }
        refused
    }

    /// What `document`'s text is drawn with, and the files to send along.
    /// `Err`: the registry did not answer. Asks the main thread; never call
    /// it there.
    pub fn lock(&self, doc_id: u64, document: &Document) -> Result<LockedFonts, String> {
        let (found, lock, report) = self.resolve(doc_id, document)?;
        let set = self.broker.for_project(doc_id).project_fonts();
        let mut files: Vec<LockedFile> = Vec::new();
        for sha256 in lock.hashes() {
            let bytes = found.files.get(sha256).cloned().or_else(|| {
                let set = set.as_ref()?;
                let face = set.faces().iter().find(|f| f.file.sha256 == sha256)?;
                Some(face.data.clone())
            });
            // A file the project names and does not have: the report says so.
            let Some(bytes) = bytes else { continue };
            let path = self
                .cache
                .keep(sha256, bytes.as_slice())
                .map_err(|e| format!("the font cache could not be written: {e}"))?;
            files.push(LockedFile {
                sha256: sha256.to_owned(),
                path,
                bytes,
            });
        }
        Ok(LockedFonts {
            lock,
            files,
            report,
        })
    }

    /// Looks at the project's fonts again: its report is of `document`.
    pub fn look(&self, doc_id: u64, document: &Document) -> Result<FontReport, String> {
        Ok(self.resolve(doc_id, document)?.2)
    }

    /// `document`'s fonts as they are now, for a job that runs once the
    /// project may have changed or closed.
    pub fn freeze(&self, doc_id: u64, document: &Document) -> Result<Option<JobFontSet>, String> {
        let LockedFonts { lock, files, .. } = self.lock(doc_id, document)?;
        let (set, _) = FontSet::load(&lock, |sha256| {
            let file = files.iter().find(|f| f.sha256 == sha256)?;
            Some(file.bytes.clone())
        });
        set.map(|set| JobFontSet::of(Arc::new(set)).map_err(|e| e.to_string()))
            .transpose()
    }

    fn resolve(
        &self,
        doc_id: u64,
        document: &Document,
    ) -> Result<(Found, FontsLock, FontReport), String> {
        let (drawn, before) = guard(&self.projects)
            .get(&doc_id)
            .map(|p| (p.drawn.clone(), p.lock.clone()))
            .unwrap_or_default();
        let mut found = self.collect(doc_id, &uses(document, &drawn), &before)?;
        found.extensions = has_extensions(document);
        let (lock, report) = {
            let mut projects = guard(&self.projects);
            // None: a project that is not open, or closed meanwhile.
            let project = projects.get_mut(&doc_id);
            let (lock, report) = found.settle(project.as_deref().unwrap_or(&Project::default()));
            if let Some(project) = project {
                project.report = report.clone();
            }
            (lock, report)
        };
        Ok((found, lock, report))
    }

    /// The families whose files an open project carries.
    pub fn families(&self, doc_id: u64) -> Vec<String> {
        let Some(set) = self.broker.for_project(doc_id).project_fonts() else {
            return Vec::new();
        };
        let mut families: Vec<String> = set.faces().iter().map(|f| f.family.clone()).collect();
        families.sort();
        families.dedup();
        families
    }

    /// What of an open project's report the person has not been told, by the
    /// project's own id: the same missing font is not said at every open.
    pub fn news(&self, doc_id: u64, project: &str) -> Vec<FontNotice> {
        // A font that was missing and is another version now is news.
        let what = |f: &FontNotice| match f.problem {
            Problem::Different => format!("{} (different version)", f.family),
            _ => f.family.clone(),
        };
        let notices = self.report(doc_id).fonts;
        let path = self.cache.dir.join("told.json");
        let mut told: BTreeMap<String, BTreeSet<String>> = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let before = told.remove(project).unwrap_or_default();
        let now: BTreeSet<String> = notices.iter().map(what).collect();
        if now != before {
            if !now.is_empty() {
                told.insert(project.to_owned(), now);
            }
            let written = std::fs::create_dir_all(&self.cache.dir)
                .and_then(|()| std::fs::write(&path, serde_json::to_vec(&told)?));
            if let Err(why) = written {
                eprintln!("which missing fonts were told could not be kept: {why}");
            }
        }
        (notices.into_iter())
            .filter(|f| !before.contains(&what(f)))
            .collect()
    }

    /// The person takes `family` as it is on this Mac: a file of the
    /// project's own gives way to the installed font, and another version of
    /// one of Apple's stops being reported. The next save records it.
    pub fn accept(&self, doc_id: u64, family: &str) {
        let (lock, undo) = {
            let mut projects = guard(&self.projects);
            let Some(project) = projects.get_mut(&doc_id) else {
                return;
            };
            let of_family = |name: &str, face: &LockedFace| {
                name.eq_ignore_ascii_case(family)
                    || matches!(face, LockedFace::File(f) if f.descriptors.asked.iter()
                        .any(|a| a.family.eq_ignore_ascii_case(family)))
            };
            let mut lock = project.lock.clone();
            for (name, styles) in &mut lock.fonts {
                styles.retain(|_, face| !of_family(name, face));
            }
            lock.fonts.retain(|_, styles| !styles.is_empty());
            (project.report.fonts).retain(|f| !f.family.eq_ignore_ascii_case(family));
            (lock, project.undo.clone())
        };
        self.install(doc_id, lock, undo, &|_| None);
    }

    /// An extension drew `text` in the project with a font it set itself.
    /// Nothing in the document names it, so it is remembered for the lock.
    pub fn drew(&self, doc_id: u64, family: &str, desc: &FontDesc, text: &str) {
        let key = Drawn {
            #[cfg(all(target_os = "linux", feature = "kernel"))]
            model: None,
            family: family.to_owned(),
            weight: desc.weight.to_bits(),
            italic: desc.italic,
        };
        self.remember(doc_id, key, text);
    }

    fn remember(&self, doc_id: u64, key: Drawn, text: &str) {
        let mut projects = guard(&self.projects);
        let Some(project) = projects.get_mut(&doc_id) else {
            return;
        };
        if let Some(chars) = project.drawn.get_mut(&key) {
            chars.extend(text.chars());
        } else if project.drawn.len() < MAX_DRAWN {
            project.drawn.insert(key, text.chars().collect());
        }
    }

    pub fn close(&self, doc_id: u64) {
        guard(&self.projects).remove(&doc_id);
        self.broker.set_project_fonts(doc_id, None);
    }

    fn known(&self, bytes: &FontBytes, index: u32) -> Known {
        let key = (bytes.id(), index);
        if let Some(known) = guard(&self.known).get(&key) {
            return known.clone();
        }
        let known = if is_apples(bytes.as_slice(), index) {
            Known::Apples
        } else {
            Known::File(sha256_hex(bytes.as_slice()))
        };
        let mut all = guard(&self.known);
        if all.len() >= 4096 {
            all.clear();
        }
        all.insert(key, known.clone());
        known
    }
}

/// `lock` and `undo` as one, for a set to load.
fn both(lock: &FontsLock, undo: &FontsLock) -> FontsLock {
    let mut both = lock.clone();
    for (family, style, file) in undo.files() {
        both.insert_beside(family, style, file.clone());
    }
    both
}

// ---------------------------------------------------------------------------
// What a document's text asks for.

/// One font description the project's text is set in.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Want {
    font: Option<String>,
    /// `f64` bits, as the layer has it.
    weight: u64,
    italic: bool,
    /// Drawn from the family's variable font (`fontAxis.*`).
    axes: bool,
}

#[derive(Debug)]
struct Shown {
    content: TextContent,
    chars: BTreeSet<char>,
    layers: BTreeSet<String>,
    from: Said,
}

/// What says so, the surest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Said {
    Text,
    /// A setting of an effect or an extension. Nothing answering to it is not
    /// a missing font: it may name something else.
    Setting,
    /// An extension drew with it.
    Drawing,
}

type Uses = BTreeMap<Want, Shown>;

fn want(uses: &mut Uses, content: TextContent, chars: &BTreeSet<char>, layer: &str, from: Said) {
    let want = Want {
        font: content.font.clone().filter(|f| !f.is_empty()),
        weight: content.weight.unwrap_or(0.).to_bits(),
        italic: content.italic.unwrap_or(false),
        axes: !content.axes.is_empty(),
    };
    let shown = uses.entry(want).or_insert_with(|| Shown {
        content,
        chars: BTreeSet::new(),
        layers: BTreeSet::new(),
        from,
    });
    // A canvas that actually drew in a setting's font confirms the name.
    if cfg!(target_os = "linux") && shown.from == Said::Setting && from == Said::Drawing {
        shown.from = Said::Drawing;
    } else {
        shown.from = shown.from.min(from);
    }
    shown.chars.extend(chars);
    if !layer.is_empty() && shown.layers.len() < MAX_NAMED {
        shown.layers.insert(layer.to_owned());
    }
}

/// Every font description in the document, whatever composition it is in and
/// whether or not it shows: text layers at each keyframe, range styles,
/// captions, and the fonts settings of effects and extensions name.
fn uses(document: &Document, drawn: &BTreeMap<Drawn, BTreeSet<char>>) -> Uses {
    let mut uses = Uses::new();
    if let Some(root) = document.root() {
        walk(root, "", &mut uses, drawn);
    }
    for (font, chars) in drawn {
        #[cfg(all(target_os = "linux", feature = "kernel"))]
        if font.model.is_some() {
            continue;
        }
        let content = TextContent {
            font: Some(font.family.clone()),
            weight: Some(f32::from_bits(font.weight).into()),
            italic: Some(font.italic),
            size: Some(48.),
            ..Default::default()
        };
        want(&mut uses, content, chars, "", Said::Drawing);
    }
    uses
}

fn text_of(node: Option<&Node>) -> Option<String> {
    string(node).map(|s| s.to_string_lossy())
}

#[cfg(all(target_os = "linux", feature = "kernel"))]
fn model_text(d: &Node, layer: &str, uses: &mut Uses, drawn: &BTreeMap<Drawn, BTreeSet<char>>) {
    if text_of(member(Some(d), "definition")).as_deref() != Some("powermove.3d.object") {
        return;
    }
    let source = ["data", "object", "source", "code"].into_iter().fold(Some(d), member);
    let Some(code) = text_of(source) else { return };
    let mut add = |family: Option<&str>, weight, chars: &BTreeSet<char>| {
        let content = pm_text::render::solid::content(family, weight);
        want(uses, content, chars, layer, Said::Text);
    };
    pm_scene3d::code::text_fonts(&code, |family, weight, words| {
        add(family, weight, &words.chars().collect());
    });
    // A model can compute its family and words. Forget those answers as
    // soon as the document no longer contains the code which produced them.
    for (font, chars) in drawn {
        if font.model.as_deref() == Some(code.as_str()) {
            add(Some(&font.family), f32::from_bits(font.weight), chars);
        }
    }
}

fn walk(node: &Node, layer: &str, uses: &mut Uses, drawn: &BTreeMap<Drawn, BTreeSet<char>>) {
    match node.kind() {
        NodeKind::Array(items) => items.iter().for_each(|n| walk(n, layer, uses, drawn)),
        NodeKind::Object(map) => {
            let ty = text_of(member(Some(node), "type"));
            let content = member(Some(node), "d");
            let named = content
                .and(text_of(member(Some(node), "name")))
                .unwrap_or_default();
            let layer = if named.is_empty() { layer } else { &named };
            let is_text = match (ty.as_deref(), content) {
                #[cfg(all(target_os = "linux", feature = "kernel"))]
                (Some("extension"), Some(d)) => {
                    model_text(d, layer, uses, drawn);
                    false
                }
                (Some("text"), Some(d)) => {
                    text_layer(d, layer, uses);
                    true
                }
                (Some("captions"), Some(d)) => {
                    captions(d, layer, uses);
                    true
                }
                _ => false,
            };
            for (key, value) in map.iter() {
                let key = key.to_string_lossy();
                if is_text && key == "d" {
                    continue;
                }
                if names_a_font(&key) {
                    for value in candidates(value) {
                        for family in families(value.as_str().unwrap_or_default()) {
                            setting(&family, layer, uses);
                        }
                    }
                }
                walk(value, layer, uses, drawn);
            }
        }
        _ => {}
    }
}

/// Whether a setting of this name may hold a font family.
fn names_a_font(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.contains("font") && !["size", "weight", "axis", "color"].iter().any(|k| key.contains(k))
        || key == "typeface"
}

/// The families a setting's value may name: the value, or a CSS list's.
fn families(value: &str) -> Vec<String> {
    if value.is_empty() || value.len() > 200 {
        return Vec::new();
    }
    let bare = |name: &str| name.trim().trim_matches(['"', '\'']).trim().to_owned();
    let mut out = vec![bare(value)];
    if value.contains(',') {
        out.extend(value.split(',').map(bare));
    }
    out.retain(|name| !name.is_empty());
    out
}

/// A font a setting names: the faces an effect or an extension that says no
/// more than its name draws with.
fn setting(family: &str, layer: &str, uses: &mut Uses) {
    for weight in [400., 700.] {
        let content = TextContent {
            font: Some(family.to_owned()),
            weight: Some(weight),
            size: Some(48.),
            ..Default::default()
        };
        want(uses, content, &BTreeSet::new(), layer, Said::Setting);
    }
}

fn captions(d: &Node, layer: &str, uses: &mut Uses) {
    let style = frame_style(member(Some(d), "style"));
    let mut chars = BTreeSet::new();
    for cue in array(member(Some(d), "cues")).unwrap_or(&[]) {
        if let Some(text) = text_of(member(Some(cue), "text")) {
            chars.extend(text.to_uppercase().chars());
            chars.extend(text.to_lowercase().chars());
            chars.extend(text.chars());
        }
    }
    want(uses, measure_content(&style, style.size), &chars, layer, Said::Text);
}

fn text_layer(d: &Node, layer: &str, uses: &mut Uses) {
    let mut own: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let NodeKind::Object(map) = d.kind() else {
        return;
    };
    for (key, value) in map.iter() {
        let key = key.to_string_lossy();
        if key != "styles" {
            own.insert(key, candidates(value));
        }
    }
    let chars: BTreeSet<char> = (own.remove("text").unwrap_or_default().iter())
        .filter_map(Value::as_str)
        .flat_map(str::chars)
        .collect();
    set_in(&own, &chars, layer, uses);
    for style in array(member(Some(d), "styles")).unwrap_or(&[]) {
        let Some(NodeKind::Object(p)) = member(Some(style), "p").map(Node::kind) else {
            continue;
        };
        let mut styled = own.clone();
        for (key, value) in p.iter() {
            styled.insert(key.to_string_lossy(), candidates(value));
        }
        set_in(&styled, &chars, layer, uses);
    }
}

/// Text in each font, weight and slant its properties take.
fn set_in(
    properties: &BTreeMap<String, Vec<Value>>,
    chars: &BTreeSet<char>,
    layer: &str,
    uses: &mut Uses,
) {
    let of = |key: &str| match properties.get(key) {
        Some(values) if !values.is_empty() => values.iter().map(Some).collect(),
        _ => vec![None],
    };
    let mut weights: Vec<Option<Value>> = of("weight").into_iter().map(|w| w.cloned()).collect();
    // Between two weights lie the family's others.
    let keyed: Vec<f64> = weights.iter().flatten().filter_map(Value::as_f64).collect();
    if keyed.len() > 1 {
        let low = keyed.iter().copied().fold(f64::MAX, f64::min).max(1.);
        let high = keyed.iter().copied().fold(f64::MIN, f64::max).min(1000.);
        let steps = (1..10).map(|n| f64::from(n) * 100.);
        weights.extend(steps.filter(|w| *w > low && *w < high).map(|w| Some(w.into())));
    }
    let mut fixed = serde_json::Map::new();
    for (key, values) in properties {
        if (key == "size" || key.starts_with("fontAxis."))
            && let Some(value) = values.first()
        {
            fixed.insert(key.clone(), value.clone());
        }
    }
    for font in of("font") {
        for weight in &weights {
            for italic in of("italic") {
                let mut object = fixed.clone();
                let own = [("font", font), ("weight", weight.as_ref()), ("italic", italic)];
                for (key, value) in own {
                    if let Some(value) = value {
                        object.insert(key.into(), value.clone());
                    }
                }
                let content = TextContent::from_json(&Value::Object(object));
                want(uses, content, chars, layer, Said::Text);
            }
        }
    }
}

/// Whether something in the document is drawn by an extension: a layer or an
/// effect of a kind the engine has no code for.
fn has_extensions(document: &Document) -> bool {
    static EFFECTS: std::sync::LazyLock<HashSet<String>> = std::sync::LazyLock::new(|| {
        let known = pm_render::effects::versions::builtin_snapshot().definitions;
        known.iter().map(|d| d.id.as_str().to_owned()).collect()
    });
    fn drawn(node: &Node) -> bool {
        match node.kind() {
            NodeKind::Array(items) => items.iter().any(drawn),
            NodeKind::Object(map) => {
                let is_extensions = |fx: &Node| {
                    text_of(member(Some(fx), "type")).is_some_and(|ty| !EFFECTS.contains(&ty))
                };
                array(member(Some(node), "fx")).is_some_and(|fx| fx.iter().any(is_extensions))
                    || text_of(member(Some(node), "type")).is_some_and(|ty| ty.contains([':', '/']))
                    || map.values().any(drawn)
            }
            _ => false,
        }
    }
    document.root().is_some_and(drawn)
}

// ---------------------------------------------------------------------------
// What answered.

/// The faces a document's text is drawn with, before the project's earlier
/// lock has its say.
#[derive(Default)]
struct Found {
    lock: FontsLock,
    files: HashMap<String, FontBytes>,
    /// Families nothing here answers to: the notice, without a problem yet.
    missing: Vec<FontNotice>,
    /// Which layers are set in each family, for the report.
    layers: BTreeMap<String, BTreeSet<String>>,
    /// The document has extensions, which draw with fonts it does not name.
    extensions: bool,
}

/// The registry's answers with their fonts.
struct Reply {
    faces: ReplayResolver,
    origins: HashMap<String, FontOrigin>,
}

impl ProjectFontHost {
    fn ask(&self, doc_id: u64, answers: &mut Answers, reply: &mut Reply, queries: BTreeSet<Query>)
    -> Result<(), String> {
        if queries.is_empty() {
            return Ok(());
        }
        let got = self.broker.for_project(doc_id).ask(
            queries.into_iter().collect(),
            Vec::new(),
            TAKE_UP,
        )?;
        answers.merge(&got.answers);
        reply.faces.add_answers(&got.answers);
        for (blob, index, bytes) in got.fonts {
            reply.faces.add_font(&blob, index, bytes, index);
        }
        reply.origins.extend(got.origins);
        Ok(())
    }

    fn collect(&self, doc_id: u64, uses: &Uses, before: &FontsLock) -> Result<Found, String> {
        let mut found = Found::default();
        if uses.is_empty() {
            return Ok(found);
        }
        let mut answers = Answers::default();
        let mut reply = Reply {
            faces: ReplayResolver::new(&answers),
            origins: HashMap::new(),
        };
        // The questions a layout asks (`canvas_font`, `variable_family`).
        let mut queries = BTreeSet::new();
        let fonts: Vec<CanvasFont> = uses.values().map(|s| canvas_font(&s.content, None)).collect();
        for (want, font) in uses.keys().zip(&fonts) {
            queries.extend(font.names().map(|name| Query::family(name, &font.desc)));
            if let Some(font) = &want.font
                && want.axes
            {
                queries.insert(Query::variable(font.trim()));
            }
        }
        self.ask(doc_id, &mut answers, &mut reply, queries)?;

        // Which font each is really set in, and what that one lacks.
        struct Set<'a> {
            want: &'a Want,
            shown: &'a Shown,
            desc: FontDesc,
            primary: FaceId,
            lacks: Vec<char>,
        }
        let mut sets = Vec::new();
        let mut queries = BTreeSet::new();
        for ((want, shown), font) in uses.iter().zip(&fonts) {
            let desc = font.desc;
            let faces = &mut reply.faces;
            let varied = (want.font.as_ref())
                .filter(|_| want.axes)
                .and_then(|font| faces.variable_face(font.trim()));
            let own = (want.font.as_ref()).and_then(|font| faces.family(font, &desc));
            let after: Vec<(&str, FaceId)> = font.names()
                .filter(|name| Some(*name) != want.font.as_deref())
                .filter_map(|name| Some((name, faces.family(name, &desc)?)))
                .collect();
            #[cfg(target_os = "linux")]
            let substitution = font.substitution(&shown.content, faces)?;
            #[cfg(not(target_os = "linux"))]
            let substitution = want.font.as_deref().filter(|_| own.is_none() && varied.is_none())
                .map(|name| (name, after.first().map_or(PREFERRED, |(name, _)| *name)));
            if let Some((asked, drawn)) = substitution {
                let known = before.faces().any(|(name, _, face)| answers_to(face, name, asked));
                let drawing = cfg!(target_os = "linux") && shown.from == Said::Drawing;
                if shown.from != Said::Text && !known && !drawing {
                    continue;
                }
                found.missing.push(FontNotice {
                    family: asked.into(),
                    style: named_style(desc.weight, desc.italic),
                    problem: Problem::Missing,
                    layers: shown.layers.iter().cloned().collect(),
                    drawn: drawn.into(),
                });
            }
            let cascade: Vec<FaceId> =
                [varied, own].into_iter().flatten().chain(after.iter().map(|(_, id)| *id)).collect();
            // Blink's primary font: the first with a space.
            let Some(primary) = (cascade.iter().copied()).find(|f| has(faces.face(*f), ' ')) else {
                continue;
            };
            let lacks: Vec<char> = (shown.chars.iter().copied())
                .filter(|c| draws(*c) && !cascade.iter().any(|f| has(faces.face(*f), *c)))
                .collect();
            for ch in &lacks {
                queries.insert(Query::fallback(&desc, *ch as u32, primary, false));
            }
            sets.push(Set { want, shown, desc, primary, lacks });
        }
        self.ask(doc_id, &mut answers, &mut reply, queries)?;

        let carried = self.broker.for_project(doc_id).project_fonts();
        for set in sets {
            let Set { want, shown, desc, primary, lacks } = set;
            let (weight, italic) = (desc.weight, desc.italic);
            let asked_name = want.font.as_deref().unwrap_or(PREFERRED);
            if want.axes
                && let Some(font) = &want.font
                && let Some(id) = reply.faces.variable_face(font.trim())
            {
                let use_ = Use::Variable(font.trim());
                self.face(&reply, id, use_, carried.as_deref(), shown, &mut found);
            }
            if let Some(id) = reply.faces.family(asked_name, &desc) {
                let use_ = Use::Family { name: asked_name, weight, italic };
                self.face(&reply, id, use_, carried.as_deref(), shown, &mut found);
            }
            let of = reply.faces.face(primary).postscript_name.clone();
            let mut drawn_by: BTreeMap<FaceId, String> = BTreeMap::new();
            for ch in lacks {
                if let Some(id) = reply.faces.fallback_for_char(&desc, ch as u32, primary, false) {
                    drawn_by.entry(id).or_default().push(ch);
                }
            }
            #[cfg(target_os = "linux")]
            let missing_primary = reply.faces.family(asked_name, &desc).is_none();
            #[cfg(target_os = "linux")]
            if missing_primary {
                // A fallback can itself be a carried file. Inter's coverage
                // cannot tell us which characters the missing face lacked.
                for (family, style, file) in before.files() {
                    if file.descriptors.fallback.iter().any(|f| {
                        f.weight == weight && f.italic == italic
                            && f.characters.chars().any(|c| shown.chars.contains(&c))
                    }) {
                        found.lock.insert_beside(family, style, file.clone());
                    }
                }
            }
            for (id, characters) in drawn_by {
                #[cfg(target_os = "linux")]
                let characters = {
                    // Apple's script and emoji fallbacks travel by name only.
                    // Keep their record. A Linux substitute is for display.
                    let mut remaining = characters;
                    if missing_primary && asked_name.eq_ignore_ascii_case("Apple Color Emoji")
                        && let Some(notice) = found.missing.iter_mut().find(|n| n.family == asked_name)
                        && let Some((family, _, _)) = Descriptors::of(reply.faces.face(id))
                    {
                        notice.drawn = family;
                    }
                    let mut report = |name: &str, style: &str| {
                        let info = reply.faces.face(id);
                        found.missing.push(FontNotice {
                            family: name.into(), style: style.into(),
                            problem: Problem::Missing,
                            drawn: Descriptors::of(info).map(|d| d.0)
                                .unwrap_or_else(|| info.postscript_name.clone()),
                            layers: shown.layers.iter().cloned().collect(),
                        });
                    };
                    for (name, style, face) in before.faces() {
                        let LockedFace::System { fallback, .. } = face else { continue };
                        let old = remaining.len();
                        remaining.retain(|ch| !fallback.iter().any(|f| {
                            f.weight == weight && f.italic == italic && f.characters.contains(ch)
                                && (f.of == of || missing_primary)
                        }));
                        if remaining.len() != old {
                            report(name, style);
                        }
                    }
                    // A Mac-only title can predate font records entirely.
                    if missing_primary && Cut::of(asked_name).is_some()
                        && remaining.chars().any(|c| pm_text::blink::chars::is_emoji_emoji_default(c as u32))
                    {
                        report("Apple Color Emoji", "AppleColorEmoji");
                    }
                    if remaining.is_empty() || missing_primary {
                        continue;
                    }
                    remaining
                };
                let use_ = Use::Fallback { of: &of, weight, italic, characters };
                self.face(&reply, id, use_, carried.as_deref(), shown, &mut found);
            }
        }
        Ok(found)
    }

    /// Names one face in the lock, and what it is used for.
    fn face(
        &self,
        reply: &Reply,
        id: FaceId,
        used: Use<'_>,
        carried: Option<&FontSet>,
        shown: &Shown,
        found: &mut Found,
    ) {
        let info = reply.faces.face(id);
        let origin = reply.origins.get(&info.blob).cloned().unwrap_or_default();
        let (bytes, index) = match origin.file {
            // A copy with only the tables the variable font keeps: the whole
            // file is what travels.
            Some(file) => (file, info.index),
            None => (info.data.clone(), info.index),
        };
        let known = if origin.system {
            Known::Apples
        } else {
            self.known(&bytes, index)
        };
        let Known::File(sha256) = known else {
            let Some(system) = system_font(bytes.as_slice(), index) else {
                return;
            };
            // By the name the project asks for, not by the file's own: two
            // Macs may keep one font under two names.
            let (family, style, fallback) = match used {
                Use::Family { name, weight, italic } => {
                    (name.to_owned(), named_style(weight, italic), None)
                }
                Use::Variable(name) => (name.to_owned(), "Variable".to_owned(), None),
                Use::Fallback { of, weight, italic, characters } => {
                    let Some((family, _, _)) = Descriptors::of(info) else {
                        return;
                    };
                    let drew = Fallback {
                        of: of.to_owned(),
                        weight,
                        italic,
                        characters,
                        synthetic_bold: info.synthetic_bold,
                        synthetic_italic: info.synthetic_italic,
                    };
                    (family, info.postscript_name.clone(), Some(drew))
                }
            };
            let named = found.layers.entry(family.clone()).or_default();
            named.extend(shown.layers.iter().cloned());
            let (mut list, mut postscript_name) = match found.lock.get(&family, &style) {
                Some(LockedFace::System { fallback, postscript_name, .. }) => {
                    (fallback.clone(), postscript_name.clone())
                }
                _ => Default::default(),
            };
            if let Some(drew) = fallback {
                add_fallback(&mut list, drew);
                postscript_name = info.postscript_name.clone();
            }
            let face = LockedFace::System { system, fallback: list, postscript_name };
            found.lock.insert(&family, &style, face);
            return;
        };
        // One the project already carries keeps its place in the lock.
        let kept = carried.iter().flat_map(|set| set.faces()).find(|f| {
            f.file.sha256 == sha256
                && f.file.face_index == index
                && f.file.descriptors.coords() == info.coords
        });
        let names = match kept {
            Some(f) => {
                let d = &f.file.descriptors;
                let descriptors = Descriptors {
                    asked: Vec::new(),
                    variable: Vec::new(),
                    fallback: Vec::new(),
                    ..d.clone()
                };
                Some((f.family.clone(), f.style.clone(), descriptors))
            }
            None => Descriptors::of(&FaceInfo { data: bytes.clone(), index, ..info.clone() }),
        };
        let Some((family, style, descriptors)) = names else {
            return;
        };
        let known = found.lock.files().find(|(_, _, f)| {
            f.sha256 == sha256
                && f.face_index == index
                && f.descriptors.variation == descriptors.variation
        });
        let mut file = match known {
            Some((_, _, file)) => file.clone(),
            None => {
                let mut file = FileFace { sha256: sha256.clone(), face_index: index, descriptors };
                file.descriptors.by_extension = true;
                file
            }
        };
        file.descriptors.by_extension &= shown.from == Said::Drawing;
        match used {
            Use::Family { name, weight, italic } => file.descriptors.ask(Asked {
                family: name.to_owned(),
                weight,
                italic,
                synthetic_bold: info.synthetic_bold,
                synthetic_italic: info.synthetic_italic,
            }),
            Use::Variable(name) => file.descriptors.vary(name),
            Use::Fallback { of, weight, italic, characters } => {
                file.descriptors.fall_back(Fallback {
                    of: of.to_owned(),
                    weight,
                    italic,
                    characters,
                    synthetic_bold: info.synthetic_bold,
                    synthetic_italic: info.synthetic_italic,
                });
            }
        }
        let named = found.layers.entry(family.clone()).or_default();
        named.extend(shown.layers.iter().cloned());
        found.lock.insert_beside(&family, &style, file);
        found.files.insert(sha256, bytes);
    }
}

/// What a face answered to.
enum Use<'a> {
    Family { name: &'a str, weight: f32, italic: bool },
    Variable(&'a str),
    Fallback { of: &'a str, weight: f32, italic: bool, characters: String },
}

/// The style one of Apple's fonts is named by: which file draws a weight is
/// each version of macOS's own affair.
fn named_style(weight: f32, italic: bool) -> String {
    format!("{weight}{}", if italic { " Italic" } else { "" })
}

/// Whether a character has a picture of its own to find a font for.
fn draws(ch: char) -> bool {
    !ch.is_control()
        && !ch.is_whitespace()
        && !matches!(ch,
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{e0000}'..='\u{e0fff}')
}

fn has(face: &FaceInfo, ch: char) -> bool {
    pm_text::font::has_glyph(face, ch as u32)
}

impl Found {
    /// This as the project's lock: what an earlier lock names and this Mac
    /// lacks stays named, and one of Apple's fonts stays the version the
    /// project was made with. With it, everything that is not as named.
    fn settle(&self, project: &Project) -> (FontsLock, FontReport) {
        let mut lock = self.lock.clone();
        let mut notices = self.missing.clone();
        let refused = |family: &str, style: &str| {
            (project.refused.iter()).find(|r| r.family == family && r.style == style)
        };
        let layers = |family: &str| self.layers.get(family).into_iter().flatten().cloned().collect();
        for (family, style, before) in project.lock.faces() {
            #[cfg(target_os = "linux")]
            if matches!(before, LockedFace::System { .. })
                && !matches!(lock.get(family, style), Some(LockedFace::System { .. }))
            {
                // This host cannot verify Apple's version or its fallback
                // table. Leave it intact even for a style not drawn here.
                if instead_of_apples(&mut lock, family, style) {
                    notices.push(FontNotice {
                        family: family.into(), style: style.into(),
                        problem: Problem::Different, layers: layers(family),
                        drawn: family.into(),
                    });
                }
                lock.insert(family, style, before.clone());
                continue;
            }
            match (before, lock.get(family, style)) {
                (
                    LockedFace::System { system: made_with, .. },
                    Some(LockedFace::System { system, fallback, postscript_name }),
                ) if made_with != system => {
                    // A version that draws the same is nothing to say, and
                    // neither is SF Pro: Apple's download on one Mac is the
                    // San Francisco that comes with another.
                    if made_with.fingerprint != system.fingerprint
                        && Cut::of(family).is_none()
                    {
                        notices.push(FontNotice {
                            family: family.to_owned(),
                            style: style.to_owned(),
                            problem: Problem::Different,
                            layers: layers(family),
                            drawn: family.to_owned(),
                        });
                    }
                    let face = LockedFace::System {
                        system: made_with.clone(),
                        fallback: fallback.clone(),
                        postscript_name: postscript_name.clone(),
                    };
                    lock.insert(family, style, face);
                }
                (_, Some(_)) if refused(family, style).is_none() => {}
                (before, _) => {
                    let mut wanted = notices.iter_mut().filter(|n| {
                        n.problem != Problem::Different && answers_to(before, family, &n.family)
                    });
                    if let Some(notice) = wanted.next() {
                        if let Some(refused) = refused(family, style) {
                            notice.problem = Problem::Refused(refused.why);
                        }
                        lock.insert(family, style, before.clone());
                    } else if let Some(refused) = refused(family, style)
                        && let Some(name) = self.layers.keys().find(|n| answers_to(before, family, n))
                    {
                        // Another font here answers to the name of the
                        // project's own, whatever it calls the style: drawn
                        // with that one, and said.
                        notices.push(FontNotice {
                            family: name.clone(),
                            style: style.to_owned(),
                            problem: Problem::Refused(refused.why),
                            layers: layers(name),
                            drawn: name.clone(),
                        });
                        lock.insert(family, style, before.clone());
                    } else if matches!(before, LockedFace::System { .. })
                        && instead_of_apples(&mut lock, family, style)
                    {
                        // A font of this name that isn't Apple's: as with
                        // another version of theirs.
                        notices.push(FontNotice {
                            family: family.to_owned(),
                            style: style.to_owned(),
                            problem: Problem::Different,
                            layers: layers(family),
                            drawn: family.to_owned(),
                        });
                        lock.insert(family, style, before.clone());
                    } else if self.extensions
                        && let LockedFace::File(file) = before
                        && file.descriptors.by_extension
                    {
                        // Not drawn yet since the project opened.
                        lock.insert_beside(family, style, file.clone());
                    }
                }
            }
        }
        // One notice for each font, whatever weights of it are used.
        let mut fonts: Vec<FontNotice> = Vec::new();
        for notice in notices {
            let same = |f: &&mut FontNotice| {
                f.family == notice.family
                    && (f.problem == Problem::Different) == (notice.problem == Problem::Different)
            };
            match fonts.iter_mut().find(same) {
                Some(f) => {
                    let layers: BTreeSet<String> =
                        f.layers.drain(..).chain(notice.layers).collect();
                    f.layers = layers.into_iter().take(MAX_NAMED).collect();
                    if f.problem == Problem::Missing {
                        f.problem = notice.problem;
                    }
                }
                None => fonts.push(notice),
            }
        }
        (lock, FontReport { fonts })
    }
}

/// Whether a file answered on this Mac where the project was made with
/// Apple's `family` in `style`. It is taken out of `lock` there: it goes
/// along only once the person accepts it.
fn instead_of_apples(lock: &mut FontsLock, family: &str, style: &str) -> bool {
    let same = |a: &Asked| {
        a.family.eq_ignore_ascii_case(family) && named_style(a.weight, a.italic) == style
    };
    let answered: Vec<_> = (lock.files())
        .filter(|(.., file)| file.descriptors.asked.iter().any(same))
        .map(|(family, style, file)| (family.to_owned(), style.to_owned(), file.clone()))
        .collect();
    for (family, style, mut file) in answered.iter().cloned() {
        let d = &mut file.descriptors;
        d.asked.retain(|a| !same(a));
        if d.asked.is_empty() && d.variable.is_empty() && d.fallback.is_empty() {
            lock.remove(&family, &style);
        } else {
            lock.insert(&family, &style, LockedFace::File(file));
        }
    }
    !answered.is_empty()
}

/// Whether a locked face is one a project asks for as `name`.
fn answers_to(face: &LockedFace, family: &str, name: &str) -> bool {
    family.eq_ignore_ascii_case(name)
        || matches!(face, LockedFace::File(f)
            if f.descriptors.asked.iter().any(|a| a.family.eq_ignore_ascii_case(name))
                || f.descriptors.variable.iter().any(|v| v == name))
}

// ---------------------------------------------------------------------------

/// A project's fonts as a job's process is given them: by path, checked
/// against their hashes there.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct JobFontSet {
    lock: FontsLock,
    files: BTreeMap<String, PathBuf>,
    /// The set itself, for the asking process to compare answers with.
    #[serde(skip)]
    set: Option<Arc<FontSet>>,
}

impl JobFontSet {
    /// The fonts an open project carries, for a job that draws it.
    pub fn of_project(doc_id: u64) -> std::io::Result<Option<Self>> {
        crate::jobs::font_broker()
            .and_then(|broker| broker.for_project(doc_id).project_fonts())
            .map(Self::of)
            .transpose()
    }

    pub fn of(set: Arc<FontSet>) -> std::io::Result<Self> {
        let cache = guard(&CACHE).clone().unwrap_or_else(|| FontCache {
            dir: std::env::temp_dir().join("powermove-font-cache"),
        });
        let mut files = BTreeMap::new();
        for face in set.faces() {
            let sha256 = &face.file.sha256;
            if !files.contains_key(sha256) {
                let path = cache.keep(sha256, face.data.as_slice())?;
                files.insert(sha256.clone(), path);
            }
        }
        Ok(JobFontSet {
            lock: set.lock().clone(),
            files,
            set: Some(set),
        })
    }

    pub fn set(&self) -> Option<&Arc<FontSet>> {
        self.set.as_ref()
    }

    /// These fonts as a queue kept them, ready for the app to compare with.
    pub fn reopened(mut self) -> Result<Self, String> {
        self.set = self.load()?;
        Ok(self)
    }

    /// The set again, in the job's process; every file or none.
    pub(crate) fn load(&self) -> Result<Option<Arc<FontSet>>, String> {
        let (set, refused) = FontSet::load(&self.lock, |sha256| {
            let path = self.files.get(sha256)?;
            Some(FontBytes::new(std::fs::read(path).ok()?))
        });
        match refused.first() {
            Some(r) => Err(format!("{} {} could not be read: {:?}", r.family, r.style, r.why)),
            None => Ok(set.map(Arc::new)),
        }
    }
}

// ---------------------------------------------------------------------------

/// The file's `fonts` member: a lock, and the faces only undo steps use.
#[cfg(feature = "kernel")]
impl pm_kernel::project_fonts::ProjectFonts for Shared {
    fn opened(
        &self,
        doc_id: u64,
        member: Option<&pm_model::json::Value>,
        file: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) {
        let member: Value = member
            .and_then(|m| serde_json::from_str(&pm_model::json::to_canonical_string(m)).ok())
            .unwrap_or_default();
        let (lock, _) = FontsLock::from_value(&member);
        let (undo, _) = FontsLock::from_value(&member["undo"]);
        self.0.install(doc_id, lock, undo, file);
    }

    fn carried(
        &self,
        doc_id: u64,
        document: &Arc<Document>,
        undo: bool,
    ) -> Option<pm_kernel::project_fonts::CarriedFonts> {
        let locked = match self.0.lock(doc_id, document) {
            Ok(locked) => locked,
            Err(why) => {
                eprintln!("the save keeps the fonts it had: {why}");
                return None;
            }
        };
        Some(self.0.carry(doc_id, locked, undo))
    }

    fn now(&self, doc_id: u64) -> Option<pm_model::json::Value> {
        let projects = guard(&self.0.projects);
        let project = projects.get(&doc_id)?;
        Some(whole_member(&project.lock, &project.undo))
    }

    fn file(&self, sha256: &str) -> Option<Vec<u8>> {
        self.0.cache.read(sha256)
    }

    fn closed(&self, doc_id: u64) {
        self.0.close(doc_id);
    }

    fn look(&self, doc_id: u64, document: &Document) -> Result<FontReport, String> {
        self.0.look(doc_id, document)
    }

    fn report(&self, doc_id: u64) -> FontReport {
        self.0.report(doc_id)
    }

    fn families(&self, doc_id: u64) -> Vec<String> {
        self.0.families(doc_id)
    }

    fn accept(&self, doc_id: u64, family: &str) {
        self.0.accept(doc_id, family);
    }

    fn axes(&self, doc_id: u64, family: &str) -> Option<Vec<pm_text::font::Axis>> {
        let set = self.0.broker.for_project(doc_id).project_fonts()?;
        let face = set.variable(family).or_else(|| set.nearest(family, 400., false))?;
        let face = &set.faces()[face];
        Some(pm_text::font::axes(face.data.as_slice(), face.file.face_index))
    }
}

/// A frozen project's fonts, for the copy of it a queue writes.
#[cfg(feature = "kernel")]
impl pm_kernel::project_fonts::ProjectFonts for JobFontSet {
    fn opened(
        &self,
        _: u64,
        _: Option<&pm_model::json::Value>,
        _: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) {
    }

    fn carried(
        &self,
        _: u64,
        _: &Arc<Document>,
        _: bool,
    ) -> Option<pm_kernel::project_fonts::CarriedFonts> {
        let set = self.set.as_ref()?;
        Some(pm_kernel::project_fonts::CarriedFonts {
            member: Some(as_member(&self.lock.to_value())),
            lock: Some(as_member(&self.lock.to_value())),
            files: (set.faces().iter())
                .map(|f| (f.file.sha256.clone(), f.data.as_slice().into()))
                .collect(),
        })
    }

    fn now(&self, _: u64) -> Option<pm_model::json::Value> {
        Some(as_member(&self.lock.to_value()))
    }

    fn file(&self, _: &str) -> Option<Vec<u8>> {
        None
    }

    fn closed(&self, _: u64) {}

    fn look(&self, _: u64, _: &Document) -> Result<FontReport, String> {
        Ok(FontReport::default())
    }

    fn report(&self, _: u64) -> FontReport {
        FontReport::default()
    }

    fn families(&self, _: u64) -> Vec<String> {
        Vec::new()
    }

    fn accept(&self, _: u64, _: &str) {}

    fn axes(&self, _: u64, _: &str) -> Option<Vec<pm_text::font::Axis>> {
        None
    }
}

#[cfg(feature = "kernel")]
fn as_member(lock: &Value) -> pm_model::json::Value {
    pm_model::json::parse(&lock.to_string()).expect("a lock is JSON")
}

#[cfg(feature = "kernel")]
fn whole_member(lock: &FontsLock, undo: &FontsLock) -> pm_model::json::Value {
    let mut whole = lock.to_value();
    if undo.has_files() {
        whole["undo"] = undo.to_value();
    }
    as_member(&whole)
}

/// The host as the kernel holds it.
#[cfg(feature = "kernel")]
struct Shared(Arc<ProjectFontHost>);

#[cfg(feature = "kernel")]
impl ProjectFontHost {
    pub fn for_kernel(self: &Arc<Self>) -> pm_kernel::project_fonts::SharedProjectFonts {
        pm_kernel::project_fonts::SharedProjectFonts(Arc::new(Shared(self.clone())))
    }

    /// `locked` as the project file holds it, and as the project draws with
    /// it from now on: a font installed after this stays the one it has.
    fn carry(
        &self,
        doc_id: u64,
        locked: LockedFonts,
        keep_undo: bool,
    ) -> pm_kernel::project_fonts::CarriedFonts {
        let LockedFonts { lock, files, .. } = locked;
        let mut undo = FontsLock::default();
        if keep_undo {
            let projects = guard(&self.projects);
            let known = projects.get(&doc_id);
            for before in known.into_iter().flat_map(|p| [&p.lock, &p.undo]) {
                for (family, style, file) in before.files() {
                    let kept = lock.files().chain(undo.files()).any(|(_, _, f)| {
                        (&f.sha256, f.face_index) == (&file.sha256, file.face_index)
                            && f.descriptors.variation == file.descriptors.variation
                    });
                    if !kept {
                        undo.insert_beside(family, style, file.clone());
                    }
                }
            }
        }
        let mut bytes: BTreeMap<String, Arc<[u8]>> = files
            .iter()
            .map(|f| (f.sha256.clone(), f.bytes.as_slice().into()))
            .collect();
        if let Some(set) = self.broker.for_project(doc_id).project_fonts() {
            for face in set.faces() {
                if undo.hashes().contains(face.file.sha256.as_str()) {
                    (bytes.entry(face.file.sha256.clone()))
                        .or_insert_with(|| face.data.as_slice().into());
                }
            }
        }
        let set = self.broker.for_project(doc_id).project_fonts();
        let has = |file: &FileFace| {
            (set.iter().flat_map(|set| set.lock().files())).any(|(_, _, f)| {
                (&f.sha256, f.face_index, &f.descriptors.variation)
                    == (&file.sha256, file.face_index, &file.descriptors.variation)
            })
        };
        // Drawn with already: what is new in the lock is only what these
        // files were asked for, and this is how they answered.
        let had = lock.files().chain(undo.files()).all(|(_, _, file)| has(file));
        let open = guard(&self.projects).get_mut(&doc_id).map(|project| {
            if had {
                project.lock = lock.clone();
                project.undo = undo.clone();
            }
        });
        if open.is_some() && !had {
            let held: HashMap<&str, &FontBytes> =
                files.iter().map(|f| (f.sha256.as_str(), &f.bytes)).collect();
            self.install(doc_id, lock.clone(), undo.clone(), &|sha256| {
                held.get(sha256).map(|b| b.as_slice().to_vec())
            });
        }
        // On Linux even a system-only lock can be an existing record
        // from a Mac. Preserve the metadata without attaching any bytes.
        let keep = lock.has_files() || undo.has_files()
            || (cfg!(target_os = "linux") && !lock.is_empty());
        let member = keep.then(|| whole_member(&lock, &undo));
        pm_kernel::project_fonts::CarriedFonts {
            files: if member.is_some() { bytes } else { BTreeMap::new() },
            member,
            lock: Some(as_member(&lock.to_value())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_text::project_fonts::{Refusal, SystemFont};

    fn file(sha: char) -> LockedFace {
        LockedFace::File(FileFace {
            sha256: sha.to_string().repeat(64),
            face_index: 0,
            descriptors: Descriptors::default(),
        })
    }

    fn found(family: &str, style: &str, face: Option<LockedFace>) -> Found {
        let mut found = Found::default();
        if let Some(face) = face {
            found.lock.insert(family, style, face);
        }
        let layers = BTreeSet::from(["Title".to_owned()]);
        found.layers.insert(family.into(), layers);
        found
    }

    fn project(family: &str, style: &str, face: LockedFace) -> Project {
        let mut project = Project::default();
        project.lock.insert(family, style, face);
        project
    }

    fn system(version: &str) -> LockedFace {
        LockedFace::System {
            system: SystemFont { version: version.into(), fingerprint: version.into() },
            fallback: vec![],
            postscript_name: String::new(),
        }
    }

    #[test]
    fn only_a_font_is_kept_and_one_used_again_is_used_now() {
        let profile = tempfile::tempdir().unwrap();
        let host = ProjectFontHost {
            broker: FontBroker::new(),
            cache: FontCache::of_profile(profile.path()),
            projects: Mutex::default(),
            known: Mutex::default(),
        };
        let font = include_bytes!("../../recorder/tests/fixtures/recorder-test.ttf").to_vec();
        let files = [font, b"not a font".to_vec()].map(|bytes| (sha256_hex(&bytes), bytes));
        let mut lock = FontsLock::default();
        for (sha256, _) in &files {
            let mut face = file('0');
            if let LockedFace::File(f) = &mut face {
                f.sha256.clone_from(sha256);
            }
            lock.insert("Test", sha256, face);
        }
        let read = |sha256: &str| {
            let (_, bytes) = files.iter().find(|(name, _)| name == sha256)?;
            Some(bytes.clone())
        };
        let refused = host.register(1, lock.clone(), &read);
        assert_eq!(refused.iter().map(|r| r.why).collect::<Vec<_>>(), [Refusal::Unreadable]);
        assert_eq!(host.cache.read(&files[0].0).as_ref(), Some(&files[0].1));
        assert!(!host.cache.path(&files[1].0).exists());

        let used = || std::fs::metadata(host.cache.path(&files[0].0)).unwrap().modified().unwrap();
        let long_ago = std::time::UNIX_EPOCH + Duration::from_secs(1);
        let kept = std::fs::File::open(host.cache.path(&files[0].0)).unwrap();
        kept.set_modified(long_ago).unwrap();
        host.close(1);
        host.register(1, lock, &read);
        assert!(used() > long_ago);
    }

    #[test]
    fn another_version_of_apples_font_is_said_and_the_lock_stays() {
        let made = project("Avenir", "400", system("13.0"));
        let here = found("Avenir", "400", Some(system("14.0")));
        let (lock, report) = here.settle(&made);
        assert_eq!(lock.get("Avenir", "400"), Some(&system("13.0")));
        assert_eq!(report.fonts[0].problem, Problem::Different);
        assert_eq!(report.fonts[0].layers, ["Title"]);
        // Another version that draws the same is nothing to say, and nothing
        // to save again on each Mac.
        let LockedFace::System { system: mut same, fallback, postscript_name } = system("13.0") else { unreachable!() };
        same.fingerprint = "14.0".into();
        let same = LockedFace::System { system: same, fallback, postscript_name };
        let (lock, report) = here.settle(&project("Avenir", "400", same.clone()));
        assert_eq!(lock.get("Avenir", "400"), Some(&same));
        assert!(report.fonts.is_empty());
        let (lock, report) = here.settle(&project("Avenir", "400", system("14.0")));
        assert_eq!(lock.get("Avenir", "400"), Some(&system("14.0")));
        assert!(report.fonts.is_empty());
        // SF Pro installed on one Mac, and drawn with San Francisco on another.
        let here = found("SF Pro Display", "400", Some(system("22.0d5e1")));
        let (lock, report) = here.settle(&project("SF Pro Display", "400", system("21.1d1e1")));
        assert_eq!(lock.get("SF Pro Display", "400"), Some(&system("21.1d1e1")));
        assert!(report.fonts.is_empty());
    }

    #[test]
    fn an_installed_font_in_place_of_an_unreadable_one_is_said() {
        let mut made = project("Studio", "Regular", file('a'));
        made.refused.push(Refused {
            family: "Studio".into(),
            style: "Regular".into(),
            why: Refusal::Unreadable,
        });
        let here = found("Studio", "Regular", Some(file('b')));
        let (lock, report) = here.settle(&made);
        assert_eq!(lock.get("Studio", "Regular"), Some(&file('a')));
        assert_eq!(report.fonts[0].problem, Problem::Refused(Refusal::Unreadable));
        assert_eq!(report.fonts[0].drawn, "Studio");
    }

    #[test]
    fn a_font_that_only_shares_its_name_is_said_whatever_it_calls_the_style() {
        // The project's own can't be read, and Apple's answers by weight.
        let mut made = project("Georgia", "Regular", file('a'));
        let why = Refusal::Unreadable;
        made.refused.push(Refused { family: "Georgia".into(), style: "Regular".into(), why });
        let (lock, report) = found("Georgia", "600", Some(system("14.0"))).settle(&made);
        assert_eq!(lock.get("Georgia", "Regular"), Some(&file('a')));
        assert_eq!(report.fonts[0].problem, Problem::Refused(why));
        assert_eq!((&*report.fonts[0].drawn, &*report.fonts[0].layers), ("Georgia", &["Title".to_owned()][..]));

        // Made with Apple's, and someone else's answers here.
        let made = project("Avenir", "600", system("13.0"));
        let LockedFace::File(mut other) = file('b') else { unreachable!() };
        other.descriptors.ask(Asked {
            family: "Avenir".into(),
            weight: 600.,
            italic: false,
            synthetic_bold: false,
            synthetic_italic: false,
        });
        let here = found("Avenir", "Demi", Some(LockedFace::File(other.clone())));
        let (lock, report) = here.settle(&made);
        assert_eq!(report.fonts[0].problem, Problem::Different);
        assert_eq!(lock.get("Avenir", "600"), Some(&system("13.0")));
        assert_eq!(lock.get("Avenir", "Demi"), None, "it stays here until it is accepted");
        let (lock, report) = here.settle(&Project::default());
        assert_eq!(lock.get("Avenir", "Demi"), Some(&LockedFace::File(other)));
        assert!(report.fonts.is_empty());
    }

    #[test]
    fn a_font_missing_here_stays_named_and_an_unused_one_goes() {
        let made = project("Studio", "Regular", file('a'));
        let mut here = found("Studio", "Regular", None);
        assert!(here.settle(&made).0.is_empty());
        here.missing.push(FontNotice {
            family: "Studio".into(),
            style: "400".into(),
            problem: Problem::Missing,
            layers: vec!["Title".into()],
            drawn: PREFERRED.into(),
        });
        let (lock, report) = here.settle(&made);
        assert_eq!(lock.get("Studio", "Regular"), Some(&file('a')));
        assert_eq!(report.fonts.len(), 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_reports_substitutions_and_preserves_the_mac_lock() {
        use pm_text::host::{FontService, serve};
        let broker = FontBroker::new();
        let (send, recv) = std::sync::mpsc::channel();
        let worker = {
            let broker = broker.clone();
            std::thread::spawn(move || {
                let mut fonts = FontService::new().unwrap();
                while recv.recv() == Ok(true) {
                    serve(&mut fonts, broker.take_asks());
                }
            })
        };
        let wake = send.clone();
        broker.set_wake(Arc::new(move || wake.send(true).unwrap()));
        let profile = tempfile::tempdir().unwrap();
        let host = ProjectFontHost::new(broker, profile.path());
        let title = |family: Option<&str>, text: &str| {
            let mut data = serde_json::json!({"text":text,"size":48,"weight":400});
            if let Some(font) = family {
                data["font"] = font.into();
            }
            let layer = serde_json::json!({"type":"text","name":"Title","d":data});
            let root = serde_json::json!({"layers":[layer,layer]});
            Document::new(Some(pm_model::json::parse(&root.to_string()).unwrap()), 1)
        };
        for name in [Some("Missing from this machine"), None, Some(PREFERRED)] {
            host.register(1, FontsLock::default(), &|_| None);
            let saved = host.lock(1, &title(name, "Title")).unwrap();
            assert_eq!(saved.report.fonts.len(), 1);
            let notice = &saved.report.fonts[0];
            assert_eq!(notice.family, name.unwrap_or(PREFERRED));
            assert_eq!(notice.drawn, "Inter");
            assert_eq!(notice.layers, ["Title"]);
            assert!(saved.files.is_empty());
        }
        #[cfg(feature = "kernel")]
        {
            let model = |code: &str| {
                let root = serde_json::json!({"layers":[{"type":"extension","name":"Logo","d":{
                    "definition":"powermove.3d.object","data":{"object":{"source":{"code":code}}}
                }}]});
                Document::new(Some(pm_model::json::parse(&root.to_string()).unwrap()), 1)
            };
            for (code, name) in [
                ("text('CODE', {font: 'Helvetica', weight: 700})", "Helvetica"),
                ("text('CODE')", PREFERRED),
            ] {
                let saved = host.lock(1, &model(code)).unwrap();
                assert!(saved.files.is_empty());
                assert_eq!(saved.report.fonts.len(), 1);
                let notice = &saved.report.fonts[0];
                assert_eq!(notice.family, name);
                assert_eq!(notice.drawn, "Inter");
                assert_eq!(notice.layers, ["Logo"]);
            }
            let code = "f = 'Missing Face 7'; text('O', {font: f})";
            host.broker.for_project(1).model_text(code, Some("Missing Face 7"), 700., "O");
            let report = host.look(1, &model(code)).unwrap();
            assert_eq!(report.fonts[0].family, "Missing Face 7");
            assert!(host.look(1, &model("text('O', {font: 'Inter'})")).unwrap().fonts.is_empty());
        }
        let saved = host.lock(1, &title(Some("Apple Color Emoji"), "🌍")).unwrap();
        assert_eq!(saved.report.fonts.len(), 1);
        assert_eq!(saved.report.fonts[0].drawn, "Noto Color Emoji");
        let mut mac = FontsLock::default();
        mac.insert(PREFERRED, "400", system("13.0"));
        let mut emoji = system("14.0");
        if let LockedFace::System { fallback, postscript_name, .. } = &mut emoji {
            *postscript_name = "AppleColorEmoji".into();
            fallback.push(Fallback {
                of: "SFProDisplay-Regular".into(), weight: 400., italic: false,
                characters: "🌍".into(), synthetic_bold: false, synthetic_italic: false,
            });
        }
        mac.insert("Apple Color Emoji", "AppleColorEmoji", emoji);
        let original = mac.to_value();
        let (opened, unreadable) = FontsLock::from_value(&original);
        assert!(unreadable.is_empty());
        host.register(1, opened, &|_| None);
        let saved = host.lock(1, &title(Some(PREFERRED), "World 🌍")).unwrap();
        assert_eq!(serde_json::to_vec(&saved.lock.to_value()).unwrap(),
            serde_json::to_vec(&original).unwrap());
        assert!(saved.files.is_empty());
        assert_eq!(saved.report.fonts.len(), 2);
        assert!(saved.report.fonts.iter().any(|n| n.family == "Apple Color Emoji"
            && n.drawn == "Noto Color Emoji"));
        #[cfg(feature = "kernel")]
        {
            let written = host.carry(1, saved, false);
            assert_eq!(written.member, Some(as_member(&original)));
            assert_eq!(written.lock, written.member);
            assert!(written.files.is_empty());
        }
        host.close(1);
        host.register(2, FontsLock::default(), &|_| None);
        let linux = title(Some("Inter"), "Title");
        let saved = host.lock(2, &linux).unwrap();
        assert!(saved.report.fonts.is_empty());
        assert_eq!(saved.files.len(), 1);
        let read = |_: &str| Some(saved.files[0].bytes.as_slice().to_vec());
        assert!(host.register(3, saved.lock.clone(), &read).is_empty());
        assert_eq!(host.lock(3, &linux).unwrap().lock, saved.lock);

        // Keep the original fallback even when Inter itself covers its text.
        let (_, _, file) = saved.lock.files().next().unwrap();
        #[cfg(feature = "kernel")]
        {
            // The project's Inter answers to the name of another local
            // family. Both the model cache and the glyph cache must follow.
            let mut carried = FontsLock::default();
            carried.insert("JetBrains Mono", "Regular", LockedFace::File(file.clone()));
            assert!(host.register(5, carried, &read).is_empty());
            let project = host.broker.for_project(5).project_fonts();
            let build = || pm_scene3d::code::build("text('III', {font:'JetBrains Mono', weight:400})", Default::default()).unwrap();
            let local = build();
            let own = pm_scene3d::letters::with_project(project, build);
            assert_ne!(local.bounds(), own.bounds());
            assert_eq!(local.bounds(), build().bounds());
        }
        let mut fallback = file.clone();
        fallback.descriptors.asked.clear();
        fallback.descriptors.fall_back(Fallback {
            of: "SFProDisplay-Regular".into(), weight: 400., italic: false,
            characters: "W".into(), synthetic_bold: false, synthetic_italic: false,
        });
        mac.insert("Inter", "Regular", LockedFace::File(fallback));
        assert!(host.register(4, mac.clone(), &read).is_empty());
        let saved = host.lock(4, &title(None, "World 🌍")).unwrap();
        assert_eq!(saved.lock, mac);
        assert_eq!(saved.files.len(), 1);
        send.send(false).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn settings_names_and_keyframes_are_all_asked_for() {
        let document = Document::new(
            Some(pm_model::json::parse(r##"{"layers":[
                {"type":"text","name":"A","d":{"text":"Hi","font":"One",
                    "weight":{"v":400,"kf":[{"t":0,"v":300},{"t":1,"v":700}],"expr":null},
                    "styles":[{"from":0,"to":1,"p":{"font":"Two","italic":true}}]}},
                {"type":"shape","name":"B","d":{},"fx":[{"type":"x:y","p":{"labelFont":"Three, serif","fontSize":4}}]}
            ]}"##).unwrap()),
            1,
        );
        assert!(has_extensions(&document));
        let uses = uses(&document, &BTreeMap::new());
        let asked = |font: &str| -> Vec<(f64, bool)> {
            (uses.keys())
                .filter(|w| w.font.as_deref() == Some(font))
                .map(|w| (f64::from_bits(w.weight), w.italic))
                .collect()
        };
        assert!([300., 400., 500., 600., 700.].iter().all(|w| asked("One").contains(&(*w, false))));
        assert!(asked("Two").iter().all(|(_, italic)| *italic) && !asked("Two").is_empty());
        assert_eq!(asked("Three").len(), 2);
        assert_eq!(uses.values().filter(|s| s.layers.contains("B")).count(), 6);
    }
}
