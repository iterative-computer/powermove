//! Downloaded speech models on disk, in main's layout (`models.ts`), so a
//! migrated profile's models are found as they are:
//!
//!   <root>/settings.json             active model, language, transcribe on import
//!   <root>/<id>/…                    a complete model; model.json is written last
//!   <root>/.partial/<id>/<file>.part a file still arriving (resumed with Range)
//!   <root>/.partial/<id>/<file>      a file that arrived and matched its SHA-256
//!
//! A model becomes visible only by renaming its finished partial folder into
//! place. Downloads run the system curl (no configuration, no credentials) on
//! a worker; `status` never waits on them. A file another app already has
//! ([`crate::found`]) is cloned in place of its download and checked the same
//! way: its own SHA-256, on our clone.
use crate::found::{self, Places};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct File {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub name: String,
    pub description: String,
    pub family: String,
    pub languages: String,
    pub language_codes: Vec<String>,
    pub detects_language: bool,
    pub timing: String,
    pub speed: f64,
    pub accuracy: f64,
    pub recommended: bool,
    pub featured: bool,
    pub word_timestamps: bool,
    #[serde(default)]
    pub lag: Option<[f64; 3]>,
    pub license: String,
    pub files: Vec<File>,
}
impl Model {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
    /// The word-timing aligner rides in the store for its download row; it
    /// never transcribes, so it is never the model in use.
    pub fn is_aligner(&self) -> bool {
        self.family == "aligner"
    }
    /// The others only share the store's downloads: the aligner, and what
    /// finds the subject of a picture.
    pub fn transcribes(&self) -> bool {
        !matches!(self.family.as_str(), "aligner" | "subject")
    }
}
/// Main's catalog (`catalog.ts`), extracted by running it: pinned Hugging Face
/// revisions and their SHA-256.
pub fn catalog() -> Vec<Model> {
    #[derive(Deserialize)]
    struct Catalog {
        models: Vec<Model>,
    }
    serde_json::from_str::<Catalog>(include_str!("../catalog-main.json"))
        .expect("pinned catalog")
        .models
}
/// The word-timing aligner ([`crate::align`]): `facebook/wav2vec2-base-960h`
/// at a pinned revision, downloaded like a model.
pub fn aligner() -> Model {
    #[derive(Deserialize)]
    struct Catalog {
        aligner: Model,
    }
    serde_json::from_str::<Catalog>(include_str!("../catalog-main.json"))
        .expect("pinned catalog")
        .aligner
}
/// What finds the subject of a picture ([`crate::subject`]): its author's own
/// file at a pinned revision, downloaded like a speech model.
#[cfg(not(target_os = "macos"))]
pub fn subject() -> Model {
    #[derive(Deserialize)]
    struct Catalog {
        subject: Model,
    }
    serde_json::from_str::<Catalog>(include_str!("../catalog-main.json"))
        .expect("pinned catalog")
        .subject
}
/// Every speech model and then the aligner: what the app's store holds.
pub fn catalog_with_aligner() -> Vec<Model> {
    let mut models = catalog();
    models.push(aligner());
    models
}
/// Where the Cloud | Local choice is kept, beside main's `settings.json`.
const CLOUD_FILE: &str = "cloud.json";
/// The person's own ElevenLabs key (Settings › Transcription › Advanced).
const CLOUD_PROVIDER: &str = "elevenlabs-scribe-v3";
const POWERMOVE_PROVIDER: &str = "powermove";
const LOCAL_PROVIDER: &str = "local";
/// Where transcription runs, as the person chose it. Unset, it follows the
/// plan: Powermove Cloud on Aerolite, this Mac on Free.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    Unset,
    /// The models on this Mac.
    Local,
    /// Powermove Cloud, on the account's Aerolite credits.
    Powermove,
    /// ElevenLabs with the person's own key.
    Byo,
}
impl Source {
    fn provider(self) -> Option<&'static str> {
        match self {
            Self::Unset => None,
            Self::Local => Some(LOCAL_PROVIDER),
            Self::Powermove => Some(POWERMOVE_PROVIDER),
            Self::Byo => Some(CLOUD_PROVIDER),
        }
    }
    fn of(provider: &str) -> Self {
        match provider {
            CLOUD_PROVIDER => Self::Byo,
            POWERMOVE_PROVIDER => Self::Powermove,
            LOCAL_PROVIDER => Self::Local,
            _ => Self::Unset,
        }
    }
    /// The Cloud | Local choice this source shows as (`cloud` or `local`),
    /// with `aerolite` deciding an unset one.
    pub fn segment(self, aerolite: bool) -> &'static str {
        match self {
            Self::Powermove | Self::Byo => "cloud",
            Self::Local => "local",
            Self::Unset if aerolite => "cloud",
            Self::Unset => "local",
        }
    }
}
/// Headroom kept free on the disk after a model lands.
const DISK_HEADROOM: u64 = 256 * 1024 * 1024;
const CANCELLED: &str = "The download was cancelled.";
pub fn format_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{} MB", (b / 1e6).round())
    } else if b >= 1e3 {
        format!("{} KB", (b / 1e3).round())
    } else {
        format!("{bytes} bytes")
    }
}
fn valid_language(tag: &str) -> bool {
    if tag == "auto" {
        return true;
    }
    let mut parts = tag.split('-');
    let first = parts.next().unwrap_or_default();
    (2..=3).contains(&first.len())
        && first.bytes().all(|c| c.is_ascii_lowercase())
        && parts.enumerate().all(|(i, p)| {
            i < 2 && (2..=8).contains(&p.len()) && p.bytes().all(|c| c.is_ascii_alphanumeric())
        })
}
struct Download {
    received: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
}
/// The default since w260, for every profile that never picked a model.
const NANO: &str = "cohere-transcribe-2.0-nano";
/// Cohere Transcribe 03-2026, retired from the catalogue (w260), and the
/// model that succeeds it for those who chose it.
const RETIRED_COHERE: &str = "cohere-transcribe-03-2026";
const COHERE_SUCCESSOR: &str = "cohere-transcribe-2.0";
/// An existing profile's move to the model that replaces its own: it becomes
/// active once it is downloaded and checked, as the person's choice or not.
/// Saved in `settings.json` (`modelMigration`) until it lands; `"done"` after,
/// and on a profile that had nothing to move.
#[derive(Clone, Debug, PartialEq)]
struct Migration {
    to: String,
    chosen: bool,
}
#[derive(Default)]
struct State {
    active: Option<String>,
    language: String,
    /// Settings › Transcription › Transcribe Speech on Import (on unless
    /// turned off).
    on_import: bool,
    ready: BTreeSet<String>,
    downloads: BTreeMap<String, Download>,
    errors: BTreeMap<String, String>,
    partial: BTreeMap<String, u64>,
    /// Why the last automatic choice of active model wasn't saved.
    settings_error: Option<String>,
    /// The person picked the active model (Use); `false` when it was picked
    /// for them (the first model ready), as on every profile from before the
    /// flag. Settings recommends the editing model only to the latter.
    chosen: bool,
    /// Models another app already has, by id: the app's name.
    found: BTreeMap<String, &'static str>,
    /// Copies that failed verification: never offered again.
    rejected: BTreeSet<PathBuf>,
    /// When the other apps' folders were last looked at (`None`: never, or
    /// a look is under way).
    scanned: Option<Instant>,
    scanning: bool,
    /// Where transcription runs (`cloud.json`); unset until the person picks.
    source: Source,
    /// The move still to make (`None`: made, declined, or nothing to move).
    migration: Option<Migration>,
    /// `migrate` has run in this process: it acts once per launch.
    migrate_asked: bool,
}
/// How long a look at the other apps' folders stands before `status` looks again.
const RESCAN: Duration = Duration::from_secs(20);
/// The models folder. Clone freely; all clones share one state.
#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    models: Arc<Vec<Model>>,
    state: Arc<Mutex<State>>,
    /// Signalled under `state` whenever a download worker finishes.
    finished: Arc<Condvar>,
    changed: Arc<dyn Fn() + Send + Sync>,
    #[cfg(target_os = "linux")]
    installed: Option<fn(&Path)>,
    /// Where other apps keep models; `None` looks nowhere.
    places: Arc<Option<Places>>,
}
fn size_of(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
}
impl Store {
    /// Scan `root` (main's `ModelStore.load`). `changed` runs on a worker
    /// whenever status changes (progress at most every 200 ms).
    /// A settings file that is missing or not JSON gives main's defaults.
    pub fn open(
        root: &Path,
        models: Vec<Model>,
        changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String> {
        let store = Self {
            root: root.to_owned(),
            models: Arc::new(models),
            state: Arc::new(Mutex::new(State {
                language: "auto".into(),
                on_import: true,
                ..Default::default()
            })),
            finished: Arc::new(Condvar::new()),
            changed,
            #[cfg(target_os = "linux")]
            installed: None,
            places: Arc::new(None),
        };
        let unopened =
            |e: std::io::Error| format!("The transcription models folder couldn’t be opened: {e}");
        // Nothing is created until a model or a setting is saved: the app
        // opens this before the first-launch copy, which needs a fresh profile.
        if root.exists() && !root.is_dir() {
            return Err(unopened(std::io::Error::other("not a folder")));
        }
        let settings: Value = match std::fs::read(root.join("settings.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
            Err(e) => return Err(unopened(e)),
        };
        let mut state = store.state.lock().unwrap();
        state.source = std::fs::read(root.join(CLOUD_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v["provider"].as_str().map(Source::of))
            .unwrap_or_default();
        state.active = settings["activeModelId"].as_str().map(str::to_owned);
        state.chosen = settings["activeModelChosen"] == true;
        let saved = (state.active.clone(), state.chosen);
        if let Some(language) = settings["language"].as_str().filter(|l| valid_language(l)) {
            state.language = language.into();
        }
        state.on_import = settings["transcribeOnImport"].as_bool().unwrap_or(true);
        for model in store.models.iter() {
            if store.complete(model) {
                state.ready.insert(model.id.clone());
            } else {
                store.remove_stale(model);
                let partial = store.partial_size(model);
                if partial > 0 {
                    state.partial.insert(model.id.clone(), partial);
                }
            }
        }
        if state
            .active
            .as_ref()
            .is_some_and(|id| !state.ready.contains(id))
        {
            state.active = None;
        }
        if state
            .active
            .as_ref()
            .is_some_and(|id| store.model(id).is_ok_and(|m| !m.transcribes()))
        {
            state.active = None;
        }
        if state.active.is_none() {
            state.chosen = false;
            state.active = store
                .models
                .iter()
                .find(|m| m.transcribes() && state.ready.contains(&m.id))
                .map(|m| m.id.clone());
        }
        state.migration = match &settings["modelMigration"] {
            Value::Object(m) => m["to"].as_str().map(|to| Migration {
                to: to.into(),
                chosen: m["chosen"] == true,
            }),
            // Settings from before the migration: an existing profile.
            Value::Null if settings.is_object() => match saved {
                (Some(active), true) if active == RETIRED_COHERE => Some(Migration {
                    to: COHERE_SUCCESSOR.into(),
                    chosen: true,
                }),
                (Some(active), false) if active != NANO => Some(Migration {
                    to: NANO.into(),
                    chosen: false,
                }),
                _ => None,
            },
            // Done, or a fresh profile: its first model is picked as new installs' is.
            _ => None,
        }
        .filter(|m| store.model(&m.to).is_ok());
        drop(state);
        Ok(store)
    }
    /// Moves an existing profile to the model that replaces its own, once
    /// per launch until it lands: one who chose the retired Cohere model to
    /// its successor (still their choice), one who never chose to Nano, but
    /// only where this Mac transcribes (`local`). It downloads in the
    /// background like any model; the model in use stays until it is ready
    /// and checked, a failed or cancelled-by-quit download resumes on a later
    /// launch, and a running transcription keeps the model it started on.
    pub fn migrate(&self, local: bool) {
        let mut state = self.state.lock().unwrap();
        if std::mem::replace(&mut state.migrate_asked, true) {
            return;
        }
        // The default moves only where it would be used: Powermove Cloud and
        // own-key profiles are left alone. A choice moves wherever it runs.
        let Some(to) = state
            .migration
            .as_ref()
            .filter(|m| local || m.chosen)
            .map(|m| m.to.clone())
        else {
            return;
        };
        if state.ready.contains(&to) {
            self.finish_migration(&mut state);
            drop(state);
            (self.changed)();
            return;
        }
        drop(state);
        if local && let Err(error) = self.download(&to) {
            eprintln!("[transcription] {to} couldn’t start downloading: {error}");
        }
    }
    /// The migration's model is ready: it becomes active, and the retired
    /// model's folder, which nothing reads any more, is removed.
    fn finish_migration(&self, state: &mut State) {
        let Some(Migration { to, chosen }) = state.migration.take() else {
            return;
        };
        state.active = Some(to);
        state.chosen = chosen;
        state.settings_error = self.persist(state, |_| {}).err();
        for dir in [self.model_dir(RETIRED_COHERE), self.partial_dir(RETIRED_COHERE)] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    /// The person stopped or removed the migration's model: it isn't
    /// offered again.
    fn decline(&self, state: &mut State, id: &str) {
        if state.migration.as_ref().is_some_and(|m| m.to == id) {
            state.migration = None;
            state.settings_error = self.persist(state, |_| {}).err();
        }
    }
    /// Also offers the models other apps keep in `places` (looked at on a
    /// worker, now and whenever `status` finds the last look stale).
    pub fn finding(mut self, places: Option<Places>) -> Self {
        self.places = Arc::new(places);
        self.rescan();
        self
    }
    /// Looks at the other apps' folders on a worker; `changed` runs after.
    fn rescan(&self) {
        if self.places.is_none() {
            return;
        }
        {
            let mut state = self.state.lock().unwrap();
            if state.scanning {
                return;
            }
            state.scanning = true;
        }
        let store = self.clone();
        let spawned = std::thread::Builder::new()
            .name("pm-transcription-find".into())
            .spawn(move || {
                let rejected = store.state.lock().unwrap().rejected.clone();
                let found = match store.places.as_ref() {
                    Some(places) => places.scan(&store.models, &rejected),
                    None => BTreeMap::new(),
                };
                let mut state = store.state.lock().unwrap();
                let moved = state.found != found;
                state.found = found;
                state.scanning = false;
                state.scanned = Some(Instant::now());
                drop(state);
                if moved {
                    (store.changed)();
                }
            });
        if spawned.is_err() {
            self.state.lock().unwrap().scanning = false;
        }
    }
    /// Called once the files for a newly downloaded speech model are in place.
    #[cfg(target_os = "linux")]
    pub fn on_install(mut self, installed: fn(&Path)) -> Self {
        self.installed = Some(installed);
        self
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn models(&self) -> &[Model] {
        &self.models
    }
    fn model(&self, id: &str) -> Result<&Model, String> {
        self.models
            .iter()
            .find(|m| m.id == id)
            .ok_or_else(|| "That transcription model is not available.".into())
    }
    pub fn model_dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }
    fn partial_dir(&self, id: &str) -> PathBuf {
        self.root.join(".partial").join(id)
    }
    /// Its manifest names exactly the catalog's files, each at its size.
    fn complete(&self, model: &Model) -> bool {
        let dir = self.model_dir(&model.id);
        let Some(manifest) = std::fs::read(dir.join("model.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            return false;
        };
        let listed: BTreeMap<&str, &str> = manifest["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| Some((f["name"].as_str()?, f["sha256"].as_str()?)))
            .collect();
        model.files.iter().all(|f| {
            listed.get(f.name.as_str()) == Some(&f.sha256.as_str())
                && size_of(&dir.join(&f.name)) == Some(f.size)
        })
    }
    /// A finished folder naming none of today's files is an older build: give
    /// its space back (main's `removeStale`).
    fn remove_stale(&self, model: &Model) {
        let dir = self.model_dir(&model.id);
        let Some(manifest) = std::fs::read(dir.join("model.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            return;
        };
        let current: BTreeSet<String> = model
            .files
            .iter()
            .map(|f| format!("{}:{}", f.name, f.sha256))
            .collect();
        let shared = manifest["files"].as_array().into_iter().flatten().any(|f| {
            current.contains(&format!(
                "{}:{}",
                f["name"].as_str().unwrap_or_default(),
                f["sha256"].as_str().unwrap_or_default()
            ))
        });
        if !shared {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    fn partial_size(&self, model: &Model) -> u64 {
        let dir = self.partial_dir(&model.id);
        model
            .files
            .iter()
            .map(|f| {
                size_of(&dir.join(&f.name))
                    .or_else(|| size_of(&dir.join(format!("{}.part", f.name))))
                    .unwrap_or(0)
            })
            .sum()
    }
    /// Main's `TranscriptionStatus`: every catalog model and its state.
    pub fn status(&self) -> Value {
        let stale = {
            let state = self.state.lock().unwrap();
            state.scanned.is_some_and(|at| at.elapsed() > RESCAN)
        };
        if stale {
            self.rescan();
        }
        let state = self.state.lock().unwrap();
        let mut storage = 0;
        let models: Vec<Value> = self
            .models
            .iter()
            .map(|m| {
                let size = m.size();
                let mut info = json!({"id":m.id,"name":m.name,"description":m.description,"size":size,
                    "languages":m.languages,"languageCodes":m.language_codes,"speed":m.speed,
                    "accuracy":m.accuracy,"recommended":m.recommended,"wordTimestamps":m.word_timestamps,
                    "timing":m.timing,"detectsLanguage":m.detects_language,"featured":m.featured,"state":"absent"});
                if !m.transcribes() {
                    info["role"] = json!(m.family);
                }
                if state.ready.contains(&m.id) {
                    storage += size;
                    info["state"] = json!("ready");
                } else if let Some(d) = state.downloads.get(&m.id) {
                    let received = d.received.load(Ordering::Relaxed);
                    storage += received;
                    info["state"] = json!("downloading");
                    info["progress"] = json!((received as f64 / size.max(1) as f64).min(1.));
                    info["downloadedBytes"] = json!(received);
                } else {
                    if let Some(error) = state.errors.get(&m.id) {
                        info["state"] = json!("error");
                        info["error"] = json!(error);
                    }
                    if let Some(&partial) = state.partial.get(&m.id).filter(|p| **p > 0) {
                        storage += partial;
                        info["downloadedBytes"] = json!(partial);
                        info["progress"] = json!((partial as f64 / size.max(1) as f64).min(1.));
                    }
                    if let Some(app) = state.found.get(&m.id) {
                        info["foundIn"] = json!(app);
                    }
                }
                info
            })
            .collect();
        let active = state.active.clone().filter(|id| state.ready.contains(id));
        let chosen = active.is_some() && state.chosen;
        let mut status = json!({"models":models,"activeModelId":active,"activeModelChosen":chosen,"available":true,"language":state.language,
            "transcribeOnImport":state.on_import,"storageBytes":storage,"cloud":state.source == Source::Byo,
            "source":state.source.provider()});
        if let Some(error) = &state.settings_error {
            status["settingsError"] = json!(error);
        }
        if let Some(migration) = &state.migration {
            status["migratingTo"] = json!(migration.to);
        }
        status
    }
    /// The active model and its folder, or `None` when none is ready.
    pub fn active(&self) -> Option<(Model, PathBuf)> {
        let state = self.state.lock().unwrap();
        let id = state.active.clone().filter(|id| state.ready.contains(id))?;
        drop(state);
        let model = self.model(&id).ok()?.clone();
        Some((model, self.model_dir(&id)))
    }
    /// The model a request runs on (main's `pickModel`): the active one, unless
    /// word timing is needed and it lacks it; then a ready word-timed model.
    pub fn model_for(&self, words: bool) -> Option<(Model, PathBuf)> {
        let active = self.active();
        if active
            .as_ref()
            .is_some_and(|(m, _)| !words || m.word_timestamps)
        {
            return active;
        }
        let state = self.state.lock().unwrap();
        let model = self
            .models
            .iter()
            .filter(|m| m.transcribes() && state.ready.contains(&m.id))
            .find(|m| m.word_timestamps && (!words || m.timing == "word"))?
            .clone();
        let dir = self.model_dir(&model.id);
        Some((model, dir))
    }
    /// The aligner's weights, once downloaded and checked.
    pub fn aligner_file(&self) -> Option<PathBuf> {
        self.helper_file("aligner")
    }
    /// The weights that find the subject of a picture, likewise.
    #[cfg(not(target_os = "macos"))]
    pub fn subject_file(&self) -> Option<PathBuf> {
        self.helper_file("subject")
    }
    fn helper_file(&self, family: &str) -> Option<PathBuf> {
        let model = self.models.iter().find(|m| m.family == family)?;
        self.state.lock().unwrap().ready.contains(&model.id).then(|| {
            self.model_dir(&model.id).join(&model.files[0].name)
        })
    }
    /// The aligner is downloading: background transcription waits for it, so
    /// clips imported meanwhile aren't transcribed twice (without, then with).
    pub fn aligner_arriving(&self) -> bool {
        let state = self.state.lock().unwrap();
        self.models
            .iter()
            .any(|m| m.is_aligner() && state.downloads.contains_key(&m.id))
    }
    /// Whether transcription goes to ElevenLabs with the person's own key.
    pub fn cloud(&self) -> bool {
        self.source() == Source::Byo
    }
    /// Turns the person's own ElevenLabs key on or off; off leaves the
    /// choice unset (it follows the plan again). Saved before it shows.
    pub fn set_cloud(&self, on: bool) -> Result<(), String> {
        self.set_source(if on { Source::Byo } else { Source::Unset })
    }
    /// Where transcription runs, as chosen.
    pub fn source(&self) -> Source {
        self.state.lock().unwrap().source
    }
    /// Saves where transcription runs (`Unset` forgets the choice).
    pub fn set_source(&self, source: Source) -> Result<(), String> {
        let unsaved = |e: std::io::Error| format!("The cloud setting couldn’t be saved: {e}");
        let file = self.root.join(CLOUD_FILE);
        match source.provider() {
            Some(provider) => {
                std::fs::create_dir_all(&self.root).map_err(unsaved)?;
                std::fs::write(&file, format!("{}\n", json!({"provider": provider}))).map_err(unsaved)?;
            }
            None => match std::fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(unsaved(e)),
                _ => {}
            },
        }
        self.state.lock().unwrap().source = source;
        (self.changed)();
        Ok(())
    }
    pub fn language(&self) -> String {
        self.state.lock().unwrap().language.clone()
    }
    /// Whether clips with speech are transcribed in the background on import.
    pub fn transcribes_on_import(&self) -> bool {
        self.state.lock().unwrap().on_import
    }
    pub fn set_transcribe_on_import(&self, on: bool) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        self.persist(&state, |s| s["transcribeOnImport"] = json!(on))?;
        state.on_import = on;
        drop(state);
        (self.changed)();
        Ok(())
    }
    /// Writes the settings file: `state`'s, with `change` made. The caller
    /// publishes the change only once it is saved.
    fn persist(&self, state: &State, change: impl FnOnce(&mut Value)) -> Result<(), String> {
        let migration = match &state.migration {
            Some(m) => json!({"to":m.to,"chosen":m.chosen}),
            None => json!("done"),
        };
        let mut saved = json!({"activeModelId":state.active,"activeModelChosen":state.chosen,
            "language":state.language,"transcribeOnImport":state.on_import,"modelMigration":migration});
        change(&mut saved);
        std::fs::create_dir_all(&self.root)
            .map_err(|e| format!("Transcription settings couldn’t be saved: {e}"))?;
        let file = self.root.join("settings.json");
        let staged = self
            .root
            .join(format!("settings.json.{}.tmp", std::process::id()));
        let text = format!("{saved}\n");
        std::fs::write(&staged, text)
            .and_then(|()| std::fs::rename(&staged, &file))
            .map_err(|e| {
                let _ = std::fs::remove_file(&staged);
                format!("Transcription settings couldn’t be saved: {e}")
            })
    }
    /// Keeps the active model a ready one: main's choice is the first ready
    /// model in catalog order. Readiness stands even if saving the choice fails.
    fn reselect(&self, state: &mut State) {
        if state
            .active
            .as_ref()
            .is_some_and(|id| state.ready.contains(id))
        {
            return;
        }
        state.active = self
            .models
            .iter()
            .find(|m| m.transcribes() && state.ready.contains(&m.id))
            .map(|m| m.id.clone());
        state.chosen = false;
        state.settings_error = self.persist(state, |_| {}).err();
    }
    pub fn set_active(&self, id: &str) -> Result<(), String> {
        if !self.model(id)?.transcribes() {
            return Err("This model doesn’t transcribe; choose a speech model to use.".into());
        }
        let mut state = self.state.lock().unwrap();
        if !state.ready.contains(id) {
            return Err("Download this model before using it.".into());
        }
        // A choice ends any migration: it is never overridden.
        self.persist(&state, |s| {
            s["activeModelId"] = json!(id);
            s["activeModelChosen"] = json!(true);
            s["modelMigration"] = json!("done");
        })?;
        state.active = Some(id.into());
        state.chosen = true;
        state.migration = None;
        state.settings_error = None;
        drop(state);
        (self.changed)();
        Ok(())
    }
    pub fn set_language(&self, language: &str) -> Result<(), String> {
        if !valid_language(language) {
            return Err("Choose a language.".into());
        }
        let mut state = self.state.lock().unwrap();
        self.persist(&state, |s| s["language"] = json!(language))?;
        state.language = language.into();
        state.settings_error = None;
        drop(state);
        (self.changed)();
        Ok(())
    }
    /// Start (or join) a download on a worker. What arrived stays on disk, so
    /// a cancelled or failed download resumes where it stopped. A speech model
    /// that lands brings the word-timing aligner after it, when it isn't here
    /// yet: the aligner is on by default and times every model's words.
    pub fn download(&self, id: &str) -> Result<(), String> {
        let model = self.model(id)?.clone();
        let mut state = self.state.lock().unwrap();
        if state.ready.contains(id) || state.downloads.contains_key(id) {
            return Ok(());
        }
        let (received, cancel) = Self::begin(&mut state, id);
        drop(state);
        (self.changed)();
        self.spawn_fetch(model, received, cancel)
    }
    /// What a download of `id` loads, in turn: it and, with a speech model,
    /// the aligner, each unless it is here.
    pub fn brings(&self, id: &str) -> Vec<Model> {
        let state = self.state.lock().unwrap();
        let wanted = self.models.iter().find(|m| m.id == id);
        let aligner = self.models.iter().find(|m| m.is_aligner() && wanted.is_some_and(Model::transcribes));
        wanted.into_iter().chain(aligner).filter(|m| !state.ready.contains(&m.id)).cloned().collect()
    }
    /// Registers a download in `state`, so it shows (and is awaited) at once.
    fn begin(state: &mut State, id: &str) -> (Arc<AtomicU64>, Arc<AtomicBool>) {
        let received = Arc::new(AtomicU64::new(state.partial.get(id).copied().unwrap_or(0)));
        let cancel = Arc::new(AtomicBool::new(false));
        state.errors.remove(id);
        state.downloads.insert(
            id.into(),
            Download {
                received: received.clone(),
                cancel: cancel.clone(),
            },
        );
        (received, cancel)
    }
    /// The aligner, when the store holds one that isn't here or arriving.
    fn aligner_wanted(&self, state: &State) -> Option<Model> {
        self.models
            .iter()
            .find(|m| m.is_aligner())
            .filter(|m| !state.ready.contains(&m.id) && !state.downloads.contains_key(&m.id))
            .cloned()
    }
    fn spawn_fetch(
        &self,
        model: Model,
        received: Arc<AtomicU64>,
        cancel: Arc<AtomicBool>,
    ) -> Result<(), String> {
        let id = model.id.clone();
        let store = self.clone();
        let spawned = std::thread::Builder::new()
            .name("pm-transcription-download".into())
            .spawn(move || {
                let outcome = store.fetch(&model, &received, &cancel);
                #[cfg(target_os = "linux")]
                let installed = outcome.is_ok() && model.family != "subject";
                let mut state = store.state.lock().unwrap();
                state.downloads.remove(&model.id);
                let mut next = None;
                match outcome {
                    Ok(()) => {
                        state.ready.insert(model.id.clone());
                        state.partial.remove(&model.id);
                        if state.migration.as_ref().is_some_and(|m| m.to == model.id) {
                            store.finish_migration(&mut state);
                        }
                        store.reselect(&mut state);
                        // Registered under the same lock, so a queue waiting
                        // on this model sees the aligner arriving too.
                        if model.transcribes()
                            && !cancel.load(Ordering::Relaxed)
                            && let Some(aligner) = store.aligner_wanted(&state)
                        {
                            let (received, cancel) = Self::begin(&mut state, &aligner.id);
                            next = Some((aligner, received, cancel));
                        }
                    }
                    Err(error) => {
                        state
                            .partial
                            .insert(model.id.clone(), store.partial_size(&model));
                        if !cancel.load(Ordering::Relaxed) {
                            state.errors.insert(model.id.clone(), error);
                        }
                    }
                }
                store.finished.notify_all();
                drop(state);
                (store.changed)();
                #[cfg(target_os = "linux")]
                if installed && let Some(notify) = store.installed && let Some(file) = model.files.first() {
                    notify(&store.model_dir(&model.id).join(&file.name));
                }
                if let Some((aligner, received, cancel)) = next
                    && let Err(error) = store.spawn_fetch(aligner, received, cancel)
                {
                    eprintln!("[transcription] the aligner couldn’t start downloading: {error}");
                }
            });
        if let Err(e) = spawned {
            self.state.lock().unwrap().downloads.remove(&id);
            self.finished.notify_all();
            (self.changed)();
            return Err(format!("The download couldn’t start: {e}"));
        }
        Ok(())
    }
    /// Downloads `ids` one after another on a worker: each starts once the
    /// one before it has finished or failed (a failure stays in `status`).
    pub fn download_in_turn(&self, ids: Vec<String>) {
        let store = self.clone();
        let spawned = std::thread::Builder::new()
            .name("pm-transcription-queue".into())
            .spawn(move || {
                for id in ids {
                    if let Err(error) = store.download(&id) {
                        eprintln!("[transcription] {id} couldn’t start downloading: {error}");
                        continue;
                    }
                    // One at a time: the aligner a model brings counts too.
                    let aligner = store
                        .models
                        .iter()
                        .find(|m| m.is_aligner())
                        .map(|m| m.id.clone());
                    let state = store.state.lock().unwrap();
                    drop(
                        store
                            .finished
                            .wait_while(state, |s| {
                                s.downloads.contains_key(&id)
                                    || aligner
                                        .as_ref()
                                        .is_some_and(|a| s.downloads.contains_key(a))
                            })
                            .unwrap(),
                    );
                }
            });
        if let Err(error) = spawned {
            eprintln!("[transcription] the download queue couldn’t start: {error}");
        }
    }
    /// Stop a download; what arrived stays for the next attempt.
    pub fn cancel(&self, id: &str) {
        let mut state = self.state.lock().unwrap();
        if let Some(d) = state.downloads.get(id) {
            d.cancel.store(true, Ordering::Relaxed);
        }
        self.decline(&mut state, id);
    }
    /// Cancels its download and waits for the worker to stop, so nothing it
    /// publishes outlives the removal. Status then reports what is left on disk.
    pub fn remove(&self, id: &str) -> Result<(), String> {
        let model = self.model(id)?;
        let state = self.state.lock().unwrap();
        // Cancel whichever download holds the id at each wake, so one started
        // while this waited is stopped too rather than awaited to completion.
        let mut state = self
            .finished
            .wait_while(state, |s| {
                s.downloads
                    .get(id)
                    .inspect(|d| d.cancel.store(true, Ordering::Relaxed))
                    .is_some()
            })
            .unwrap();
        let removed = [self.model_dir(id), self.partial_dir(id)]
            .into_iter()
            .try_for_each(|dir| match std::fs::remove_dir_all(dir) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            });
        if !self.complete(model) {
            state.ready.remove(id);
        }
        state.errors.remove(id);
        state.partial.insert(id.into(), self.partial_size(model));
        self.decline(&mut state, id);
        self.reselect(&mut state);
        drop(state);
        (self.changed)();
        // Another app's copy may be on offer again.
        self.rescan();
        removed.map_err(|e| format!("The model couldn’t be removed: {e}"))
    }
    fn fetch(
        &self,
        model: &Model,
        received: &AtomicU64,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let partial = self.partial_dir(&model.id);
        std::fs::create_dir_all(&partial).map_err(|e| e.to_string())?;
        let have = self.partial_size(model);
        received.store(have, Ordering::Relaxed);
        let rejected = self.state.lock().unwrap().rejected.clone();
        let places = self.places.as_ref().as_ref();
        let found: BTreeMap<&str, found::Found> = model
            .files
            .iter()
            .filter(|f| size_of(&partial.join(&f.name)) != Some(f.size))
            .filter_map(|f| Some((f.name.as_str(), places?.find(f, &rejected)?)))
            .collect();
        // A clone takes no space; only what comes over the network needs room.
        let local: u64 = found
            .keys()
            .filter_map(|n| model.files.iter().find(|f| f.name == *n))
            .map(|f| f.size)
            .sum();
        let needed = model.size().saturating_sub(have).saturating_sub(local);
        if needed > 0 && free_bytes(&self.root).is_some_and(|free| free < needed + DISK_HEADROOM) {
            return Err(format!(
                "Not enough disk space. {} needs {} free.",
                model.name,
                format_bytes(needed + DISK_HEADROOM)
            ));
        }
        let mut before = 0;
        for file in &model.files {
            let done = partial.join(&file.name);
            let part = partial.join(format!("{}.part", file.name));
            if size_of(&done) != Some(file.size) {
                if let Some(found) = found.get(file.name.as_str()) {
                    self.adopt(model, file, found, &done, received, before, cancel)?;
                    // What arrived of an earlier download is ours and not needed now.
                    let _ = std::fs::remove_file(&part);
                } else {
                    file.download(&part, cancel, |bytes| {
                        received.store(before + bytes, Ordering::Relaxed);
                        (self.changed)();
                    })?;
                    std::fs::rename(&part, &done).map_err(|e| e.to_string())?;
                }
            }
            before += file.size;
            received.store(before, Ordering::Relaxed);
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        let manifest = json!({"id":model.id,"files":model.files.iter().map(|f| json!({"name":f.name,"size":f.size,"sha256":f.sha256})).collect::<Vec<_>>(),
            "completedAt":completed_at()});
        std::fs::write(
            partial.join("model.json"),
            format!(
                "{}\n",
                serde_json::to_string_pretty(&manifest).unwrap_or_default()
            ),
        )
        .map_err(|e| e.to_string())?;
        let target = self.model_dir(&model.id);
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(&partial, &target).map_err(|e| e.to_string())
    }
    /// Clones another app's copy into `done` (beside it first) and checks the
    /// clone. A copy that doesn't match is never offered again, and only our
    /// clone is removed.
    #[allow(clippy::too_many_arguments)]
    fn adopt(
        &self,
        model: &Model,
        file: &File,
        found: &found::Found,
        done: &Path,
        received: &AtomicU64,
        before: u64,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let staged = done.with_file_name(format!("{}.found", file.name));
        let _ = std::fs::remove_file(&staged);
        let unusable = |why: String| {
            format!(
                "{}’s copy of {} couldn’t be used ({why}). Download it instead.",
                found.app, model.name
            )
        };
        if let Err(e) = found::take(&found.path, &staged) {
            let _ = std::fs::remove_file(&staged);
            self.reject(&found.path);
            return Err(unusable(e.to_string()));
        }
        let progress = |n: u64| {
            received.store(before + n, Ordering::Relaxed);
            (self.changed)();
        };
        match verify_with(file, &staged, cancel, progress) {
            Ok(()) => std::fs::rename(&staged, done).map_err(|e| e.to_string()),
            Err(e) if e == CANCELLED => Err(e),
            Err(_) => {
                self.reject(&found.path);
                Err(format!(
                    "{}’s copy of {} isn’t the same model. Download it instead.",
                    found.app, model.name
                ))
            }
        }
    }
    fn reject(&self, path: &Path) {
        let mut state = self.state.lock().unwrap();
        state.rejected.insert(path.to_owned());
        state.found.clear();
        state.scanned = None;
        drop(state);
        self.rescan();
    }
}

impl File {
    /// Download a pinned file, resuming a partial copy and checking the
    /// completed file against its size and SHA-256 before returning.
    pub fn download(
        &self,
        part: &Path,
        cancel: &AtomicBool,
        progress: impl Fn(u64),
    ) -> Result<(), String> {
        for attempt in 0..2 {
            let offset = size_of(part).unwrap_or(0);
            if offset > self.size {
                std::fs::write(part, b"").map_err(|e| e.to_string())?;
            }
            if size_of(part).unwrap_or(0) < self.size {
                // No config, no credentials; a quiet minute is a stall. curl
                // writes to a pipe this process copies into `part`: when the
                // app quits or dies, curl's next write fails and it exits, so
                // a relaunch never finds a second writer on the same file.
                let offset = size_of(part).unwrap_or(0);
                let mut child: Child = pm_environment::curl().map_err(|e| e.to_string())?
                    .args([
                        "-q",
                        "--silent",
                        "--show-error",
                        "--fail",
                        "--location",
                        "--proto",
                        "=https,file",
                    ])
                    .args(["--speed-limit", "1", "--speed-time", "60", "--continue-at"])
                    .arg(offset.to_string())
                    .args(["--output", "-"])
                    .arg(&self.url)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| format!("The download couldn’t start: {e}"))?;
                let mut body = child.stdout.take().expect("piped");
                let mut sink = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(part)
                    .map_err(|e| e.to_string())?;
                let copier = std::thread::spawn(move || std::io::copy(&mut body, &mut sink));
                let status = loop {
                    if cancel.load(Ordering::Relaxed) {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = copier.join();
                        return Err(CANCELLED.into());
                    }
                    progress(size_of(part).unwrap_or(0));
                    if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                        break status;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                };
                let copied = copier.join().map_err(|_| "The download couldn’t be saved.".to_string())?;
                copied.map_err(|e| format!("The download couldn’t be saved: {e}"))?;
                if !status.success() {
                    let mut detail = String::new();
                    if let Some(mut err) = child.stderr.take() {
                        let _ = err.read_to_string(&mut detail);
                    }
                    // What is on disk is not a prefix the server recognises: start over once.
                    if status.code() == Some(33) && attempt == 0 {
                        std::fs::write(part, b"").map_err(|e| e.to_string())?;
                        continue;
                    }
                    if status.code() == Some(28) {
                        return Err(
                            "The download stalled. Check your connection and try again.".into()
                        );
                    }
                    let http = detail.rsplit("error: ").next().unwrap_or("").trim();
                    return Err(if http.is_empty() {
                        "The download failed. Try again.".into()
                    } else {
                        format!("The download failed ({http}). Try again.")
                    });
                }
            }
            return verify(self, part, cancel);
        }
        verify(self, part, cancel)
    }
}
fn verify(file: &File, part: &Path, cancel: &AtomicBool) -> Result<(), String> {
    verify_with(file, part, cancel, |_| {})
}
/// Its size and SHA-256 are the catalog's, or `part` (always ours) is removed.
/// `progress` hears the bytes read, at most every 64 MiB.
fn verify_with(
    file: &File,
    part: &Path,
    cancel: &AtomicBool,
    progress: impl Fn(u64),
) -> Result<(), String> {
    let mut hash = Sha256::new();
    let mut read = 0u64;
    let mut input = std::fs::File::open(part).map_err(|e| e.to_string())?;
    let mut buf = vec![0; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        let n = input.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        read += n as u64;
        if read % (64 << 20) < n as u64 {
            progress(read);
        }
    }
    if size_of(part) != Some(file.size) || format!("{:x}", hash.finalize()) != file.sha256 {
        let _ = std::fs::remove_file(part);
        return Err("The downloaded model did not match its checksum. Try again.".into());
    }
    Ok(())
}
fn free_bytes(dir: &Path) -> Option<u64> {
    let output = Command::new("/bin/df").arg("-k").arg(dir).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().nth(1)?;
    line.split_whitespace()
        .nth(3)?
        .parse::<u64>()
        .ok()
        .map(|k| k * 1024)
}
fn completed_at() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format!("{secs}")
}

#[cfg(test)]
mod tests {

    use super::*;
    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pm-transcribe-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    /// Opening the store creates nothing: the app opens it before the
    /// first-launch copy, which refuses a profile that isn't fresh.
    #[test]
    fn opening_creates_no_folders_until_a_setting_is_saved() {
        let base = scratch("lazy-root");
        let root = base.join("models").join("transcription");
        let store = Store::open(&root, Vec::new(), Arc::new(|| {})).unwrap();
        assert!(!base.join("models").exists());
        store.persist(&store.state.lock().unwrap(), |_| {}).unwrap();
        assert!(root.join("settings.json").is_file());
    }
    fn fixture(dir: &Path, bytes: &[u8]) -> Model {
        let source = dir.join("source.gguf");
        std::fs::write(&source, bytes).unwrap();
        let mut model = catalog()[0].clone();
        model.files = vec![File {
            name: "model.gguf".into(),
            url: format!("file://{}", source.display()),
            size: bytes.len() as u64,
            sha256: format!("{:x}", Sha256::digest(bytes)),
        }];
        model
    }
    fn wait(store: &Store, id: &str) {
        for _ in 0..500 {
            if store.status()["models"][0]["state"] != "downloading" {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("download {id} never finished");
    }
    /// Queued models download one at a time, in order, until each is ready.
    #[test]
    fn queued_downloads_run_one_at_a_time() {
        let root = scratch("queue");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        let mut first = fixture(&root.join("a"), &[1u8; 3_000_000]);
        let mut second = fixture(&root.join("b"), &[2u8; 3_000_000]);
        first.id = "first".into();
        second.id = "second".into();
        let store =
            Store::open(&root.join("models"), vec![first, second], Arc::new(|| {})).unwrap();
        store.download_in_turn(vec!["second".into(), "first".into()]);
        let mut order = vec![];
        for _ in 0..2000 {
            let status = store.status();
            let states: Vec<&str> = status["models"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["state"].as_str().unwrap())
                .collect();
            assert!(
                states.iter().filter(|s| **s == "downloading").count() <= 1,
                "{states:?}"
            );
            for (id, state) in ["first", "second"].iter().zip(&states) {
                if *state != "absent" && !order.contains(id) {
                    order.push(*id);
                }
            }
            if states.iter().all(|s| *s == "ready") {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let status = store.status();
        assert!(
            status["models"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m["state"] == "ready"),
            "{status}"
        );
        assert_eq!(order.first(), Some(&"second"), "{order:?}");
    }
    #[test]
    fn the_pinned_catalog_is_mains() {
        let models = catalog();
        assert_eq!(models.len(), 9);
        // Main's catalogue, but for owner decisions: Cohere Transcribe 2
        // Nano, which keeps every filler and restart and was the most
        // accurate on the editing clips (w260, 2026-12-07), leads it, so it is
        // the default for a new install (the first model ready, as `reselect`
        // picks it), and it is the only model recommended: not Parakeet
        // Ultra (the default before it), Nemotron (2026-11-25) or Parakeet
        // Unified EN (the default before Ultra).
        let first = &models[0];
        assert_eq!(first.id, "cohere-transcribe-2.0-nano");
        assert!(first.recommended && first.featured && first.word_timestamps);
        assert!(first.detects_language && first.language_codes.len() == 14);
        assert_eq!(first.timing, "word");
        assert_eq!(models[1].id, "cohere-transcribe-2.0");
        assert!(models.iter().all(|m| m.id != "cohere-transcribe-03-2026"));
        let unified = models.iter().find(|m| m.id == "parakeet-unified-en-0.6b").unwrap();
        assert_eq!(unified.lag, Some([0.32, 0.2, 0.]));
        let recommended: Vec<_> = models
            .iter()
            .filter(|m| m.recommended)
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(recommended, ["cohere-transcribe-2.0-nano"]);
        for model in catalog_with_aligner() {
            let file = &model.files[0];
            assert!(file.url.starts_with("https://huggingface.co/"), "{}", file.url);
            // Every file is pinned to a revision and its SHA-256.
            assert!(file.url.contains("/resolve/") && !file.url.contains("/resolve/main/"));
            assert_eq!(file.sha256.len(), 64);
        }
        let ultra = models.iter().find(|m| m.id == "parakeet-ultra").unwrap();
        assert_eq!(ultra.timing, "word");
        assert!(ultra.detects_language && ultra.language_codes.len() == 25);
        assert!(models.iter().all(|m| !m.is_aligner()));
        assert!(aligner().is_aligner());
        assert_eq!(aligner().files[0].size, 377_607_901);
    }
    #[test]
    #[cfg(not(target_os = "macos"))]
    fn what_finds_a_subject_is_never_taken_for_a_speech_model() {
        let file = &subject().files[0];
        assert!(file.url.contains("/resolve/") && !file.url.contains("/resolve/main/"));
        assert_eq!(file.sha256.len(), 64);
        let root = scratch("subject");
        let mut subject = fixture(&root, &[5u8; 20_000]);
        subject.id = self::subject().id;
        subject.family = "subject".into();
        let store = Store::open(
            &root.join("models"),
            vec![subject.clone(), Model { files: vec![], ..aligner() }],
            Arc::new(|| {}),
        )
        .unwrap();
        assert_eq!(store.subject_file(), None);
        store.download(&subject.id).unwrap();
        wait(&store, &subject.id);
        let status = store.status();
        assert_eq!((&status["models"][0]["state"], &status["models"][0]["role"]), (&json!("ready"), &json!("subject")));
        assert!(store.subject_file().is_some_and(|f| f.is_file()));
        assert!(store.active().is_none() && store.model_for(false).is_none());
        assert!(store.set_active(&subject.id).is_err());
        assert!(!store.aligner_arriving(), "it brings no aligner");
        store.remove(&subject.id).unwrap();
        assert_eq!(store.subject_file(), None);
        std::fs::remove_dir_all(root).unwrap();
    }
    /// The catalogue model `id`, fetched from a local file of `bytes`.
    fn local(dir: &Path, id: &str, bytes: &[u8]) -> Model {
        let mut model = catalog_with_aligner()
            .into_iter()
            .find(|m| m.id == id)
            .unwrap();
        let source = dir.join(format!("{id}.source"));
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(&source, bytes).unwrap();
        model.files = vec![File {
            name: model.files[0].name.clone(),
            url: format!("file://{}", source.display()),
            size: bytes.len() as u64,
            sha256: format!("{:x}", Sha256::digest(bytes)),
        }];
        model
    }
    fn editing_catalog(dir: &Path) -> Vec<Model> {
        vec![
            local(dir, "cohere-transcribe-2.0-nano", &[1u8; 6000]),
            local(dir, "parakeet-ultra", &[2u8; 5000]),
            local(dir, "wav2vec2-base-960h", &[3u8; 4000]),
        ]
    }
    fn wait_idle(store: &Store) {
        let state = store.state.lock().unwrap();
        drop(
            store
                .finished
                .wait_timeout_while(state, Duration::from_secs(30), |s| !s.downloads.is_empty())
                .unwrap(),
        );
    }
    /// A new install: the first model downloaded is the one in use, picked
    /// for the person, and the aligner arrives after it unasked.
    #[test]
    fn a_fresh_profile_gets_the_aligner_with_its_model() {
        let root = scratch("fresh-default");
        let store = Store::open(
            &root.join("models"),
            editing_catalog(&root),
            Arc::new(|| {}),
        )
        .unwrap();
        let brings = |id: &str| store.brings(id).into_iter().map(|m| m.id).collect::<Vec<_>>();
        let aligner = store.models.iter().find(|m| m.is_aligner()).unwrap().id.clone();
        assert_eq!(brings("cohere-transcribe-2.0-nano"), ["cohere-transcribe-2.0-nano", &aligner]);
        assert_eq!(brings(&aligner), [aligner.as_str()]);
        #[cfg(target_os = "linux")]
        static INSTALLED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
        #[cfg(target_os = "linux")]
        let store = store.on_install(|file| INSTALLED.lock().unwrap().push(file.to_owned()));
        store.download_in_turn(vec!["cohere-transcribe-2.0-nano".into()]);
        for _ in 0..500 {
            if store.aligner_file().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        wait_idle(&store);
        assert!(!store.aligner_arriving());
        let status = store.status();
        assert_eq!(status["activeModelId"], "cohere-transcribe-2.0-nano", "{status}");
        assert_eq!(status["activeModelChosen"], false);
        assert!(store.aligner_file().is_some(), "{status}");
        #[cfg(target_os = "linux")]
        {
            let (model, dir) = store.active().unwrap();
            for _ in 0..100 {
                if INSTALLED.lock().unwrap().len() == 2 { break }
                std::thread::sleep(Duration::from_millis(10));
            }
            let expected = [dir.join(&model.files[0].name), store.aligner_file().unwrap()];
            assert_eq!(*INSTALLED.lock().unwrap(), expected);
        }
        assert!(store.brings("cohere-transcribe-2.0-nano").is_empty());
        // The aligner's own landing brings nothing more.
        assert!(store.state.lock().unwrap().downloads.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    /// Opening an existing profile keeps the model it's on, chosen or not,
    /// when the recommended one is here too (only `migrate` moves it); a Use
    /// marks the choice, and it is kept.
    #[test]
    fn an_existing_profile_keeps_its_model_and_its_choice_is_remembered() {
        let root = scratch("existing-default");
        let models = root.join("models");
        let store = Store::open(&models, editing_catalog(&root), Arc::new(|| {})).unwrap();
        store.download("parakeet-ultra").unwrap();
        wait(&store, "parakeet-ultra");
        wait_idle(&store);
        store.download("cohere-transcribe-2.0-nano").unwrap();
        wait(&store, "cohere-transcribe-2.0-nano");
        // A profile from before Nano led: Ultra, picked for the person.
        std::fs::write(
            models.join("settings.json"),
            r#"{"activeModelId":"parakeet-ultra","language":"auto"}"#,
        )
        .unwrap();
        let again = Store::open(&models, editing_catalog(&root), Arc::new(|| {})).unwrap();
        let status = again.status();
        assert_eq!(status["activeModelId"], "parakeet-ultra");
        assert_eq!(status["activeModelChosen"], false);
        // Other settings keep the model and leave the choice unmarked.
        again.set_language("en").unwrap();
        assert_eq!(again.status()["activeModelChosen"], false);
        again.set_active("parakeet-ultra").unwrap();
        assert_eq!(again.status()["activeModelChosen"], true);
        let third = Store::open(&models, editing_catalog(&root), Arc::new(|| {})).unwrap();
        let status = third.status();
        assert_eq!(status["activeModelId"], "parakeet-ultra");
        assert_eq!(status["activeModelChosen"], true);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn cloud_transcription_is_off_until_turned_on_and_the_choice_is_kept() {
        let root = scratch("cloud");
        let store = Store::open(&root.join("models"), catalog(), Arc::new(|| {})).unwrap();
        assert!(!store.cloud());
        assert_eq!(store.status()["cloud"], false);
        assert!(!root.join("models").exists(), "nothing is written while it is off");
        store.set_cloud(true).unwrap();
        assert_eq!(store.status()["cloud"], true);
        let again = Store::open(&root.join("models"), catalog(), Arc::new(|| {})).unwrap();
        assert!(again.cloud());
        again.set_cloud(false).unwrap();
        assert!(!Store::open(&root.join("models"), catalog(), Arc::new(|| {})).unwrap().cloud());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn the_cloud_or_local_choice_is_kept_and_unset_follows_the_plan() {
        let root = scratch("source");
        let store = Store::open(&root.join("models"), catalog(), Arc::new(|| {})).unwrap();
        assert_eq!(store.source(), Source::Unset);
        assert_eq!(store.status()["source"], Value::Null);
        assert_eq!((Source::Unset.segment(true), Source::Unset.segment(false)), ("cloud", "local"));
        store.set_source(Source::Local).unwrap();
        assert_eq!(Store::open(&root.join("models"), catalog(), Arc::new(|| {})).unwrap().source(), Source::Local);
        assert_eq!(Source::Local.segment(true), "local");
        store.set_source(Source::Powermove).unwrap();
        let again = Store::open(&root.join("models"), catalog(), Arc::new(|| {})).unwrap();
        assert_eq!(again.source(), Source::Powermove);
        assert!(!again.cloud(), "Powermove Cloud is not the person's own key");
        assert_eq!(again.status()["source"], "powermove");
        assert_eq!(Source::Byo.segment(false), "cloud");
        again.set_source(Source::Unset).unwrap();
        assert!(!root.join("models").join(CLOUD_FILE).exists());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn the_aligner_downloads_like_a_model_but_is_never_the_one_in_use() {
        let root = scratch("aligner");
        let mut aligner = fixture(&root, &[3u8; 50_000]);
        aligner.id = "wav2vec2-base-960h".into();
        aligner.family = "aligner".into();
        aligner.files[0].name = "model.safetensors".into();
        let store =
            Store::open(&root.join("models"), vec![aligner.clone()], Arc::new(|| {})).unwrap();
        assert_eq!(store.aligner_file(), None);
        store.download(&aligner.id).unwrap();
        wait(&store, &aligner.id);
        let status = store.status();
        assert_eq!(status["models"][0]["state"], "ready", "{status}");
        assert_eq!(status["models"][0]["role"], "aligner");
        // Ready, yet nothing transcribes on it.
        assert_eq!(status["activeModelId"], Value::Null);
        assert!(store.active().is_none() && store.model_for(true).is_none());
        assert!(store.set_active(&aligner.id).is_err());
        let file = store.aligner_file().unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), vec![3u8; 50_000]);
        // Reopened, still found and still not in use.
        let again = Store::open(&root.join("models"), vec![aligner.clone()], Arc::new(|| {})).unwrap();
        assert_eq!(again.aligner_file(), Some(file));
        assert!(again.active().is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn a_download_lands_whole_in_mains_layout_and_resumes() {
        let root = scratch("download");
        let model = fixture(&root, &[7u8; 300_000]);
        let id = model.id.clone();
        // Part of the file already arrived in an earlier session.
        let partial = root.join("models/.partial").join(&id);
        std::fs::create_dir_all(&partial).unwrap();
        std::fs::write(partial.join("model.gguf.part"), [7u8; 1000]).unwrap();
        let store =
            Store::open(&root.join("models"), vec![model.clone()], Arc::new(|| {})).unwrap();
        assert_eq!(store.status()["models"][0]["downloadedBytes"], 1000);
        store.download(&id).unwrap();
        wait(&store, &id);
        let status = store.status();
        assert_eq!(status["models"][0]["state"], "ready", "{status}");
        assert_eq!(status["activeModelId"], json!(id));
        let dir = root.join("models").join(&id);
        assert_eq!(
            std::fs::read(dir.join("model.gguf")).unwrap(),
            vec![7u8; 300_000]
        );
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(dir.join("model.json")).unwrap()).unwrap();
        assert_eq!(manifest["files"][0]["sha256"], json!(model.files[0].sha256));
        assert!(!root.join("models/.partial").join(&id).exists());
        // Reopening finds it; settings name it active.
        let again =
            Store::open(&root.join("models"), vec![model.clone()], Arc::new(|| {})).unwrap();
        assert_eq!(again.active().unwrap().0.id, id);
        again.remove(&id).unwrap();
        assert!(!dir.exists());
        assert_eq!(again.status()["activeModelId"], Value::Null);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn a_wrong_checksum_never_becomes_a_model() {
        let root = scratch("checksum");
        let mut model = fixture(&root, b"not the model");
        model.files[0].sha256 = "0".repeat(64);
        let store =
            Store::open(&root.join("models"), vec![model.clone()], Arc::new(|| {})).unwrap();
        store.download(&model.id).unwrap();
        wait(&store, &model.id);
        let status = store.status();
        assert_eq!(status["models"][0]["state"], "error");
        assert_eq!(
            status["models"][0]["error"],
            "The downloaded model did not match its checksum. Try again."
        );
        assert!(!root.join("models").join(&model.id).exists());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn languages_and_activity_follow_mains_rules() {
        let root = scratch("settings");
        let store = Store::open(&root, catalog(), Arc::new(|| {})).unwrap();
        assert_eq!(store.language(), "auto");
        store.set_language("pt-BR").unwrap();
        assert_eq!(
            store.set_language("Portuguese").unwrap_err(),
            "Choose a language."
        );
        assert_eq!(
            store.set_active("parakeet-unified-en-0.6b").unwrap_err(),
            "Download this model before using it."
        );
        assert_eq!(
            Store::open(&root, catalog(), Arc::new(|| {}))
                .unwrap()
                .language(),
            "pt-BR"
        );
        assert_eq!(format_bytes(731_357_568), "731 MB");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn transcribe_on_import_is_on_until_turned_off_and_kept() {
        let root = scratch("on-import");
        let store = Store::open(&root, catalog(), Arc::new(|| {})).unwrap();
        assert!(store.transcribes_on_import());
        assert_eq!(store.status()["transcribeOnImport"], true);
        store.set_language("de").unwrap();
        store.set_transcribe_on_import(false).unwrap();
        let again = Store::open(&root, catalog(), Arc::new(|| {})).unwrap();
        assert!(!again.transcribes_on_import());
        // Other settings keep it.
        again.set_language("fr").unwrap();
        let third = Store::open(&root, catalog(), Arc::new(|| {})).unwrap();
        assert!(!third.transcribes_on_import());
        assert_eq!(third.language(), "fr");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn a_setting_that_isnt_saved_is_neither_reported_nor_kept() {
        let root = scratch("unsaved");
        let store = Store::open(&root, catalog(), Arc::new(|| {})).unwrap();
        store.set_language("de").unwrap();
        // A directory where the file goes makes the rename fail.
        std::fs::remove_file(root.join("settings.json")).unwrap();
        std::fs::create_dir_all(root.join("settings.json/blocked")).unwrap();
        assert!(
            store
                .set_language("fr")
                .unwrap_err()
                .starts_with("Transcription settings couldn’t be saved")
        );
        assert_eq!(store.language(), "de");
        assert!(
            Store::open(&root, catalog(), Arc::new(|| {}))
                .err()
                .unwrap()
                .starts_with("The transcription models folder couldn’t be opened")
        );
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("settings.json"), "{not json").unwrap();
        assert_eq!(
            Store::open(&root, catalog(), Arc::new(|| {}))
                .unwrap()
                .language(),
            "auto"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn a_downloaded_model_stays_ready_when_its_selection_cant_be_saved() {
        let root = scratch("unsaved-active");
        let model = fixture(&root, &[3u8; 4096]);
        let store =
            Store::open(&root.join("models"), vec![model.clone()], Arc::new(|| {})).unwrap();
        std::fs::create_dir_all(root.join("models/settings.json/blocked")).unwrap();
        store.download(&model.id).unwrap();
        wait(&store, &model.id);
        let status = store.status();
        assert_eq!(status["models"][0]["state"], "ready", "{status}");
        assert_eq!(status["activeModelId"], json!(model.id));
        assert!(
            status["settingsError"]
                .as_str()
                .unwrap()
                .starts_with("Transcription settings couldn’t be saved")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    /// Bytes of `path` no other file shares (APFS `ATTR_CMNEXT_PRIVATESIZE`):
    /// none for a fresh clone, all of them for a copy.
    #[cfg(target_os = "macos")]
    fn private_bytes(path: &Path) -> u64 {
        use std::os::unix::ffi::OsStrExt;
        #[repr(C)]
        struct Request {
            bitmapcount: u16,
            reserved: u16,
            common: u32,
            volume: u32,
            dir: u32,
            file: u32,
            extended: u32,
        }
        #[repr(C, packed(4))]
        struct Reply {
            length: u32,
            returned: [u32; 5],
            private: u64,
        }
        let mut request = Request {
            bitmapcount: 5,
            reserved: 0,
            common: 0x8000_0000, // ATTR_CMN_RETURNED_ATTRS
            volume: 0,
            dir: 0,
            file: 0,
            extended: 0x0000_0008, // ATTR_CMNEXT_PRIVATESIZE
        };
        let mut reply = Reply {
            length: 0,
            returned: [0; 5],
            private: u64::MAX,
        };
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: the buffers are ours and sized as passed.
        let done = unsafe {
            libc::getattrlist(
                c.as_ptr(),
                (&raw mut request).cast(),
                (&raw mut reply).cast(),
                std::mem::size_of::<Reply>(),
                0x0000_0020, // FSOPT_ATTR_CMN_EXTENDED
            )
        };
        assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
        let returned = reply.returned;
        assert_eq!(returned[4] & 8, 8, "private size not reported");
        reply.private
    }
    /// What a person sees of another app's file: its bytes, size, time and mode.
    fn fingerprint(path: &Path) -> (String, u64, std::time::SystemTime, u32) {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(path).unwrap();
        (
            format!("{:x}", Sha256::digest(std::fs::read(path).unwrap())),
            meta.len(),
            meta.modified().unwrap(),
            meta.permissions().mode(),
        )
    }
    fn hex_home(root: &Path, model: &Model, bytes: &[u8]) -> (PathBuf, PathBuf) {
        let home = root.join("home");
        let folder = home.join("Library/Application Support/hex/models");
        std::fs::create_dir_all(&folder).unwrap();
        let theirs = folder.join(&model.files[0].name);
        std::fs::write(&theirs, bytes).unwrap();
        (home, theirs)
    }
    fn places_in(home: &Path) -> Option<Places> {
        let home = home.to_owned();
        Places::with_env(move |name| (name == "HOME").then(|| home.clone().into()))
    }
    fn wait_found(store: &Store) -> Value {
        for _ in 0..500 {
            let status = store.status();
            if status["models"][0]["foundIn"].is_string() {
                return status;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("never found: {}", store.status());
    }
    /// A model Hex already has is offered, then cloned (sharing its blocks)
    /// and checked; Hex's file stays exactly as it was, through our delete too.
    #[test]
    fn another_apps_model_is_cloned_and_verified_and_left_alone() {
        let root = scratch("found-clone");
        let bytes: Vec<u8> = (0..8u32 << 20).map(|i| (i * 7 % 251) as u8).collect();
        let mut model = fixture(&root, &bytes);
        // Never fetched: the URL leads nowhere.
        model.files[0].url = format!("file://{}/nowhere.gguf", root.display());
        let (home, theirs) = hex_home(&root, &model, &bytes);
        let before = fingerprint(&theirs);
        let store = Store::open(&root.join("models"), vec![model.clone()], Arc::new(|| {}))
            .unwrap()
            .finding(places_in(&home));
        let status = wait_found(&store);
        assert_eq!(status["models"][0]["foundIn"], "Hex");
        assert_eq!(status["models"][0]["state"], "absent");
        store.download(&model.id).unwrap();
        wait(&store, &model.id);
        let status = store.status();
        assert_eq!(status["models"][0]["state"], "ready", "{status}");
        assert_eq!(status["activeModelId"], json!(model.id));
        assert!(status["models"][0]["foundIn"].is_null());
        let ours = root
            .join("models")
            .join(&model.id)
            .join(&model.files[0].name);
        assert_eq!(std::fs::read(&ours).unwrap(), bytes);
        #[cfg(target_os = "macos")]
        assert_eq!(private_bytes(&ours), 0, "a clone shares every block");
        assert!(
            !ours
                .with_file_name(format!("{}.found", model.files[0].name))
                .exists()
        );
        assert_eq!(fingerprint(&theirs), before);
        // Deleting ours touches only ours, and Hex's is on offer again.
        store.remove(&model.id).unwrap();
        assert!(!ours.exists());
        assert_eq!(fingerprint(&theirs), before);
        assert_eq!(wait_found(&store)["models"][0]["foundIn"], "Hex");
        std::fs::remove_dir_all(root).unwrap();
    }
    /// Same name and size but other bytes: refused after the check, only our
    /// clone removed, never offered again; Download then uses the network.
    #[test]
    fn another_apps_file_that_doesnt_match_is_refused() {
        let root = scratch("found-mismatch");
        let bytes = vec![3u8; 1 << 20];
        let model = fixture(&root, &bytes);
        let (home, theirs) = hex_home(&root, &model, &vec![4u8; 1 << 20]);
        let before = fingerprint(&theirs);
        let store = Store::open(&root.join("models"), vec![model.clone()], Arc::new(|| {}))
            .unwrap()
            .finding(places_in(&home));
        wait_found(&store);
        store.download(&model.id).unwrap();
        wait(&store, &model.id);
        let status = store.status();
        assert_eq!(status["models"][0]["state"], "error", "{status}");
        assert_eq!(
            status["models"][0]["error"],
            format!(
                "Hex’s copy of {} isn’t the same model. Download it instead.",
                model.name
            )
        );
        assert_eq!(fingerprint(&theirs), before);
        assert!(!root.join("models").join(&model.id).exists());
        let partial = root.join("models/.partial").join(&model.id);
        assert!(
            !partial
                .join(format!("{}.found", model.files[0].name))
                .exists()
        );
        // Not offered again; Retry downloads it.
        std::thread::sleep(Duration::from_millis(100));
        assert!(store.status()["models"][0]["foundIn"].is_null());
        store.download(&model.id).unwrap();
        wait(&store, &model.id);
        assert_eq!(store.status()["models"][0]["state"], "ready");
        assert_eq!(fingerprint(&theirs), before);
        std::fs::remove_dir_all(root).unwrap();
    }
    /// macOS clones on APFS. The portable fallback copies to a new file.
    #[test]
    fn taking_a_file_keeps_the_source_intact() {
        let root = scratch("take");
        let from = root.join("theirs.gguf");
        let bytes: Vec<u8> = (0..4u32 << 20).map(|i| (i % 253) as u8).collect();
        std::fs::write(&from, &bytes).unwrap();
        let link = root.join("link.gguf");
        std::os::unix::fs::symlink(&from, &link).unwrap();
        let before = fingerprint(&from);
        let taken = found::take(&link, &root.join("ours.gguf")).unwrap();
        #[cfg(target_os = "macos")]
        assert_eq!(taken, found::Taken::Cloned);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(taken, found::Taken::Copied);
        assert_eq!(std::fs::read(root.join("ours.gguf")).unwrap(), bytes);
        assert!(
            !std::fs::symlink_metadata(root.join("ours.gguf"))
                .unwrap()
                .is_symlink()
        );
        #[cfg(target_os = "macos")]
        assert_eq!(private_bytes(&root.join("ours.gguf")), 0);
        // A copy, by contrast, owns its blocks.
        std::fs::write(root.join("copy.gguf"), &bytes).unwrap();
        #[cfg(target_os = "macos")]
        assert!(private_bytes(&root.join("copy.gguf")) >= bytes.len() as u64);
        // Never over an existing file.
        assert!(found::take(&link, &root.join("ours.gguf")).is_err());
        assert_eq!(fingerprint(&from), before);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn removing_a_model_mid_download_leaves_nothing_and_it_downloads_again() {
        let root = scratch("remove-mid-download");
        let model = fixture(&root, &[5u8; 64 << 20]);
        let store =
            Store::open(&root.join("models"), vec![model.clone()], Arc::new(|| {})).unwrap();
        for _ in 0..3 {
            store.download(&model.id).unwrap();
            store.remove(&model.id).unwrap();
            let status = store.status();
            assert_eq!(status["models"][0]["state"], "absent", "{status}");
            assert_eq!(status["models"][0]["downloadedBytes"], Value::Null);
            assert_eq!(status["activeModelId"], Value::Null);
            assert!(!root.join("models").join(&model.id).exists());
            assert!(!root.join("models/.partial").join(&model.id).exists());
        }
        store.download(&model.id).unwrap();
        wait(&store, &model.id);
        assert_eq!(store.status()["models"][0]["state"], "ready");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The models a migration moves between, each fetched from a local file.
    fn migration_catalog(dir: &Path) -> Vec<Model> {
        vec![
            local(dir, NANO, &[1u8; 6000]),
            local(dir, COHERE_SUCCESSOR, &[4u8; 7000]),
            local(dir, "parakeet-ultra", &[2u8; 5000]),
            local(dir, "wav2vec2-base-960h", &[3u8; 4000]),
        ]
    }
    /// `id` already on disk (and the aligner), without a download.
    fn on_disk(models: &Path, catalog: &[Model], ids: &[&str]) {
        for model in catalog.iter().filter(|m| ids.contains(&m.id.as_str()) || m.is_aligner()) {
            let source = model.files[0].url.trim_start_matches("file://");
            let dir = models.join(&model.id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::copy(source, dir.join(&model.files[0].name)).unwrap();
            let manifest = json!({"id":model.id,"files":[{"name":model.files[0].name,"sha256":model.files[0].sha256}]});
            std::fs::write(dir.join("model.json"), manifest.to_string()).unwrap();
        }
    }
    /// A profile from before the migration: `settings`, Ultra on disk, and
    /// the retired Cohere model's folder.
    fn existing(name: &str, settings: Value) -> (PathBuf, PathBuf, Vec<Model>) {
        let root = scratch(name);
        let models = root.join("models");
        let catalog = migration_catalog(&root);
        on_disk(&models, &catalog, &["parakeet-ultra"]);
        std::fs::create_dir_all(models.join(RETIRED_COHERE)).unwrap();
        std::fs::write(models.join(RETIRED_COHERE).join("model.gguf"), [9u8; 100]).unwrap();
        std::fs::write(models.join("settings.json"), settings.to_string()).unwrap();
        (root, models, catalog)
    }
    fn saved(models: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(models.join("settings.json")).unwrap()).unwrap()
    }
    /// Never chose (a profile from before the flag, on Ultra): Ultra stays
    /// in use until Nano has downloaded and been checked, then Nano is
    /// active, still picked for the person. It happens once.
    #[test]
    fn a_profile_that_never_chose_moves_to_nano_once_it_is_ready() {
        let (root, models, catalog) =
            existing("migrate-unchosen", json!({"activeModelId":"parakeet-ultra","language":"en"}));
        let store = Store::open(&models, catalog.clone(), Arc::new(|| {})).unwrap();
        let status = store.status();
        assert_eq!(status["activeModelId"], "parakeet-ultra");
        assert_eq!(status["migratingTo"], NANO);
        assert_eq!(store.model_for(true).unwrap().0.id, "parakeet-ultra");
        store.migrate(true);
        wait_idle(&store);
        let status = store.status();
        assert_eq!(status["activeModelId"], NANO, "{status}");
        assert_eq!(status["activeModelChosen"], false);
        assert_eq!(status["migratingTo"], Value::Null);
        assert_eq!(status["language"], "en");
        let settings = saved(&models);
        assert_eq!(settings["activeModelId"], NANO);
        assert_eq!(settings["modelMigration"], "done");
        // Its own models stay; the retired folder goes with the move.
        assert!(store.status()["models"][2]["state"] == "ready");
        assert!(!models.join(RETIRED_COHERE).exists());
        // Relaunched: nothing more to do.
        let again = Store::open(&models, catalog, Arc::new(|| {})).unwrap();
        again.migrate(true);
        assert!(again.state.lock().unwrap().downloads.is_empty());
        assert_eq!(again.status()["activeModelId"], NANO);
        std::fs::remove_dir_all(root).unwrap();
    }
    /// Chose the retired Cohere model: mapped to its successor, still their
    /// choice. Meanwhile the first ready model stands in, settings saved in
    /// between keep the mapping, and the old folder goes once 2.0 is ready.
    #[test]
    fn a_choice_of_the_retired_cohere_moves_to_its_successor() {
        let (root, models, catalog) = existing(
            "migrate-retired",
            json!({"activeModelId":RETIRED_COHERE,"activeModelChosen":true,"language":"auto"}),
        );
        let store = Store::open(&models, catalog.clone(), Arc::new(|| {})).unwrap();
        let status = store.status();
        assert_eq!(status["activeModelId"], "parakeet-ultra");
        assert_eq!(status["migratingTo"], COHERE_SUCCESSOR);
        store.set_language("fr").unwrap();
        assert_eq!(saved(&models)["modelMigration"], json!({"to":COHERE_SUCCESSOR,"chosen":true}));
        // Powermove Cloud: the choice is mapped, nothing downloads.
        store.migrate(false);
        assert!(store.state.lock().unwrap().downloads.is_empty());
        assert!(models.join(RETIRED_COHERE).exists());
        // A later launch on this Mac downloads it.
        let again = Store::open(&models, catalog.clone(), Arc::new(|| {})).unwrap();
        assert_eq!(again.status()["migratingTo"], COHERE_SUCCESSOR);
        again.migrate(true);
        wait_idle(&again);
        let status = again.status();
        assert_eq!(status["activeModelId"], COHERE_SUCCESSOR, "{status}");
        assert_eq!(status["activeModelChosen"], true);
        assert_eq!(status["language"], "fr");
        assert!(!models.join(RETIRED_COHERE).exists());
        let third = Store::open(&models, catalog, Arc::new(|| {})).unwrap();
        assert_eq!(third.status()["activeModelId"], COHERE_SUCCESSOR);
        assert_eq!(third.status()["activeModelChosen"], true);
        assert_eq!(third.status()["migratingTo"], Value::Null);
        std::fs::remove_dir_all(root).unwrap();
    }
    /// Any other choice stays, Nano downloaded or not; a choice made while a
    /// migration waits ends it, as does stopping its download.
    #[test]
    fn a_choice_is_never_overridden() {
        let (root, models, catalog) = existing(
            "migrate-chosen",
            json!({"activeModelId":"parakeet-ultra","activeModelChosen":true}),
        );
        on_disk(&models, &catalog, &[NANO]);
        let store = Store::open(&models, catalog.clone(), Arc::new(|| {})).unwrap();
        assert_eq!(store.status()["migratingTo"], Value::Null);
        store.migrate(true);
        assert_eq!(store.status()["activeModelId"], "parakeet-ultra");
        assert!(models.join(RETIRED_COHERE).exists());
        std::fs::remove_dir_all(models.join(NANO)).unwrap();
        // Picked while Nano waits: the pick stands.
        let unchosen = json!({"activeModelId":"parakeet-ultra"}).to_string();
        std::fs::write(models.join("settings.json"), &unchosen).unwrap();
        let picked = Store::open(&models, catalog.clone(), Arc::new(|| {})).unwrap();
        assert_eq!(picked.status()["migratingTo"], NANO);
        picked.set_active("parakeet-ultra").unwrap();
        assert_eq!(picked.status()["migratingTo"], Value::Null);
        assert_eq!(saved(&models)["modelMigration"], "done");
        // Its download stopped in Settings: not offered again.
        std::fs::write(models.join("settings.json"), &unchosen).unwrap();
        let stopped = Store::open(&models, catalog.clone(), Arc::new(|| {})).unwrap();
        stopped.cancel(NANO);
        assert_eq!(saved(&models)["modelMigration"], "done");
        let later = Store::open(&models, catalog, Arc::new(|| {})).unwrap();
        later.migrate(true);
        assert!(later.state.lock().unwrap().downloads.is_empty());
        assert_eq!(later.status()["activeModelId"], "parakeet-ultra");
        std::fs::remove_dir_all(root).unwrap();
    }
    /// Never chose, on Powermove Cloud or their own key: left alone, even
    /// with Nano on disk, until a launch where this Mac transcribes.
    #[test]
    fn cloud_profiles_that_never_chose_are_left_alone() {
        let (root, models, catalog) =
            existing("migrate-cloud", json!({"activeModelId":"parakeet-ultra"}));
        on_disk(&models, &catalog, &[NANO]);
        let store = Store::open(&models, catalog.clone(), Arc::new(|| {})).unwrap();
        store.migrate(false);
        assert!(store.state.lock().unwrap().downloads.is_empty());
        assert_eq!(store.status()["activeModelId"], "parakeet-ultra");
        assert_eq!(store.status()["migratingTo"], NANO);
        let local = Store::open(&models, catalog, Arc::new(|| {})).unwrap();
        local.migrate(true);
        assert_eq!(local.status()["activeModelId"], NANO);
        std::fs::remove_dir_all(root).unwrap();
    }
    /// Offline (or out of disk, or a bad file): the model in use stays and
    /// the next launch tries again; one launch tries once.
    #[test]
    fn a_failed_migration_keeps_the_model_and_tries_again_next_launch() {
        let (root, models, mut catalog) =
            existing("migrate-offline", json!({"activeModelId":"parakeet-ultra"}));
        let source = catalog[0].files[0].url.trim_start_matches("file://").to_owned();
        let hidden = format!("{source}.away");
        std::fs::rename(&source, &hidden).unwrap();
        let store = Store::open(&models, catalog.clone(), Arc::new(|| {})).unwrap();
        store.migrate(true);
        wait_idle(&store);
        let status = store.status();
        assert_eq!(status["models"][0]["state"], "error", "{status}");
        assert_eq!(status["activeModelId"], "parakeet-ultra");
        assert_eq!(status["migratingTo"], NANO);
        store.migrate(true);
        assert!(store.state.lock().unwrap().downloads.is_empty());
        // A file that arrives wrong never becomes the model.
        std::fs::write(&source, [8u8; 6000]).unwrap();
        let wrong = Store::open(&models, catalog.clone(), Arc::new(|| {})).unwrap();
        wrong.migrate(true);
        wait_idle(&wrong);
        assert_eq!(wrong.status()["activeModelId"], "parakeet-ultra");
        assert_eq!(wrong.status()["migratingTo"], NANO);
        std::fs::rename(&hidden, &source).unwrap();
        catalog[0].files[0].url = format!("file://{source}");
        let online = Store::open(&models, catalog, Arc::new(|| {})).unwrap();
        online.migrate(true);
        wait_idle(&online);
        assert_eq!(online.status()["activeModelId"], NANO);
        std::fs::remove_dir_all(root).unwrap();
    }
    /// Quit mid-download: the next launch resumes what arrived, and the
    /// migration, a Settings Download and onboarding's queue share one
    /// download.
    #[test]
    fn a_relaunch_mid_migration_resumes_one_download() {
        let (root, models, catalog) =
            existing("migrate-relaunch", json!({"activeModelId":"parakeet-ultra"}));
        let partial = models.join(".partial").join(NANO);
        std::fs::create_dir_all(&partial).unwrap();
        std::fs::write(partial.join(format!("{}.part", catalog[0].files[0].name)), [1u8; 3000])
            .unwrap();
        let store = Store::open(&models, catalog.clone(), Arc::new(|| {})).unwrap();
        assert_eq!(store.status()["models"][0]["downloadedBytes"], 3000);
        store.migrate(true);
        store.migrate(true);
        store.download(NANO).unwrap();
        store.download_in_turn(vec![NANO.into()]);
        {
            let state = store.state.lock().unwrap();
            assert!(state.downloads.len() <= 1, "{:?}", state.downloads.keys());
        }
        wait_idle(&store);
        std::thread::sleep(Duration::from_millis(50));
        wait_idle(&store);
        let status = store.status();
        assert_eq!(status["activeModelId"], NANO, "{status}");
        assert_eq!(status["models"][0]["error"], Value::Null);
        assert_eq!(
            std::fs::read(models.join(NANO).join(&catalog[0].files[0].name)).unwrap(),
            vec![1u8; 6000]
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    /// A new install has nothing to move: its first model stays the one
    /// picked for it, on every later launch.
    #[test]
    fn a_fresh_profile_has_nothing_to_migrate() {
        let root = scratch("migrate-fresh");
        let models = root.join("models");
        let catalog = migration_catalog(&root);
        let store = Store::open(&models, catalog.clone(), Arc::new(|| {})).unwrap();
        store.download("parakeet-ultra").unwrap();
        wait_idle(&store);
        assert_eq!(saved(&models)["modelMigration"], "done");
        let again = Store::open(&models, catalog, Arc::new(|| {})).unwrap();
        again.migrate(true);
        assert_eq!(again.status()["migratingTo"], Value::Null);
        assert_eq!(again.status()["activeModelId"], "parakeet-ultra");
        assert!(again.state.lock().unwrap().downloads.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
