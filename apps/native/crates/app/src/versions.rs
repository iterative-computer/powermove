//! The versions of the open project, to look at without opening one: a frame
//! of each at any time, and what is different between two of them. One is a
//! version by its id, one that isn't kept anywhere yet (what a merge would
//! come to), or the project as it is now, unsaved edits too.
//!
//! Frames are drawn off the main thread, one at a time, with the extensions
//! the version holds ([`crate::version_extensions`]). Those of versions are
//! kept in the profile (`caches/version-frames`), limited in size, and never
//! sent anywhere.
use crate::mcp_services::{EngineJobs, Resources, version_frame};
use crate::version_extensions::{Other, Started, others};
use crate::session::Controller;
use pm_kernel::{
    KernelHandle,
    actor::Published,
    project_changes::{self, Change},
    project_merge::{self, Choice},
};
use pm_model::{Value, shared_tree};
use pm_panel_timeline::render::Label;
use pm_project_history::{Files, ObjectId, ProjectHistory, Whole};
use pm_shell::versions::{Picture, Strip};
use pm_text::{
    font::FontBytes,
    host::FontsFor,
    project_fonts::{FontSet, FontsLock},
};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::SystemTime,
};

/// What the kept frames may take of the disk.
const LIMIT: u64 = 256 << 20;
/// Frames are drawn once the viewer had nothing to do for this long.
const QUIET: std::time::Duration = std::time::Duration::from_millis(200);
/// Frames of what is kept nowhere, and those that lack something: they stay
/// in memory.
const IN_MEMORY: usize = 64;

/// What a frame is of.
#[derive(Clone, Debug)]
pub(crate) enum State {
    Version(ObjectId),
    /// As versions hold a project ([`pm_kernel::project_merge::Merged`]).
    Files(Arc<Files>),
    /// The project as it is open.
    Open,
}
#[derive(Clone, Debug)]
pub(crate) struct Want {
    pub state: State,
    /// Its id; `None` for the one that is open.
    pub composition: Option<String>,
    /// In seconds; past the end it is the last frame.
    pub time: f64,
    /// Of the picture's longer side, in pixels; never more than it has.
    pub longest: u32,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Frame {
    pub png: Arc<Vec<u8>>,
    /// The clips its composition lacks, whose files aren't on this Mac:
    /// "a.mov, b.mov".
    pub clips: Option<String>,
    /// The fonts it lacks: their text is drawn with others.
    pub fonts: Vec<String>,
    /// The extensions that aren't drawn as this version has them.
    pub extensions: Vec<String>,
}
impl Frame {
    fn whole(&self) -> bool {
        self.clips.is_none() && self.fonts.is_empty() && self.extensions.is_empty()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NoFrame {
    Stopped,
    /// The composition isn't in this version.
    NoComposition,
    Failed(String),
}
impl std::fmt::Display for NoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Stopped => "The picture isn’t needed any more.",
            Self::NoComposition => "The composition isn’t in this version.",
            Self::Failed(why) => why,
        })
    }
}
/// A layer in one version, as the timeline draws it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Clip {
    /// Names its colour, which is the theme's.
    pub label: Label,
    pub strip: Strip,
    pub gain: f64,
    /// Its sound is on this Mac.
    pub here: bool,
}
/// One version of a composition to be played: what a viewer shows of it.
pub(crate) struct Reel {
    pub snapshot: pm_kernel::Snapshot,
    pub composition: String,
    pub media: pm_engine_service::MediaCatalog,
    pub fonts: FontsFor,
    /// `None`: what the window has.
    pub resources: Option<Resources>,
    pub rate: pm_time::Rate,
    pub length: f64,
}
fn failed(why: impl std::fmt::Display) -> NoFrame {
    NoFrame::Failed(why.to_string())
}

/// Counts what came to this Mac: a frame that lacked something is drawn again.
static ARRIVED: AtomicU64 = AtomicU64::new(0);
pub(crate) fn files_arrived() {
    ARRIVED.fetch_add(1, Ordering::Relaxed);
}

/// One open project's versions. Everything here reads or draws: never on the
/// main thread.
#[derive(Clone)]
pub(crate) struct Versions(Arc<Inner>, Option<Arc<First>>, Option<Arc<Read>>);
struct Inner {
    kernel: KernelHandle,
    /// The project's session.
    project: String,
    history: ProjectHistory,
    jobs: Arc<EngineJobs>,
    profile: PathBuf,
    dir: PathBuf,
    started: Started,
    local: Mutex<Option<(u64, Arc<Local>)>>,
    /// The versions drawn last, put together, by what they are and what the
    /// project was here.
    put: Mutex<VecDeque<(String, Arc<Drawable>)>>,
    memory: Mutex<VecDeque<(String, Lacking, Frame)>>,
    saved: Mutex<Option<((u64, u64, ObjectId), Option<ObjectId>)>>,
    drawing: Mutex<()>,
    /// How many of those that draw go before the others.
    first: AtomicUsize,
}
/// The trees read last, each by what it is of.
type Read = Mutex<VecDeque<(String, Arc<Files>)>>;
/// How many: two sides, what both come from, and what is open.
const TREES: usize = 4;
/// As long as there is one, only those that have it draw.
struct First(Arc<Inner>);
impl Drop for First {
    fn drop(&mut self) {
        self.0.first.fetch_sub(1, Ordering::Relaxed);
    }
}
/// What of the project stays on this Mac, as it is open.
struct Local {
    values: Value,
    /// Names where its files are.
    places: blake3::Hash,
}
/// What a frame that lacks something was drawn with.
type Lacking = Option<(u64, blake3::Hash)>;
struct Drawable {
    published: Arc<Published>,
    fonts: Option<FontsFor>,
    gone: Vec<String>,
}
fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Versions {
    pub(crate) fn new(
        kernel: KernelHandle,
        project: String,
        history: ProjectHistory,
        jobs: Arc<EngineJobs>,
        profile: &Path,
    ) -> Self {
        Self(Arc::new(Inner {
            kernel,
            project,
            history,
            jobs,
            profile: profile.to_owned(),
            dir: profile.join("caches").join("version-frames"),
            started: Started::default(),
            local: Mutex::default(),
            put: Mutex::default(),
            memory: Mutex::default(),
            saved: Mutex::default(),
            drawing: Mutex::default(),
            first: AtomicUsize::new(0),
        }), None, None)
    }
    /// The same, whose pictures are drawn before all others: somebody looks at
    /// where they come.
    pub(crate) fn first(&self) -> Self {
        self.0.first.fetch_add(1, Ordering::Relaxed);
        Self(self.0.clone(), Some(Arc::new(First(self.0.clone()))), self.2.clone())
    }
    /// The same for one comparison after another: what each read last is there
    /// for the next, for as long as this is.
    pub(crate) fn keeping(&self) -> Self {
        Self(self.0.clone(), self.1.clone(), Some(Arc::default()))
    }
    /// Whether somebody waits for what is drawn: the press that asked for it
    /// doesn't hold it up.
    pub(crate) fn waited_for(&self, waits: bool) {
        self.0.jobs.give_way(if waits { std::time::Duration::ZERO } else { QUIET });
    }
    pub(crate) fn history(&self) -> &ProjectHistory {
        &self.0.history
    }
    /// The frame if it was drawn before: no wait for a render.
    pub(crate) fn kept_frame(&self, want: &Want) -> Option<Frame> {
        let open = self.open().ok()?;
        let resources = self.0.jobs.resources(&open, false, &|| false).ok()?;
        self.find(&open, &self.key(&open, want, &resources, &self.others(&want.state))?)
    }
    /// The frame, drawn unless it was before. `stop` ends the wait.
    pub(crate) fn frame(
        &self,
        want: &Want,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Frame, NoFrame> {
        let _one = loop {
            if stop() {
                return Err(NoFrame::Stopped);
            }
            let turn = self.1.is_some() || self.0.first.load(Ordering::Relaxed) == 0;
            match self.0.drawing.try_lock() {
                Ok(one) if turn => break one,
                Err(std::sync::TryLockError::Poisoned(one)) if turn => break one.into_inner(),
                _ => {}
            }
            std::thread::sleep(std::time::Duration::from_millis(if self.1.is_some() { 4 } else { 15 }));
        };
        let open = self.open()?;
        let stopped = |why: anyhow::Error| if stop() { NoFrame::Stopped } else { failed(why) };
        let resources = self.0.jobs.resources(&open, true, stop).map_err(stopped)?;
        let others = self.others(&want.state);
        let key = self.key(&open, want, &resources, &others);
        if let Some(frame) = key.as_ref().and_then(|key| self.find(&open, key)) {
            return Ok(frame);
        }
        let drawable = self.drawable(&open, want)?;
        let (resources, extensions) = self.0.started.put(&self.0.profile, resources, &others);
        let ((w, h), duration) = crate::poster::frame_of(&drawable.published);
        let fps = fps(&drawable.published);
        let last = duration.map_or(f64::MAX, |d| (d - 1. / fps).max(0.));
        let (png, clips) = version_frame(
            &self.0.jobs,
            &drawable.published,
            fps,
            want.time.clamp(0., last),
            within((w, h), want.longest),
            drawable.fonts.as_ref(),
            resources,
            stop,
        )
        .map_err(stopped)?;
        let frame = Frame { png: Arc::new(png), clips, fonts: drawable.gone.clone(), extensions };
        if let Some(key) = key {
            self.keep(&open, key, &frame);
        }
        Ok(frame)
    }

    /// How long a composition is in `state`, in seconds, and its width over its
    /// height: read without the rest of it. `None` where it isn't there.
    pub(crate) fn shape(&self, state: &State, composition: &str) -> Option<(f64, f64)> {
        let path = format!("comps/{}/comp.json", shared_tree::encode_name(&composition.into()));
        let of = |file: &[u8]| {
            let file: serde_json::Value = serde_json::from_slice(file).ok()?;
            let number = |key: &str| file["value"][key].as_f64();
            Some((number("dur")?, number("w").unwrap_or(1920.) / number("h").unwrap_or(1080.)))
        };
        match state {
            State::Version(id) => of(&self.0.history.file(*id, &path).ok()??),
            State::Files(files) => of(files.get(&path)?),
            State::Open => {
                let open = self.open().ok()?;
                let node = pm_kernel::model::comp_node(open.snapshot.root()?, Some(composition))?;
                let number = |key: &str| node.get(key).and_then(crate::node_number);
                Some((number("dur")?, number("w").unwrap_or(1920.) / number("h").unwrap_or(1080.)))
            }
        }
    }
    /// The composition that is open.
    pub(crate) fn composition(&self) -> Option<String> {
        self.open().ok().map(|open| open.snapshot.render_comp())
    }
    /// `composition` of `state`, ready to be played beside the open project: a
    /// document of its own, for nothing of the one to pass for the other's.
    pub(crate) fn reel(&self, state: &State, composition: &str, stop: &(dyn Fn() -> bool + Sync)) -> Result<Reel, NoFrame> {
        static DOCUMENT: AtomicU64 = AtomicU64::new(1 << 40);
        let open = self.open()?;
        let want = Want { state: state.clone(), composition: Some(composition.into()), time: 0., longest: 0 };
        let drawable = self.drawable(&open, &want)?;
        let mut snapshot = drawable.published.snapshot.clone();
        snapshot.doc_id = DOCUMENT.fetch_add(1, Ordering::Relaxed);
        let published = &drawable.published;
        let media = crate::media::for_session(&snapshot, &published.media, published.path.as_deref(), &crate::media::cache_root(&self.0.profile));
        let others = self.others(state);
        let resources = if others.is_empty() {
            None
        } else {
            let loaded = self.0.jobs.resources(&open, true, stop).map_err(failed)?;
            Some(self.0.started.put(&self.0.profile, loaded, &others).0)
        };
        if stop() {
            return Err(NoFrame::Stopped);
        }
        Ok(Reel {
            media: media.map_err(failed)?.catalog,
            fonts: drawable.fonts.clone().unwrap_or(FontsFor::Project(open.snapshot.doc_id)),
            resources,
            rate: crate::session::published_rate(published),
            length: crate::session::composition_duration(published),
            composition: composition.into(),
            snapshot,
        })
    }

    /// The project as it is in `state`, with `composition` open, to be looked
    /// at beside the open one, and the files of it that this Mac has.
    pub(crate) fn edit(&self, state: &State, composition: &str) -> Result<(Value, pm_engine_service::MediaCatalog), NoFrame> {
        let want = Want { state: state.clone(), composition: Some(composition.into()), time: 0., longest: 0 };
        let drawable = self.drawable(&self.open()?, &want)?;
        let published = &drawable.published;
        let project = published.snapshot.root().ok_or_else(|| failed("The version is empty."))?.to_value();
        let cache = crate::media::cache_root(&self.0.profile);
        let media = crate::media::for_session(&published.snapshot, &published.media, published.path.as_deref(), &cache);
        Ok((project, media.map_err(failed)?.catalog))
    }

    /// The layer `id` as the timeline has it, from `from` to `to` in its
    /// composition, over `w` points with frames `slot` points wide; `None`
    /// where it isn't in this version.
    pub(crate) fn clip(
        &self,
        want: &Want,
        id: &str,
        [from, to]: [f64; 2],
        (w, slot): (f64, f64),
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<Clip>, NoFrame> {
        use pm_panel_timeline::waveform::{COLUMNS_PER_POINT, LOUDEST, Pyramid, mapped, native_peaks};
        let drawable = match self.drawable(&self.open()?, want) {
            Err(NoFrame::NoComposition) => return Ok(None),
            drawable => drawable?,
        };
        let root = drawable.published.snapshot.root().ok_or_else(|| failed("The project is empty."))?;
        let Some(at) = pm_kernel::model::find_layer(root, id) else { return Ok(None) };
        let Some(layer) = pm_kernel::model::layer_at(root, &at) else { return Ok(None) };
        fn plain(node: &pm_model::Node) -> &pm_model::Node {
            node.get("v").unwrap_or(node)
        }
        let of = |key: &str| Some(plain(layer.get("d")?.get(key)?));
        let number = |node: Option<&pm_model::Node>, or: f64| node.and_then(|node| crate::node_number(plain(node))).unwrap_or(or);
        let word = |key: &str| layer.get(key).and_then(crate::node_string).unwrap_or_default();
        let (starts, long) = (number(layer.get("from"), 0.), number(layer.get("dur"), 0.));
        let (kind, trim) = (word("type"), number(of("trim"), 0.).max(0.));
        let along = |at: f64| (at - from) / (to - from);
        let on = |node: Option<&pm_model::Node>| node.is_some_and(|node| matches!(plain(node).kind(), pm_model::NodeKind::Bool(true)));
        let hidden = layer.get("on").is_some_and(|node| matches!(node.kind(), pm_model::NodeKind::Bool(false)));
        let mut clip = Clip {
            label: Label::for_layer(kind, of("definition").and_then(crate::node_string)),
            strip: Strip {
                name: word("name").into(),
                runs: [along(starts), along(starts + long)],
                muted: on(of("audioMuted")) || (kind == "audio" && hidden),
                ..Strip::default()
            },
            gain: number(of("gain"), 1.).max(0.),
            here: true,
        };
        let asset = of("asset").and_then(crate::node_string);
        // What of the file it plays when.
        let map = crate::timeline_surface::time_map(&drawable.published, layer, at.comp_id.as_deref(), starts, long);
        let source: Box<dyn Fn(f64) -> f64> = match &map {
            Some(map) => Box::new(mapped(map, long)),
            None => Box::new(move |t| t + trim),
        };
        let (first, last) = (from.max(starts), to.min(starts + long));
        if kind == "audio" {
            let mut wave = vec![vec![]];
            let path = asset.and_then(crate::waveforms::source);
            clip.here = path.is_some();
            if let Some(path) = path.filter(|_| last > first) {
                let record = asset.and_then(|asset| root.get("assets")?.get(asset));
                let key = crate::waveforms::Key::of(path, record);
                let _ = crate::waveforms::read(&key).recv_blocking();
                if stop() {
                    return Err(NoFrame::Stopped);
                }
                if let Some(Some(levels)) = crate::waveforms::lookup(&key) {
                    let step = (to - from) / w / COLUMNS_PER_POINT;
                    let count = ((last - first) / step).ceil() as usize;
                    let read = |side: &Pyramid| -> Vec<f32> {
                        let peaks = native_peaks(side, levels.rate, &*source, first - starts, step, count);
                        peaks.into_iter().map(|peak| peak * LOUDEST).collect()
                    };
                    wave = match &levels.sides {
                        Some(sides) => sides.iter().map(read).collect(),
                        None => vec![read(&levels.combined)],
                    };
                }
            }
            clip.strip.wave = Some(wave);
        }
        let long_file = asset.map(|asset| number(root.get("assets").and_then(|all| all.get(asset)?.get("dur")), 0.)).filter(|dur| *dur > 0.);
        if let (Some(asset), Some(all), "video") = (asset, long_file, kind) {
            // The frames stand by what of the file they are, so a trim cuts
            // them off and moves none.
            let wide = (to - from) * slot / w;
            let lead = if map.is_some() { 0. } else { trim % wide };
            let mut at = starts - lead;
            at += ((first - at) / wide).floor().max(0.) * wide;
            let mut read: BTreeMap<usize, Option<Picture>> = BTreeMap::new();
            while at < last {
                if stop() {
                    return Err(NoFrame::Stopped);
                }
                let of = source((at + wide / 2. - starts).clamp(0., long)) / all;
                let n = ((of * 8.).max(0.) as usize).min(7);
                let picture = read.entry(n).or_insert_with(|| {
                    let png = fs::read(crate::media_thumbs::filmstrip_frame(asset, n)?).ok()?;
                    Some(Picture(Arc::new(png)))
                });
                if let Some(picture) = picture {
                    clip.strip.film.push(([along(at), along(at + wide)], picture.clone()));
                }
                at += wide;
            }
        }
        Ok(Some(clip))
    }

    /// What is different in `is` from `was`, in an editor's words
    /// ([`project_changes`]).
    pub(crate) fn changes(&self, was: &State, is: &State) -> Result<Vec<Change>, String> {
        let (was, is) = (self.files(was)?, self.files(is)?);
        project_changes::between(&was, &is).map_err(|e| e.to_string())
    }
    /// What a merge comes to with this side of every clash, and with the other
    /// side of just one of them, a state each: its `ids` are those of
    /// [`project_merge::Conflict`].
    pub(crate) fn both_ways([base, ours, theirs]: &[Arc<Files>; 3], ids: &[Vec<String>]) -> Result<(State, Vec<State>), String> {
        let mut choices: BTreeMap<String, Choice> = ids.iter().flatten().map(|id| (id.clone(), Choice::Ours)).collect();
        let merged = |choices: &_| {
            let merged = project_merge::merge(base, ours, theirs, choices).map_err(|e| e.to_string())?;
            Ok::<_, String>(State::Files(Arc::new(merged.files)))
        };
        let kept = merged(&choices)?;
        let other = ids.iter().map(|ids| {
            ids.iter().for_each(|id| drop(choices.insert(id.clone(), Choice::Theirs)));
            let state = merged(&choices);
            ids.iter().for_each(|id| drop(choices.insert(id.clone(), Choice::Ours)));
            state
        });
        let other = other.collect::<Result<_, _>>()?;
        Ok((kept, other))
    }
    /// A state as versions hold a project.
    pub(crate) fn files(&self, state: &State) -> Result<Arc<Files>, String> {
        let name = match state {
            State::Files(files) => return Ok(files.clone()),
            State::Version(id) => id.to_string(),
            State::Open => {
                let open = self.open().map_err(|e| e.to_string())?;
                format!("{} {} {:?}", open.snapshot.doc_id, open.revision(), self.0.history.head().map_err(|e| e.to_string())?)
            }
        };
        if let Some(read) = &self.2 {
            let mut read = lock(read);
            if let Some(at) = read.iter().position(|(one, _)| *one == name) {
                let found = read.remove(at).expect("it is there");
                read.push_front(found);
                return Ok(read[0].1.clone());
            }
        }
        let files = match state {
            State::Version(id) => Arc::new(self.0.history.files(*id).map_err(|e| e.to_string())?),
            _ => self.files_of(&*self.open().map_err(|e| e.to_string())?)?,
        };
        if let Some(read) = &self.2 {
            let mut read = lock(read);
            read.push_front((name, files.clone()));
            read.truncate(TREES);
        }
        Ok(files)
    }
    /// The project as it is, or was, `open`.
    pub(crate) fn files_of(&self, open: &Published) -> Result<Arc<Files>, String> {
        let history = &self.0.history;
        let head = history.head().map_err(|e| e.to_string())?;
        let known = head.map(|id| self.files(&State::Version(id))).transpose()?.unwrap_or_default();
        let project = open.snapshot.root().ok_or("The project is empty.")?.to_value();
        let split = shared_tree::split_known(&project, &known).map_err(|e| e.to_string())?;
        let mut now = split.files;
        // The next save says which extensions and fonts it uses.
        let locks = known.iter().filter(|(path, _)| path.ends_with(".lock"));
        now.extend(locks.map(|(path, bytes)| (path.clone(), bytes.clone())));
        Ok(Arc::new(now))
    }

    /// The tree of the last version, while the open project is still as it was
    /// saved.
    fn saved_as(&self, open: &Published) -> Option<ObjectId> {
        let head = self.0.history.head().ok()??;
        let now = (open.snapshot.doc_id, open.revision(), head);
        let mut saved = lock(&self.0.saved);
        if let Some((_, tree)) = saved.as_ref().filter(|(of, _)| *of == now) {
            return *tree;
        }
        let same = || {
            let (then, now) = (self.files(&State::Version(head)).ok()?, self.files(&State::Open).ok()?);
            (then == now).then(|| self.0.history.version(head).ok().map(|version| version.tree))?
        };
        let tree = same();
        // Edited while it was read: another state.
        let still = self.open().ok().filter(|is| (is.snapshot.doc_id, is.revision()) == (now.0, now.1));
        still.and_then(|_| saved.insert((now, tree)).1)
    }
    pub(crate) fn open(&self) -> Result<Arc<Published>, NoFrame> {
        let published = self.0.kernel.published(&self.0.project);
        published.ok_or_else(|| failed("The project was closed."))
    }
    /// The extensions of `state` that aren't what is loaded.
    fn others(&self, state: &State) -> Vec<Other> {
        let history = &self.0.history;
        let (list, newest) = match state {
            State::Open => return vec![],
            // What a merge comes to is what its branch will have.
            State::Files(files) => (files.get("extensions.lock").cloned(), true),
            State::Version(id) => {
                let branches = history.branches().unwrap_or_default();
                let newest = branches.iter().any(|branch| branch.newest.id == *id || branch.cloud == Some(*id));
                (history.file(*id, "extensions.lock").ok().flatten(), newest)
            }
        };
        let list = list.and_then(|list| serde_json::from_slice(&list).ok()).unwrap_or_default();
        others(&self.0.profile, history.id(), &list, newest)
    }
    /// Names the picture: the same name is the same picture. `None` while the
    /// extensions load, which it may lack.
    fn key(&self, open: &Published, want: &Want, resources: &Resources, others: &[Other]) -> Option<Key> {
        if resources.pending {
            return None;
        }
        let mut name = blake3::Hasher::new();
        let mut say = |bytes: &[u8]| {
            name.update(&(bytes.len() as u64).to_le_bytes());
            name.update(bytes);
        };
        let kept = match &want.state {
            State::Version(id) => {
                say(self.0.history.version(*id).ok()?.tree.as_slice());
                true
            }
            State::Files(files) => {
                for (path, bytes) in files.iter() {
                    say(path.as_bytes());
                    say(bytes);
                }
                false
            }
            State::Open => match self.saved_as(open) {
                // The same picture as that version's.
                Some(tree) => {
                    say(tree.as_slice());
                    true
                }
                None => {
                    say(&open.snapshot.doc_id.to_le_bytes());
                    say(&open.revision().to_le_bytes());
                    false
                }
            },
        };
        let composition = want.composition.clone().or_else(|| open.snapshot.open_comp());
        say(composition.unwrap_or_default().as_bytes());
        say(&((want.time * 1000.).round() as i64).to_le_bytes());
        say(&want.longest.to_le_bytes());
        say(&serde_json::to_vec(&resources.definitions).ok()?);
        others.iter().for_each(|other| say(other.says().as_bytes()));
        say(crate::poster::identity().as_bytes());
        Some(Key { name: name.finalize().to_hex().to_string(), kept })
    }
    fn find(&self, open: &Published, key: &Key) -> Option<Frame> {
        let found = lock(&self.0.memory).iter().find(|(name, ..)| *name == key.name).cloned();
        if let Some((_, lacking, frame)) = found {
            let still = lacking.is_none() || lacking == self.lacking(open);
            return still.then_some(frame);
        }
        let file = self.0.dir.join(format!("{}.png", key.name));
        let png = key.kept.then(|| fs::read(&file).ok()).flatten()?;
        // The ones looked at last go last.
        let _ = fs::File::open(&file).and_then(|file| file.set_modified(SystemTime::now()));
        Some(Frame { png: Arc::new(png), clips: None, fonts: vec![], extensions: vec![] })
    }
    fn keep(&self, open: &Published, key: Key, frame: &Frame) {
        if key.kept && frame.whole() {
            // Only a look at it: without room there is none kept.
            let _ = store(&self.0.dir, &key.name, &frame.png);
            return;
        }
        let lacking = if frame.whole() { None } else { self.lacking(open) };
        let mut memory = lock(&self.0.memory);
        memory.retain(|(name, ..)| *name != key.name);
        if memory.len() >= IN_MEMORY {
            memory.pop_front();
        }
        memory.push_back((key.name, lacking, frame.clone()));
    }
    fn lacking(&self, open: &Published) -> Lacking {
        Some((ARRIVED.load(Ordering::Relaxed), self.local(open).ok()?.places))
    }
    fn local(&self, open: &Published) -> Result<Arc<Local>, NoFrame> {
        let mut kept = lock(&self.0.local);
        if let Some((revision, local)) = &*kept
            && *revision == open.revision()
        {
            return Ok(local.clone());
        }
        let project = open.snapshot.root().ok_or_else(|| failed("The project is empty."))?.to_value();
        let split = shared_tree::split(&project).map_err(failed)?;
        let values = self.0.history.with_local(&split.local).map_err(failed)?;
        let mut places = blake3::Hasher::new();
        for value in values.get("values").and_then(Value::as_array).into_iter().flatten() {
            let of = value.get("at").and_then(|at| at.as_array()?.first()?.as_str());
            if of == Some("assets") {
                places.update(pm_model::json::to_canonical_string(value).as_bytes());
            }
        }
        let local = Arc::new(Local { values, places: places.finalize() });
        *kept = Some((open.revision(), local.clone()));
        Ok(local)
    }
    /// The project as `want` has it, showing the composition it asks for.
    fn drawable(&self, open: &Arc<Published>, want: &Want) -> Result<Arc<Drawable>, NoFrame> {
        let whole = match &want.state {
            State::Open => Arc::new(Drawable { published: open.clone(), fonts: None, gone: vec![] }),
            State::Files(files) => Arc::new(self.put(open, files)?),
            State::Version(id) => {
                let name = format!("{id} {}", open.revision());
                let found = lock(&self.0.put).iter().find(|(n, _)| *n == name).map(|(_, p)| p.clone());
                match found {
                    Some(found) => found,
                    None => {
                        let files = self.0.history.files(*id).map_err(failed)?;
                        let new = Arc::new(self.put(open, &files)?);
                        let mut put = lock(&self.0.put);
                        put.truncate(1);
                        put.push_front((name, new.clone()));
                        new
                    }
                }
            }
        };
        let now = &whole.published.snapshot;
        let asked = want.composition.clone().or_else(|| open.snapshot.open_comp());
        let Some(asked) = asked.filter(|id| Some(id) != now.open_comp().as_ref()) else {
            return Ok(whole);
        };
        let snapshot = pm_mcp::automation::composition_snapshot(now, &asked);
        let mut published = (*whole.published).clone();
        published.snapshot = snapshot.map_err(|_| NoFrame::NoComposition)?;
        Ok(Arc::new(Drawable {
            published: Arc::new(published),
            fonts: whole.fonts.clone(),
            gone: whole.gone.clone(),
        }))
    }
    fn put(&self, open: &Published, files: &Files) -> Result<Drawable, NoFrame> {
        // No other state of the project has this number, so nothing drawn of
        // one passes for the other's.
        static REVISION: AtomicU64 = AtomicU64::new(1 << 40);
        let local = self.local(open)?;
        let Whole { mut project, fonts, gone } =
            self.0.history.whole(files, &local.values).map_err(failed)?;
        let id = open.snapshot.root().and_then(|root| root.get("id")).map(|id| id.to_value());
        if let (Some(members), Some(id)) = (project.as_object_mut(), id) {
            members.insert("id", id);
        }
        let project = pm_kernel::project_io::canonical_with_vectors(project);
        let revision = REVISION.fetch_add(1, Ordering::Relaxed);
        let mut published = open.clone();
        published.snapshot.revision = revision;
        published.snapshot.document = Arc::new(pm_model::Document::new(Some(project), revision));
        let fonts = fonts.map(|fonts| {
            let lock = pm_model::json::to_canonical_string(&fonts.lock);
            let lock = FontsLock::from_value(&serde_json::from_str(&lock).unwrap_or_default()).0;
            let read = |sha256: &str| Some(FontBytes::new(fs::read(fonts.files.get(sha256)?).ok()?));
            FontsFor::Job(FontSet::load(&lock, read).0.map(Arc::new))
        });
        Ok(Drawable {
            published: Arc::new(published),
            fonts,
            gone: gone.into_iter().collect(),
        })
    }
}
impl Controller {
    /// The open project's versions; `None` for one that isn't a file.
    pub(crate) fn versions(&mut self) -> Option<Versions> {
        let project = self.session.as_ref()?.project.clone();
        let history = super::collab::history::of(&self.profile, self.published.as_ref()?)?;
        if let Some(versions) = &self.versions
            && versions.0.project == project
            && versions.0.history.id() == history.id()
        {
            return Some(versions.clone());
        }
        let jobs = EngineJobs::new(
            self.kernel.clone(),
            std::env::current_exe().ok()?,
            self.engine.export_activity(),
            self.profile.clone(),
            self.job_overrides.clone(),
        );
        jobs.give_way(QUIET);
        let new = Versions::new(self.kernel.clone(), project, history, jobs, &self.profile);
        self.versions = Some(new.clone());
        Some(new)
    }
}
struct Key {
    name: String,
    /// On the disk.
    kept: bool,
}

fn fps(published: &Published) -> f64 {
    let open = published.snapshot.open_comp();
    let comp = published.snapshot.root().and_then(|root| {
        pm_kernel::model::comp_node(root, open.as_deref())?.get("fps").and_then(crate::node_number)
    });
    comp.filter(|fps| *fps > 0.).unwrap_or(30.)
}
/// A composition of `size` with its longer side at most `longest`.
fn within((w, h): (u32, u32), longest: u32) -> (u32, u32) {
    let scale = (f64::from(longest) / f64::from(w.max(h))).min(1.);
    let side = |side: u32| ((f64::from(side) * scale).round() as u32).max(2);
    (side(w), side(h))
}
fn store(dir: &Path, name: &str, png: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(png)?;
    file.persist(dir.join(format!("{name}.png")))?;
    make_room(dir, LIMIT)
}
/// Removes the frames nobody looked at for longest, once they take more than
/// `limit`, down to three quarters of it.
fn make_room(dir: &Path, limit: u64) -> std::io::Result<()> {
    let mut frames: Vec<_> = fs::read_dir(dir)?
        .filter_map(|file| {
            let (file, about) = (file.as_ref().ok()?.path(), file.as_ref().ok()?.metadata().ok()?);
            Some((about.modified().ok()?, about.len(), file))
        })
        .collect();
    let mut all: u64 = frames.iter().map(|(_, size, _)| size).sum();
    if all <= limit {
        return Ok(());
    }
    frames.sort();
    for (_, size, file) in frames {
        if all <= limit / 4 * 3 {
            break;
        }
        fs::remove_file(file)?;
        all -= size;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[test]
    fn a_picture_is_never_larger_than_what_it_shows() {
        assert_eq!(within((1920, 1080), 320), (320, 180));
        assert_eq!(within((1080, 1920), 320), (180, 320));
        assert_eq!(within((200, 100), 1200), (200, 100));
    }
    #[test]
    fn the_frames_looked_at_last_stay() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..4u64 {
            let file = dir.path().join(format!("{n}.png"));
            fs::write(&file, [0; 100]).unwrap();
            let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000 - n);
            fs::File::open(file).unwrap().set_modified(at).unwrap();
        }
        make_room(dir.path(), 400).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
        make_room(dir.path(), 399).unwrap();
        let left = |n: u64| dir.path().join(format!("{n}.png")).exists();
        assert_eq!([left(0), left(1), left(2), left(3)], [true, true, false, false]);
    }
    /// A project file open in the kernel, its history kept.
    pub(crate) fn opened(dir: &Path, project: &serde_json::Value) -> (pm_kernel::KernelActor, Versions) {
        use pm_kernel::{KernelActor, KernelConfig, session::{SessionSource, ShellCall, ShellReply}};
        let profile = dir.join("profile");
        let keeper = pm_project_history::Keeper::start(&profile);
        let actor = KernelActor::spawn(KernelConfig {
            journal_root: Some(profile.join("journals")),
            project_files: Some(pm_kernel::project_files::SharedProjectFiles(keeper.clone())),
            ..Default::default()
        });
        let file = dir.join("Titles.pmv");
        fs::write(&file, project.to_string()).unwrap();
        let open = ShellCall::Open { id: "p".into(), source: SessionSource::File(file), electron_profile: None };
        let ShellReply::Opened { .. } = actor.handle().shell(open).wait().unwrap().unwrap() else {
            panic!("the project opens")
        };
        let kernel = actor.handle();
        let id = kernel.published("p").unwrap().file_project.clone().unwrap();
        keeper.versioned(&id, std::time::Duration::from_secs(60)).unwrap();
        let history = ProjectHistory::open(&profile, &id).unwrap();
        let app = std::env::current_exe().unwrap().ancestors().nth(2).unwrap().join("powermove-native");
        let jobs = EngineJobs::new(kernel.clone(), app, Default::default(), profile.clone(), Default::default());
        (actor, Versions::new(kernel, "p".into(), history, jobs, &profile))
    }
    impl Versions {
        pub(crate) fn edit_head(&self) -> String {
            self.0.history.head().unwrap().unwrap().to_string()
        }
        pub(crate) fn open_revision(&self) -> u64 {
            self.open().unwrap().revision()
        }
    }
    pub(crate) fn titles(text: &str) -> serde_json::Value {
        serde_json::json!({"id": "p", "name": "Titles", "compId": "main", "compName": "Main",
            "w": 320, "h": 180, "fps": 30, "dur": 5, "bg": "#000000", "assets": {},
            "layers": [{"id": "t", "name": "Title", "type": "text", "from": 1, "dur": 2, "on": true,
                "p": {"position.x": {"v": 160, "kf": []}, "position.y": {"v": 90, "kf": []},
                    "scale.x": {"v": 100, "kf": []}, "scale.y": {"v": 100, "kf": []}, "opacity": {"v": 100, "kf": []}},
                "d": {"text": text, "font": "Helvetica", "weight": 400, "size": 60, "color": "#ffffff"}}],
            "comps": {"end": {"id": "end", "name": "End", "w": 640, "h": 360, "fps": 25, "dur": 2, "bg": "#000000", "layers": []}}})
    }
    /// Has it open as `now`, not saved.
    pub(crate) fn edited(actor: &pm_kernel::KernelActor, versions: &Versions, now: &serde_json::Value) {
        let at = versions.open().unwrap();
        let call = pm_kernel::Call::Restore {
            project: pm_model::json::parse(&now.to_string()).unwrap(),
            label: "Edit".into(),
            fonts: None,
            expected_revision: at.revision(),
            expected_document: at.snapshot.doc_id,
        };
        let request = pm_kernel::Request::new(pm_kernel::Caller::native(), call);
        actor.handle().call_blocking("p", request).unwrap();
    }
    #[test]
    fn what_was_read_is_there_for_the_next_comparison_until_it_is_another() {
        let dir = tempfile::tempdir().unwrap();
        let (actor, versions) = opened(dir.path(), &titles("Hello"));
        let first = State::Version(versions.0.history.head().unwrap().unwrap());
        let reads = versions.keeping();
        let same = |of: &Versions, state: &State| Arc::ptr_eq(&reads.files(state).unwrap(), &of.files(state).unwrap());
        assert!(same(&reads, &first) && same(&reads, &State::Open));
        assert!(!same(&versions, &first), "only for those that go on from it");
        let was = reads.files(&State::Open).unwrap();
        edited(&actor, &versions, &titles("Goodbye"));
        assert!(!Arc::ptr_eq(&was, &reads.files(&State::Open).unwrap()));
        assert_eq!(reads.changes(&first, &State::Open).unwrap().len(), 1);
        actor.shutdown();
    }
    #[test]
    fn a_version_is_drawn_as_it_was_and_never_opened() {
        let dir = tempfile::tempdir().unwrap();
        let (actor, versions) = opened(dir.path(), &titles("Hello"));
        let first = versions.0.history.head().unwrap().unwrap();
        // As it was saved it has that version's picture.
        let resources = Resources::default();
        let named = |state: State| {
            let want = Want { state, composition: None, time: 1.5, longest: 320 };
            versions.key(&versions.open().unwrap(), &want, &resources, &[]).map(|key| (key.name, key.kept)).unwrap()
        };
        assert_eq!(named(State::Open), named(State::Version(first)));
        // Changed since, and not saved.
        let mut now = titles("Goodbye");
        now["comps"] = serde_json::json!({});
        edited(&actor, &versions, &now);
        let text = |published: &Published| {
            let comp = pm_kernel::model::comp_node(published.snapshot.root().unwrap(), Some("main")).unwrap();
            let layer = pm_kernel::model::layers_of(comp).next().unwrap();
            crate::node_string(layer.get("d").unwrap().get("text").unwrap()).unwrap().to_owned()
        };
        let want = |state, composition: Option<&str>| Want {
            state,
            composition: composition.map(str::to_owned),
            time: 1.5,
            longest: 320,
        };
        let open = versions.open().unwrap();
        let then = versions.drawable(&open, &want(State::Version(first), None)).unwrap();
        assert_eq!((text(&then.published), text(&open)), ("Hello".into(), "Goodbye".into()));
        assert_ne!(then.published.revision(), open.revision());
        // A composition that is gone by now is still in the version.
        let end = |state| versions.drawable(&open, &want(state, Some("end")));
        let ended = end(State::Version(first)).unwrap();
        assert_eq!((crate::poster::frame_of(&ended.published).0, fps(&ended.published)), ((640, 360), 25.));
        assert_eq!(end(State::Open).err(), Some(NoFrame::NoComposition));
        // As it is open, before any save, and one kept nowhere.
        let changes = versions.changes(&State::Version(first), &State::Open).unwrap();
        let said: Vec<_> = changes.iter().map(|change| (change.id.as_str(), change.line.as_str())).collect();
        assert_eq!(said, [("end", "End removed"), ("t", "Title: new text")]);
        assert_eq!(changes[1].place.as_ref().map(|place| (place.from, place.to)), Some((1., 3.)));
        let files = versions.files(&State::Version(first)).unwrap();
        assert!(versions.changes(&State::Version(first), &State::Files(files.clone())).unwrap().is_empty());
        let merged = versions.drawable(&open, &want(State::Files(files), None)).unwrap();
        assert_eq!(text(&merged.published), "Hello");
        // Each its own picture, and the same one again.
        assert!(!named(State::Open).1);
        let name = |want: &Want| versions.key(&open, want, &resources, &[]).unwrap().name;
        let (a, b) = (want(State::Version(first), None), want(State::Open, None));
        assert_eq!(name(&a), name(&a));
        assert_ne!(name(&a), name(&b));
        assert_ne!(name(&a), name(&Want { time: 1.6, ..a.clone() }));
        actor.shutdown();
    }
    /// The Library's "glow" at two versions, darker and then lighter; what it
    /// is called and its two trees.
    fn glow(profile: &Path) -> (String, [ObjectId; 2]) {
        use pm_ext_history::{Author, History, registry::Registry};
        let folder = profile.join("extensions/glow");
        fs::create_dir_all(&folder).unwrap();
        let manifest = serde_json::json!({"id": "glow", "name": "Glow", "version": "1.0.0", "apiVersion": 3,
            "entry": "index.ts", "contributes": ["effects"]});
        fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        let (history, key) = (History::new(profile), pm_ext_history::key(&folder, "glow"));
        let trees = ["0.25", "0.75"].map(|shade| {
            let source = format!(
                "export default function (api) {{ api.effects.register({{ id: 'glow.look', label: 'Glow', \
                 group: 'Test', params: [], frag: 'o = vec4(vec3({shade}), 1.0);' }}); }}"
            );
            fs::write(folder.join("index.ts"), source).unwrap();
            history.record(&key, &folder, &Author::person(None), shade).unwrap();
            history.head(&key).unwrap().unwrap().tree
        });
        let held = history.lock().unwrap();
        let cloud_id = Registry::change(profile, &held, |r| r.record(&folder)).unwrap().unwrap();
        (cloud_id, trees)
    }
    /// `files` as a version that uses `glow` at `tree` has them.
    fn with_glow(files: &Files, glow: &str, tree: &str, held: bool) -> Files {
        let mut entry = serde_json::json!({"id": "glow", "tree": tree, "provides": ["glow.look"]});
        if held {
            entry["held"] = serde_json::json!({"base": null});
        }
        let mut files = files.clone();
        files.insert("extensions.lock".into(), serde_json::json!({"extensions": {glow: entry}}).to_string().into_bytes());
        files
    }
    #[test]
    #[cfg_attr(not(target_os = "macos"), ignore = "no Store extension runs here yet")]
    fn a_version_is_drawn_with_the_extensions_it_holds() {
        let dir = tempfile::tempdir().unwrap();
        let (actor, versions) = opened(dir.path(), &titles("Hello"));
        let profile = dir.path().join("profile");
        let (id, [then, now]) = glow(&profile);
        let folder = profile.join("extensions/glow");
        let definitions = crate::extension_authoring::started_confined("glow", &folder, pm_ext_history::origin::Runs::Unaccepted);
        let loaded = pm_engine_service::resources::ResourceSnapshot { definitions: definitions.unwrap(), ..Default::default() };
        let loaded: Resources = Arc::new(loaded);
        let drawn = |state: &State| {
            let (with, not) = versions.0.started.put(&profile, loaded.clone(), &versions.others(state));
            let [one] = &with.definitions[..] else { panic!("{:?}", with.definitions) };
            let source = &one.glsl.as_ref().unwrap().source;
            (["0.25", "0.75"].into_iter().find(|shade| source.contains(shade)).unwrap(), not)
        };
        let files = versions.files(&State::Open).unwrap();
        let of = |tree: &str, held| State::Files(Arc::new(with_glow(&files, &id, tree, held)));
        let (was, is) = (of(&then.to_string(), true), of(&now.to_string(), true));
        assert_eq!(drawn(&was), ("0.25", vec![]));
        assert_eq!(drawn(&is), ("0.75", vec![]));
        assert_eq!(drawn(&State::Open), ("0.75", vec![]));
        // What a branch doesn't hold is its library's newest there.
        assert_eq!(drawn(&of(&then.to_string(), false)), ("0.75", vec![]));
        // One that isn't on this Mac is said to be lacking.
        let away = of(&"1".repeat(40), true);
        assert_eq!(drawn(&away), ("0.75", vec!["glow".to_owned()]));
        // Each its own picture.
        let open = versions.open().unwrap();
        let named = |state: &State| {
            let want = Want { state: state.clone(), composition: None, time: 0., longest: 160 };
            versions.key(&open, &want, &loaded, &versions.others(state)).unwrap().name
        };
        assert_ne!(named(&was), named(&is));

        // An older version was drawn with what there was then, and the newest
        // is with what there is.
        let history = &versions.0.history;
        let author = pm_project_history::Author::person(None);
        let mut head = history.head().unwrap();
        let mut save = |tree: ObjectId| {
            let files = with_glow(&files, &id, &tree.to_string(), false);
            head = Some(history.commit(head, files, &author, "Saved").unwrap().id());
            State::Version(head.unwrap())
        };
        let (older, between) = (save(then), save(now));
        assert_eq!((drawn(&older).0, drawn(&between).0), ("0.25", "0.75"));
        let newest = save(then);
        assert_eq!(drawn(&newest).0, "0.75");
        actor.shutdown();
    }
    #[test]
    #[ignore = "draws with the built app; set PM_VERSION_FRAMES to where its PNGs go"]
    fn frames_of_versions_are_drawn() {
        let to = PathBuf::from(std::env::var("PM_VERSION_FRAMES").unwrap());
        let dir = tempfile::tempdir().unwrap();
        let mut then = titles("Hello");
        then["assets"] = serde_json::json!({"a": {"id": "a", "name": "gone.mov", "kind": "video", "sourcePath": "/gone.mov", "w": 320, "h": 180, "dur": 5}});
        let clip = serde_json::json!({"id": "v", "name": "Clip", "type": "video", "from": 3, "dur": 2, "on": true, "p": {}, "d": {"asset": "a"}});
        then["layers"].as_array_mut().unwrap().push(clip);
        let (actor, versions) = opened(dir.path(), &then);
        let first = versions.0.history.head().unwrap().unwrap();
        let empty = Want { state: State::Version(first), composition: None, time: 0., longest: 160 };
        let goodbye = shared_tree::split(&pm_model::json::parse(&titles("Goodbye").to_string()).unwrap()).unwrap();
        let goodbye = State::Files(Arc::new(goodbye.files));
        let draw = |name: &str, state: &State, time: f64| {
            let want = Want { state: state.clone(), composition: None, time, longest: 160 };
            let began = std::time::Instant::now();
            let frame = versions.frame(&want, &|| false).unwrap();
            eprintln!("{name}: {:?}", began.elapsed());
            fs::write(to.join(format!("{name}.png")), &*frame.png).unwrap();
            assert_eq!(versions.kept_frame(&want).as_ref(), Some(&frame));
            frame
        };
        let hello = draw("hello", &State::Version(first), 1.5);
        assert_eq!(draw("open", &State::Open, 1.5).png, hello.png);
        assert_ne!(hello.png, versions.frame(&empty, &|| false).unwrap().png);
        let goodbye = draw("goodbye", &goodbye, 1.5);
        assert_ne!(goodbye.png, hello.png);
        assert_eq!(goodbye.clips, None);
        assert_eq!(draw("gone", &State::Version(first), 4.).clips.as_deref(), Some("gone.mov"));
        // Each with the version of an extension it holds.
        let (id, trees) = glow(&dir.path().join("profile"));
        let mut lit = titles("Hello");
        lit["layers"][0]["fx"] = serde_json::json!([{"id": "g", "type": "glow.look", "on": true, "p": {}}]);
        let lit = shared_tree::split(&pm_model::json::parse(&lit.to_string()).unwrap()).unwrap().files;
        let [darker, lighter] = trees.map(|tree| {
            draw(&format!("glow-{tree}"), &State::Files(Arc::new(with_glow(&lit, &id, &tree.to_string(), true))), 1.5)
        });
        assert_eq!((&darker.extensions, &lighter.extensions), (&vec![], &vec![]));
        assert_ne!(darker.png, lighter.png);
        actor.shutdown();
    }
    #[test]
    fn what_is_looked_at_is_drawn_before_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let (actor, versions) = opened(dir.path(), &titles("Hello"));
        let want = Want { state: State::Open, composition: None, time: 0., longest: 160 };
        let first = versions.first();
        // Nothing else draws, and still the others wait.
        let asked = AtomicUsize::new(0);
        let stop = || asked.fetch_add(1, Ordering::Relaxed) == 3;
        assert!(matches!(versions.frame(&want, &stop), Err(NoFrame::Stopped)));
        assert_eq!(asked.load(Ordering::Relaxed), 4);
        drop(first);
        assert_eq!(versions.0.first.load(Ordering::Relaxed), 0);
        actor.shutdown();
    }
    #[test]
    fn a_frame_that_lacks_a_clip_is_drawn_again_once_files_arrive() {
        let dir = tempfile::tempdir().unwrap();
        let (actor, versions) = opened(dir.path(), &titles("Hello"));
        let open = versions.open().unwrap();
        let key = |name: &str| Key { name: name.into(), kept: true };
        let whole = Frame { png: Arc::new(vec![1]), clips: None, fonts: vec![], extensions: vec![] };
        let lacking = Frame { clips: Some("a.mov".into()), ..whole.clone() };
        versions.keep(&open, key("whole"), &whole);
        versions.keep(&open, key("lacking"), &lacking);
        assert_eq!(versions.find(&open, &key("lacking")), Some(lacking));
        files_arrived();
        assert_eq!(versions.find(&open, &key("lacking")), None);
        assert_eq!(versions.find(&open, &key("whole")), Some(whole));
        assert_eq!(fs::read_dir(&versions.0.dir).unwrap().count(), 1);
        actor.shutdown();
    }
}
