//! `run_script` on a session: the script's tool calls are this session's own
//! calls (same access, grant, staging and co-edit rules), and its project
//! changes become one Undo step.
use super::*;
use crate::script::{self, DEFAULT_SECONDS};
use pm_runtime_v8::{ScriptApi, ScriptFailure, ScriptLimits, ScriptRun};
use std::time::{Duration, Instant};

/// A script's speech calls wait at most this long, so Stop and the time
/// limit reach the script between them; it calls again while they run.
const SCRIPT_WAIT: Duration = Duration::from_secs(5);
/// The pseudo-call `pm.show` makes: images the script hands back.
pub const SHOW: &str = "script.show";
/// The pseudo-call `pm.state` makes: a small scratchpad kept per project and agent run.
pub const STATE: &str = "script.state";
/// The pseudo-call `pm.result` makes: the last returned value.
pub const RESULT: &str = "script.result";
/// One page of an oversized returned value, leaving room for logs.
const RESULT_PAGE_BYTES: usize = pm_runtime_v8::OUTPUT_BYTES * 3 / 4;
/// The pseudo-call `pm.ui` makes for what no tool answers: the stored keymap,
/// the app's settings as data, and `present` (acting in the person's view on
/// their explicit ask).
pub const UI: &str = "script.ui";
/// The most times one run acts in the person's view.
const PRESENT_MAX: usize = 32;
/// The pseudo-call `pm.skills` makes: the editing skills every agent shares.
pub const SKILLS: &str = "script.skills";
/// The pseudo-call a join card makes: a PNG drawn from the levels and words
/// the script read (see `crate::join_card`), kept as a frame.
pub const CARD: &str = "script.card";
/// Pure modeling kernel. All document writes still go through edit_3d.
pub const MODEL: &str = "script.model";
/// Reads and measures code for a 3D model before it reaches the project.
pub const CODE3D: &str = "script.code3d";
/// The pseudo-call `pm.progress` makes: a line on the call's progress
/// channel while the script runs (dropped when nothing listens).
pub const PROGRESS: &str = "script.progress";
/// The pseudo-call `pm.watch` makes: frames and sound of a span, handed
/// back with the script's result (see `crate::watch`).
pub const WATCH: &str = "script.watch";
/// How long a watch waits for a transcript a model that doesn't hear needs
/// (the job keeps going after it).
const TRANSCRIPT_WAIT: Duration = Duration::from_secs(20);
/// The longest one ask for a transcript waits before the watch looks again
/// whether its run is still going.
const WORDS_TURN: Duration = Duration::from_secs(1);
/// The most images one script hands back with its result.
const SHOWN_MAX: usize = 16;
/// How wide run_script's `frames` are: enough to judge an edit, and about 300
/// tokens each to a model.
const FRAME_WIDTH: u64 = 640;
/// Byte and entry caps for `pm.state`.
const STATE_MAX_BYTES: usize = 64 * 1024;
const STATE_MAX_KEYS: usize = 128;
/// A `pm.state` value over this is kept whole beside the state, which holds
/// a reference to it (`STORED`); one value keeps at most `STATE_VALUE_MAX_BYTES`.
const STATE_INLINE_BYTES: usize = 8 * 1024;
const STATE_VALUE_MAX_BYTES: usize = 32 * 1024 * 1024;
const STORED: &str = "$pmStored";
/// Byte and entry caps for `KEPT_READS` (LRU).
const KEPT_MAX_BYTES: usize = 32 * 1024 * 1024;
const KEPT_MAX_ENTRY_BYTES: usize = 8 * 1024 * 1024;
const KEPT_MAX_ENTRIES: usize = 256;
/// Byte and entry caps for host-side frame storage during one script run.
const FRAMES_MAX_BYTES: usize = 64 * 1024 * 1024;
const FRAMES_MAX_COUNT: usize = 64;
/// Reads of an asset's own file that are kept: the same file read the same
/// way answers at once (`pm.media.understand` a second time).
const KEPT_READS: &[&str] = &[
    "probe_media",
    "media_waveform",
    "transcribe_media",
    "sample_media_frames",
];
/// Commands safe to run via `pm.commands.run` inside a script. History
/// commands (`undo`, `redo`) are excluded because they break Undo squashing.
pub const SCRIPT_ALLOWED_COMMANDS: &[&str] = &[
    "shortcuts",
    "transport.play",
    "transport.pause",
    "transport.seek",
    "transport.loop",
    "workArea.set",
    "precompose.selection",
    "composition.new",
    "footage.interpret",
    "color.importCdlFile",
    "color.exportCdlFile",
    "look.reset",
    "look.choose",
    "extension.undo",
    "extension.setEnabled",
];

/// What each script-runnable command does, for a host with no window.
const SCRIPT_COMMAND_LABELS: &[(&str, &str, &str)] = &[
    ("shortcuts", "Keyboard Shortcuts (set the keymap)", "Settings"),
    ("transport.play", "Play (this session's evaluation time only)", "Transport"),
    ("transport.pause", "Pause (this session's evaluation time only)", "Transport"),
    ("transport.seek", "Seek this session's evaluation time", "Transport"),
    ("transport.loop", "Loop (this session's evaluation time only)", "Transport"),
    ("workArea.set", "Set Work Area", "Composition"),
    ("precompose.selection", "Pre-compose Selection", "Layer"),
    ("composition.new", "New Composition", "Composition"),
    ("footage.interpret", "Interpret Footage", "File"),
    ("color.importCdlFile", "Import CDL", "Color"),
    ("color.exportCdlFile", "Export CDL", "Color"),
    ("look.reset", "Reset Look to Powermove", "View"),
    ("look.choose", "Choose the Look", "View"),
    ("extension.undo", "Undo Extension Change", "Extensions"),
    ("extension.setEnabled", "Turn an Extension Off or On", "Extensions"),
];

/// Each extension's state after it was published: "ok", "off" or what is wrong.
fn live_health(published: &Value, ids: &[String]) -> Value {
    let rows = published["health"].as_array().map_or(&[][..], Vec::as_slice);
    ids.iter()
        .filter_map(|id| {
            let row = rows.iter().find(|row| row["id"] == id.as_str())?;
            let wrong: Vec<&str> = row["health"]
                .as_object()
                .into_iter()
                .flat_map(|states| states.values())
                .filter(|state| state.is_object() && state["state"] != "ok")
                .map(|state| {
                    ["error", "message", "state"].iter().find_map(|key| state[*key].as_str()).unwrap_or("not running")
                })
                .collect();
            let said = match (row["enabled"] == false, wrong.is_empty()) {
                (true, _) => "off".to_owned(),
                (_, true) => "ok".to_owned(),
                _ => wrong.join("; "),
            };
            Some((id.clone(), Value::String(said)))
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// `list_commands` on a host with no window: the commands a script runs
/// (pm.commands.run), in the shape the window's list has.
pub(crate) fn headless_commands(query: &str) -> Value {
    let q = query.to_lowercase();
    let commands: Vec<Value> = SCRIPT_ALLOWED_COMMANDS
        .iter()
        .filter_map(|id| SCRIPT_COMMAND_LABELS.iter().find(|(c, ..)| c == id))
        .filter(|(id, label, menu)| {
            q.is_empty()
                || [id, label, menu]
                    .iter()
                    .any(|t| t.to_lowercase().contains(&q))
        })
        .map(|(id, label, menu)| {
            json!({"command": id, "label": label, "menu": menu, "keys": [], "enabled": true, "args": []})
        })
        .collect();
    json!({
        "commands": commands,
        "note": "This host has no window, so only the commands a script runs (pm.commands.run) are listed; menu and key commands need the app's window. Saving is save_project; edits are pm functions.",
    })
}

/// Host-side image store behind opaque frame ids (`frame-1`, …) so raw image
/// bytes never enter the V8 heap.
#[derive(Default)]
pub(crate) struct FrameStore {
    next: u64,
    total_bytes: usize,
    frames: std::collections::HashMap<String, (Value, usize, u64)>,
    pub(crate) staging: Option<ScriptStaging>,
    pub(crate) flushed_to_kernel: bool,
    pub(crate) script_committed: bool,
}
impl FrameStore {
    pub(crate) fn clear(&mut self) {
        self.frames.clear();
        self.total_bytes = 0;
    }
    pub(crate) fn insert(&mut self, image: Value) -> String {
        let bytes = image["data"].as_str().map_or(0, str::len)
            + image["mimeType"].as_str().map_or(0, str::len);
        self.next += 1;
        let seq = self.next;
        let id = format!("frame-{seq}");
        while (self.frames.len() >= FRAMES_MAX_COUNT
            || self.total_bytes.saturating_add(bytes) > FRAMES_MAX_BYTES)
            && !self.frames.is_empty()
        {
            let Some(oldest) = self
                .frames
                .iter()
                .min_by_key(|(_, (_, _, s))| *s)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((_, old_bytes, _)) = self.frames.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(old_bytes);
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.frames.insert(id.clone(), (image, bytes, seq));
        id
    }
    pub(crate) fn get(&self, id: &str) -> Option<Value> {
        self.frames.get(id).map(|(v, _, _)| v.clone())
    }
}

/// Byte-bounded LRU cache for `KEPT_READS`, shared by MCP and Aero.
#[derive(Default)]
struct ReadCache {
    tick: u64,
    total_bytes: usize,
    entries: std::collections::HashMap<String, (Value, usize, u64)>,
    max_bytes: usize,
    max_entries: usize,
}
impl ReadCache {
    fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            tick: 0,
            total_bytes: 0,
            entries: std::collections::HashMap::new(),
            max_bytes,
            max_entries,
        }
    }
    fn get(&mut self, key: &str) -> Option<Value> {
        self.tick += 1;
        let tick = self.tick;
        let entry = self.entries.get_mut(key)?;
        entry.2 = tick;
        Some(entry.0.clone())
    }
    fn insert(&mut self, key: &str, value: &Value) {
        let bytes = key.len() + value.to_string().len();
        if bytes > KEPT_MAX_ENTRY_BYTES.min(self.max_bytes) {
            return;
        }
        if let Some((_, old_bytes, _)) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(old_bytes);
        }
        while (self.entries.len() >= self.max_entries
            || self.total_bytes.saturating_add(bytes) > self.max_bytes)
            && !self.entries.is_empty()
        {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, _, last))| *last)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((_, old_bytes, _)) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(old_bytes);
            }
        }
        self.tick += 1;
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.entries
            .insert(key.to_owned(), (value.clone(), bytes, self.tick));
    }
}

/// Kept reads, by tool, arguments and the asset's file fingerprint.
fn kept() -> &'static std::sync::Mutex<ReadCache> {
    static KEPT: std::sync::OnceLock<std::sync::Mutex<ReadCache>> = std::sync::OnceLock::new();
    KEPT.get_or_init(|| std::sync::Mutex::new(ReadCache::new(KEPT_MAX_BYTES, KEPT_MAX_ENTRIES)))
}
/// A conversation's sound: what its watches handed its model (the host's
/// own count, kept in the profile, never in the agent's workspace) and what
/// watches have taken for results not handed over yet (never kept: sound
/// that is never handed over is never counted).
#[derive(Default)]
struct Heard {
    handed: f64,
    taken: f64,
    /// Why the count couldn't be kept (then it hears none).
    unkept: Option<String>,
}
/// Each conversation's sound, by the conversation (its run's thread),
/// shared by every connection.
fn heard_counts() -> &'static Mutex<std::collections::HashMap<String, Heard>> {
    static COUNTS: std::sync::OnceLock<Mutex<std::collections::HashMap<String, Heard>>> = std::sync::OnceLock::new();
    COUNTS.get_or_init(Default::default)
}
/// `conversation`'s sound, read from its kept count the first time.
fn heard_of<'a>(
    counts: &'a mut std::collections::HashMap<String, Heard>,
    (key, path): &(String, PathBuf),
) -> &'a mut Heard {
    counts.entry(key.clone()).or_insert_with(|| Heard { handed: read_heard(path), ..Default::default() })
}
/// What `conversation` may still hear (`Err`: its count couldn't be kept).
fn heard_left(conversation: &(String, PathBuf)) -> std::result::Result<f64, String> {
    let mut counts = heard_counts().lock().unwrap_or_else(|e| e.into_inner());
    let heard = heard_of(&mut counts, conversation);
    match &heard.unkept {
        Some(why) => Err(why.clone()),
        None => Ok((crate::watch::CONVERSATION_SOUND_SECONDS_MAX - heard.handed - heard.taken).max(0.)),
    }
}
/// Takes up to `want` seconds of `conversation`'s sound, atomically across
/// its connections: what a watch may hand back.
fn take_heard(conversation: &(String, PathBuf), want: f64) -> f64 {
    let mut counts = heard_counts().lock().unwrap_or_else(|e| e.into_inner());
    let heard = heard_of(&mut counts, conversation);
    if heard.unkept.is_some() {
        return 0.;
    }
    let granted = want.min(crate::watch::CONVERSATION_SOUND_SECONDS_MAX - heard.handed - heard.taken).max(0.);
    heard.taken += granted;
    granted
}
/// Gives back sound taken and not handed over.
fn untake_heard(conversation: &(String, PathBuf), seconds: f64) {
    let mut counts = heard_counts().lock().unwrap_or_else(|e| e.into_inner());
    let heard = heard_of(&mut counts, conversation);
    heard.taken = (heard.taken - seconds).max(0.);
}
/// Counts sound taken as heard: the script's result handed it over.
fn hand_heard(conversation: &(String, PathBuf), seconds: f64) {
    let mut counts = heard_counts().lock().unwrap_or_else(|e| e.into_inner());
    let heard = heard_of(&mut counts, conversation);
    heard.taken = (heard.taken - seconds).max(0.);
    heard.handed += seconds;
    if let Err(e) = write_heard(&conversation.1, heard.handed) {
        heard.unkept = Some(format!("the count of sound this conversation heard couldn't be kept ({e}), so it hears none now"));
    }
}
/// A conversation's kept count: a small regular file, or none.
fn read_heard(path: &std::path::Path) -> f64 {
    use std::io::Read as _;
    let regular = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file() && m.len() <= 1024);
    let mut text = String::new();
    if !regular || std::fs::File::open(path).and_then(|f| f.take(1024).read_to_string(&mut text)).is_err() {
        return 0.;
    }
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|kept| kept["seconds"].as_f64())
        .filter(|s| s.is_finite() && *s >= 0.)
        .unwrap_or(0.)
}
/// Keeps a conversation's count: written whole beside it, then moved over
/// it (a link there is replaced, never followed).
fn write_heard(path: &std::path::Path, seconds: f64) -> std::io::Result<()> {
    use std::io::Write as _;
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no folder"))?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(json!({ "seconds": seconds }).to_string().as_bytes())?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn keep(key: &str, value: &Value) {
    // Speech still running is not an answer to keep.
    if ["transcribing", "running"].contains(&value["status"].as_str().unwrap_or("")) {
        return;
    }
    kept().lock().unwrap().insert(key, value);
}

/// Settings that read as credentials or sign-ins stay out of `pm.ui.read("settings")`.
fn sensitive_setting(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["token", "secret", "password", "credential", "auth", "apikey", "api_key", "cookie", "session", "account", "signin", "license"]
        .iter()
        .any(|word| key.contains(word))
}

/// Checks `run_command` allowlist inside scripts so history commands (`undo`,
/// `redo`) and unsafe UI commands cannot run inside a script.
pub(crate) fn check_script_command(name: &str, args: &Value) -> Result<()> {
    if name != "run_command" {
        return Ok(());
    }
    let cmd = args["command"].as_str().unwrap_or("");
    if SCRIPT_ALLOWED_COMMANDS.contains(&cmd) {
        return Ok(());
    }
    let hint = if matches!(cmd, "undo" | "redo") {
        " History commands break script Undo squashing; use rollback_changes outside a script or let a failed script roll back."
    } else {
        ""
    };
    Err(Error::invalid(format!(
        "Command \"{cmd}\" is not allowed inside a script.{hint} Allowed script commands: {}.",
        SCRIPT_ALLOWED_COMMANDS.join(", ")
    )))
}

fn cached_script_input_schema() -> &'static Value {
    static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| script::spec()["inputSchema"].clone())
}

pub(crate) fn validate_script_args(args: &Value) -> Result<()> {
    let Some(obj) = args.as_object() else {
        return catalog::validate_schema(cached_script_input_schema(), args);
    };
    for (k, v) in obj {
        let ok = match k.as_str() {
            "script" => v.as_str().is_some_and(|s| s.len() <= script::SOURCE_BYTES),
            "fix" => v.as_array().is_some_and(|a| {
                (1..=40).contains(&a.len())
                    && a.iter().all(|f| {
                        f.as_object().is_some_and(|f| f.len() == 2)
                            && f["find"].as_str().is_some_and(|s| !s.is_empty())
                            && f["replace"].is_string()
                    })
            }),
            "types" => v.as_array().is_some_and(|a| {
                !a.is_empty()
                    && a.len() <= 8
                    && a.iter()
                        .all(|x| x.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 80))
            }),
            "timeoutSeconds" => v
                .as_f64()
                .is_some_and(|n| n.fract() == 0.0 && (1.0..=1800.0).contains(&n)),
            "label" => v.as_str().is_some_and(|s| s.len() <= 80),
            "keepPartial" => v.is_boolean(),
            "frames" => v.as_array().is_some_and(|a| {
                (1..=8).contains(&a.len())
                    && a.iter().all(|t| t.as_f64().is_some_and(|t| t >= 0.0))
            }),
            _ => false,
        };
        if !ok {
            return catalog::validate_schema(cached_script_input_schema(), args);
        }
    }
    Ok(())
}

struct CachedScriptBundle {
    key: (usize, usize, Option<String>),
    registries:
        Arc<std::collections::BTreeMap<String, Vec<pm_kernel::state::Registration>>>,
    extensions: Arc<std::collections::BTreeMap<String, pm_kernel::state::ExtensionEntry>>,
    registry: script::Registry,
    declarations: String,
    library: String,
}

fn script_bundle(
    state: &pm_kernel::state::StateSnapshot,
    project: Option<&str>,
) -> Arc<CachedScriptBundle> {
    static CACHE: std::sync::OnceLock<Mutex<Vec<Arc<CachedScriptBundle>>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let reg_ptr = Arc::as_ptr(&state.registries) as usize;
    let ext_ptr = Arc::as_ptr(&state.extensions) as usize;
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.iter().find(|entry| {
            entry.key.0 == reg_ptr
                && entry.key.1 == ext_ptr
                && entry.key.2.as_deref() == project
                && Arc::ptr_eq(&entry.registries, &state.registries)
                && Arc::ptr_eq(&entry.extensions, &state.extensions)
        })
    {
        return Arc::clone(hit);
    }
    let registry = script::registry(state, project);
    let declarations = script::declarations(&registry);
    let library = script::library(&registry);
    let bundle = Arc::new(CachedScriptBundle {
        key: (reg_ptr, ext_ptr, project.map(str::to_owned)),
        registries: Arc::clone(&state.registries),
        extensions: Arc::clone(&state.extensions),
        registry,
        declarations,
        library,
    });
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 16 {
            guard.remove(0);
        }
        guard.push(Arc::clone(&bundle));
    }
    bundle
}

fn cached_script_tools(allowed: &dyn Fn(&str) -> bool) -> Vec<String> {
    static API_TOOLS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let base = API_TOOLS.get_or_init(script::api_tools);
    let mut tools: Vec<String> = base.iter().filter(|t| allowed(t)).cloned().collect();
    tools.push(SHOW.to_owned());
    tools.push(STATE.to_owned());
    tools.push(RESULT.to_owned());
    tools.push(UI.to_owned());
    tools.push(crate::control_plane::CONTROL.to_owned());
    tools.push(SKILLS.to_owned());
    tools.push(PROGRESS.to_owned());
    tools.push(CARD.to_owned());
    tools.push(WATCH.to_owned());
    tools.push(super::SCRIPT_CUTOUT.to_owned());
    tools.push(MODEL.to_owned());
    tools.push(CODE3D.to_owned());
    tools
}

/// How long new code may take before it is sent back to be made lighter: its
/// frames, and an export's, take it again.
const CODE3D_PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);

/// Build a written 3D model at a few moments: its size, triangles, controls
/// and notes, or the line that is wrong.
fn measure_code3d(args: &Value) -> Result<Value> {
    pm_scene3d::letters::install();
    let code = args["code"].as_str().unwrap_or_default();
    let started = std::time::Instant::now();
    let mut inputs = pm_code3d::Inputs {
        duration: args["duration"].as_f64().unwrap_or(5.),
        until: Some(started + CODE3D_PATIENCE),
        ..Default::default()
    };
    // The renderer supplies the named layers' real shapes; a unit box stands
    // in for them here.
    let known = args["layers"].as_array().cloned().unwrap_or_default();
    for name in pm_code3d::layers(code) {
        if !known.iter().any(|k| *k == name) {
            return Err(Error::invalid(format!("No 3D model layer is named {name}")));
        }
        let shape = pm_code3d::build("box(1, {n: 8})", &pm_code3d::Inputs::default()).map_err(|e| Error::invalid(e.0))?;
        inputs.layers.insert(name, shape.parts[0].geo.clone());
    }
    let mut out = json!({"triangles":0,"notes":[]});
    let mut bounds: Option<([f32; 3], [f32; 3])> = None;
    for time in args["times"].as_array().into_iter().flatten().filter_map(Value::as_f64) {
        inputs.time = time;
        let scene = pm_code3d::build(code, &inputs).map_err(|e| Error::invalid(format!("3D code, {}", e.0)))?;
        out["triangles"] = json!(out["triangles"].as_u64().unwrap_or(0).max(scene.triangles() as u64));
        out["moves"] = json!(scene.moves);
        out["volumes"] = json!(scene.volumes.len());
        out["sliders"] = json!(scene.knobs.iter().map(|(name, _)| name).collect::<Vec<_>>());
        for line in scene.log.iter().map(|l| if scene.moves { format!("at {time}s: {l}") } else { l.clone() }) {
            if out["notes"].as_array().is_some_and(|n| n.len() < 12) {
                out["notes"].as_array_mut().unwrap().push(json!(line));
            }
        }
        if scene.sky.is_some() {
            out["sky"] = json!(true);
        }
        if let Some(field) = scene.field() {
            out["field"] = json!(field);
        }
        if let Some((lo, hi)) = scene.subject() {
            bounds = Some(bounds.map_or((lo, hi), |(a, b)| {
                (std::array::from_fn(|i| a[i].min(lo[i])), std::array::from_fn(|i| b[i].max(hi[i])))
            }));
        }
        if !scene.moves {
            break;
        }
    }
    if let Some((lo, hi)) = bounds {
        out["min"] = json!(lo);
        out["max"] = json!(hi);
    }
    out["ms"] = json!(started.elapsed().as_millis() as u64);
    Ok(out)
}

/// Transcripts for a watch: a kept read when there is one (of its window,
/// or of the whole file as pm.media.words reads it), else (when the watch
/// waits) the app's speech service, waiting until `until`. Nothing
/// starts and no page is read once the watch stops (`stop`); what it
/// started is for its run (`run`), dropped before it starts if the run
/// stops, not when the script's time runs out.
struct WatchEars<'a> {
    session: &'a McpSession,
    speech: Option<Arc<dyn crate::services::Speech>>,
    frozen: crate::services::FrozenProject,
    until: Instant,
    stop: crate::media_tools::Stop,
    run: crate::media_tools::Stop,
    /// The conversation whose sound the watch takes, else what a session
    /// outside one may still hear, and what the watch took.
    conversation: Option<(String, PathBuf)>,
    left: f64,
    taken: &'a std::cell::Cell<f64>,
}
impl WatchEars<'_> {
    /// Whether `asset` is still the media the watch froze (its fingerprint,
    /// else its file): what was said is read only of that media.
    fn same_media(&self, asset: &str) -> std::result::Result<(), String> {
        let frozen = crate::watch::media_identity(&self.frozen.project["assets"][asset]);
        let now = self.session.asset_now(asset).map(|now| crate::watch::media_identity(&now));
        if now.is_some_and(|now| now == frozen) {
            return Ok(());
        }
        Err("its media was relinked or removed after the watch began, so its transcript would be of other footage".into())
    }
    fn args(asset: &str, window: [f64; 2], cursor: Option<u64>) -> Value {
        let mut args = json!({"assetId": asset, "format": "words", "start": window[0], "end": window[1]});
        if let Some(cursor) = cursor {
            args["cursor"] = json!(cursor);
        }
        args
    }
    fn kept(&self, args: &Value) -> (Option<String>, Option<Value>) {
        let key = self.session.read_key("transcribe_media", args);
        let found = key.as_ref().and_then(|key| kept().lock().unwrap().get(key));
        (key, found)
    }
    /// What a kept read of the whole file says in `window`, when each of its
    /// pages is kept.
    fn covering(&self, asset: &str, window: [f64; 2]) -> Option<Vec<crate::watch::Word>> {
        let mut words = vec![];
        let mut cursor = None;
        for _ in 0..256 {
            let mut args = json!({"assetId": asset, "format": "words"});
            if let Some(cursor) = cursor {
                args["cursor"] = json!(cursor);
            }
            let page = self.kept(&args).1?;
            words.extend(crate::watch::page_words(&page).into_iter().filter(|w| w.end > window[0] && w.start < window[1]));
            match page["nextCursor"].as_u64() {
                Some(next) => cursor = Some(next),
                None => return Some(words),
            }
        }
        None
    }
}
/// Why a transcript couldn't be read, in a line for the watch's summary.
fn unheard(error: &Error) -> String {
    if error.code == "transcription-model-missing" || error.message.starts_with(r#"{"status":"model-required""#) {
        return "no speech model can transcribe it here yet (Settings › Transcription downloads one)".into();
    }
    format!("transcription failed: {}", error.message.trim().trim_end_matches('.'))
}
impl crate::watch::Ears for WatchEars<'_> {
    fn take_sound(&mut self, seconds: f64) -> f64 {
        let granted = match &self.conversation {
            Some(conversation) => take_heard(conversation, seconds),
            None => seconds.min(self.left - self.taken.get()).max(0.),
        };
        self.taken.set(self.taken.get() + granted);
        granted
    }
    fn start(&mut self, reads: &[(String, [f64; 2])]) {
        let Some(speech) = &self.speech else {
            return;
        };
        for (asset, window) in reads {
            if self.stop.now() {
                return;
            }
            if self.same_media(asset).is_err() {
                continue;
            }
            let args = Self::args(asset, *window, None);
            if let (key, None) = self.kept(&args) {
                if self.covering(asset, *window).is_some() {
                    continue;
                }
                let mut asked = args;
                asked["_waitMs"] = json!(0);
                // One already read comes back at once: kept for words().
                if let (Some(key), Ok(page)) = (key, speech.transcribe_for_run(&self.frozen, &asked, &self.run)) {
                    keep(&key, &page);
                }
            }
        }
    }
    fn words(&mut self, asset: &str, window: [f64; 2], wait: bool) -> std::result::Result<Vec<crate::watch::Word>, String> {
        self.same_media(asset)?;
        if self.kept(&Self::args(asset, window, None)).1.is_none() {
            if let Some(words) = self.covering(asset, window) {
                return Ok(words);
            }
        }
        let mut words = vec![];
        let mut cursor = None;
        for _ in 0..256 {
            if self.stop.now() {
                return Err("the watch was stopped".into());
            }
            let args = Self::args(asset, window, cursor);
            let page = match self.kept(&args) {
                (_, Some(page)) => page,
                (key, None) => {
                    let Some(speech) = &self.speech else {
                        return Err("transcription isn't available here".into());
                    };
                    if !wait {
                        return Err("not transcribed yet (pm.media.transcribe reads it)".into());
                    }
                    // Waited for in short turns, so a run that ends meanwhile
                    // ends the watch then rather than at the wait's end.
                    let page = loop {
                        let mut asked = args.clone();
                        let left = self.until.saturating_duration_since(Instant::now());
                        asked["_waitMs"] = json!(left.min(WORDS_TURN).as_millis() as u64);
                        let page = speech
                            .transcribe_for_run(&self.frozen, &asked, &self.run)
                            .map_err(|e| unheard(&e))?;
                        let making =
                            matches!(page["status"].as_str(), Some("transcribing" | "running"));
                        if !making || self.stop.now() || Instant::now() >= self.until {
                            break page;
                        }
                    };
                    if self.stop.now() {
                        return Err("the watch was stopped".into());
                    }
                    if let Some(key) = &key {
                        keep(key, &page);
                    }
                    page
                }
            };
            if matches!(page["status"].as_str(), Some("transcribing" | "running")) {
                return Err(format!(
                    "its transcript is still being made ({:.0}% done; it keeps going, so a later watch or pm.media.transcribe has it)",
                    page["progress"].as_f64().unwrap_or(0.) * 100.
                ));
            }
            words.extend(crate::watch::page_words(&page));
            match page["nextCursor"].as_u64() {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(words)
    }
}

impl McpSession {
    /// The tool as a direct MCP call.
    pub(super) fn call_script(&mut self, args: &Value) -> Value {
        self.call_script_with(args, |session, name, args| session.script_call(name, args))
    }

    /// Media `asset` of the open project as it stands now.
    fn asset_now(&self, asset: &str) -> Option<Value> {
        let project = self.active.as_ref()?.project.clone()?;
        let view = self.host.lock().ok()?.original_view(&project).ok()?;
        let node = view.snapshot.root()?.get("assets")?.get(asset)?;
        Some(crate::json_value(&node.to_value()))
    }

    /// The key of a read of an asset's own file that may be kept: the tool,
    /// its arguments and the file's fingerprint. None for anything else.
    pub(crate) fn read_key(&self, name: &str, args: &Value) -> Option<String> {
        // Rendered frames while the project stands as it was (w234: ten
        // review frames took 7.8 s, every review): the project's revision,
        // its open composition and what it is drawn with name the picture.
        if name == "render_frames" {
            let project = self.active.as_ref()?.project.clone()?;
            let (revision, open, engine) = {
                let host = self.host.lock().ok()?;
                let open = host.read_document(&project).ok()?["compId"].as_str()?.to_owned();
                (host.revision(&project).ok()?, open, host.engine.clone()?)
            };
            let with = engine.drawn_with(&project)?;
            return Some(format!("{name}\n{project}\n{revision}\n{open}\n{with}\n{args}"));
        }
        if !KEPT_READS.contains(&name)
            || args.get("layerId").is_some()
            || args["target"] == "composition"
        {
            return None;
        }
        let asset = args["assetId"].as_str()?;
        let project = self.active.as_ref()?.project.clone()?;
        let view = self.host.lock().ok()?.original_view(&project).ok()?;
        let asset_node = view.snapshot.root()?.get("assets")?.get(asset)?;
        let fingerprint = match asset_node.get("fingerprint")?.kind() {
            pm_model::NodeKind::String(s) => s.as_str()?.to_owned(),
            _ => return None,
        };
        let mut args = args.clone();
        args.as_object_mut()?.remove("_waitMs");
        // Who says what as corrected on the media (pm.media.assignSpeaker)
        // is part of a transcription's answer (w262: a kept read went on
        // naming the old speakers after every correction).
        let assigned = if name == "transcribe_media" {
            asset_node
                .get("speakers")
                .map_or_else(|| Value::Null.to_string(), |n| crate::json_value(&n.to_value()).to_string())
        } else {
            String::new()
        };
        Some(format!("{name}\n{fingerprint}\n{assigned}\n{args}"))
    }

    /// `pm.show(...)`: images the script hands back with its result, resolved
    /// host-side from opaque frame ids (no image bytes ride in the V8 heap).
    pub(crate) fn script_show(&mut self, args: &Value) -> Result<Value> {
        let frames = self.script_frames.lock().unwrap();
        let ids = args["ids"].as_array().ok_or_else(|| {
            Error::invalid("Show frames that pm.look or pm.media returned.")
        })?;
        let labels = args["labels"].as_array();
        // Past the cap the rest are left out with a warning: showing never
        // fails the script (w242: a 17th frame rolled back a whole edit).
        // Where frames come four to a sheet (Claude), the script's watched
        // sheets count toward the same images.
        let watched = if self.viewer().layout == crate::watch::Layout::Sheets { self.script_watch_spent.images } else { 0 };
        let mut dropped = 0;
        for (k, id) in ids.iter().enumerate() {
            if self.script_shown.len() + watched >= SHOWN_MAX {
                dropped += 1;
                continue;
            }
            let Some(image) = id.as_str().and_then(|id| frames.get(id)) else {
                dropped += 1;
                continue;
            };
            let mut image = image;
            if let Some(label) = labels.and_then(|l| l.get(k)).and_then(Value::as_str) {
                image["__label"] = json!(label);
            }
            self.script_shown.push(image);
        }
        self.script_not_shown += dropped;
        if dropped > 0 {
            return Ok(json!({"shown": self.script_shown.len(), "dropped": dropped,
                "warning": format!("pm.show: {dropped} frame(s) not shown; a script hands back at most {SHOWN_MAX} images{}, each from pm.look or pm.media.", if watched > 0 { format!(" (its watches handed back {watched})") } else { String::new() })}));
        }
        Ok(json!({"shown": self.script_shown.len()}))
    }

    /// `pm.watch(of, options)`: watches and listens to a span (see
    /// `crate::watch`). Its frames and sound join the script's result; the
    /// script gets the summary. Checked as every other call (Pause, the
    /// run's grant, Stop and the script's time), and engine work runs
    /// without the host lock, stopping between its steps when the script is.
    pub(crate) fn script_watch(&mut self, args: &Value) -> Result<Value> {
        if self.script_late() {
            return Err(Error::conflict("The script's time ran out before pm.watch."));
        }
        self.check_agent_grant()?;
        self.wait_for_pause()?;
        // A file by path is outside the project: not for a Composition-only
        // run or an inspecting connection ("No shell, files or web").
        if args["path"].as_str().is_some_and(|p| !p.trim().is_empty())
            && let Some(active) = self.active.as_ref().filter(|a| a.access == "editor")
        {
            return Err(Error::invalid(if active.internal {
                "pm.watch: this run has Composition-only access, which reads no files: watch the project's media, a clip of it or the composition. Switch Approvals to Supervised, Auto, or Full access to watch a file by path."
            } else {
                "pm.watch: this connection watches the project's media, not files by path."
            }));
        }
        let mut viewer = self.viewer();
        let mut room = crate::watch::Room::script(viewer.layout).less(self.script_watch_spent);
        // What Claude reads a script's images by: its sheets and pm.show's
        // images together (pm.show counts the sheets too).
        if viewer.layout == crate::watch::Layout::Sheets {
            room.images = room
                .images
                .min(SHOWN_MAX.saturating_sub(self.script_shown.len() + self.script_watch_spent.images));
        }
        let (engine, speech, frozen) = {
            let project = self
                .active_project()
                .map(str::to_owned)
                .ok_or_else(|| Error::invalid("pm.watch reads the open project: open one first."))?;
            let active = self.active.as_ref();
            let mut host = Automation::fenced(&self.host, active.and_then(|a| a.document))?;
            if self.agent_token.is_some() {
                host.composition = active.and_then(|a| a.default_comp.clone());
            }
            if let Some(comp) = args["compositionId"].as_str().filter(|c| !c.is_empty()) {
                host.composition = Some(comp.to_owned());
            }
            let engine = host
                .engine
                .clone()
                .ok_or_else(|| Error::unavailable("pm-engine-service renderer, media decoder and mixer (pm.watch)"))?;
            (engine, host.speech.clone(), host.freeze(&project)?)
        };
        let stop = self.watch_stop();
        // What was said is waited for a while (a model that doesn't hear, or
        // won't hear the whole span), never past the script's time.
        let wait = Instant::now() + TRANSCRIPT_WAIT;
        let until = self.script_deadline.map_or(wait, |deadline| deadline.min(wait));
        // The sound it hands back is taken from the conversation's count as
        // it is packed, and counted as heard once the script's result hands
        // it over; what it took and doesn't hand over is given back, also
        // when it fails or unwinds.
        let conversation = self.conversation();
        let local = (crate::watch::CONVERSATION_SOUND_SECONDS_MAX - self.heard - self.heard_held).max(0.);
        viewer.sound_left = match conversation.as_ref().map_or(Ok(local), heard_left) {
            Ok(left) => left,
            Err(why) => {
                viewer.hears = Err(why);
                0.
            }
        };
        let taken = std::cell::Cell::new(0.);
        let watched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut ears = WatchEars {
                session: &*self,
                speech,
                frozen: frozen.clone(),
                until,
                stop: stop.clone(),
                run: self.run_stop(),
                conversation: conversation.clone(),
                left: local,
                taken: &taken,
            };
            crate::watch::watch(engine.as_ref(), &frozen, args, &viewer, room, &mut ears, &stop)
        }));
        let give_back = |seconds: f64| {
            if let Some(conversation) = &conversation {
                untake_heard(conversation, seconds);
            }
        };
        let watched = match watched {
            // Cut off by its run ending (Stop, the grant taken back, the
            // connection gone): nothing is handed to a run that ended. Cut
            // off by the script's time, it hands back what it took.
            Ok(Ok(watched)) if watched.summary["partial"] == true && self.run_stop().now() => {
                give_back(taken.get());
                return Err(Error::invalid("pm.watch stopped: the script was stopped or ran out of time."));
            }
            Ok(Ok(watched)) => watched,
            Ok(Err(error)) => {
                give_back(taken.get());
                return Err(error);
            }
            Err(panic) => {
                give_back(taken.get());
                std::panic::resume_unwind(panic);
            }
        };
        give_back(taken.get() - watched.spent.sound);
        if watched.spent.sound > 0. {
            self.heard_in = conversation;
        }
        self.heard_held += watched.spent.sound;
        self.script_watch_spent = self.script_watch_spent.plus(watched.spent);
        self.script_watched.extend(watched.content);
        Ok(watched.summary)
    }

    /// Whether a watch's engine work should stop: the script stopped (Stop,
    /// its time), the run ended, or the connection went.
    pub(super) fn watch_stop(&self) -> crate::media_tools::Stop {
        let deadline = self.script_deadline;
        let run = self.run_stop();
        crate::media_tools::Stop::new(move || deadline.is_some_and(|deadline| Instant::now() >= deadline) || run.now())
    }

    /// Whether the script's run stopped: Stop, the run ended, or the
    /// connection went (the script's time running out isn't that).
    fn run_stop(&self) -> crate::media_tools::Stop {
        let halt = self.script_halt.clone();
        let lost = self.connection_lost.clone();
        let grant = self
            .agent_token
            .clone()
            .zip(self.host.lock().ok().and_then(|host| host.agent_grants.clone()));
        crate::media_tools::Stop::new(move || {
            halt.as_ref().is_some_and(|halt| halt.load(Ordering::Acquire))
                || lost.load(Ordering::Acquire)
                || grant.as_ref().is_some_and(|(token, grants)| grants(token).is_none())
        })
    }

    /// Forgets what the script watched (a new script, or one rolled back):
    /// the sound it held goes back to the conversation's count.
    pub(crate) fn forget_watched(&mut self) {
        self.script_watched.clear();
        self.script_watch_spent = crate::watch::Room::NONE;
        let held = std::mem::take(&mut self.heard_held);
        if let Some(conversation) = &self.heard_in {
            untake_heard(conversation, held);
        }
    }

    /// Counts the sound the script's watches took as heard: its result
    /// hands it to the model.
    fn hand_watched(&mut self) {
        let held = std::mem::take(&mut self.heard_held);
        match &self.heard_in {
            Some(conversation) => hand_heard(conversation, held),
            None => self.heard += held,
        }
    }

    /// The conversation a watch's sound counts toward: its live run's
    /// thread (shared by the thread's runs and connections), keyed by the
    /// thread's workspace, and the file in the profile that keeps its count.
    /// What a watch takes goes back to the conversation it was taken from
    /// (`heard_in`), even once the run's grant is gone.
    fn conversation(&self) -> Option<(String, PathBuf)> {
        let token = self.agent_token.as_deref()?;
        let host = self.host.lock().ok()?;
        let workspace = host.agent_workspace.as_ref().and_then(|f| f(token))?;
        let key = workspace.to_string_lossy().into_owned();
        let name = format!("{}.json", &pm_model::hash::sha256_hex(key.as_bytes())[..32]);
        Some((key, host.profile.join("watch-heard").join(name)))
    }

    /// `pm.state`: small scratchpad persisted between scripts and sessions of
    /// an agent run's project (see `McpSession::start`), size-bounded.
    pub(crate) fn script_state_call(&mut self, args: &Value) -> Result<Value> {
        match args["op"].as_str() {
            Some("get") => {
                let key = args["key"]
                    .as_str()
                    .ok_or_else(|| Error::invalid("pm.state.get requires a string key."))?;
                match self.script_state.get(key) {
                    // A value kept by reference: read back whole.
                    Some(value) if value[STORED].is_string() => {
                        let id = value[STORED].as_str().unwrap_or_default();
                        match self.host.lock().ok().and_then(|h| h.state_value(id)) {
                            Some(whole) => Ok(json!({"found": true, "value": whole})),
                            None => Ok(json!({"found": false, "warning": format!("pm.state.get(\"{key}\"): the large value kept for it is gone (kept in the profile for this run); read it again.")})),
                        }
                    }
                    Some(value) => Ok(json!({"found": true, "value": value})),
                    None => Ok(json!({"found": false})),
                }
            }
            Some("set") => {
                // A bookkeeping call never fails the script it is in (w242:
                // a set over the cap rolled back three reels): what cannot
                // be kept comes back as a warning, and the edits stay.
                let soft = |m: String| Ok(json!({"ok": false, "warning": m}));
                let Some(key) = args["key"].as_str().filter(|k| !k.is_empty() && k.len() <= 128) else {
                    return soft("pm.state.set requires a nonempty key up to 128 bytes; nothing was kept.".into());
                };
                let Some(mut value) = args.get("value").cloned() else {
                    return soft(format!("pm.state.set(\"{key}\") requires a JSON value; nothing was kept."));
                };
                let text = value.to_string();
                let mut by_reference = false;
                // A large value (a whole read, a reel) is kept whole beside
                // the state, which holds its reference.
                if text.len() > STATE_INLINE_BYTES {
                    if text.len() > STATE_VALUE_MAX_BYTES {
                        return soft(format!(
                            "pm.state.set(\"{key}\"): the value is {} KB, more than the {} MB one key keeps; nothing was kept for it. Keep ids and your decisions: media reads are kept by the host, so read them again when needed.",
                            text.len().div_ceil(1024),
                            STATE_VALUE_MAX_BYTES / (1024 * 1024)
                        ));
                    }
                    let run = self
                        .active
                        .as_ref()
                        .and_then(|a| Some(super::state_key(a.project.as_ref()?, a.owner.as_deref())));
                    let id = run.and_then(|run| self.host.lock().ok()?.keep_state_value(&run, key, &text));
                    let Some(id) = id else {
                        return soft(format!("pm.state.set(\"{key}\"): a value over {} KB is kept beside the project, and no project is open; nothing was kept.", STATE_INLINE_BYTES / 1024));
                    };
                    value = json!({ STORED: id, "bytes": text.len() });
                    by_reference = true;
                }
                let mut next = self.script_state.clone();
                next.insert(key.to_owned(), value);
                if next.len() > STATE_MAX_KEYS {
                    return soft(format!("pm.state holds at most {STATE_MAX_KEYS} keys; \"{key}\" was not kept (pm.state.remove frees one)."));
                }
                let size = serde_json::to_string(&next).map(|t| t.len()).unwrap_or(usize::MAX);
                if size > STATE_MAX_BYTES {
                    return soft(format!(
                        "pm.state keeps {} KB of small values (it would be {} KB), so \"{key}\" was not kept. Values over {} KB are kept by reference and do not count; pm.state.remove frees room.",
                        STATE_MAX_BYTES / 1024,
                        size.div_ceil(1024),
                        STATE_INLINE_BYTES / 1024
                    ));
                }
                self.script_state = next;
                Ok(if by_reference {
                    json!({"ok": true, "byReference": true, "bytes": text.len()})
                } else {
                    json!({"ok": true})
                })
            }
            Some("remove") => {
                let key = args["key"]
                    .as_str()
                    .ok_or_else(|| Error::invalid("pm.state.remove requires a string key."))?;
                self.script_state.remove(key);
                Ok(json!({"ok": true}))
            }
            Some("keys") => {
                let keys: Vec<&String> = self.script_state.keys().collect();
                Ok(json!({"keys": keys}))
            }
            Some("clear") => {
                self.script_state.clear();
                Ok(json!({"ok": true}))
            }
            _ => Err(Error::invalid("Unknown pm.state operation.")),
        }
    }

    /// `pm.result`: the last value a script returned (whole, even when it was
    /// too big to hand back), parsed (`last`) or as text pages (`page`).
    pub(crate) fn script_result_call(&mut self, args: &Value) -> Result<Value> {
        // A value paged on its own (pm.media.dialogue's pages): the page
        // from a word index, and where the next begins.
        if args["op"] == "paginate" {
            let budget = args["budget"].as_u64().unwrap_or(RESULT_PAGE_BYTES as u64) as usize;
            let pages = crate::pages::pages(&args["value"], budget, args["from"].as_i64());
            let first = pages.first();
            return Ok(json!({
                "value": first.map(|p| p.value.clone()),
                "words": first.and_then(|p| p.words).map(|(a, b)| json!([a, b])),
                "next": pages.get(1).and_then(|p| p.words).map(|(a, _)| a),
                "pages": pages.len(),
            }));
        }
        // The run's kept results by id (w242: two-step slicing broke when
        // the second script's value replaced the first's).
        if matches!(args["op"].as_str(), Some("get" | "ids")) {
            let kept = self
                .active
                .as_ref()
                .and_then(|a| Some(super::state_key(a.project.as_ref()?, a.owner.as_deref())))
                .and_then(|run| Some(self.host.lock().ok()?.script_results(&run)))
                .unwrap_or_default();
            if args["op"] == "ids" {
                return Ok(json!({"ids": kept.iter().map(|(n, _)| n).collect::<Vec<_>>()}));
            }
            let want = args["id"].as_i64().unwrap_or(-1);
            let found = if want < 0 {
                kept.len().checked_sub(want.unsigned_abs() as usize).and_then(|i| kept.get(i))
            } else {
                kept.iter().find(|(n, _)| *n as i64 == want)
            };
            let Some((_, text)) = found else {
                let ids: Vec<String> = kept.iter().map(|(n, _)| n.to_string()).collect();
                return Err(Error::invalid(format!(
                    "pm.result.get({want}): no kept result has that id (kept: {}).",
                    if ids.is_empty() { "none yet".to_owned() } else { ids.join(", ") }
                )));
            };
            return Ok(json!({"value": serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!(text))}));
        }
        let Some(whole) = &self.script_overflow else {
            return match args["op"].as_str() {
                Some("last") => Ok(json!({"value": null})),
                _ => Err(Error::invalid(
                    "No earlier script in this agent run on this project returned a value, so there are no pages to read.",
                )),
            };
        };
        match args["op"].as_str() {
            Some("last") => Ok(json!({
                "value": serde_json::from_str::<Value>(whole).unwrap_or_else(|_| json!(whole)),
            })),
            Some("page") => {
                let pages = result_pages(whole);
                let n = args["page"].as_u64().unwrap_or(1).max(1) as usize;
                let Some(piece) = pages.get(n - 1) else {
                    return Err(Error::invalid(format!(
                        "pm.result.page({n}): the last result has {} page(s).",
                        pages.len()
                    )));
                };
                Ok(crate::pages::described(piece, n, pages.len()))
            }
            _ => Err(Error::invalid("Unknown pm.result operation.")),
        }
    }

    /// `pm.extensions.staging()`: active session staging paths.
    pub(crate) fn script_extensions_staging(&self) -> Result<Value> {
        let session = self
            .active
            .as_ref()
            .ok_or_else(|| Error::invalid("No MCP session is active."))?;
        let workspace = session.workspace.as_ref();
        let staging = session
            .stage
            .as_ref()
            .map(|stage| stage.staging.clone())
            .or_else(|| workspace.map(|root| root.join("extensions")));
        let api_pack = workspace.map(|root| root.join("api"));
        let artifacts = workspace.map(|root| root.join("artifacts"));
        Ok(json!({
            "workspace": workspace,
            "stagingDirectory": staging,
            "apiPackDirectory": api_pack,
            "artifactsDirectory": artifacts,
        }))
    }

    /// `pm.extensions.write/read/files`: this session's extension stage, by
    /// path inside it. A client whose own file tools stop at its working
    /// folder (every outside one) can still author an extension.
    fn script_extensions_files(&mut self, op: &str, args: &Value) -> Result<Value> {
        let session = self
            .active
            .as_ref()
            .ok_or_else(|| Error::invalid("No MCP session is active."))?;
        if session.access == "editor" && !matches!(op, "read" | "list" | "map" | "search") {
            return Err(Error::invalid("This session can only plan: it can't write extensions."));
        }
        let stage = session.stage.as_ref().ok_or_else(|| {
            Error::unavailable("this session has no extension staging folder")
        })?;
        let done = super::aero_tools::staged_file(stage, &session.published, op, args);
        self.script_wrote |= matches!(op, "write" | "edit");
        done
    }

    /// `pm.ui`'s reads no tool answers, and `present`.
    pub(crate) fn script_ui_call(&mut self, args: &Value) -> Result<Value> {
        match args["op"].as_str() {
            // The keymap as stored: the preset and the person's own keys.
            Some("keymap") => {
                let host = self
                    .host
                    .lock()
                    .map_err(|_| Error::unavailable("headless host stopped"))?;
                let stored = host
                    .state()
                    .settings
                    .get("keymap")
                    .map(json_value)
                    .filter(Value::is_object)
                    .unwrap_or_else(|| pm_shell::keymap::to_value(&pm_shell::keymap::Keymap::default()));
                Ok(json!({"keymap": stored}))
            }
            // The app's settings as data, without anything that reads as a
            // credential. Settings is the person's: the agent writes the
            // keymap (pm.ui.bind) and looks (theme extensions), not these.
            Some("settings") => {
                let host = self
                    .host
                    .lock()
                    .map_err(|_| Error::unavailable("headless host stopped"))?;
                let state = host.state();
                let mut out = serde_json::Map::new();
                for (key, value) in state.settings.iter() {
                    if sensitive_setting(key) {
                        continue;
                    }
                    out.insert(key.clone(), json_value(value));
                }
                Ok(Value::Object(out))
            }
            Some("present") => self.present(args),
            Some("presented") => Ok(json!({"presented": self.presented})),
            _ => Err(Error::invalid("Unknown pm.ui operation.")),
        }
    }

    /// `pm.ui.present`: one command run in the person's own view (playback
    /// from the top, a panel shown, the timeline zoomed), only for an in-app
    /// run the person started and only on their explicit ask, which the agent
    /// quotes in `ask`. Every use is logged in the run (`pm.ui.presented()`,
    /// and `presented` in finish_session's result).
    fn present(&mut self, args: &Value) -> Result<Value> {
        let command = args["command"]
            .as_str()
            .filter(|c| !c.is_empty() && c.len() <= 200)
            .ok_or_else(|| Error::invalid("pm.ui.present needs a command id."))?
            .to_owned();
        let ask = args["ask"]
            .as_str()
            .map(str::trim)
            .filter(|a| !a.is_empty() && a.len() <= 500)
            .ok_or_else(|| {
                Error::invalid(
                    "pm.ui.present acts on the person's own view: quote their request in `ask` (only when they asked to be shown, played or zoomed).",
                )
            })?
            .to_owned();
        let run = {
            let host = self
                .host
                .lock()
                .map_err(|_| Error::unavailable("headless host stopped"))?;
            agent(self.agent_token.as_deref(), &host).map(|(run, _)| run)
        };
        let Some(run) = run else {
            return Err(Error::invalid(
                "pm.ui.present is only for an in-app run the person started: their view and transport stay theirs. Look privately with pm.look.frames, or tell the person what to play.",
            ));
        };
        if !super::on_the_persons_view(&command) {
            return Err(Error::invalid(format!(
                "pm.ui.present runs view and transport commands (play, transport.seek, viewer.*, timeline.*); {command} is not one. Open or focus panels with pm.ui.place, edit with pm.edit."
            )));
        }
        if self.presented.len() >= PRESENT_MAX {
            return Err(Error::invalid(format!(
                "A run acts in the person's view at most {PRESENT_MAX} times."
            )));
        }
        let mut call = json!({"command": command});
        if let Some(list) = args["args"].as_array() {
            call["args"] = json!(list);
        }
        self.presenting = true;
        let result = self.dispatch("run_command", &call);
        self.presenting = false;
        let result = result?;
        let entry = json!({"run": run, "command": command, "args": call["args"],
            "ask": ask, "ran": result["ran"] != false});
        self.presented.push(entry.clone());
        Ok(json!({"presented": entry, "result": result}))
    }

    /// The script's result as MCP content: its text, then the images it
    /// showed.
    /// Each image is also written to the run's artifacts folder and named in
    /// the result (`shown`: label and path), so an agent whose client
    /// doesn't pass images on can open the file (w234: a join card came back
    /// with no path).
    pub(crate) fn with_shown(&mut self, result: &Value) -> Vec<Value> {
        let mut shown = std::mem::take(&mut self.script_shown);
        let dir = self
            .active
            .as_ref()
            .and_then(|a| a.workspace.as_ref())
            .map(|w| w.join("artifacts").join("shown"));
        let mut listed = vec![];
        for image in &mut shown {
            let label = image
                .as_object_mut()
                .and_then(|o| o.remove("__label"))
                .and_then(|l| l.as_str().map(str::to_owned));
            let mut row = json!({"label": label});
            if let Some(dir) = &dir
                && let Some(data) = image["data"].as_str()
            {
                use base64::Engine as _;
                let ext = if image["mimeType"].as_str().is_some_and(|m| m.contains("jpeg")) { "jpg" } else { "png" };
                let path = dir.join(format!("{}.{ext}", pm_kernel::new_id("shown")));
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data)
                    && std::fs::create_dir_all(dir).is_ok()
                    && std::fs::write(&path, bytes).is_ok()
                {
                    row["path"] = json!(path);
                }
            }
            listed.push(row);
        }
        let mut result = result.clone();
        if !listed.is_empty() && result.is_object() {
            result["shown"] = json!(listed);
        }
        // Frames pm.show left out (w251: past 16 they were dropped with the
        // warning only in pm.show's own return): said in every result.
        let not_shown = std::mem::take(&mut self.script_not_shown);
        if not_shown > 0 && result.is_object() {
            result["notShown"] = json!({"frames": not_shown, "note": format!("pm.show handed back {} image(s) and left out {not_shown}: a script returns at most {SHOWN_MAX}. Show fewer (pm.look.sheet puts many frames in one image), or show the rest in the next script.", listed.len())});
        }
        let text = pm_model::json::to_canonical_string(&crate::model(&result));
        let mut parts = vec![json!({"type":"text","text":text})];
        parts.extend(shown);
        // What it watched (pm.watch): each watch's digest, frames and sound.
        parts.append(&mut self.script_watched);
        // Handed to the model: its sound is counted as heard.
        self.hand_watched();
        self.script_watch_spent = crate::watch::Room::NONE;
        parts
    }

    /// [`Self::call_script`], with the host's own admission around each of
    /// the script's calls (the app's operation fence): `call` ends in
    /// [`Self::script_call`].
    pub fn call_script_with(
        &mut self,
        args: &Value,
        mut call: impl FnMut(&mut Self, &str, Value) -> Result<Value>,
    ) -> Value {
        self.before_script();
        let ran = self.run_script(args, None, &mut call);
        self.script_answer(args, ran, &mut call)
    }

    /// [`Self::call_script_with`] for a script the model is still writing:
    /// it runs as it is written and ends as the call that adopts it. None
    /// when no call did, and what it changed was taken back.
    pub fn call_live_script(
        &mut self,
        live: &crate::live::Script,
        mut call: impl FnMut(&mut Self, &str, Value) -> Result<Value>,
    ) -> Option<Value> {
        self.before_script();
        let ran = self.run_script(&json!({}), Some(live), &mut call);
        let args = match live.adopted() {
            Some((args, _)) => args,
            // Not all of it could be taken back: said as its failed result.
            None if ran.as_ref().is_ok_and(|r| r["changed"] == true) => json!({}),
            None => return None,
        };
        let answer = self.script_answer(&args, ran, &mut call);
        self.progress_sink = None;
        Some(answer)
    }

    pub(crate) fn before_script(&mut self) {
        self.follow_the_person();
        self.script_shown.clear();
        self.script_not_shown = 0;
        self.forget_watched();
        self.script_frames.lock().unwrap().clear();
    }

    /// A script's result as its call returns it, with the frames asked for.
    fn script_answer(
        &mut self,
        args: &Value,
        ran: Result<Value>,
        call: &mut dyn FnMut(&mut Self, &str, Value) -> Result<Value>,
    ) -> Value {
        match ran {
            Ok(mut result) => {
                let failed = result["ok"] == false;
                let images = if failed {
                    vec![]
                } else {
                    self.frames_after(args, &mut result, call)
                };
                let mut content = self.with_shown(&result);
                content.extend(images);
                json!({"content": content, "isError": failed})
            }
            Err(error) => {
                // Nothing it watched is handed over.
                self.forget_watched();
                failure(error)
            }
        }
    }

    /// An extension that runs already shows what a script changed in it as
    /// soon as the script ends (`live` in its result): the person watches the
    /// interface change as it is worked on. What does not compile is said,
    /// and what ran before goes on running.
    fn extensions_after(
        &mut self,
        result: &mut Value,
        call: &mut dyn FnMut(&mut Self, &str, Value) -> Result<Value>,
    ) {
        if !std::mem::take(&mut self.script_wrote) || !result.is_object() {
            return;
        }
        let changed = self
            .active
            .as_ref()
            .and_then(|session| Some((session.stage.as_ref()?, &session.published)))
            .and_then(|(stage, published)| crate::extensions::requested(stage, &[], published).ok());
        let updated: Vec<Value> = changed
            .into_iter()
            .flat_map(|(changes, _)| changes)
            .filter(|change| change["action"] == "updated")
            .collect();
        if updated.is_empty() {
            return;
        }
        let ids: Vec<String> = updated.iter().filter_map(|c| c["id"].as_str().map(str::to_owned)).collect();
        result["live"] = match call(self, "publish_extensions", json!({"extensions": updated})) {
            Ok(published) => json!({"updated": ids, "health": live_health(&published, &ids)}),
            Err(error) => json!({"error": error.message, "note": "The version before this still runs. Mend it with pm.extensions.edit."}),
        };
    }

    /// `frames`: the composition as the finished script leaves it, rendered at
    /// these times and handed back with its result, so an edit and the look at
    /// it are one call. A frame that can't be rendered is said, and the edit
    /// stands.
    pub(crate) fn frames_after(
        &mut self,
        args: &Value,
        result: &mut Value,
        call: &mut dyn FnMut(&mut Self, &str, Value) -> Result<Value>,
    ) -> Vec<Value> {
        self.extensions_after(result, call);
        let Some(times) = args["frames"].as_array() else {
            return vec![];
        };
        // render_frames takes five times a call.
        let (mut images, mut shown, mut past) = (vec![], vec![], Value::Null);
        let mut left_out: Vec<Value> = vec![];
        for times in times.chunks(5) {
            let parts = match call(self, "render_frames", json!({"times": times, "width": FRAME_WIDTH})) {
                Ok(Value::Array(parts)) => parts,
                Ok(other) => {
                    result["framesError"] = other;
                    break;
                }
                Err(error) => {
                    result["framesError"] = json!(error.message);
                    break;
                }
            };
            let said = parts
                .iter()
                .filter_map(|p| p["text"].as_str())
                .find_map(|t| serde_json::from_str::<Value>(t).ok())
                .unwrap_or(Value::Null);
            shown.extend(said["times"].as_array().cloned().unwrap_or_else(|| times.to_vec()));
            for what in said["leftOut"].as_array().into_iter().flatten() {
                if !left_out.contains(what) {
                    left_out.push(what.clone());
                }
            }
            if let Some(more) = said.get("pastEnd") {
                let mut asked = past["asked"].as_array().cloned().unwrap_or_default();
                asked.extend(more["asked"].as_array().cloned().unwrap_or_default());
                past = more.clone();
                past["asked"] = json!(asked);
            }
            images.extend(parts.into_iter().filter(|p| p["type"] == "image"));
        }
        if !shown.is_empty() {
            result["frames"] = json!(shown);
        }
        if !left_out.is_empty() {
            result["framesLeftOut"] = json!(left_out);
        }
        if !past.is_null() {
            result["framesPastEnd"] = past;
        }
        images
    }

    /// Shared pre-dispatch step for MCP and Aero scripts: handles `pm.show`,
    /// `pm.state`, command allowlisting, Pause, and the shared `KEPT_READS` LRU
    /// cache lookup. Returns `Ok(Ok(value))` on a short-circuit/cache hit, or
    /// `Ok(Err(cache_key))` when the caller should dispatch the host tool.
    pub(crate) fn script_call_begin(
        &mut self,
        name: &str,
        args: &Value,
    ) -> Result<std::result::Result<Value, Option<String>>> {
        self.check_held(name, args)?;
        if !matches!(
            name,
            STATE | RESULT | SKILLS | "apply_commands" | "get_project_state" | "get_timeline" | "list_media"
        ) && self.script_frames.lock().unwrap().staging.is_some()
        {
            self.flush_script_staging(None)?;
        }
        if name == SHOW {
            return self.script_show(args).map(Ok);
        }
        if name == STATE {
            return self.script_state_call(args).map(Ok);
        }
        if name == RESULT {
            return self.script_result_call(args).map(Ok);
        }
        if name == UI {
            return self.script_ui_call(args).map(Ok);
        }
        if name == crate::control_plane::CONTROL {
            if args["op"].as_str() == Some("extensions.staging") {
                return self.script_extensions_staging().map(Ok);
            }
            if let Some(op) = args["op"].as_str().and_then(|op| op.strip_prefix("extensions.files.")) {
                return self.script_extensions_files(op, &args["args"]).map(Ok);
            }
            return self.script_control_call(args).map(Ok);
        }
        if name == SKILLS {
            let host_profile = self.host.lock().ok().map(|h| h.profile.clone());
            if matches!(args["op"].as_str(), Some("house" | "saveHouse")) {
                let project = self.active.as_ref().and_then(|a| a.project.clone());
                return script_house_call(args, project.as_deref(), host_profile.as_deref()).map(Ok);
            }
            return script_skills_call(args).map(Ok);
        }
        if name == PROGRESS {
            if let Some(sink) = self.progress_sink.as_mut() {
                sink(json!({"message":args["message"].as_str().unwrap_or_default(),"done":args["done"],"total":args["total"]}));
            }
            return Ok(Ok(json!({})));
        }
        if name == WATCH {
            return self.script_watch(args).map(Ok);
        }
        if name == super::SCRIPT_CUTOUT {
            return self.script_cutout(args).map(Ok);
        }
        if name == MODEL {
            let output = pm_modeling::evaluate(args)
                .map_err(|e| Error::invalid(format!("3D modeling: {e}")))?;
            let mut value = output.value;
            if let Some(png) = output.preview {
                use base64::Engine as _;
                let data = base64::engine::general_purpose::STANDARD.encode(png);
                let id = self.script_frames.lock().unwrap()
                    .insert(json!({"type":"image","data":data,"mimeType":"image/png"}));
                value["__images"] = json!([{"id":id,"mimeType":"image/png"}]);
            }
            return Ok(Ok(value));
        }
        if name == CODE3D {
            return measure_code3d(args).map(Ok);
        }
        if name == CARD {
            let png = crate::join_card::render(args).map_err(|e| Error::invalid(format!("join card: {e}")))?;
            use base64::Engine as _;
            let data = base64::engine::general_purpose::STANDARD.encode(png);
            let id = self
                .script_frames
                .lock()
                .unwrap()
                .insert(json!({"type":"image","data":data,"mimeType":"image/png"}));
            return Ok(Ok(json!({"__images":[{"id":id,"mimeType":"image/png"}]})));
        }
        check_script_command(name, args)?;
        self.wait_for_pause()?;
        let key = self.read_key(name, args);
        if let Some(found) = key
            .as_ref()
            .and_then(|key| kept().lock().unwrap().get(key))
        {
            return Ok(Ok(found));
        }
        Ok(Err(key))
    }

    /// Shared post-dispatch step for MCP and Aero scripts: settles held writes
    /// and inserts cacheable reads into the shared `KEPT_READS` LRU cache.
    pub(crate) fn script_call_end(&mut self, key: Option<String>, result: Value) -> Value {
        let result = self.settle_hold().unwrap_or(result);
        if let Some(key) = key {
            keep(&key, &result);
        }
        result
    }

    /// Shared parallel-read pre-dispatch step for MCP and Aero scripts.
    pub(crate) fn script_start_begin(
        &mut self,
        name: &str,
        args: &Value,
    ) -> Result<std::result::Result<pm_runtime_v8::Job, Option<String>>> {
        self.check_held(name, args)?;
        self.wait_for_pause()?;
        let frames = self.script_frames.clone();
        let key = self.read_key(name, args);
        if let Some(found) = key
            .as_ref()
            .and_then(|key| kept().lock().unwrap().get(key))
        {
            let value = script_value_with_frames(found, &frames);
            return Ok(Ok(Box::new(move || Ok(value))));
        }
        self.defer_reads = true;
        Ok(Err(key))
    }

    /// Shared parallel-read post-dispatch step for MCP and Aero scripts.
    pub(crate) fn script_start_end(
        &mut self,
        key: Option<String>,
        result: Result<Value>,
    ) -> Result<pm_runtime_v8::Job> {
        self.defer_reads = false;
        let deferred = self.deferred.take();
        let frames = self.script_frames.clone();
        let value = result?;
        Ok(match deferred {
            Some(job) => Box::new(move || {
                job()
                    .inspect(|value| {
                        if let Some(key) = &key {
                            keep(key, value);
                        }
                    })
                    .map(|v| script_value_with_frames(v, &frames))
                    .map_err(|e| e.message)
            }),
            None => {
                if let Some(key) = &key {
                    keep(key, &value);
                }
                let value = script_value_with_frames(value, &frames);
                Box::new(move || Ok(value))
            }
        })
    }

    /// One of a script's tool calls, as a direct call is answered: Pause is
    /// checked first, and a write the person's editing holds is settled
    /// (landed, or dropped at the script's deadline or Stop) before the
    /// script goes on.
    pub fn script_call(&mut self, name: &str, args: Value) -> Result<Value> {
        match self.script_call_begin(name, &args)? {
            Ok(hit) => Ok(hit),
            Err(key) => {
                let result = self.dispatch(name, &args)?;
                Ok(self.script_call_end(key, result))
            }
        }
    }

    /// A script's parallel read (probe, waveform, transcription): checked
    /// exactly as a direct call is, then handed back as work to run off this
    /// thread. A tool that answers at once is a job holding its answer.
    pub fn script_start(&mut self, name: &str, args: Value) -> Result<pm_runtime_v8::Job> {
        match self.script_start_begin(name, &args)? {
            Ok(hit) => Ok(hit),
            Err(key) => {
                let result = self.dispatch(name, &args);
                self.script_start_end(key, result)
            }
        }
    }

    /// Waits out a held write: its outcome, or none when nothing was held.
    pub(crate) fn settle_hold(&mut self) -> Option<Value> {
        let mut held = false;
        while self.pending.is_some() {
            held = true;
            if self.script_late() || self.run_revoked() {
                self.cancel_pending();
            }
            if let Err(error) = self.take_hold_for(Some(Duration::from_millis(100))) {
                return Some(json!({"status":"dropped","reason":error.message}));
            }
        }
        if held { self.hold_note.take() } else { None }
    }

    /// The script's time is up, or it was given up while it was written.
    pub(crate) fn script_late(&self) -> bool {
        let late = |deadline| Instant::now() >= deadline;
        self.script_deadline.is_some_and(late)
            || self
                .script_live
                .as_ref()
                .is_some_and(|live| live.dropped() || live.deadline().is_some_and(late))
    }

    /// Asks the person something. None of a running script's time passes
    /// while they decide, so a late yes is not followed by a time out.
    pub(crate) fn ask(&mut self, ask: impl FnOnce() -> bool) -> bool {
        let Some(clock) = self.script_clock.clone() else {
            return ask();
        };
        let asked = Instant::now();
        let yes = clock.hold(ask);
        if let Some(deadline) = self.script_deadline.as_mut() {
            *deadline += asked.elapsed();
        }
        yes
    }

    /// A speech call's arguments inside a script: it waits at most a few
    /// seconds, and never past the script's deadline.
    pub(crate) fn script_wait(&self, args: &Value) -> Value {
        let mut args = args.clone();
        if let Some(deadline) = self.script_deadline {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .min(SCRIPT_WAIT);
            args["_waitMs"] = json!(left.as_millis() as u64);
        }
        args
    }

    /// Before a call of a script that is still being written: one that must
    /// wait for the finished script does so here.
    pub(crate) fn live_call(
        &mut self,
        live: Option<&crate::live::Script>,
        name: &str,
        args: &Value,
    ) -> std::result::Result<(), String> {
        let Some(live) = live else { return Ok(()) };
        if !crate::live::runs_early(name, args) {
            live.run
                .wait_adopted(&|| self.run_revoked() || self.script_halted());
        }
        if live.run.dropped() {
            return Err("The script was stopped.".into());
        }
        if let Some(deadline) = live.run.deadline() {
            self.script_deadline = Some(deadline);
        }
        if let Some(progress) = live.progress() {
            self.progress_sink = Some(progress);
        }
        Ok(())
    }

    /// Runs a script whose tool calls `call` answers: the one in `args`, or
    /// one that is still being written.
    pub(crate) fn run_script(
        &mut self,
        args: &Value,
        live: Option<&crate::live::Script>,
        mut call: impl FnMut(&mut Self, &str, Value) -> Result<Value>,
    ) -> Result<Value> {
        // A client gone mid-script halts it: it rolls back as a failed one.
        let lost = Some(self.connection_lost.clone());
        let plan = match live {
            Some(live) => self.plan_live_script(live, lost, &|_| true)?,
            None => self.plan_script(args, lost, &|_| true)?,
        };
        let mut script = match plan {
            Plan::Answer(value) => return Ok(value),
            Plan::Run(script) => *script,
        };
        let session = std::cell::RefCell::new(&mut *self);
        let run = script.run(
            &mut |name, args| {
                let mut session = session.borrow_mut();
                session.live_call(live, name, &args)?;
                call(&mut session, name, args).map_err(|e| e.message)
            },
            &mut |name, args| {
                let mut session = session.borrow_mut();
                session.live_call(live, name, &args)?;
                session.script_start(name, args).map_err(|e| e.message)
            },
        );
        match live {
            Some(live) => self.settle_live_script(live, script, run),
            None => self.settle_script(script, run),
        }
    }

    /// [`Self::settle_script`] as the call that adopted the script would, or
    /// as if nothing had run.
    pub(crate) fn settle_live_script(
        &mut self,
        live: &crate::live::Script,
        mut script: Script,
        run: ScriptRun,
    ) -> Result<Value> {
        let Some((args, checked_ms)) = live.adopted() else {
            let (seen, failed) = (script.seen_comp.clone(), self.failed_script.take());
            let result = self.settle_script(script, run);
            (self.seen_comp, self.failed_script) = (seen, failed);
            return result;
        };
        script.source = Source::Whole(args["script"].as_str().unwrap_or_default().to_owned());
        script.label = label(&args);
        script.checked_ms = checked_ms;
        self.settle_script(script, run)
    }

    /// The registry this session's scripts are typed against: its project's
    /// (installed extension effects included).
    pub(crate) fn script_registry(&self) -> script::Registry {
        let project = self.active.as_ref().and_then(|s| s.project.clone());
        match self.host.lock() {
            Ok(host) => host.script_registry(project.as_deref()),
            Err(_) => script::registry(&pm_kernel::state::StateSnapshot::seeded(), None),
        }
    }

    /// The script to run: `script`, or `fix` applied to the last one that
    /// failed. None for `types` alone.
    fn script_source(&mut self, args: &Value) -> Result<Option<String>> {
        let script = args["script"].as_str().filter(|text| !text.trim().is_empty());
        let Some(fixes) = args["fix"].as_array() else {
            return Ok(script.map(str::to_owned));
        };
        let mut source = script
            .map(str::to_owned)
            .or_else(|| self.failed_script.clone())
            .ok_or_else(|| Error::invalid("fix edits the last script when it failed, and that one didn't: send a new script."))?;
        for fix in fixes {
            let (find, replace) = (fix["find"].as_str().unwrap_or(""), fix["replace"].as_str().unwrap_or(""));
            if !source.contains(find) {
                return Err(Error::invalid(format!("fix: the script has no \"{find}\". Nothing ran.")));
            }
            source = source.replace(find, replace);
        }
        Ok(Some(source))
    }

    /// Checks the arguments and the session, type-checks the script, and
    /// marks where its changes start. `halt` also ends the script (Aero's
    /// Stop). `allowed` says which host tools this harness's `pm` reaches.
    pub(crate) fn plan_script(
        &mut self,
        args: &Value,
        halt: Option<Arc<std::sync::atomic::AtomicBool>>,
        allowed: &dyn Fn(&str) -> bool,
    ) -> Result<Plan> {
        self.check_agent_grant()?;
        if self.closed {
            return Err(Error::invalid("This MCP connection is closed."));
        }
        validate_script_args(args)?;
        let source = self.script_source(args)?;
        let declarations = args["types"]
            .as_array()
            .map(|types| {
                let project = self.active.as_ref().and_then(|s| s.project.as_deref());
                let bundle = match self.host.lock() {
                    Ok(host) => script_bundle(&host.state(), project),
                    Err(_) => script_bundle(&pm_kernel::state::StateSnapshot::seeded(), None),
                };
                // Every topic found is answered; one not found says so beside
                // the others (w261: one unknown name failed the whole read).
                let (mut out, mut missing) = (vec![], vec![]);
                for name in types.iter().filter_map(Value::as_str) {
                    match script::topic(&bundle.registry, name) {
                        Ok(text) => out.push(text),
                        Err(why) => missing.push(why),
                    }
                }
                if out.is_empty() && source.is_none() {
                    return Err(Error::invalid(missing.join("\n")));
                }
                Ok(json!({"declarations": out.join("\n\n"), "missing": missing}))
            })
            .transpose()?;
        let source = match (source, declarations.clone()) {
            (Some(source), _) => source,
            (None, Some(answer)) => return Ok(Plan::Answer(answer)),
            (None, None) => {
                return Err(Error::invalid("Pass script, or types to read declarations."));
            }
        };
        self.plan_run(Source::Whole(source), declarations, args, halt, allowed)
    }

    /// [`Self::plan_script`] for a script that is still being written: its
    /// statements are type-checked as they come.
    pub(crate) fn plan_live_script(
        &mut self,
        live: &crate::live::Script,
        halt: Option<Arc<std::sync::atomic::AtomicBool>>,
        allowed: &dyn Fn(&str) -> bool,
    ) -> Result<Plan> {
        self.check_agent_grant()?;
        if self.closed {
            return Err(Error::invalid("This MCP connection is closed."));
        }
        self.plan_run(Source::Live(live.run.clone()), None, &json!({}), halt, allowed)
    }

    fn plan_run(
        &mut self,
        source: Source,
        declarations: Option<Value>,
        args: &Value,
        halt: Option<Arc<std::sync::atomic::AtomicBool>>,
        allowed: &dyn Fn(&str) -> bool,
    ) -> Result<Plan> {
        if self.implicit {
            self.retire_replaced_document()?;
        }
        if self.active.is_none() && self.starts_itself() {
            self.auto_start_agent_session()?;
        }
        // Check the session is active BEFORE starting the type-check worker.
        let session = self
            .active
            .as_ref()
            .ok_or_else(|| Error::invalid("Call start_session before using Powermove tools."))?;
        let (project, document) = (session.project.clone(), session.document);
        let had_transaction = session.transaction.is_some();
        let before_tx_changed = session.transaction.as_ref().is_some_and(|t| t.changed);
        let wall = wall(args);
        let deadline = Instant::now() + wall;
        // Build the Stop predicate BEFORE type-checking so Stop and
        // `timeoutSeconds` cancel the checker in flight (Sol #1).
        let (bundle, grants) = match self.host.lock() {
            Ok(host) => (
                script_bundle(&host.state(), project.as_deref()),
                host.agent_grants.clone(),
            ),
            Err(_) => (
                script_bundle(&pm_kernel::state::StateSnapshot::seeded(), None),
                None,
            ),
        };
        let token = self.agent_token.clone();
        let halt_for_stop = halt.clone();
        let stop_check: pm_runtime_v8::StopCheck = Arc::new(move || {
            halt_for_stop
                .as_ref()
                .is_some_and(|halt| halt.load(std::sync::atomic::Ordering::Acquire))
                || token
                    .as_deref()
                    .zip(grants.as_ref())
                    .is_some_and(|(token, grants)| grants(token).is_none())
        });
        let check = move |bundle: &CachedScriptBundle, source: &str, stop| {
            let wrapped = format!("async function __main() {{{source}\n}}");
            pm_runtime_v8::type_check_with(&bundle.declarations, &wrapped, wall, Some(stop))
        };
        let started = Instant::now();
        let checked = Arc::new(Mutex::new(None));
        if let Source::Whole(source) = &source {
            let mut found = check(&bundle, source, stop_check.clone()).map_err(Error::invalid)?;
            if !found.is_empty() {
                let checked_ms = started.elapsed().as_millis() as u64;
                // What stops it is all there is to fix.
                let stops = !found.iter().all(only_loose);
                found.retain(|d| !stops || !only_loose(d));
                let mut errors = type_errors(&bundle.registry, source, &found, checked_ms);
                if stops {
                    add_types(&mut errors, declarations.as_ref());
                    self.failed_script = Some(source.clone());
                    return Ok(Plan::Answer(errors));
                }
                *checked.lock().unwrap() = Some(errors);
            }
        }
        let checked_ms = started.elapsed().as_millis() as u64;
        let label = label(args);
        let keep_partial = args["keepPartial"] == true;
        let before_state = self.script_state.clone();
        self.script_ui = None;
        self.script_published.clear();
        {
            let mut frames = self.script_frames.lock().unwrap();
            frames.clear();
            frames.staging = None;
            frames.flushed_to_kernel = false;
            frames.script_committed = false;
        }
        let (start, seen_comp, interface) = match &project {
            Some(id) => {
                let mut host = Automation::fenced(&self.host, document)?;
                let view = host.view(id)?;
                let iface = (self.agent_token.is_none())
                    .then(|| view.selection.layers().to_vec());
                let start = (
                    host.history_mark(id, self.writer)?,
                    view.revision,
                    view.snapshot.clone(),
                );
                let seen = match &self.seen_comp {
                    Some(seen) => Some(seen.clone()),
                    None => crate::views::open_composition(&*host, id).ok(),
                };
                (Some(start), seen, iface)
            }
            None => (None, self.seen_comp.clone(), None),
        };
        self.script_focus = self.active.as_ref().map(|active| FocusMark {
            focus: active.focus.clone(),
            focus_comp: active.focus_comp.clone(),
            default_comp: active.default_comp.clone(),
            comp_focus: active.comp_focus.clone(),
            known_layers: active.known_layers.clone(),
            interface,
        });
        let stop: Box<dyn Fn() -> bool + Send> = {
            let stop_check = stop_check.clone();
            Box::new(move || stop_check())
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Error::invalid(
                "The script ran past its time limit during type-checking.",
            ));
        }
        self.script_deadline = Some(deadline);
        if let Source::Live(live) = &source {
            let (bundle, stop, run) = (bundle.clone(), stop_check, Arc::downgrade(live));
            let stop: pm_runtime_v8::StopCheck =
                Arc::new(move || stop() || run.upgrade().is_none_or(|run| run.dropped()));
            let loose = checked.clone();
            live.set_check(Box::new(move |source| {
                let mut found = check(&bundle, source, stop.clone())?;
                *loose.lock().unwrap() =
                    (!found.is_empty()).then(|| type_errors(&bundle.registry, source, &found, 0));
                found.retain(|d| !only_loose(d));
                Ok(found)
            }));
            // Its time starts when its call arrives.
            self.script_deadline = Some(Instant::now() + LIVE);
            self.script_live = Some(live.clone());
        }
        let clock = match &source {
            Source::Live(live) => live.clock(),
            Source::Whole(_) => pm_runtime_v8::Clock::new(remaining),
        };
        self.script_clock = Some(clock.clone());
        self.script_halt = halt;
        Ok(Plan::Run(Box::new(Script {
            source,
            checked,
            declarations,
            api: ScriptApi {
                library: bundle.library.clone(),
                tools: cached_script_tools(allowed),
            },
            checked_ms,
            label,
            keep_partial,
            project,
            document,
            had_transaction,
            before_tx_changed,
            before_state,
            start,
            seen_comp,
            frames: self.script_frames.clone(),
            limits: ScriptLimits {
                wall: remaining,
                clock: Some(clock),
                ..ScriptLimits::default()
            },
            stop: Some(stop),
        })))
    }

    /// Rolls back a script's changes: its one Undo step, or, `around` the
    /// edits others made meanwhile, everything it wrote since it started
    /// (once a drag of the person's ends). Returns true if they are gone.
    pub(crate) fn undo_script_step(
        &mut self,
        project: &str,
        document: Option<u64>,
        around: Option<(&ActorHistoryMark, &str)>,
        before_tx_changed: bool,
        before_state: &std::collections::BTreeMap<String, Value>,
    ) -> Result<bool> {
        let until = Instant::now() + DRAG_WAIT;
        let (mut host, revision, whole) = loop {
            let mut host = Automation::fenced(&self.host, document)?;
            let undone = match around {
                None => host.undo(project, Origin::Mcp, self.writer),
                Some((mark, label)) => host.undo_since(project, mark, label),
            };
            match undone {
                Ok(ack) => break (host, ack.revision, !matches!(ack.reply, pm_kernel::Reply::Workspace(_))),
                Err(e) if !e.message.contains(DRAGGING) || Instant::now() >= until => return Err(e),
                Err(_) => drop(host),
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let mark = self.script_focus.take();
        // The selection rolls back with the script: none of its own layers
        // stays selected, or reads later as one the person deleted.
        let mut known = None;
        if let Some(mark) = &mark {
            let view = host.view(project)?;
            let root = view.snapshot.root();
            let exists =
                |id: &str| root.is_some_and(|r| pm_kernel::model::find_layer(r, id).is_some());
            if let Some(session) = self.active.as_ref() {
                let mut kept = mark.known_layers.clone();
                kept.extend(session.known_layers.iter().filter(|id| exists(id)).cloned());
                known = Some(kept);
            }
            if let Some(before) = &mark.interface
                && view.selection.layers() != before.as_slice()
            {
                let before: Vec<String> = before.iter().filter(|id| exists(id)).cloned().collect();
                host.select_layers(project, &before, false, self.writer)?;
            }
        }
        drop(host);
        if let Some(session) = self.active.as_mut() {
            session.baseline = revision;
            if let Some(tx) = session.transaction.as_mut() {
                tx.revision = revision;
                tx.changed = before_tx_changed;
            }
            if let Some(mark) = mark {
                session.focus = mark.focus;
                session.focus_comp = mark.focus_comp;
                session.default_comp = mark.default_comp;
                session.comp_focus = mark.comp_focus;
            }
            if let Some(known) = known {
                session.known_layers = known;
            }
        }
        self.script_state = before_state.clone();
        Ok(whole)
    }

    /// Takes back the Undo step of a script whose edits cancelled out (the
    /// document is as it started): the history keeps no empty step, and
    /// pm.state and the session's focus stay as the script left them.
    fn undo_unchanged_step(
        &mut self,
        project: &str,
        document: Option<u64>,
        before_tx_changed: bool,
    ) -> Result<bool> {
        let mut host = Automation::fenced(&self.host, document)?;
        let revision = host.undo(project, Origin::Mcp, self.writer)?.revision;
        drop(host);
        if let Some(session) = self.active.as_mut() {
            session.baseline = revision;
            if let Some(tx) = session.transaction.as_mut() {
                tx.revision = revision;
                tx.changed = before_tx_changed;
            }
        }
        Ok(true)
    }

    /// Makes everything the script changed one Undo step (or rolls it back
    /// atomically on failure unless `keepPartial: true`), and reports.
    pub(crate) fn settle_script(&mut self, mut script: Script, mut run: ScriptRun) -> Result<Value> {
        let source = match std::mem::replace(&mut script.source, Source::Whole(String::new())) {
            Source::Whole(source) => source,
            Source::Live(_) => String::new(),
        };
        let overflow = run.overflow.take();
        // Every returned value is kept by id for later scripts (pm.result.get).
        let kept_value = overflow
            .clone()
            .or_else(|| run.value.clone())
            .filter(|v| v != "null" && v != "undefined" && run.failure.is_none());
        // A script that read pm.result (a page of it) leaves it in place.
        let run_value = run
            .value
            .clone()
            .filter(|_| !run.trace.iter().any(|c| c.tool == RESULT && c.op != "script.result.paginate"));
        // Nothing the script asked for lands after it: a write still held
        // is dropped now.
        self.script_deadline = Some(Instant::now());
        self.settle_hold();
        self.script_deadline = None;
        self.script_clock = None;
        self.script_halt = None;
        self.script_live = None;
        self.script_frames.lock().unwrap().clear();
        let before_ui = self.script_ui.take();
        self.control_plane.sub_transactions.clear();
        let mut changed = false;
        let mut rolled_back = false;
        let mut rollback_blocked = false;
        let mut grouping = Grouping::None;
        let failed = run.failure.is_some();
        let ui_changed = before_ui
            .as_ref()
            .is_some_and(|before| *before != self.capture_ui_snapshot());
        let mut settled_comp: Option<(String, String)> = None;
        let (flushed_before_settle, has_staging) = {
            let mut frames = self.script_frames.lock().unwrap();
            let flushed = std::mem::take(&mut frames.flushed_to_kernel);
            let has = frames.staging.is_some();
            (flushed, has)
        };
        let mut single_flush = false;
        let label = format!("Agent · {}", script.label);
        if failed && !script.keep_partial && !flushed_before_settle {
            let staging = self.script_frames.lock().unwrap().staging.take();
            if let Some(staging) = staging {
                if !staging.commands.is_empty() {
                    rolled_back = true;
                    self.script_shown.clear();
                    self.forget_watched();
                }
                if let Some(mark) = self.script_focus.take()
                    && let Some(session) = self.active.as_mut()
                {
                    session.focus = mark.focus;
                    session.focus_comp = mark.focus_comp;
                    session.default_comp = mark.default_comp;
                    session.comp_focus = mark.comp_focus;
                    session.known_layers = mark.known_layers;
                }
            }
        } else if has_staging {
            let staged_base = self
                .script_frames
                .lock()
                .unwrap()
                .staging
                .as_ref()
                .map(|s| s.base_revision);
            let flushed_changed = self.flush_script_staging(Some(&label))?;
            if flushed_changed
                && !flushed_before_settle
                && staged_base == script.start.as_ref().map(|(_, before, _)| *before)
            {
                single_flush = true;
            }
        }
        let mut unchanged_step = false;
        if let (Some(id), Some((mark, before, before_doc))) = (&script.project, script.start) {
            let mut host = Automation::fenced(&self.host, script.document)?;
            let now = host.revision(id)?;
            changed = now != before;
            // Edits that cancel out (w232: pm.look.frames' preview overlay
            // adds layers and takes them away) change nothing: no Undo step.
            if changed && !failed {
                let same = host.view(id).ok().and_then(|v| {
                    Some(
                        crate::automation::working_document(&before_doc).ok()?
                            == crate::automation::working_document(&v.snapshot).ok()?,
                    )
                });
                unchanged_step = same == Some(true);
            }
            if changed {
                if single_flush && !failed {
                    grouping = Grouping::One;
                } else {
                    // Try O(1) contiguous squash first; fall back to segment-preserving
                    // squash only when a foreign edit or drag interleaved.
                    let squashed_fast = host.squash(id, &mark, &label).ok().flatten().is_some();
                    grouping = if squashed_fast {
                        Grouping::One
                    } else if host
                        .squash_segments(id, &mark, &label)
                        .ok()
                        .flatten()
                        .is_some()
                    {
                        match host.undo_label(id)? {
                            Some(top) if top == label => Grouping::One,
                            Some(top) if top == format!("{label} (cont.)") => Grouping::Split,
                            _ => Grouping::Under,
                        }
                    } else {
                        Grouping::None
                    };
                }
                if failed && !script.keep_partial {
                    drop(host);
                    let around = (grouping != Grouping::One).then_some((&mark, ROLL_BACK));
                    if self
                        .undo_script_step(
                            id,
                            script.document,
                            around,
                            script.before_tx_changed,
                            &script.before_state,
                        )
                        .unwrap_or(false)
                    {
                        changed = false;
                        rolled_back = true;
                        self.script_shown.clear();
                        self.forget_watched();
                    } else {
                        rollback_blocked = true;
                    }
                } else if unchanged_step && grouping == Grouping::One {
                    drop(host);
                    if self
                        .undo_unchanged_step(id, script.document, script.before_tx_changed)
                        .unwrap_or(false)
                    {
                        changed = false;
                    } else if !script.had_transaction
                        && let Some(tx) =
                            self.active.as_mut().and_then(|s| s.transaction.as_mut())
                    {
                        tx.label = script.label.clone();
                    }
                } else {
                    settled_comp = crate::views::open_composition(&*host, id).ok();
                    if !script.had_transaction
                        && let Some(tx) =
                            self.active.as_mut().and_then(|s| s.transaction.as_mut())
                    {
                        tx.label = script.label.clone();
                    }
                }
            } else {
                settled_comp = crate::views::open_composition(&*host, id).ok();
            }
        }
        if failed && !script.keep_partial && !changed {
            self.script_state = script.before_state;
        }
        if failed && !script.keep_partial && ui_changed {
            if let Some(before) = &before_ui {
                if self.restore_ui_snapshot(before).is_ok() {
                    rolled_back = true;
                } else {
                    rollback_blocked = true;
                }
            }
        }
        let only_ui = ui_changed && !changed;
        if (!failed || script.keep_partial) && ui_changed {
            if let Some(before) = before_ui {
                self.record_interface_change(before)?;
            }
            changed = true;
        }
        let mut result = outcome(
            run,
            changed,
            rolled_back,
            rollback_blocked,
            script.keep_partial,
            grouping,
            &script.label,
        );
        if failed && !self.script_published.is_empty() {
            let ids = self.script_published.join(", ");
            let note = result["note"].as_str().unwrap_or_default();
            result["note"] = json!(format!("{note} What it published stays installed: {ids}. Don't create it again; change its staged files and publish it with action \"updated\".").trim());
            result["published"] = json!(self.script_published);
        }
        self.failed_script = (failed && !changed).then_some(source);
        if failed && let Some(errors) = script.checked.lock().unwrap().take() {
            result["typeErrors"] = errors["error"].clone();
            result["declarations"] = errors["declarations"].clone();
        }
        add_types(&mut result, script.declarations.as_ref());
        if only_ui && result.get("undo").is_some() {
            result["undo"] = json!("Only the interface changed, not the project: no Undo step in it.");
        }
        if let Some(whole) = overflow {
            result["value"] = overflow_page(&whole);
            // Kept for the run at once, not only when the session finishes:
            // the next turn may come to another host (w227).
            if let Some(active) = &self.active
                && let Some(id) = &active.project
                && let Ok(mut host) = self.host.lock()
            {
                host.keep_script_overflow(
                    super::state_key(id, active.owner.as_deref()),
                    Some(whole.clone()),
                );
            }
            self.script_overflow = Some(whole);
        } else if let Some(value) = run_value.filter(|v| v != "null" && v != "undefined") {
            // Every returned value, not only an oversized one (w232: the
            // next script read undefined after a smaller report).
            if let Some(active) = &self.active
                && let Some(id) = &active.project
                && let Ok(mut host) = self.host.lock()
            {
                host.keep_script_overflow(
                    super::state_key(id, active.owner.as_deref()),
                    Some(value.clone()),
                );
            }
            self.script_overflow = Some(value);
        }
        // pm.state too, after every script: the next turn may come to
        // another host before this session finishes (w227).
        if let Some(active) = &self.active
            && let Some(id) = &active.project
            && let Ok(mut host) = self.host.lock()
        {
            host.keep_script_state(
                super::state_key(id, active.owner.as_deref()),
                self.script_state.clone(),
            );
        }
        if let Some(value) = kept_value
            && let Some(active) = &self.active
            && let Some(id) = &active.project
            && let Ok(mut host) = self.host.lock()
        {
            let n = host.keep_script_result(&super::state_key(id, active.owner.as_deref()), &value);
            result["resultId"] = json!(n);
        }
        result["typeCheckMs"] = json!(script.checked_ms);
        // The person opened another composition since the last read, or
        // while the script ran: the result says so, once.
        if let Some(id) = &script.project {
            let now = match settled_comp {
                Some(now) => now,
                None => {
                    let host = Automation::fenced(&self.host, script.document)?;
                    crate::views::open_composition(&*host, id)?
                }
            };
            if let Some(changed) = self.composition_change(script.seen_comp.as_ref(), &now)
            {
                result["compositionChanged"] = changed;
            }
            self.seen_comp = Some(now);
        }
        Ok(result)
    }
}

/// A type error that says only that a value is typed loosely (a `string` for a
/// colour or a property path, a layer that may be missing): the call it goes
/// to checks the value itself, and a script that fails rolls back whole, so
/// the script runs. A wrong name, shape or literal stops it.
fn only_loose(d: &pm_runtime_v8::Diagnostic) -> bool {
    match d.code {
        // Possibly null, undefined or unknown; an untyped parameter.
        2531..=2533 | 18046..=18049 | 7005 | 7006 | 7015 | 7019 | 7031 | 7034 | 7053 => true,
        2322 | 2345 => {
            let named: Vec<&str> = d.message.lines().next().unwrap_or("").split('\'').collect();
            let (Some(from), Some(to)) = (named.get(1), named.get(3)) else {
                return false;
            };
            let parts = |of: &str| -> Vec<String> {
                of.replace("readonly ", "")
                    .replace(['(', ')', '[', ']'], "")
                    .split([',', '|'])
                    .map(|part| part.trim().to_owned())
                    .filter(|part| !["undefined", "null", ""].contains(&part.as_str()))
                    .collect()
            };
            let wide = |of: &[String]| {
                of.iter().all(|part| ["string", "number", "boolean"].contains(&part.as_str()))
            };
            let (from, to) = (parts(from), parts(to));
            wide(&from) && (!wide(&to) || from.iter().any(|part| to.contains(part)))
        }
        _ => false,
    }
}

/// The declarations a script asked for beside itself, in its result.
fn add_types(result: &mut Value, declarations: Option<&Value>) {
    let Some(asked) = declarations else { return };
    let text = |of: &Value| of["declarations"].as_str().unwrap_or("").to_owned();
    let both = format!("{}\n\n{}", text(result), text(asked));
    result["declarations"] = json!(both.trim());
    if asked["missing"].as_array().is_some_and(|missing| !missing.is_empty()) {
        result["missing"] = asked["missing"].clone();
    }
}

/// A script that did not type-check: each error at its line, with the
/// declarations of what it called there, and nothing ran.
fn type_errors(
    registry: &script::Registry,
    source: &str,
    found: &[pm_runtime_v8::Diagnostic],
    checked_ms: u64,
) -> Value {
    let mut calls: Vec<String> = vec![];
    // The effects and transitions the wrong lines name: their parameters are
    // what a wrong value or name there needs.
    let mut entries: Vec<String> = vec![];
    let errors: Vec<String> = found
        .iter()
        .map(|d| {
            // The wrapper sits on line 1 before the author's first character.
            let column = if d.line == 1 {
                d.column
                    .saturating_sub("async function __main() {".len() as u32)
            } else {
                d.column
            };
            for call in script::calls_at(source, d.line as usize, column as usize) {
                if !calls.contains(&call) {
                    calls.push(call);
                }
            }
            // The error can be a few lines into the call that names it.
            let at = d.line.max(1) as usize;
            let from = at.saturating_sub(8);
            let named = |line: &&str| line.contains("pm.effects.") || line.contains("pm.transitions.");
            let line = source.lines().skip(from).take(at - from).collect::<Vec<_>>();
            let line = line.iter().rev().copied().find(|l| named(l)).unwrap_or("");
            for name in line.split(['"', '\'', '`']).skip(1).step_by(2) {
                for kind in ["effect", "transition"] {
                    let entry = format!("{kind}:{name}");
                    if !entries.contains(&entry)
                        && let Ok(text) = script::topic(registry, &entry)
                        && text.len() <= 1_500
                    {
                        entries.push(entry);
                    }
                }
            }
            format!("Line {}:{column}: {}", d.line, d.message)
        })
        .collect();
    let mut out = json!({"ok": false, "error": format!("The script did not type-check:\n{}", errors.join("\n")),
        "note": "Nothing ran. Send only the change: fix: [{find, replace}] edits this script and runs it.",
        "calls": "none", "trace": [], "changed": false, "typeCheckMs": checked_ms});
    let mut help = script::declarations_of(registry, &calls);
    for entry in entries.iter().take(2) {
        if let Ok(text) = script::topic(registry, entry) {
            help = format!("{help}\n{text}").trim().to_owned();
        }
    }
    if !help.is_empty() {
        out["declarations"] = json!(help);
    }
    out
}

/// How the script's changes ended up in the Undo history.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Grouping {
    /// One step, on top.
    One,
    /// One step, with a later edit above it.
    Under,
    /// Another edit landed in between: more than one step.
    Split,
    /// Not grouped (an Undo or a drag meanwhile, or the history was full).
    None,
}

pub(crate) enum Plan {
    /// Declarations: nothing to run.
    Answer(Value),
    Run(Box<Script>),
}
/// The agent's focus before a script (its private selection, per
/// composition, the layers it has seen, and the editor's selection for a
/// client without a run of its own), put back when the script rolls back.
#[derive(Clone)]
pub(crate) struct FocusMark {
    focus: Vec<String>,
    focus_comp: Option<String>,
    default_comp: Option<String>,
    comp_focus: std::collections::HashMap<Option<String>, Vec<String>>,
    known_layers: std::collections::HashSet<String>,
    interface: Option<Vec<String>>,
}

/// A script's text: whole, or still being written.
enum Source {
    Whole(String),
    Live(Arc<pm_runtime_v8::Live>),
}
/// Past any limit of a script's own: it has none while it is written.
const LIVE: Duration = Duration::from_secs(60 * 60);
/// How long a rollback waits for the person to finish a drag, and what the
/// kernel says until then.
const DRAG_WAIT: Duration = Duration::from_secs(20);
const DRAGGING: &str = "Finish the active edit";
/// The Undo step a rollback around the person's own edits is.
const ROLL_BACK: &str = "Roll back agent changes";

/// The name a script's Undo step has.
fn label(args: &Value) -> String {
    args["label"]
        .as_str()
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .unwrap_or("Run script")
        .to_owned()
}
/// How long a script may run.
pub(crate) fn wall(args: &Value) -> Duration {
    Duration::from_secs(args["timeoutSeconds"].as_u64().unwrap_or(DEFAULT_SECONDS))
}

pub(crate) struct Script {
    source: Source,
    /// Its loose type errors (`only_loose`), said only if it fails.
    checked: Arc<Mutex<Option<Value>>>,
    declarations: Option<Value>,
    api: ScriptApi,
    checked_ms: u64,
    pub(crate) label: String,
    pub(crate) keep_partial: bool,
    pub(crate) project: Option<String>,
    pub(crate) document: Option<u64>,
    had_transaction: bool,
    pub(crate) before_tx_changed: bool,
    pub(crate) before_state: std::collections::BTreeMap<String, Value>,
    /// The history mark, revision and document as the script started.
    start: Option<(ActorHistoryMark, u64, pm_kernel::Snapshot)>,
    /// The open composition at the session's last read before the script.
    seen_comp: Option<(String, String)>,
    frames: Arc<Mutex<FrameStore>>,
    limits: ScriptLimits,
    stop: Option<Box<dyn Fn() -> bool + Send>>,
}
impl Script {
    pub(crate) fn run(
        &mut self,
        call: &mut pm_runtime_v8::Call<'_>,
        start: &mut pm_runtime_v8::Start<'_>,
    ) -> ScriptRun {
        let frames = self.frames.clone();
        let mut data = |name: &str, args: Value| {
            call(name, args).map(|v| script_value_with_frames(v, &frames))
        };
        let (api, limits, stop) = (&self.api, &self.limits, self.stop.take());
        match &self.source {
            Source::Whole(source) => {
                pm_runtime_v8::run_script(source, api, limits, &mut data, Some(start), stop)
            }
            Source::Live(live) => {
                let live = live.clone();
                pm_runtime_v8::run_live(live, api, limits, &mut data, Some(start), stop)
            }
        }
    }
}

/// What a script gets back: media tools answer with MCP content parts
/// (`[{type:"text",text:"{…}"}, {type:"image",…}]`); a script gets the data in
/// the text part, and each image is stored host-side behind an opaque id so no
/// raw image bytes enter the V8 heap.
pub(crate) fn script_value_with_frames(value: Value, frames: &Arc<Mutex<FrameStore>>) -> Value {
    let Some(parts) = value
        .as_array()
        .filter(|parts| !parts.is_empty() && parts.iter().all(|part| part["type"].is_string()))
    else {
        return value;
    };
    let mut store = frames.lock().unwrap();
    let images: Vec<Value> = parts
        .iter()
        .filter(|part| part["type"] == "image")
        .map(|part| {
            let mime = part["mimeType"].as_str().unwrap_or("image/png");
            let id = store.insert(json!({
                "type": "image",
                "data": part["data"],
                "mimeType": mime
            }));
            json!({"id": id, "mimeType": mime})
        })
        .collect();
    drop(store);
    let texts: Vec<&str> = parts
        .iter()
        .filter_map(|part| part["text"].as_str())
        .collect();
    let mut data = match texts.as_slice() {
        [one] => serde_json::from_str(one).unwrap_or_else(|_| json!({"text": one})),
        _ => json!({"text": texts.join("\n")}),
    };
    if !images.is_empty() && data.is_object() {
        data["__images"] = json!(images);
    }
    data
}

/// An oversized value's pages, each self-contained JSON (crate::pages).
fn result_pages(whole: &str) -> Vec<crate::pages::Piece> {
    let value = serde_json::from_str::<Value>(whole).unwrap_or_else(|_| json!(whole));
    crate::pages::pages(&value, RESULT_PAGE_BYTES, None)
}

/// What a script gets back in place of a value too big to return: its size,
/// an outline of its shape with each part's size, the first page, and how to
/// read the rest from the next script.
fn overflow_page(whole: &str) -> Value {
    let pages = result_pages(whole);
    let first = pages.first().map_or(Value::Null, |p| crate::pages::described(p, 1, pages.len()));
    let parsed = serde_json::from_str::<Value>(whole).ok();
    let kb = |n: usize| format!("{:.1} KB", n as f64 / 1024.);
    json!({
        "overflow": format!(
            "The returned value is {}, more than a script can return ({} with its logs). Its outline is below with page 1 of {} (each page is the value with its largest list cut to a run of items: `part`, `items`). In the next script, `pm.result.last()` gives the whole value back to slice (return only what you need), or `return pm.result.page(2)` reads the next page.",
            kb(whole.len()),
            kb(pm_runtime_v8::OUTPUT_BYTES),
            pages.len()
        ),
        "bytes": whole.len(),
        "pages": pages.len(),
        "outline": parsed.as_ref().map(|v| outline(v, 0)),
        "page1": first,
    })
}

/// A value's shape to two levels: keys and lengths with each sizeable part's
/// size, never the data.
fn outline(value: &Value, depth: usize) -> Value {
    let size = |v: &Value| v.to_string().len();
    let label = |v: &Value| -> Value {
        let n = size(v);
        match v {
            Value::Array(a) => json!(format!("array of {} ({:.1} KB)", a.len(), n as f64 / 1024.)),
            Value::Object(o) if depth >= 1 => json!(format!("object of {} keys ({:.1} KB)", o.len(), n as f64 / 1024.)),
            Value::String(s) if s.len() > 80 => json!(format!("text ({:.1} KB)", n as f64 / 1024.)),
            _ => v.clone(),
        }
    };
    match value {
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| {
                    let shown = match v {
                        Value::Object(_) if depth == 0 => outline(v, depth + 1),
                        _ => label(v),
                    };
                    (k.clone(), shown)
                })
                .collect(),
        ),
        Value::Array(a) if depth == 0 => json!({
            "array": a.len(),
            "first": a.first().map(|v| outline(v, depth + 1)),
        }),
        _ => label(value),
    }
}

/// The script's calls for the panel's steps and the agent: a line each, and
/// repeats of one call as one line with `times` (every later request
/// of a run carries this again, so it says no more than its readers use).
/// `op` only where the label doesn't name the work; a failure keeps its error
/// (its arguments are in `failedCall`).
fn trace_json(trace: &[pm_runtime_v8::ScriptCallRecord]) -> Vec<Value> {
    let mut rows: Vec<Value> = vec![];
    for c in trace {
        if c.ok
            && let Some(last) = rows
                .iter_mut()
                .find(|row| row["label"] == json!(c.label) && row.get("ok").is_none())
        {
            last["times"] = json!(last["times"].as_u64().unwrap_or(1) + 1);
            let spent = last["durationMs"].as_u64().unwrap_or(0) + c.duration_ms;
            if spent > 0 {
                last["durationMs"] = json!(spent);
            }
            continue;
        }
        let mut row = json!({"label": c.label});
        if c.duration_ms > 0 {
            row["durationMs"] = json!(c.duration_ms);
        }
        if !c.ok {
            row["ok"] = json!(false);
            row["op"] = json!(c.op);
            if let Some(error) = &c.error {
                row["error"] = json!(error);
            }
        }
        rows.push(row);
    }
    rows
}

fn outcome(
    run: ScriptRun,
    changed: bool,
    rolled_back: bool,
    rollback_blocked: bool,
    keep_partial: bool,
    grouping: Grouping,
    label: &str,
) -> Value {
    let mut result = json!({"ok": run.failure.is_none()});
    if let Some(value) = &run.value {
        result["value"] = serde_json::from_str(value).unwrap_or_else(|_| json!(value));
    }
    if !run.logs.is_empty() {
        result["text"] = json!(run.logs.join("\n"));
    }
    if run.truncated {
        result["truncated"] = json!(true);
    }
    result["calls"] = json!(summary(&run.calls));
    result["trace"] = json!(trace_json(&run.trace));
    result["changed"] = json!(changed);
    if rolled_back {
        result["rolledBack"] = json!(true);
    }
    let own_step = (run.trace.iter()).any(|c| c.ok && matches!(&*c.tool, "pull_project" | "restore_version" | "change_branch"));
    let undo = match grouping {
        Grouping::One => format!("One Undo step: Agent · {label}."),
        Grouping::Under => format!("One Undo step (Agent · {label}), under a later edit."),
        Grouping::Split => format!("Another edit landed while the script ran, so its changes are more than one Undo step (Agent · {label}, then “(cont.)”)."),
        Grouping::None if own_step => "Each pull, restore or merge is an Undo step of its own. Going to another branch isn’t one: go back with `pm.sharing.switchTo`.".into(),
        Grouping::None => "The script's changes are not grouped: the person undid or was dragging meanwhile, or the history is full. Undo takes them back step by step.".into(),
    };
    if changed {
        result["undo"] = json!(undo);
    }
    if let Some(failure) = &run.failure {
        result["error"] = json!(failure.to_string());
        if let Some(bad) = run.trace.iter().rev().find(|c| !c.ok) {
            result["failedCall"] = json!({
                "index": bad.index,
                "tool": bad.tool,
                "op": bad.op,
                "label": bad.label,
                "argsShape": bad.args_shape,
                "error": bad.error,
            });
        }
        if matches!(failure, ScriptFailure::Compile(_)) {
            result["note"] = json!("Nothing ran.");
        } else if rolled_back {
            result["note"] = json!(
                "The script failed, so its changes were rolled back whole. fix: [{find, replace}] edits this script and runs it again; keepPartial: true keeps what ran before an error."
            );
        } else if rollback_blocked {
            result["note"] = json!(
                "Another edit landed while the script ran, so its earlier changes could not all be rolled back automatically (see undo). Read the project before retrying."
            );
        } else if changed && keep_partial {
            result["note"] = json!(
                "Changes made before the error stay applied (keepPartial: true; see undo). Read the project before retrying."
            );
        } else if changed {
            result["note"] = json!(
                "Changes made before the error stay applied (see undo). Read the project before retrying."
            );
        }
    }
    result
}

/// "get_timeline, media_waveform, edit_video ×9 (1 failed)": each tool in the
/// order first called, how many times, and how many of those failed.
fn summary(calls: &[(String, bool)]) -> String {
    let mut seen: Vec<(&str, usize, usize)> = vec![];
    for (name, ok) in calls {
        match seen.iter_mut().find(|(n, _, _)| n == name) {
            Some(entry) => {
                entry.1 += 1;
                entry.2 += usize::from(!ok);
            }
            None => seen.push((name, 1, usize::from(!ok))),
        }
    }
    if seen.is_empty() {
        return "none".into();
    }
    seen.iter()
        .map(|(name, count, failed)| {
            let times = if *count > 1 {
                format!(" ×{count}")
            } else {
                String::new()
            };
            let failed = if *failed > 0 {
                format!(" ({failed} failed)")
            } else {
                String::new()
            };
            format!("{name}{times}{failed}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        host: Arc<Mutex<Automation>>,
        project: String,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-script"));
            std::fs::create_dir_all(&root).unwrap();
            let root = root.canonicalize().unwrap();
            let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
            let created = host
                .create_project(&json!({"name":"Synthetic script"}))
                .unwrap();
            let project = created["projectId"].as_str().unwrap().to_owned();
            Self {
                root,
                host: Arc::new(Mutex::new(host)),
                project,
            }
        }
        fn session(&self, access: &str) -> McpSession {
            let mut session = McpSession::new(self.host.clone());
            let started = session.call(
                "start_session",
                json!({"prompt":"Synthetic script","access":access,"context":"project"}),
            );
            assert_eq!(started["isError"], false, "{started}");
            session
        }
        fn layers(&self) -> usize {
            let host = self.host.lock().unwrap();
            host.view(&self.project)
                .unwrap()
                .snapshot
                .layers(None)
                .len()
        }
        fn revision(&self) -> u64 {
            self.host.lock().unwrap().revision(&self.project).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    fn result(value: &Value) -> Value {
        serde_json::from_str(value["content"][0]["text"].as_str().unwrap())
            .unwrap_or_else(|_| value["content"][0]["text"].clone())
    }
    #[test]
    fn interface_tree_read_only_shape_and_limit() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let r = result(&session.call("run_script", json!({"script":"return await pm.ui.tree();"})));
        assert_eq!(r["ok"], true, "{r}");
        let tree = &r["value"];
        assert_eq!(tree["kind"], "window");
        assert_eq!(tree["themeMode"], "system");
        assert!(tree["regions"]["toolbar"]["items"].as_array().unwrap().iter().any(|item|
            item["id"] == "settings" && item["change"]["protected"] == true));
        assert_eq!(tree["regions"]["statusBar"]["source"], "status-bar");
        assert_eq!(tree["regions"]["timelineChrome"]["clipColorMode"], "type");
        assert_eq!(tree["regions"]["timelineChrome"]["change"]["fork"], "timeline");
        assert!(!tree["regions"]["docks"].as_array().unwrap().is_empty());
        let r = result(&session.call("run_script", json!({"script":"return await pm.ui.tree({limit: 1});"})));
        assert_eq!(r["value"]["truncated"], true, "{r}");
        assert_eq!(r["value"]["regions"]["toolbar"]["items"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn interface_workspace_and_control_script_rolls_back() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let before = session.capture_ui_snapshot();
        let r = result(&session.call("run_script",json!({"script":r#"
            const id = await pm.workspace.create({name: "Synthetic Layout"});
            await pm.workspace.activate(id);
            await pm.chrome.statusBar.set({visible: false});
            return id;
        "#})));
        assert_eq!(r["ok"],true,"{r}");
        let after = session.capture_ui_snapshot();
        assert_ne!(before.editor.control_plane.active_workspace_id,after.editor.control_plane.active_workspace_id);
        let r = result(&session.call("run_script",json!({"script":r#"
            await pm.chrome.statusBar.set({visible: true});
            throw new Error("Synthetic rollback");
        "#})));
        assert_eq!(r["ok"],false,"{r}");
        assert_eq!(session.capture_ui_snapshot(),after);
    }

    const THREE_SOLIDS: &str = "for (const name of ['a', 'b', 'c']) {\n  await pm.layers.add('solid', { name });\n}\nreturn (await pm.project.state()).layerCount;";

    #[test]
    fn run_script_is_listed_with_only_what_a_script_cannot_do() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let listed: Vec<String> = session
            .tools()
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(listed[0], script::TOOL);
        assert_eq!(listed.len(), script::AGENT_TOOLS.len() + 1, "{listed:?}");
        for hidden in [
            "apply_commands",
            "get_timeline",
            "edit_video",
            "transcribe_media",
        ] {
            assert!(!listed.iter().any(|n| n == hidden), "{hidden}");
        }
        // A tool left out of the list still answers by name (external
        // clients that already call it keep working).
        let direct = session.call("get_timeline", json!({}));
        assert_eq!(direct["isError"], false, "{direct}");
        let ran = session.call(script::TOOL, json!({"script":"return 1 + 1"}));
        assert_eq!(ran["isError"], false, "{ran}");
        assert_eq!(result(&ran)["value"], 2);
    }

    #[test]
    fn a_script_cannot_do_more_than_its_session_could() {
        let f = Fixture::new();
        let mut session = f.session("editor");
        let before = f.revision();
        // A direct call is refused...
        let direct = session.call(
            "apply_commands",
            json!({"commands":[{"type":"add_layer","layerType":"solid"}]}),
        );
        assert_eq!(direct["isError"], true);
        let refusal = direct["content"][0]["text"].as_str().unwrap().to_owned();
        // ...and so is the same edit from a script, with the same words.
        let ran = session.call(
            script::TOOL,
            json!({"script":"const s = await pm.project.state();\ntext('read', s.revision);\nawait pm.layers.add('solid');"}),
        );
        assert_eq!(ran["isError"], true, "{ran}");
        let out = result(&ran);
        assert_eq!(out["ok"], false);
        assert!(out["error"].as_str().unwrap().contains(&refusal), "{out}");
        assert_eq!(
            out["error"].as_str().unwrap().split(':').next(),
            Some("Line 3")
        );
        assert_eq!(out["calls"], "get_project_state, apply_commands (1 failed)");
        assert_eq!(out["changed"], false);
        assert_eq!(f.revision(), before);
        // Lifecycle tools are not part of pm: the type check says so and
        // nothing runs.
        let mut editor = f.session("project");
        let ran = editor.call(
            script::TOOL,
            json!({"script":"await pm.project.state();\nawait pm.finish_session({commit: true})"}),
        );
        let out = result(&ran);
        assert!(
            out["error"]
                .as_str()
                .unwrap()
                .contains("Property 'finish_session' does not exist"),
            "{out}"
        );
        assert_eq!(out["calls"], "none");
        assert_eq!(
            out["note"].as_str().unwrap().split('.').next(),
            Some("Nothing ran")
        );
    }

    #[test]
    fn the_whole_script_is_one_undo_step() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":THREE_SOLIDS,"label":"Add three solids"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let out = result(&ran);
        assert_eq!(out["value"], 3);
        assert_eq!(out["changed"], true);
        assert_eq!(out["undo"], "One Undo step: Agent · Add three solids.");
        assert_eq!(out["calls"], "apply_commands ×3, get_project_state");
        assert_eq!(f.layers(), 3);
        let writer = 7;
        f.host
            .lock()
            .unwrap()
            .undo(&f.project, Origin::Interface, writer)
            .unwrap();
        assert_eq!(f.layers(), 0, "one Undo takes back the whole script");
        // The session's own finish keeps working after a script.
        let mut session = f.session("project");
        session.call(script::TOOL, json!({"script":THREE_SOLIDS}));
        let finished = session.call("finish_session", json!({"commit": true}));
        assert_eq!(finished["isError"], false, "{finished}");
        assert_eq!(f.layers(), 3);
        f.host
            .lock()
            .unwrap()
            .undo(&f.project, Origin::Interface, writer)
            .unwrap();
        assert_eq!(f.layers(), 0);
    }

    #[test]
    fn a_throw_rolls_back_atomically_by_default_and_keep_partial_opts_in() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let throwing = "await pm.layers.add('solid');\nawait pm.layers.add('solid');\ntext('two added');\nthrow new Error('stop here');";
        // Default: atomic rollback to before the script started.
        let ran = session.call(script::TOOL, json!({"script": throwing}));
        assert_eq!(ran["isError"], true);
        let out = result(&ran);
        assert_eq!(out["error"], "Line 4: Error: stop here");
        assert_eq!(out["text"], "two added");
        assert_eq!(out["calls"], "apply_commands ×2");
        assert_eq!(out["changed"], false, "{out}");
        assert_eq!(out["rolledBack"], true, "{out}");
        assert!(out["note"].as_str().unwrap().contains("rolled back"), "{out}");
        assert_eq!(f.layers(), 0, "failed script rolled back atomically");
        // Opt-in keepPartial: true preserves earlier changes as one Undo step.
        let kept = session.call(
            script::TOOL,
            json!({"script": throwing, "keepPartial": true}),
        );
        assert_eq!(kept["isError"], true);
        let out = result(&kept);
        assert_eq!(out["changed"], true, "{out}");
        assert!(out["note"].as_str().unwrap().contains("keepPartial: true"), "{out}");
        assert!(out["undo"].as_str().unwrap().starts_with("One Undo step"));
        assert_eq!(f.layers(), 2);
        f.host
            .lock()
            .unwrap()
            .undo(&f.project, Origin::Interface, 7)
            .unwrap();
        assert_eq!(f.layers(), 0);
    }

    #[test]
    fn types_returns_the_overview_and_topics_from_the_live_registry() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let typed = session.call(script::TOOL, json!({"types":["overview"]}));
        let overview = result(&typed)["declarations"].as_str().unwrap().to_owned();
        for expected in [
            "pm.effects:",
            "colorWheels",
            "colorCurves",
            "applyColorLut",
            "crossfade",
            "boxed",
            "pm.media.understand",
        ] {
            assert!(overview.contains(expected), "{expected}");
        }
        let one = session.call(script::TOOL, json!({"types":["effect:colorCurves"]}));
        assert!(
            result(&one)["declarations"]
                .as_str()
                .unwrap()
                .contains("pm.effects.add(layer, \"colorCurves\"")
        );
        let unknown = session.call(script::TOOL, json!({"types":["effect:curves"]}));
        assert_eq!(unknown["isError"], true);
        assert!(
            unknown["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("colorCurves")
        );
    }

    /// The type check runs before anything: a wrong effect id, a layer id
    /// where a composition id goes, a wrong parameter type and a value
    /// outside an option list are each reported with the valid options, at
    /// their line, and the project is untouched.
    #[test]
    fn type_errors_are_reported_with_suggestions_before_anything_runs() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let before = f.revision();
        for (script, expect) in [
            (
                "const [l] = await pm.layers.list();\nawait pm.layers.add('solid');\nawait pm.effects.add(l.id, 'curves', {});",
                "Did you mean \"colorCurves\"?",
            ),
            (
                "await pm.layers.add('solid');\nconst [l] = await pm.layers.list();\nawait pm.compositions.duplicate(l.id);",
                "not assignable to parameter of type 'CompositionId'",
            ),
            (
                "await pm.layers.add('solid');\nconst [l] = await pm.layers.list();\nawait pm.effects.add(l.id, 'blur', { amount: 'lots' });",
                "'string' is not assignable to type 'number'",
            ),
            (
                "await pm.layers.add('solid');\nconst [l] = await pm.layers.list();\nawait pm.effects.add(l.id, 'blur', { dimensions: 5 });",
                "Valid values: ",
            ),
            (
                "await pm.layers.add('solid');\nawait pm.layers.add('soild');",
                "Did you mean \"solid\"?",
            ),
        ] {
            let ran = session.call(script::TOOL, json!({ "script": script }));
            assert_eq!(ran["isError"], true, "{ran}");
            let out = result(&ran);
            let error = out["error"].as_str().unwrap();
            assert!(
                error.starts_with("The script did not type-check:\nLine 3:")
                    || error.starts_with("The script did not type-check:\nLine 2:"),
                "{error}"
            );
            assert!(error.contains(expect), "{expect}: {error}");
            assert_eq!(out["calls"], "none");
            assert_eq!(f.revision(), before, "nothing ran: {script}");
        }
    }

    /// The error of a wrong guess carries what the next try needs: the called
    /// function's declaration, and the parameters of the effect it names.
    #[test]
    fn a_type_error_brings_the_declarations_it_needs() {
        let f = Fixture::new();
        let mut session = f.session("project");
        for (script, needs) in [
            (
                "await pm.text.set('x', { colour: '#ff0000' });",
                &["pm.text.set(", "color"][..],
            ),
            (
                "await pm.effects.add('x', 'blur', { strength: 5 });",
                &["pm.effects.add(", "amount"][..],
            ),
            ("await pm.timeline.rippleCut('x');", &["pm.timeline has:", "cut"][..]),
        ] {
            let out = result(&session.call(script::TOOL, json!({ "script": script })));
            assert_eq!(out["ok"], false, "{out}");
            let help = out["declarations"].as_str().unwrap_or_default();
            for word in needs {
                assert!(help.contains(word), "{script}: {word}\n{out}");
            }
            assert!(help.len() < 6_000, "{} characters: {help}", help.len());
        }
    }

    /// The calls every agent is given are real ones: they type-check as they
    /// stand, with the ids an agent has read.
    #[test]
    fn the_usual_calls_type_check() {
        let registry = script::registry(&pm_kernel::state::StateSnapshot::seeded(), None);
        let source = format!(
            "async function __main(id: string, clip: string, next: string) {{\n{}\n}}",
            pm_agents::AGENT_CALLS
        );
        let found = pm_runtime_v8::type_check_with(
            &script::declarations(&registry),
            &source,
            Duration::from_secs(60),
            None,
        )
        .unwrap();
        assert!(found.is_empty(), "{found:#?}");
        // The 3D page is half of it: reading it apart costs a whole request.
        assert!(pm_agents::AGENT_CALLS.len() < 9_200);
        for line in pm_code3d::GUIDE.lines() {
            assert!(pm_agents::AGENT_CALLS.contains(line), "calls.ts and guide.txt differ: {line}");
            assert!(crate::script::API_DTS.contains(line), "api.d.ts and guide.txt differ: {line}");
        }
    }

    /// An id is the string the outline showed; an id of another kind still
    /// doesn't pass.
    #[test]
    fn an_id_can_be_written_as_the_string_a_read_showed() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let added = result(&session.call(
            script::TOOL,
            json!({"script":"return await pm.layers.add('solid', { name: 'Plate' });"}),
        ));
        let id = added["value"].as_str().unwrap().to_owned();
        let renamed = result(&session.call(
            script::TOOL,
            json!({"script":format!("await pm.layers.set('{id}', {{ name: 'Back' }}); return (await pm.layers.get('{id}')).name;")}),
        ));
        assert_eq!(renamed["value"], "Back", "{renamed}");
        let mixed = result(&session.call(
            script::TOOL,
            json!({"script":"const c = (await pm.project.state()).composition.id; await pm.layers.set(c, { name: 'No' });"}),
        ));
        assert_eq!(mixed["ok"], false, "a composition is no layer: {mixed}");
    }

    /// The first read: a line per layer, small enough to come every time.
    #[test]
    fn the_outline_is_a_short_read_of_the_whole_composition() {
        let f = Fixture::new();
        let mut session = f.session("project");
        session.call(
            script::TOOL,
            json!({"script":"for (let i = 0; i < 20; i++) await pm.layers.add('solid', { name: `Plate ${i}`, start: i / 10, duration: 2 });\nconst t = await pm.text.add('Hello', { name: 'Title' });\nawait pm.effects.add(t, 'blur', { amount: 12 });"}),
        );
        let out = result(&session.call(
            script::TOOL,
            json!({"script":"return await pm.project.outline();"}),
        ));
        let text = out["value"].to_string();
        for word in ["Plate 0", "Plate 19", "Title", "Hello", "blur"] {
            assert!(text.contains(word), "{word}: {text}");
        }
        assert!(text.len() < 21 * 160 + 600, "{} characters: {text}", text.len());
    }

    /// A client Powermove didn't launch edits without opening a session: each
    /// script is kept as its own Undo step, and leaving takes nothing back.
    #[test]
    fn an_outside_client_edits_without_a_session_and_keeps_its_work() {
        let f = Fixture::new();
        let mut session = McpSession::new(f.host.clone());
        session.set_client("synthetic-client", "1.0");
        for name in ["One", "Two"] {
            let ran = session.call(
                script::TOOL,
                json!({"script":format!("await pm.layers.add('solid', {{ name: '{name}' }});"),"label":name}),
            );
            assert_eq!(ran["isError"], false, "{ran}");
        }
        session.close().unwrap();
        assert_eq!(f.layers(), 2, "the edits stay");
        let mut host = f.host.lock().unwrap();
        for left in [1, 0] {
            host.undo(&f.project, pm_kernel::Origin::Mcp, 0).unwrap();
            let layers = host.view(&f.project).unwrap().snapshot.layers(None).len();
            assert_eq!(layers, left, "one Undo step per script");
        }
    }

    /// A client that opens a session itself keeps the old contract: what it
    /// didn't finish is taken back when it leaves.
    #[test]
    fn a_session_a_client_opened_still_rolls_back_when_it_leaves() {
        let f = Fixture::new();
        let mut session = McpSession::new(f.host.clone());
        session.set_client("synthetic-client", "1.0");
        let started = session.call("start_session", json!({"prompt":"Synthetic"}));
        assert_eq!(started["isError"], false, "{started}");
        session.call(script::TOOL, json!({"script":"await pm.layers.add('solid');"}));
        assert_eq!(f.layers(), 1);
        session.close().unwrap();
        assert_eq!(f.layers(), 0);
    }

    /// `frames`: the edit's own result, with the frames asked for after it.
    #[test]
    fn a_script_hands_back_the_frames_it_was_asked_to_finish_with() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"await pm.layers.add('solid', { name: 'Plate', duration: 2 });","frames":[0, 1]}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let out = result(&ran);
        assert_eq!(out["changed"], true);
        let images = ran["content"].as_array().unwrap().iter().filter(|c| c["type"] == "image").count();
        // A machine without a GPU says so, and the edit stands.
        assert!(images == 2 || out["framesError"].is_string(), "{images}: {out}");
        assert_eq!(f.layers(), 1);
        let bad = session.call(script::TOOL, json!({"script":"return 1;","frames":[-1]}));
        assert_eq!(bad["isError"], true, "{bad}");
    }

    /// Another writer's edit in the middle splits the script's changes: the
    /// result says so instead of claiming one step.
    #[test]
    fn an_edit_in_the_middle_is_reported_as_a_split() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let host = f.host.clone();
        let mut calls = 0;
        let out = session
            .run_script(
                &json!({"script":"await pm.layers.add('solid');\nawait pm.project.state();\nawait pm.layers.add('solid');","label":"Two"}),
                None,
                |session, name, args| {
                    let result = session.script_call(name, args);
                    calls += 1;
                    if calls == 1 {
                        let mut person = McpSession::new(host.clone());
                        person.call("start_session", json!({"prompt":"Other","access":"project","context":"project"}));
                        person.call("apply_commands", json!({"commands":[{"type":"add_layer","layerType":"solid","name":"Theirs"}]}));
                        person.finish(true).unwrap();
                    }
                    result
                },
            )
            .unwrap();
        let undo = out["undo"].as_str().unwrap();
        assert_eq!(out["ok"], true, "{out}");
        assert!(undo.contains("more than one Undo step"), "{undo}");
        assert!(!undo.starts_with("One Undo step"), "{undo}");
    }

    struct SlowSpeech(Mutex<Vec<Value>>);
    impl crate::services::Speech for SlowSpeech {
        fn transcribe(&self, _: &crate::services::FrozenProject, args: &Value) -> Result<Value> {
            self.0.lock().unwrap().push(args.clone());
            Ok(json!({"status":"transcribing","progress":0.5}))
        }
        fn captions(&self, _: &crate::services::FrozenProject, _: &Value, _: u32) -> Result<Value> {
            std::thread::sleep(Duration::from_millis(1500));
            Ok(
                json!({"status":"done","cues":1,"command":{"type":"add_captions","id":"cap","from":0,
                "duration":1,"cues":[{"start":0,"end":1,"text":"Hi"}]}}),
            )
        }
    }

    /// A script's speech calls wait a few seconds at most, and captions that
    /// arrive after the script's time are not added.
    #[test]
    fn speech_calls_in_a_script_wait_briefly_and_never_write_late() {
        let f = Fixture::new();
        let speech = Arc::new(SlowSpeech(Mutex::default()));
        f.host.lock().unwrap().speech = Some(speech.clone());
        let mut session = f.session("project");
        session.call("transcribe_media", json!({"assetId":"a"}));
        session.call(
            script::TOOL,
            json!({"script":"return (await pm.media.transcribe({ asset: 'a' as MediaId })).text","timeoutSeconds":2}),
        );
        let seen = speech.0.lock().unwrap().clone();
        assert!(seen.len() >= 2, "{seen:?}");
        assert!(
            seen[0].get("_waitMs").is_none(),
            "a direct call waits its usual time"
        );
        for call in &seen[1..] {
            assert!(
                call["_waitMs"].as_u64().is_some_and(|ms| ms <= 5000),
                "{call}"
            );
        }
        let late = session.call(
            script::TOOL,
            json!({"script":"await pm.captions.generate(['x' as LayerId])","timeoutSeconds":1}),
        );
        assert_eq!(late["isError"], true);
        assert_eq!(
            f.layers(),
            0,
            "captions landed after the script's time: {late}"
        );
    }

    /// pm.compositions.with points a scoped handle at another composition
    /// without opening it and is safe under Promise.all.
    #[test]
    fn a_script_works_inside_another_composition_with_scoped_handle() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"const v = await pm.compositions.add({ name: 'Vertical', width: 1080, height: 1920 });\nconst s = await pm.compositions.add({ name: 'Square', width: 1080, height: 1080 });\nconst [vert, sq] = await Promise.all([\n  pm.compositions.with(v, async (p) => {\n    await p.layers.add('solid', { name: 'In vertical' });\n    return { inside: (await p.layers.list()).map((l) => l.name), size: (await p.project.state()).composition.height };\n  }),\n  pm.compositions.with(s, async (p) => {\n    await p.layers.add('solid', { name: 'In square' });\n    return { inside: (await p.layers.list()).map((l) => l.name), size: (await p.project.state()).composition.height };\n  }),\n]);\nreturn { vert, sq, open: (await pm.layers.list()).length, all: (await pm.compositions.list()).length };"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let out = result(&ran);
        assert_eq!(out["value"]["vert"]["inside"], json!(["In vertical"]), "{out}");
        assert_eq!(out["value"]["vert"]["size"], 1920, "{out}");
        assert_eq!(out["value"]["sq"]["inside"], json!(["In square"]), "{out}");
        assert_eq!(out["value"]["sq"]["size"], 1080, "{out}");
        assert_eq!(out["value"]["open"], 0, "{out}");
        assert_eq!(out["value"]["all"], 3, "{out}");
    }

    /// Keyframe times are composition seconds, on a layer that starts late.
    #[test]
    fn keyframes_are_set_at_composition_times() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"const bar = await pm.layers.add('solid', { start: 4, duration: 5 });\nawait pm.keyframes.set(bar, 'opacity', [{ time: 4, value: 0 }, { time: 5, value: 100 }]);\nconst opacity = (await pm.layers.get(bar)).properties.find((p) => p.path === 'opacity')!;\nreturn opacity.keyframes.map((k) => k.time);"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        assert_eq!(result(&ran)["value"], json!([4, 5]));
    }

    /// Frames a script looks at become handles; pm.show hands them back as
    /// images with the result, and nothing else carries pixels.
    #[test]
    fn shown_frames_come_back_as_images() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call_script_with(
            &json!({"script":"const frames = await pm.look.frames([0.5, 1]);\npm.show(frames[1]);\nreturn frames.map((f) => f.label);"}),
            |session, name, args| {
                if name == "render_frames" {
                    return Ok(json!([
                        {"type":"text","text":"{\"times\":[0.5,1],\"width\":320,\"rendered\":2}"},
                        {"type":"image","data":"QQ==","mimeType":"image/png"},
                        {"type":"image","data":"Qg==","mimeType":"image/jpeg"}
                    ]));
                }
                session.script_call(name, args)
            },
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let parts = ran["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2, "{ran}");
        assert_eq!(
            parts[1],
            json!({"type":"image","data":"Qg==","mimeType":"image/jpeg"})
        );
        let out = result(&ran);
        assert_eq!(out["value"], json!(["frame at 0.5 s", "frame at 1 s"]));
        assert!(
            !parts[0]["text"].as_str().unwrap().contains("Qg=="),
            "no pixels in the text"
        );
    }

    struct TimedSpeech(Duration);
    impl crate::services::Speech for TimedSpeech {
        fn transcribe(&self, _: &crate::services::FrozenProject, args: &Value) -> Result<Value> {
            std::thread::sleep(self.0);
            Ok(
                json!({"status":"done","language":"en","segments":[{"start":0,"end":1,
                "text":args["assetId"],"words":[[args["assetId"],0,1]]}]}),
            )
        }
        fn captions(&self, _: &crate::services::FrozenProject, _: &Value, _: u32) -> Result<Value> {
            Ok(json!({"status":"done"}))
        }
    }

    /// `Promise.all` over three transcriptions runs them together (faster
    /// than one after another) with typed results, and Stop ends a script
    /// waiting on them without anything landing.
    #[test]
    fn parallel_transcriptions_are_faster_than_sequential_and_stop_cleanly() {
        let f = Fixture::new();
        f.host.lock().unwrap().speech = Some(Arc::new(TimedSpeech(Duration::from_millis(800))));
        let mut session = f.session("project");
        // The checker's first load is not part of either timing.
        session.call(script::TOOL, json!({"script":"return 1"}));
        let time = |session: &mut McpSession, script: &str| {
            let started = Instant::now();
            let ran = session.call(script::TOOL, json!({ "script": script }));
            assert_eq!(ran["isError"], false, "{ran}");
            (started.elapsed(), result(&ran))
        };
        let (together, out) = time(
            &mut session,
            "const ids = ['a', 'b', 'c'] as MediaId[];\nconst all = await Promise.all(ids.map((asset) => pm.media.transcribe({ asset })));\nreturn all.map((t) => t.words[0].text).join('');",
        );
        assert_eq!(out["value"], "abc");
        assert_eq!(out["calls"], "transcribe_media ×3");
        let (apart, out) = time(
            &mut session,
            "let s = '';\nfor (const asset of ['a', 'b', 'c'] as MediaId[]) s += (await pm.media.transcribe({ asset })).words[0].text;\nreturn s;",
        );
        assert_eq!(out["value"], "abc");
        // At least two run at once (the pool is 2–4 by machine load), so
        // together saves at least one whole transcription.
        assert!(
            together + Duration::from_millis(600) < apart,
            "together {together:?}, apart {apart:?}"
        );
        // Stop (the run's halt) while three are pending.
        let halt = Arc::new(std::sync::atomic::AtomicBool::new(false));
        f.host.lock().unwrap().speech = Some(Arc::new(TimedSpeech(Duration::from_secs(4))));
        let mut script = match session
            .plan_script(
                &json!({"script":"await Promise.all((['a', 'b', 'c'] as MediaId[]).map((asset) => pm.media.transcribe({ asset })));\nawait pm.layers.add('solid');"}),
                Some(halt.clone()),
                &|_| true,
            )
            .unwrap()
        {
            Plan::Run(script) => script,
            Plan::Answer(value) => panic!("{value}"),
        };
        let flip = {
            let halt = halt.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                halt.store(true, std::sync::atomic::Ordering::Release);
            })
        };
        let started = Instant::now();
        let cell = std::cell::RefCell::new(&mut session);
        let run = script.run(
            &mut |name, args| {
                cell.borrow_mut()
                    .script_call(name, args)
                    .map_err(|e| e.message)
            },
            &mut |name, args| {
                cell.borrow_mut()
                    .script_start(name, args)
                    .map_err(|e| e.message)
            },
        );
        flip.join().unwrap();
        assert_eq!(run.failure, Some(ScriptFailure::Stopped));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(f.layers(), 0, "nothing after the pending reads ran");
    }

    #[test]
    fn media_results_reach_scripts_as_their_data() {
        let frames = Arc::new(Mutex::new(FrameStore::default()));
        let parts = json!([{"type":"text","text":"{\"silences\":[[1,2]]}"},{"type":"image","data":"x","mimeType":"image/png"}]);
        let value = script_value_with_frames(parts, &frames);
        assert_eq!(
            value,
            json!({"silences":[[1,2]],"__images":[{"id":"frame-1","mimeType":"image/png"}]})
        );
        // Raw image bytes stay host-side, never in the script's value.
        assert!(!value.to_string().contains("\"data\":\"x\""));
        assert_eq!(
            frames.lock().unwrap().get("frame-1"),
            Some(json!({"type":"image","data":"x","mimeType":"image/png"}))
        );
        assert_eq!(script_value_with_frames(json!([1, 2]), &frames), json!([1, 2]));
        assert_eq!(
            script_value_with_frames(json!({"layers":[]}), &frames),
            json!({"layers":[]})
        );
    }

    fn ran(session: &mut McpSession, args: Value) -> Value {
        result(&session.call(script::TOOL, args))
    }

    /// `fix` sends only the change: the script that failed is mended and runs
    /// whole, after a type error and after one while it ran.
    #[test]
    fn fix_mends_the_last_script_that_failed() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let typed = ran(&mut session, json!({"script":
            "const a = await pm.layers.add('solid', { name: 'One' });\nawait pm.effects.add(a, 'blur', { strength: 5 });"}));
        assert_eq!(typed["ok"], false, "{typed}");
        let missed = session.call(script::TOOL, json!({"fix":[{"find":"nowhere","replace":""}]}));
        assert!(missed.to_string().contains("Nothing ran"), "{missed}");
        let mended = ran(&mut session, json!({"fix":[{"find":"strength","replace":"amount"}]}));
        assert_eq!(mended["ok"], true, "{mended}");
        assert_eq!(f.layers(), 1);
        // It worked: there is nothing left to mend.
        let again = session.call(script::TOOL, json!({"fix":[{"find":"amount","replace":"amount"}]}));
        assert_eq!(again["isError"], true, "{again}");
        let threw = ran(&mut session, json!({"script":"await pm.layers.add('solid');\nthrow new Error('stop');"}));
        assert_eq!(threw["ok"], false, "{threw}");
        assert_eq!(f.layers(), 1, "rolled back whole");
        let mended = ran(&mut session, json!({"fix":[{"find":"throw new Error('stop');","replace":""}]}));
        assert_eq!(mended["ok"], true, "{mended}");
        assert_eq!(f.layers(), 2);
    }

    /// A value typed as a plain `string` runs: the call checks it. A wrong
    /// name or literal still stops the script before anything runs.
    #[test]
    fn a_loosely_typed_value_runs_and_a_wrong_one_does_not() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let loose = ran(&mut session, json!({"script":
            "const kinds = ['solid', 'solid'];\nfor (const kind of kinds) await pm.layers.add(kind, { name: kind });"}));
        assert_eq!(loose["ok"], true, "{loose}");
        assert_eq!(f.layers(), 2);
        let wrong = ran(&mut session, json!({"script":"await pm.layers.add('solidd');"}));
        assert!(wrong["error"].as_str().unwrap().contains("did not type-check"), "{wrong}");
        // One the call refuses says both what it refused and the type.
        let refused = ran(&mut session, json!({"script":
            "const kinds = ['nothing'];\nfor (const kind of kinds) await pm.layers.add(kind);"}));
        assert_eq!(refused["ok"], false, "{refused}");
        assert!(refused["typeErrors"].as_str().unwrap().contains("did not type-check"), "{refused}");
        assert_eq!(f.layers(), 2);
    }

    #[test]
    fn a_script_can_ask_for_declarations_beside_its_work() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let both = ran(&mut session, json!({"script":"await pm.layers.add('solid');","types":["pm.audio"]}));
        assert_eq!(both["ok"], true, "{both}");
        assert!(both["declarations"].as_str().unwrap().contains("duck"), "{both}");
        let only = ran(&mut session, json!({"script":"","types":["pm.audio"]}));
        assert!(only["declarations"].as_str().unwrap().contains("duck"), "{only}");
        assert_eq!(f.layers(), 1);
    }

    /// What a script writes the way anyone would is what it gets: a null
    /// carries from its own point, a shape's colour is its fill.
    #[test]
    fn a_null_carries_from_its_point_and_a_shapes_color_is_its_fill() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let out = ran(&mut session, json!({"script":
            "const rig = await pm.layers.add('null', { name: 'Rig', x: 400, y: 300 });\n\
             const box = await pm.layers.add('shape', { name: 'Box', color: '#ff0000' });\n\
             const read = await pm.layers.get(rig);\n\
             const anchor = read.properties.filter((p) => p.path.startsWith('anchor.')).map((p) => p.value);\n\
             return { anchor, box: JSON.stringify((await pm.layers.get(box)).content) };"}));
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(out["value"]["anchor"], json!([0, 0, 0]), "{out}");
        assert!(out["value"]["box"].as_str().unwrap().to_lowercase().contains("#ff0000"), "{out}");
    }

    const ART: &str = r##"const art = await pm.shapes.svg('<svg viewBox="0 0 200 100"><defs><linearGradient id="g"><stop stop-color="#f00"/><stop offset="1" stop-color="#00f"/></linearGradient></defs>'
        + '<g id="mark" transform="translate(10 0) rotate(30)"><path id="flame" d="M20 20h40v20h-40z" fill="url(#g)" stroke="#fff" stroke-width="2"/><circle cx="50" cy="50" r="8" fill="none" stroke="#0f0" stroke-width="3"/></g>'
        + '<rect width="10" height="10" x="150" y="40"/><text>no</text></svg>', { name: "Logo 2.0", at: 1, duration: 3, scale: 400 });
"##;

    /// Markup becomes one group of live shapes named by their SVG ids, each
    /// about its own middle, in the composition the handle works in.
    #[test]
    fn svg_markup_becomes_named_editable_shapes_in_one_undo_step() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let out = ran(&mut session, json!({"script": format!("{ART}
            const flame = await pm.layers.get(art.layers.flame), group = await pm.layers.get(art.group);
            const at = (l: LayerDetail, p: string) => l.properties.find((x) => x.path === p)?.value;
            return {{ keys: Object.keys(art.layers).sort(), notes: art.notes, name: group.name, start: flame.start, end: flame.end, parent: flame.group === art.layers.mark,
              place: ['position.x', 'position.y', 'anchor.x', 'anchor.y', 'scale.x'].map((p) => at(group, p) ?? null),
              anchor: [at(flame, 'anchor.x') ?? null, at(flame, 'anchor.y') ?? null], stroke: at(flame, 'g.path.strokeWidth') ?? null }};")}));
        assert_eq!(out["ok"], true, "{out}");
        let v = &out["value"];
        assert_eq!(v["keys"], json!(["circle1", "flame", "mark", "rect1"]), "{out}");
        assert!(v["notes"][0].as_str().unwrap().contains("Text"), "{out}");
        assert_eq!((&v["name"], &v["start"], &v["end"], &v["parent"]), (&json!("Logo 2.0"), &json!(1), &json!(4), &json!(true)), "{out}");
        assert_eq!(v["place"], json!([960, 540, 100, 50, 400]), "{out}");
        assert_eq!((&v["anchor"], &v["stroke"]), (&json!([40, 30]), &json!(2)), "{out}");
        assert_eq!(f.layers(), 5);
        f.host.lock().unwrap().undo(&f.project, Origin::Interface, 7).unwrap();
        assert_eq!(f.layers(), 0);
        // A failed script takes it back; a bare path needs no markup.
        let mut session = f.session("project");
        let failed = ran(&mut session, json!({"script": format!("{ART}\nthrow new Error('no');")}));
        assert_eq!((&failed["rolledBack"], f.layers()), (&json!(true), 0), "{failed}");
        let there = ran(&mut session, json!({"script":
            "const c = await pm.compositions.add({ name: 'Mark', width: 400, height: 400 });\n\
             return await pm.compositions.with(c, async (pm) => { const a = await pm.shapes.svg('M10 10h20v20z'); return [Object.keys(a.layers), (await pm.layers.list()).length, (await pm.layers.get(a.group)).properties.filter((p) => /^(position|anchor)\\.[xy]$/.test(p.path)).map((p) => p.value)]; });"}));
        assert_eq!(there["value"], json!([["path1"], 2, [20, 20, 200, 200]]), "{there}");
        assert_eq!(f.layers(), 0);
    }

    #[test]
    fn strokes_draw_on_shapes_morph_and_take_animators() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let out = ran(&mut session, json!({"script": format!("{ART}
            const drawn = await pm.shapes.draw(art.group, {{ stagger: 0.5, ease: 'cubicOut' }});
            const box = await pm.layers.add('shape', {{ start: 2, content: {{ shape: 'star', stroke: 4 }} }});
            await pm.shapes.draw(box, {{ at: 3, reverse: true }});
            await pm.shapes.morph(art.layers.flame, 'M20 20L60 30L20 40Z', {{ at: 2, duration: 0.5, ease: 'backOut' }});
            await pm.shapes.morph(box, art.layers.flame, {{ at: 4 }});
            const wiggle = await pm.shapes.animate(box, 'wiggle', {{ size: [{{ time: 2, value: 0 }}, {{ time: 3, value: 8 }}], seed: 3 }});
            await pm.keyframes.set(box, `${{wiggle}}.speed`, [{{ time: 2, value: 1 }}, {{ time: 3, value: 5 }}]);
            await pm.keyframes.set(art.layers.flame, 'g.path.stroke', [{{ time: 1, value: '#ffffff' }}, {{ time: 2, value: '#ff0000' }}]);
            await pm.shapes.animate(art.layers.flame, 'repeater', {{ copies: 6, rotation: 60 }});
            const flame = await pm.layers.get(art.layers.flame), star = await pm.layers.get(box);
            const keys = (l: LayerDetail, end: string) => l.properties.filter((p) => p.path.endsWith(end)).map((p) => p.keyframes.map((k) => [k.time, end === '.path' ? 0 : k.value]));
            return {{ drawn: drawn.map((id) => Object.entries(art.layers).find(([, l]) => l === id)?.[0] ?? null), ends: [keys(flame, '.end'), keys(star, '.end')],
              fill: keys(flame, '.fillOpacity'), paths: [keys(flame, '.path'), keys(star, '.path')], size: keys(star, '.size'), speed: keys(star, '.speed'),
              about: flame.properties.filter((p) => /\\.(center[XY]|x)$/.test(p.path) && p.path.startsWith('sa.')).map((p) => p.value) }};")}));
        assert_eq!(out["ok"], true, "{out}");
        let v = &out["value"];
        assert_eq!(v["drawn"], json!(["flame", "circle1"]), "{out}");
        assert_eq!(v["ends"], json!([[[[1, 0], [2, 100]]], [[[3, 100], [4, 0]]]]), "{out}");
        assert_eq!(v["fill"], json!([[[2, 0], [2.3, 100]]]), "{out}");
        assert_eq!(v["paths"], json!([[[[2, 0], [2.5, 0]]], [[[4, 0], [5, 0]]]]), "{out}");
        assert_eq!((&v["size"], &v["speed"]), (&json!([[[2, 0], [3, 8]]]), &json!([[[2, 1], [3, 5]]])), "{out}");
        assert_eq!(v["about"], json!([40, 30, 0]), "{out}");
        f.host.lock().unwrap().undo(&f.project, Origin::Interface, 7).unwrap();
        assert_eq!(f.layers(), 0);
    }

    /// The guesses agents make at drawing a path each say what to write.
    #[test]
    fn a_guessed_path_is_answered_with_the_call_to_write() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let mut said = |script: &str| ran(&mut session, json!({"script": script}))["error"].as_str().unwrap_or("ran").to_owned();
        for content in ["{ shape: 'path', path: 'M0 0L9 9' }", "{ d: 'M0 0L9 9' }", "{ points: [[0, 0], [9, 9]] }", "{ path: 'M0 0L9 9' }", "{ shape: 'heart' }"] {
            let error = said(&format!("await pm.layers.add('shape', {{ content: {content} as any }});"));
            assert!(error.contains("pm.shapes.svg("), "{content}: {error}");
        }
        for (patch, names) in [
            ("action: 'convertShape'", "pathId: a new id"),
            ("action: 'editPoints', pathId: 'path', patch: {}", "pm.shapes.svg("),
            ("action: 'addAnimator', patch: { type: 'trim' }", "pm.shapes.draw(layer)"),
        ] {
            let error = said(&format!("const id = await pm.layers.add('shape');\nawait pm.edit([{{ type: 'edit_vector', target: id, {patch} }}]);"));
            assert!(error.contains(names), "{patch}: {error}");
        }
        assert!(said("await pm.shapes.svg('hello');").contains("<svg viewBox"), "");
        assert!(said("await pm.shapes.svg('<svg viewBox=\"0 0 9 9\"><text>hi</text></svg>');").contains("draws no shapes"), "");
        let plain = said("await pm.shapes.draw(await pm.layers.add('shape'));");
        assert!(plain.contains("strokeColor"), "{plain}");
    }

    /// `extrude` gives a title depth, its finish, and lights to show it with
    /// once: a second title uses the ones there.
    #[test]
    fn extruding_a_title_lights_it_once() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let out = ran(&mut session, json!({"script":
            "const a = await pm.text.add('GOLD', { name: 'Gold' });\n\
             const b = await pm.text.add('SILVER', { name: 'Silver' });\n\
             const one = await pm.scene3d.extrude(a, { finish: 'gold' });\n\
             const two = await pm.scene3d.extrude(b, { finish: 'silver' });\n\
             return [one.lights.length, two.lights.length];"}));
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(out["value"], json!([3, 0]), "{out}");
        let bad = ran(&mut session, json!({"script":
            "const c = await pm.text.add('X');\nawait pm.scene3d.extrude(c, { finish: 'wood' as never });"}));
        assert!(bad["error"].as_str().unwrap().contains("roseGold"), "{bad}");
    }

    /// Timing of a real script (`PM_REPLAY_SCRIPT`), as an outside client and
    /// as an agent run of the app.
    #[test]
    #[ignore = "timing"]
    fn replay_script_timing() {
        let script = std::fs::read_to_string(std::env::var("PM_REPLAY_SCRIPT").unwrap()).unwrap();
        for in_app in [false, true] {
            let f = Fixture::new();
            let mut session = if in_app {
                f.host.lock().unwrap().agent_grants =
                    Some(Arc::new(|_| Some(("synthetic-run".into(), "project".into()))));
                let mut session = McpSession::new(f.host.clone());
                session.set_agent_run("synthetic-grant");
                session
            } else {
                f.session("project")
            };
            for _ in 0..2 {
                let at = std::time::Instant::now();
                let out = ran(&mut session, json!({ "script": script }));
                let took = at.elapsed().as_millis();
                let mut trace = out["trace"].as_array().cloned().unwrap_or_default();
                trace.sort_by_key(|t| -(t["durationMs"].as_i64().unwrap_or(0)));
                println!("in app {in_app}: {took} ms ok={} check={} {}", out["ok"], out["typeCheckMs"], out["error"]);
                for t in trace.iter().take(6) {
                    println!("   {t}");
                }
                ran(&mut session, json!({"script":"for (const l of await pm.layers.list()) await pm.layers.remove([l.id]);"}));
            }
        }
    }

    #[test]
    fn the_call_summary_counts_and_flags_failures() {
        let calls =
            [("a", true), ("b", true), ("b", true), ("b", false)].map(|(n, ok)| (n.to_owned(), ok));
        assert_eq!(summary(&calls), "a, b ×3 (1 failed)");
        assert_eq!(summary(&[]), "none");
    }

    /// Item 9: session active check runs BEFORE starting the type-check worker.
    #[test]
    fn session_check_runs_before_type_checker() {
        let f = Fixture::new();
        let mut session = McpSession::new(f.host.clone());
        // Pass intentionally invalid TypeScript; without an active session we
        // must get the session error, never a type-check diagnostic.
        let ran = session.call(script::TOOL, json!({"script":"const x: number = 'bad';"}));
        assert_eq!(ran["isError"], true, "{ran}");
        let msg = ran["content"][0]["text"].as_str().unwrap();
        assert!(
            msg.contains("Call start_session before using Powermove tools."),
            "{msg}"
        );
        assert!(!msg.contains("did not type-check"), "{msg}");
    }

    /// Item 9: pm.commands.run allowlist forbids undo/redo and unlisted commands.
    #[test]
    fn script_commands_allowlist_blocks_history_commands() {
        let f = Fixture::new();
        let mut session = f.session("project");
        // Type-check rejects "undo" before running.
        let typed = session.call(
            script::TOOL,
            json!({"script":"await pm.commands.run('undo');"}),
        );
        assert_eq!(typed["isError"], true, "{typed}");
        assert!(
            result(&typed)["error"]
                .as_str()
                .unwrap()
                .contains("did not type-check"),
            "{typed}"
        );
        // Runtime allowlist also blocks casts that bypass TS.
        let runtime = session.call(
            script::TOOL,
            json!({"script":"await pm.commands.run('undo' as never);"}),
        );
        assert_eq!(runtime["isError"], true, "{runtime}");
        let out = result(&runtime);
        let err = out["error"].as_str().unwrap();
        assert!(err.contains("not allowed inside a script"), "{out}");
        assert!(err.contains("History commands"), "{out}");
    }

    /// Item 9: KEPT_READS is a byte-bounded LRU cache.
    #[test]
    fn read_cache_evicts_least_recently_used_by_bytes() {
        let mut cache = ReadCache::new(100, 10);
        cache.insert("k1", &json!("aaaaaaaaaaaaaaaaaaaa")); // ~24 bytes
        cache.insert("k2", &json!("bbbbbbbbbbbbbbbbbbbb")); // ~24 bytes
        cache.insert("k3", &json!("cccccccccccccccccccc")); // ~24 bytes
        // Touch k1 so k2 is now least recently used.
        assert!(cache.get("k1").is_some());
        cache.insert("k4", &json!("dddddddddddddddddddddddddddddddddddd")); // ~40 bytes -> forces eviction
        assert!(cache.get("k1").is_some(), "recently read entry kept");
        assert!(cache.get("k2").is_none(), "LRU entry evicted");
        assert!(cache.total_bytes <= 100, "bytes: {}", cache.total_bytes);
    }

    /// Item 7: structured trace labels + failing-call index/op/argsShape without media bytes.
    #[test]
    fn errors_name_failing_call_and_trace_carries_labels_without_media_bytes() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"await pm.layers.add('solid', { name: 'One' });\nawait pm.timeline.remove('missing' as LayerId);"}),
        );
        assert_eq!(ran["isError"], true, "{ran}");
        let out = result(&ran);
        assert_eq!(out["changed"], false, "atomic rollback on call failure: {out}");
        assert_eq!(out["rolledBack"], true, "{out}");
        assert_eq!(f.layers(), 0);
        let err = out["error"].as_str().unwrap();
        assert!(err.contains("Call #2 (edit_video.remove"), "{err}");
        assert!(err.contains("\"layerId\":\"missing\""), "{err}");
        assert_eq!(out["failedCall"]["index"], 2, "{out}");
        assert_eq!(out["failedCall"]["op"], "edit_video.remove", "{out}");
        assert_eq!(out["failedCall"]["argsShape"]["layerId"], "missing", "{out}");
        let trace = out["trace"].as_array().unwrap();
        assert_eq!(trace.len(), 2, "{out}");
        assert_eq!(trace[0]["label"], "Add solid layer");
        assert!(trace[0].get("ok").is_none(), "only a failure says so: {out}");
        assert_eq!(trace[1]["label"], "Remove clip");
        assert_eq!(trace[1]["ok"], false);
        // Media bytes are redacted from argument shapes.
        let shaped = pm_runtime_v8::summarize_args(&json!({"data":"iVBORw0KGgoAAA","id":"x"}));
        assert_eq!(shaped["id"], "x");
        assert!(!shaped.to_string().contains("iVBORw0KGgoAAA"), "{shaped}");
    }

    /// Item 7: pm.state persists across scripts, sessions and connections of
    /// one project, enforces size bounds, rolls back on script failure, and
    /// clear() empties it.
    #[test]
    fn pm_state_persists_across_sessions_bounds_size_and_clears_on_request() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let s1 = session.call(
            script::TOOL,
            json!({"script":"pm.state.set('note', { count: 3 });\nreturn pm.state.keys();"}),
        );
        assert_eq!(s1["isError"], false, "{s1}");
        assert_eq!(result(&s1)["value"], json!(["note"]));
        // Persists to the next script in the same session.
        let s2 = session.call(
            script::TOOL,
            json!({"script":"return pm.state.get<{ count: number }>('note')?.count;"}),
        );
        assert_eq!(s2["isError"], false, "{s2}");
        assert_eq!(result(&s2)["value"], 3);
        // The way it is naturally written: a member of pm.state.
        let member = session.call(
            script::TOOL,
            json!({"script":"pm.state.ids = ['a', 'b'];\nconst had = 'ids' in pm.state;\nconst ids = pm.state.ids;\ndelete pm.state.ids;\nreturn { had, ids, count: pm.state.note.count, gone: pm.state.ids ?? null, keys: pm.state.keys() };"}),
        );
        assert_eq!(member["isError"], false, "{member}");
        assert_eq!(
            result(&member)["value"],
            json!({ "had": true, "ids": ["a", "b"], "count": 3, "gone": null, "keys": ["note"] })
        );
        // w242: a big value is kept by reference, and nothing a set cannot
        // keep fails the script or takes back its edits.
        let big = session.call(
            script::TOOL,
            json!({"script":"await pm.layers.add('solid');\nconst r = pm.state.set('huge', 'x'.repeat(70000));\nconst out = [];\nfor (let i = 0; i < 10; i++) out.push(pm.state.set('k' + i, 'y'.repeat(7000)).ok);\nreturn { r, out };"}),
        );
        assert_eq!(big["isError"], false, "{big}");
        let v = &result(&big)["value"];
        assert_eq!(v["r"]["byReference"], true, "{big}");
        assert_eq!(v["out"][0], true, "{big}");
        assert_eq!(v["out"][9], false, "{big}");
        assert_eq!(result(&big)["changed"], true, "the edit stays: {big}");
        assert!(result(&big)["text"].as_str().unwrap_or_default().contains("pm.state keeps 64 KB"), "{big}");
        let back = session.call(
            script::TOOL,
            json!({"script":"const n = pm.state.get<string>('huge')?.length;\nfor (let i = 0; i < 10; i++) pm.state.remove('k' + i);\npm.state.remove('huge');\nreturn n;"}),
        );
        assert_eq!(result(&back)["value"], 70000, "{back}");
        // pm.show past what it can hand back is a warning, not a failure.
        let shown = session.call(
            script::TOOL,
            json!({"script":"return pm.show({} as any);"}),
        );
        assert_eq!(shown["isError"], false, "{shown}");
        assert_eq!(result(&shown)["value"]["dropped"], 1, "{shown}");
        // State change in a failing script rolls back with the script.
        let fail_state = session.call(
            script::TOOL,
            json!({"script":"pm.state.set('temp', 99);\nthrow new Error('boom');"}),
        );
        assert_eq!(fail_state["isError"], true, "{fail_state}");
        let check_temp = session.call(
            script::TOOL,
            json!({"script":"return pm.state.get('temp') ?? null;"}),
        );
        assert_eq!(result(&check_temp)["value"], Value::Null);
        // The next session of this project keeps it (w221: each agent turn
        // is a new session, and often a new connection).
        session.finish(true).unwrap();
        let started = session.call(
            "start_session",
            json!({"prompt":"Next","access":"project","context":"project"}),
        );
        assert_eq!(started["isError"], false, "{started}");
        let after_end = session.call(
            script::TOOL,
            json!({"script":"return pm.state.keys();"}),
        );
        assert_eq!(result(&after_end)["value"], json!(["note"]));
        drop(session);
        let mut next = f.session("project");
        let reconnected = next.call(
            script::TOOL,
            json!({"script":"const n = pm.state.get<{ count: number }>('note')?.count; pm.state.clear(); return n;"}),
        );
        assert_eq!(result(&reconnected)["value"], 3, "{reconnected}");
        next.finish(true).unwrap();
        let mut cleared = f.session("project");
        let keys = cleared.call(script::TOOL, json!({"script":"return pm.state.keys();"}));
        assert_eq!(result(&keys)["value"], json!([]));
    }

    /// w242: every returned value is kept by id, so a later script reads
    /// any of the last ones (two-step slicing), not only the last.
    #[test]
    fn pm_result_get_reads_earlier_results_by_id() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let a = session.call(script::TOOL, json!({"script":"return { first: [1, 2, 3] };"}));
        let id = result(&a)["resultId"].as_u64().expect("a resultId");
        session.call(script::TOOL, json!({"script":"return 'second';"}));
        let got = session.call(
            script::TOOL,
            json!({"script":format!("return [pm.result.get({id}), pm.result.get(-1), pm.result.ids().length];")}),
        );
        assert_eq!(result(&got)["value"][0], json!({"first": [1, 2, 3]}), "{got}");
        assert_eq!(result(&got)["value"][1], "second", "{got}");
        assert_eq!(result(&got)["value"][2], 2, "{got}");
    }

    /// pm.state carries across connections exactly as an external client's
    /// turns run them: open the project, start, run, save, finish (w224: a
    /// value set by one turn read as undefined in the next).
    #[test]
    fn pm_state_carries_across_turns_that_open_save_and_finish() {
        let f = Fixture::new();
        let turn = |script: &str| {
            let mut session = McpSession::new(f.host.clone());
            let opened = session.call("open_project", json!({"projectId": f.project}));
            assert_eq!(opened["isError"], false, "{opened}");
            let started = session.call("start_session", json!({"prompt":"turn","access":"project"}));
            assert_eq!(started["isError"], false, "{started}");
            let ran = session.call(script::TOOL, json!({"script": script, "label": "turn"}));
            assert_eq!(ran["isError"], false, "{ran}");
            let saved = session.call("save_project", json!({}));
            assert_eq!(saved["isError"], false, "{saved}");
            let finished = session.call("finish_session", json!({"commit": true}));
            assert_eq!(finished["isError"], false, "{finished}");
            result(&ran)["value"].clone()
        };
        turn("await pm.layers.add('solid');\npm.state.set('lines', ['a', 'b']);\nreturn 1;");
        assert_eq!(turn("return pm.state.get('lines') ?? null;"), json!(["a", "b"]));
    }

    /// w254: a caption house style saved once is the project's (and wins
    /// over the person's); a bad style is refused; cinematic fades each cue
    /// in and out (cues that butt stay up), and another look takes it off.
    #[test]
    fn a_house_style_is_saved_and_cinematic_fades_each_cue() {
        let f = Fixture::new();
        let profile = f.root.join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        pm_agents::skills::install(&profile);
        let mut session = f.session("project");
        let script = "const before = pm.presets.saved();\n\
            const user = pm.presets.save('caption', { preset: 'documentary', size: 36 });\n\
            const project = pm.presets.save('caption', 'cinematic', { scope: 'project' });\n\
            let bad: string | null = null; try { pm.presets.save('caption', { sizee: 3 } as unknown as CaptionStyle); } catch (e) { bad = String((e as Error)?.message ?? e); }\n\
            const solid = await pm.layers.add('solid', { name: 'Picture', duration: 6 });\n\
            const cap = await pm.captions.add([{ start: 0, end: 1.5, text: 'One' }, { start: 1.55, end: 3, text: 'two' }, { start: 4, end: 5, text: 'three' }]);\n\
            await pm.captions.style(cap, 'cinematic');\n\
            const keys = async () => ((await pm.layers.get(cap)).properties.find((p) => p.path === 'opacity')?.keyframes ?? []).map((k) => [Number(k.time.toFixed(3)), k.value]);\n\
            const faded = await keys();\n\
            const last = (await pm.captions.cues(cap))[2].id;\n\
            await pm.captions.edit(cap, { op: 'delete', ids: [last] });\n\
            const split = await keys();\n\
            await pm.captions.style(cap, 'classic');\n\
            return { before, user, project, after: pm.presets.saved(), bad, faded, split, cleared: await keys(), presets: pm.presets.list('caption').map((p) => p.id) };";
        let ran = session.call(script::TOOL, json!({ "script": script }));
        assert_eq!(ran["isError"], false, "{ran}");
        let r = result(&ran)["value"].clone();
        assert_eq!(r["before"], json!({"project": null, "user": null, "uses": null}), "{r}");
        assert_eq!(r["user"]["scope"], "user", "{r}");
        assert_eq!(r["project"]["style"], "cinematic", "{r}");
        assert_eq!(r["after"]["uses"], "project", "{r}");
        assert_eq!(r["after"]["user"], json!({"preset": "documentary", "size": 36}), "{r}");
        assert!(r["bad"].as_str().unwrap().contains("sizee is not a caption style key"), "{r}");
        // In at 0, up across the butt at 1.5, out at 3; in and out again for
        // 4–5 (keys land on whole frames).
        let want = [(0.0, 0), (0.25, 100), (2.75, 100), (3.0, 0), (4.0, 0), (4.25, 100), (4.75, 100), (5.0, 0)];
        let got = r["faded"].as_array().unwrap();
        assert_eq!(got.len(), want.len(), "{r}");
        for (k, (t, v)) in got.iter().zip(want) {
            assert!((k[0].as_f64().unwrap() - t).abs() < 0.035 && k[1] == v, "{r}");
        }
        // Edited cues fade on their new times: the 4–5 cue's keys go with it.
        assert_eq!(r["split"].as_array().unwrap().len(), 4, "{r}");
        assert!(r["cleared"].as_array().unwrap().len() <= 1, "{r}");
        for id in ["cinematic", "documentary"] {
            assert!(r["presets"].as_array().unwrap().contains(&json!(id)), "{r}");
        }
    }

    /// Reading every skill at once comes in pages that fit a script's return
    /// (w224: reading the skills overflowed the 16 KB limit).
    #[test]
    fn reading_all_skills_comes_in_pages_that_fit_a_return() {
        let first = super::script_skills_call(&json!({"op":"read","name":"all"})).unwrap();
        let pages = first["pages"].as_u64().unwrap();
        let total: usize = pm_agents::skills::library().iter().map(|s| s.text.len()).sum();
        assert!(pages as usize >= total.div_ceil(SKILL_PAGE + 1024), "{} pages for {total} bytes", first["pages"]);
        let mut seen = String::new();
        for page in 1..=pages {
            let read = super::script_skills_call(&json!({"op":"read","name":"all","page":page})).unwrap();
            let text = read["text"].as_str().unwrap();
            assert!(text.len() <= SKILL_PAGE + 1024, "page {page}: {} bytes", text.len());
            assert_eq!(text.contains("pm.skills.read(names, { page:"), page < pages, "{text}");
            seen.push_str(text);
        }
        for skill in pm_agents::skills::library() {
            assert!(seen.contains(&format!("# skill: {}", skill.name)), "{}", skill.name);
        }
        let two = super::script_skills_call(&json!({"op":"read","names":["reels","punch-in"]})).unwrap();
        assert_eq!(two["pages"], 1);
        let listed = super::script_skills_call(&json!({"op":"list"})).unwrap();
        assert!(listed[0]["bytes"].as_u64().unwrap() > 0, "{listed}");
    }

    /// w227: the host that ran the script stopped before the session
    /// finished (round 4: its next turn came to another host on the same
    /// profile). The overflowed value is kept on disk at once, so
    /// pm.result.last() still holds it.
    #[test]
    fn pm_result_survives_a_host_that_stops_mid_session() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let big = session.call(
            script::TOOL,
            json!({"script":"return Array.from({ length: 16000 }, (_, i) => `word ${i}`);"}),
        );
        assert_eq!(big["isError"], false, "{big}");
        // No finish: the host is gone, and the next one remembers nothing.
        drop(session);
        f.host.lock().unwrap().script_overflows.clear();
        let mut next = f.session("project");
        let last = next.call(
            script::TOOL,
            json!({"script":"return (pm.result.last() as string[]).length;"}),
        );
        assert_eq!(result(&last)["value"], 16000, "{last}");
    }

    /// w227: pm.state set in one turn is there in the next even when the
    /// host that ran it stopped before the session finished (each turn of an
    /// external client is a new connection, often to another host).
    #[test]
    fn pm_state_survives_a_host_that_stops_mid_session() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let set = session.call(script::TOOL, json!({"script":"pm.state.set(\"reels\", [\"C1\", \"C2\"]); return 1;"}));
        assert_eq!(set["isError"], false, "{set}");
        drop(session);
        f.host.lock().unwrap().script_states.clear();
        let mut next = f.session("project");
        let got = next.call(script::TOOL, json!({"script":"return pm.state.get<string[]>(\"reels\");"}));
        assert_eq!(result(&got)["value"], json!(["C1", "C2"]), "{got}");
    }

    /// w222: an oversized result is read by page in the next agent turn,
    /// which is a new session (and often a new connection) on the project.
    #[test]
    fn pm_result_pages_carry_to_the_next_session_of_the_run() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let big = session.call(
            script::TOOL,
            json!({"script":"return Array.from({ length: 16000 }, (_, i) => `word ${i}`);"}),
        );
        assert_eq!(big["isError"], false, "{big}");
        session.finish(true).unwrap();
        drop(session);
        let mut next = f.session("project");
        let page = next.call(script::TOOL, json!({"script":"return pm.result.page(2);"}));
        assert_eq!(page["isError"], false, "{page}");
        // Each page parses on its own: the run of items it holds.
        let held = &result(&page)["value"];
        assert_eq!(held["page"], 2, "{page}");
        assert!(held["value"].as_array().unwrap()[0].as_str().unwrap().starts_with("word "), "{page}");
        let last = next.call(
            script::TOOL,
            json!({"script":"return (pm.result.last() as string[]).length;"}),
        );
        assert_eq!(result(&last)["value"], 16000, "{last}");
    }

    /// Item 2: api.js throws on status:"dropped" instead of returning undefined.
    #[test]
    fn api_throws_on_dropped_result() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call_script_with(
            &json!({"script":"const id = await pm.layers.add('solid');\nreturn id;"}),
            |_session, name, _args| {
                if name == "apply_commands" {
                    return Ok(json!({
                        "status": "dropped",
                        "error": "target_removed",
                        "reason": "The layer was removed."
                    }));
                }
                Ok(json!({}))
            },
        );
        assert_eq!(ran["isError"], true, "{ran}");
        let out = result(&ran);
        assert!(
            out["error"]
                .as_str()
                .unwrap()
                .contains("The layer was removed."),
            "{out}"
        );
    }

    /// Item 8: pm.layers.get(ids) batches into one get_project_state call.
    #[test]
    fn pm_layers_get_batches_multiple_ids_in_one_call() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"const a = await pm.layers.add('solid', { name: 'A' });\nconst b = await pm.layers.add('solid', { name: 'B' });\nconst c = await pm.layers.add('solid', { name: 'C' });\nconst got = await pm.layers.get([c, a, b]);\nreturn got.map((l) => l.name);"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let out = result(&ran);
        assert_eq!(out["value"], json!(["C", "A", "B"]), "{out}");
        assert!(
            out["calls"].as_str().unwrap().ends_with("get_timeline, get_project_state"),
            "expected 1 batched get_project_state call: {out}"
        );
    }

    /// Item 3: review() does not swallow loudness or transcription failures into null.
    #[test]
    fn review_surfaces_loudness_failure_instead_of_swallowing_into_null() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call_script_with(
            &json!({"script":"return await pm.review({ frames: false, transcript: false });"}),
            |session, name, args| {
                if name == "get_timeline" {
                    return Ok(json!({
                        "fps": 30,
                        "duration": 5,
                        "strips": [{
                            "id": "a1", "index": 0, "name": "Voice", "type": "audio",
                            "from": 0, "end": 5, "duration": 5, "assetId": "m1", "visible": true
                        }]
                    }));
                }
                if name == "media_waveform" {
                    return Err(Error::unavailable("engine rendered mix loudness worker"));
                }
                session.script_call(name, args)
            },
        );
        assert_eq!(ran["isError"], true, "{ran}");
        let out = result(&ran);
        assert!(
            out["error"]
                .as_str()
                .unwrap()
                .contains("media_waveform"),
            "{out}"
        );
        assert_eq!(out["failedCall"]["op"], "media_waveform.composition", "{out}");
        assert_eq!(out["failedCall"]["argsShape"]["image"], false, "{out}");
    }

    /// Item 2: timeout rolls back changes made before the deadline atomically.
    #[test]
    fn a_timeout_rolls_back_changes_atomically_by_default() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"await pm.layers.add('solid', { name: 'Temp' });\nfor (;;) {}","timeoutSeconds":1}),
        );
        assert_eq!(ran["isError"], true, "{ran}");
        let out = result(&ran);
        assert_eq!(out["changed"], false, "{out}");
        assert_eq!(out["rolledBack"], true, "{out}");
        assert_eq!(f.layers(), 0, "timed-out script rolled back atomically");
    }

    /// Sol #3: Automation::freeze shares one Arc<Value> across reads at the
    /// same revision instead of cloning the whole realized project JSON.
    #[test]
    fn freeze_shares_one_snapshot_arc_across_reads() {
        let f = Fixture::new();
        let host = f.host.lock().unwrap();
        let a = host.freeze(&f.project).unwrap();
        let b = host.freeze(&f.project).unwrap();
        assert!(
            Arc::ptr_eq(&a.project, &b.project),
            "parallel reads should share one read-only snapshot"
        );
    }

    /// Sol #7: variant export polling resumes without compositionId rejection,
    /// and a slow export cancels cleanly when the script hits its deadline.
    #[test]
    fn script_export_polls_variant_cleanly_and_cancels_on_deadline() {
        struct SlowExport {
            delay: Duration,
            cancelled: Arc<std::sync::atomic::AtomicBool>,
        }
        impl crate::services::ExportChild for SlowExport {
            fn video(
                &self,
                request: &crate::services::VideoExportRequest,
            ) -> Result<crate::services::VideoDelivered> {
                let start = Instant::now();
                while start.elapsed() < self.delay {
                    if request.cancel.load(std::sync::atomic::Ordering::Acquire) {
                        self.cancelled
                            .store(true, std::sync::atomic::Ordering::Release);
                        return Err(Error {
                            code: "export_cancelled".into(),
                            message: "cancelled".into(),
                            backing: None,
                        });
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                std::fs::create_dir_all(&request.directory).unwrap();
                let out = request.directory.join("variant-out.mp4");
                std::fs::write(&out, b"mp4").unwrap();
                Ok(out.into())
            }
        }
        // Variant export taking >2s triggers poll resume via jobId and succeeds.
        let f = Fixture::new();
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        f.host.lock().unwrap().export_child = Arc::new(SlowExport {
            delay: Duration::from_millis(2300),
            cancelled: cancelled.clone(),
        });
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"const v = await pm.compositions.add({ name: 'V', width: 1080, height: 1920 });\nreturn await pm.exports.video({ composition: v, format: 'mp4' });","timeoutSeconds":20}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        assert!(
            result(&ran)["value"]["path"]
                .as_str()
                .is_some_and(|p| p.ends_with(".mp4")),
            "{ran}"
        );
        assert!(!cancelled.load(std::sync::atomic::Ordering::Acquire));

        // w242: wait: false returns the job at once; pm.exports.status reads
        // it, done with its file once the export finished.
        let started = session.call(
            script::TOOL,
            json!({"script":"return await pm.exports.video({ format: 'mp4', wait: false });"}),
        );
        let job = result(&started)["value"]["jobId"].as_str().expect("a jobId").to_owned();
        assert_eq!(result(&started)["value"]["status"], "running", "{started}");
        std::thread::sleep(Duration::from_millis(2600));
        let read = session.call(
            script::TOOL,
            json!({"script":format!("let r = await pm.exports.status('{job}');\nwhile (r.status === 'running') r = await pm.exports.status('{job}');\nreturn r;"),"timeoutSeconds":20}),
        );
        assert_eq!(read["isError"], false, "{read}");
        assert!(result(&read)["value"]["path"].as_str().is_some_and(|p| p.ends_with(".mp4")), "{read}");

        // Slow export hitting script deadline cancels the job instead of blocking 20 min.
        let f2 = Fixture::new();
        let cancelled2 = Arc::new(std::sync::atomic::AtomicBool::new(false));
        f2.host.lock().unwrap().export_child = Arc::new(SlowExport {
            delay: Duration::from_secs(30),
            cancelled: cancelled2.clone(),
        });
        let mut session2 = f2.session("project");
        let started = Instant::now();
        let timed = session2.call(
            script::TOOL,
            json!({"script":"return await pm.exports.video({ format: 'mp4' });","timeoutSeconds":1}),
        );
        assert_eq!(timed["isError"], true, "{timed}");
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            cancelled2.load(std::sync::atomic::Ordering::Acquire),
            "export job must be cancelled when script times out"
        );
    }

    /// Sol #8: concurrent pm.compositions.variant calls in Promise.all each
    /// edit their own copy with no cross-talk.
    #[test]
    fn concurrent_variants_in_promise_all_land_on_their_own_copies() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"await pm.layers.add('solid', { name: 'Card', properties: { 'c.w': 400, 'c.h': 100, 'position.x': 960, 'position.y': 600 } });\nconst [v1, v2] = await Promise.all([\n  pm.compositions.variant({ name: 'Tall', width: 1080, height: 1920 }),\n  pm.compositions.variant({ name: 'Square', width: 1080, height: 1080 }),\n]);\nconst [s1, s2] = await Promise.all([\n  pm.compositions.with(v1, async (p) => ({ h: (await p.project.state()).composition.height, y: (await p.layers.get((await p.layers.list())[0].id)).properties.find((q) => q.path === 'position.y')!.value })),\n  pm.compositions.with(v2, async (p) => ({ h: (await p.project.state()).composition.height, y: (await p.layers.get((await p.layers.list())[0].id)).properties.find((q) => q.path === 'position.y')!.value })),\n]);\nreturn { s1, s2 };"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let v = &result(&ran)["value"];
        assert_eq!(v["s1"]["h"], 1920, "{v}");
        assert_eq!(v["s1"]["y"], 1440.0, "{v}");
        assert_eq!(v["s2"]["h"], 1080, "{v}");
        assert_eq!(v["s2"]["y"], 600.0, "{v}");
    }

    /// w221: a variant takes the name it was given (reels came out as
    /// "Main 2–4" and the project took the variant's name), and remove()
    /// deletes one composition as one step, never the last.
    #[test]
    fn variants_take_their_names_and_remove_deletes_one_composition() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"const before = (await pm.project.state()).composition.name;\nconst a = await pm.compositions.variant({ name: 'Reel 1', width: 1080, height: 1920 });\nconst b = await pm.compositions.variant({ name: 'Reel 2' });\nconst names = (await pm.compositions.list()).map((c) => c.name);\nawait pm.compositions.remove(b);\nconst after = (await pm.compositions.list()).map((c) => c.id);\nconst project = (await pm.project.state()).composition.name;\nreturn { before, names, a, b, after, project };"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let v = &result(&ran)["value"];
        let names: Vec<&str> = v["names"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"Reel 1") && names.contains(&"Reel 2"),
            "{v}"
        );
        assert_eq!(
            v["project"], v["before"],
            "the open composition keeps its name: {v}"
        );
        let after = v["after"].as_array().unwrap();
        assert!(after.contains(&v["a"]) && !after.contains(&v["b"]), "{v}");
        let last = session.call(
            script::TOOL,
            json!({"script":"for (const c of await pm.compositions.list()) await pm.compositions.remove(c.id);"}),
        );
        assert_eq!(last["isError"], true, "the last composition stays: {last}");
    }

    /// Sol #9: audio reads inside pm.compositions.with send compositionId.
    #[test]
    fn audio_reads_inside_compositions_with_target_that_composition() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let mut seen = Vec::new();
        let ran = session.call_script_with(
            &json!({"script":"const v = await pm.compositions.add({ name: 'Alt', width: 1080, height: 1920 });\nawait pm.compositions.with(v, async (p) => {\n  await p.media.waveform({ clip: 'c1' as LayerId });\n  await p.media.transcribe({ clip: 'c1' as LayerId });\n});\nreturn v;"}),
            |session, name, args| {
                if matches!(name, "media_waveform" | "transcribe_media") {
                    seen.push((name.to_owned(), args["compositionId"].clone()));
                    return Ok(if name == "media_waveform" {
                        json!({"silences":[],"loudness":{}})
                    } else {
                        json!({"status":"done","segments":[]})
                    });
                }
                session.script_call(name, args)
            },
        );
        // Parallel reads go through script_start, so check via COMPOSITION_TOOLS directly too.
        let _ = ran;
        assert!(catalog::COMPOSITION_TOOLS.contains(&"media_waveform"));
        assert!(catalog::COMPOSITION_TOOLS.contains(&"transcribe_media"));
        assert!(catalog::COMPOSITION_TOOLS.contains(&"sample_media_frames"));
        assert!(catalog::COMPOSITION_TOOLS.contains(&"media_contact_sheet"));
        // Verify with a real speech hook that transcribe_media inside with() receives compositionId.
        let speech = Arc::new(SlowSpeech(Mutex::default()));
        f.host.lock().unwrap().speech = Some(speech.clone());
        let mut s2 = f.session("project");
        let _ = s2.call(
            script::TOOL,
            json!({"script":"const v = await pm.compositions.add({ name: 'Alt2' });\nawait pm.compositions.with(v, (p) => p.media.transcribe({ clip: 'c1' as LayerId }));","timeoutSeconds":2}),
        );
        let calls = speech.0.lock().unwrap();
        assert!(
            calls.iter().any(|c| c["compositionId"].is_string()),
            "expected compositionId on transcribe_media inside compositions.with: {calls:?}"
        );
    }

    /// w199: more than five frames render five at a time (render_frames'
    /// limit) instead of failing at run time after the type check passed.
    #[test]
    fn frames_over_five_render_in_batches_of_five() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let mut batches = vec![];
        let ran = session.call_script_with(
            &json!({"script":"const f = await pm.look.frames([0, 0.5, 1, 1.5, 2, 2.5, 3], { width: 640 });\nreturn f.map((x) => x.time);"}),
            |_session, name, args| {
                let times = args["times"].as_array().cloned().unwrap_or_default();
                if name != "render_frames" || times.len() > 5 {
                    return Err(Error::invalid(
                        "Invalid arguments.times: expected array with at most 5 items",
                    ));
                }
                batches.push(times.len());
                let mut parts: Vec<Value> = times
                    .iter()
                    .map(|_| json!({"type":"image","data":"AAAA","mimeType":"image/png"}))
                    .collect();
                parts.push(json!({"type":"text","text":json!({"times":times}).to_string()}));
                Ok(Value::Array(parts))
            },
        );
        assert_eq!(ran["isError"], false, "{ran}");
        assert_eq!(
            result(&ran)["value"],
            json!([0, 0.5, 1, 1.5, 2, 2.5, 3]),
            "{ran}"
        );
        assert_eq!(batches, [5, 2]);
    }

    /// A clip with its own sound changes speed with its sound (w263; it was
    /// refused): the kernel's speed retime at the clip's own pitch, after
    /// the room for it is made and later clips move.
    #[test]
    fn slowdown_with_sound_retimes_its_sound_at_its_pitch() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let mut mutations = Vec::new();
        let ran = session.call_script_with(
            &json!({"script":"await pm.timeline.speed('v1' as LayerId, 0.5);"}),
            |_session, name, args| {
                match name {
                    "get_timeline" => {
                        return Ok(json!({
                            "fps": 30,
                            "duration": 10,
                            "strips": [
                                {"id":"v1","index":0,"name":"Talk","type":"video","from":0,"end":5,"duration":5,"assetId":"a1","embeddedAudio":true},
                                {"id":"v2","index":1,"name":"After","type":"video","from":5,"end":10,"duration":5,"assetId":"a1","embeddedAudio":false}
                            ]
                        }));
                    }
                    "get_project_state" => {
                        return Ok(json!({"layers":[{"id":"v1","properties":[{"path":"c.speed","value":1}]}]}));
                    }
                    _ => {}
                }
                mutations.push((name.to_owned(), args));
                Ok(json!({}))
            },
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let retime = mutations
            .iter()
            .position(|(name, args)| {
                name == "apply_commands" && args["commands"][0]["type"] == "edit_timing"
            })
            .unwrap_or_else(|| panic!("no retime: {mutations:?}"));
        assert_eq!(
            mutations[retime].1["commands"][0],
            json!({"type":"edit_timing","target":"v1","action":"speed","speed":0.5,"keepPitch":true})
        );
        let moved = mutations
            .iter()
            .position(|(name, args)| name == "edit_layer_strips" && args["operation"] == "move")
            .unwrap_or_else(|| panic!("later clips not moved: {mutations:?}"));
        assert!(moved < retime, "{mutations:?}");
        assert!(
            !mutations.iter().any(|(name, args)| name == "edit_video" && args["operation"] == "speed"),
            "{mutations:?}"
        );
    }

    /// Sol #12: when dialogue spans the whole music bed, duck keeps the final
    /// keyframe at low gain instead of overwriting it with base gain.
    #[test]
    fn duck_keeps_low_gain_when_dialogue_spans_entire_bed() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let mut keyframes_written: Option<Value> = None;
        let ran = session.call_script_with(
            &json!({"script":"return await pm.audio.duck('bed' as LayerId, { depth: 8 });"}),
            |_session, name, args| {
                match name {
                    "get_timeline" => Ok(json!({
                        "fps": 30,
                        "duration": 10,
                        "strips": [
                            {"id":"bed","index":1,"name":"Music","type":"audio","from":0,"end":10,"duration":10,"assetId":"m"},
                            {"id":"voice","index":0,"name":"Voice","type":"video","from":0,"end":10,"duration":10,"assetId":"v","embeddedAudio":true}
                        ]
                    })),
                    "get_project_state" => Ok(json!({
                        "composition": {"id":"c","name":"Main","width":1920,"height":1080,"fps":30,"duration":10},
                        "compositions": [{"id":"c","name":"Main","width":1920,"height":1080,"fps":30,"duration":10,"open":true}],
                        "layers": [{
                            "id":"bed","type":"audio","name":"Music","from":0,"duration":10,
                            "properties":[{"path":"c.gain","value":1.0,"keyframes":[]}],
                            "effects":[],"content":{}
                        }]
                    })),
                    "apply_commands" => {
                        keyframes_written = Some(args["commands"][0]["keyframes"].clone());
                        Ok(json!({"results":[{"ok":true,"data":{}}]}))
                    }
                    _ => Ok(json!({})),
                }
            },
        );
        // Note: speech() calls parallel("media_waveform") which needs an EngineHook;
        // verify through a mock EngineHook on Automation so speech() runs end-to-end!
        let _ = ran;
        struct FullSpeechEngine;
        impl crate::EngineHook for FullSpeechEngine {
            fn capture(&self, _: &crate::CaptureRequest) -> Result<Value> {
                Ok(json!({}))
            }
            fn resolve_media(
                &self,
                r: &crate::services::MediaRequest,
            ) -> Result<crate::media_tools::MediaSource> {
                Ok(crate::media_tools::MediaSource {
                    asset: r.asset.clone().unwrap_or_default(),
                    duration: Some(10.0),
                    proxy: false,
                    layer: None,
                })
            }
            fn probe(
                &self,
                _: &crate::services::MediaRequest,
                _: &crate::media_tools::MediaSource,
            ) -> Result<crate::media_tools::Probe> {
                Ok(crate::media_tools::Probe {
                    format: Some("wav".into()),
                    duration: Some(10.0),
                    start: 0.0,
                    bitrate_kbps: None,
                    video: vec![],
                    audio: vec![json!({"channels":2,"sampleRate":48000})],
                    other_streams: 0,
                })
            }
            fn waveform(
                &self,
                _: &crate::media_tools::WaveformRequest,
            ) -> Result<crate::media_tools::Waveform> {
                // Zero silences: dialogue spans the ENTIRE [0, 10] bed!
                Ok(crate::media_tools::Waveform {
                    loudness: json!({"integratedLufs":-18.0,"peakDb":-3.0,"clipping":false}),
                    silences: vec![],
                    image: None,
                    levels: None,
                })
            }
        }
        let f2 = Fixture::new();
        f2.host.lock().unwrap().engine = Some(Arc::new(FullSpeechEngine));
        // Seed assets + layers (voice video with embeddedAudio + music audio bed) over [0, 10].
        let doc = json!({
            "id": f2.project, "name": "Duck", "compId": "c", "w": 1920, "h": 1080, "fps": 30, "dur": 10,
            "bg": "#000000", "comps": {},
            "assets": {
                "m": {"id":"m","name":"music.wav","kind":"audio","dur":10,"fingerprint":"fm"},
                "v": {"id":"v","name":"talk.mp4","kind":"video","w":1920,"h":1080,"fps":30,"dur":10,"fingerprint":"fv"}
            },
            "layers": [
                {"id":"voice","type":"video","name":"Voice","from":0,"dur":10,"on":true,"d":{"asset":"v","embeddedAudio":true,"trim":0}},
                {"id":"bed","type":"audio","name":"Music","from":0,"dur":10,"on":true,"d":{"asset":"m","gain":{"v":1.0,"kf":[],"expr":null},"trim":0}}
            ]
        });
        let rev = f2.revision();
        f2.host.lock().unwrap().restore(&f2.project, doc, rev, 7).unwrap();
        let mut s2 = f2.session("project");
        let ducked = s2.call(
            script::TOOL,
            json!({"script":"const d = await pm.audio.duck(pm.ids.layer('bed'), { depth: 8 });\nconst kfs = (await pm.layers.get(pm.ids.layer('bed'))).properties.find((p) => p.path === 'c.gain')!.keyframes;\nreturn { dips: d.dips, kfs };"}),
        );
        assert_eq!(ducked["isError"], false, "{ducked}");
        let val = &result(&ducked)["value"];
        assert_eq!(val["dips"], 1, "{val}");
        let kfs = val["kfs"].as_array().unwrap();
        assert!(kfs.len() >= 2, "{val}");
        for kf in kfs {
            let v = kf["value"].as_f64().unwrap();
            assert!(
                v < 0.5,
                "music must stay ducked across full-bed speech, never ramp back to 1.0: {val}"
            );
        }
    }

    /// Sol #6: composition cut across two adjacent clips [0,5] and [5,10]
    /// removes the full [4,6] span (2 s) instead of leaving 1 s behind.
    #[test]
    fn composition_cut_across_edit_splits_range_across_both_clips() {
        let f = Fixture::new();
        let doc = json!({
            "id": f.project, "name": "CutAcross", "compId": "c", "w": 1920, "h": 1080, "fps": 30, "dur": 10,
            "bg": "#000000", "comps": {},
            "assets": {
                "v": {"id":"v","name":"talk.mp4","kind":"video","w":1920,"h":1080,"fps":30,"dur":20,"fingerprint":"fv"}
            },
            "layers": [
                {"id":"c1","type":"video","name":"Part 1","from":0,"dur":5,"on":true,"d":{"asset":"v","trim":0}},
                {"id":"c2","type":"video","name":"Part 2","from":5,"dur":5,"on":true,"d":{"asset":"v","trim":5}}
            ]
        });
        let rev = f.revision();
        f.host.lock().unwrap().restore(&f.project, doc, rev, 7).unwrap();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"const cut = await pm.timeline.cut([[4, 6]]);\nconst end = (await pm.project.state()).composition.duration;\nreturn { removed: cut.removed, duration: end };"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let val = &result(&ran)["value"];
        let removed = val["removed"].as_f64().unwrap();
        let duration = val["duration"].as_f64().unwrap();
        assert!((removed - 2.0).abs() < 0.1, "expected 2s removed across both clips: {val}");
        assert!((duration - 8.0).abs() < 0.1, "expected 8s composition remaining: {val}");
    }

    /// The same `pm.timeline.cut` script cuts the same way in the app (a
    /// speech service with the clip's transcript) and a headless host (none):
    /// exactly the ranges asked for, so the same words stay, every pause it
    /// leaves within a frame of its target, and no kept word loses a frame
    /// (PM-768: the app took "morning like completely").
    #[test]
    fn a_cut_is_the_same_in_the_app_and_headless() {
        // Composition seconds of a talk clip (from 0, trim 0).
        let words: Vec<(&str, f64, f64)> = vec![
            ("so", 0.40, 0.62), ("um", 1.10, 1.38), ("this", 2.00, 2.31),
            ("morning", 3.30, 3.82), ("like", 3.90, 4.10), ("completely", 4.18, 4.95),
            ("uh", 5.60, 5.81), ("changed", 6.70, 7.12), ("everything", 7.20, 7.90),
        ];
        // Dead air to 0.10 s and the two fillers, at times off the frame grid.
        let ranges = [
            (0.671, 1.951), (2.361, 3.249), (5.003, 6.648), (7.951, 9.5),
        ];
        let run = |speech: bool| {
            let f = Fixture::new();
            if speech {
                f.host.lock().unwrap().speech = Some(Arc::new(TimedSpeech(Duration::ZERO)));
            }
            let doc = json!({
                "id": f.project, "name": "Talk", "compId": "c", "w": 1080, "h": 1920, "fps": 30, "dur": 10,
                "bg": "#000000", "comps": {},
                "assets": {"v": {"id":"v","name":"talk.mov","kind":"video","w":1080,"h":1920,"fps":30,"dur":10,"fingerprint":"fv"}},
                "layers": [{"id":"talk","type":"video","name":"Talk","from":0,"dur":10,"on":true,"d":{"asset":"v","trim":0}}]
            });
            let rev = f.revision();
            f.host.lock().unwrap().restore(&f.project, doc, rev, 7).unwrap();
            let mut session = f.session("project");
            let list = ranges.iter().map(|(a, b)| format!("[{a}, {b}]")).collect::<Vec<_>>().join(", ");
            let ran = session.call(
                script::TOOL,
                json!({"script": format!("return await pm.timeline.cut(pm.ids.layer(\"talk\"), [{list}]);")}),
            );
            assert_eq!(ran["isError"], false, "{ran}");
            let doc = f.host.lock().unwrap().read_document(&f.project).unwrap();
            // (source start, source end, composition start) of each piece.
            let mut pieces: Vec<(f64, f64, f64)> = doc["layers"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|l| l["type"] == "video")
                .map(|l| {
                    let trim = l["d"]["trim"]["v"].as_f64().or(l["d"]["trim"].as_f64()).unwrap();
                    (trim, trim + l["dur"].as_f64().unwrap(), l["from"].as_f64().unwrap())
                })
                .collect();
            pieces.sort_by(|x, y| x.0.total_cmp(&y.0));
            pieces
        };
        let app = run(true);
        let headless = run(false);
        assert_eq!(app, headless, "the hosts cut differently");
        let kept = |pieces: &[(f64, f64, f64)]| -> Vec<&str> {
            words
                .iter()
                .filter(|(_, a, b)| pieces.iter().any(|(s, e, _)| *s <= a + 1e-9 && *e >= b - 1e-9))
                .map(|(w, _, _)| *w)
                .collect()
        };
        assert_eq!(kept(&app), ["so", "this", "morning", "like", "completely", "changed", "everything"]);
        // No word is partly cut.
        for (w, a, b) in &words {
            let heard: f64 = app.iter().map(|(s, e, _)| (e.min(*b) - s.max(*a)).max(0.)).sum();
            assert!(heard < 1e-9 || (heard - (b - a)).abs() < 1e-9, "{w} partly cut: {heard}");
        }
        // Each pause the cut leaves is within a frame of 0.10 s.
        let at = |t: f64| app.iter().find(|(s, e, _)| t >= s - 1e-9 && t <= e + 1e-9).map(|(s, _, from)| from + t - s).unwrap();
        for (before, after) in [("so", "this"), ("this", "morning"), ("completely", "changed")] {
            let end = words.iter().find(|w| w.0 == before).unwrap().2;
            let start = words.iter().find(|w| w.0 == after).unwrap().1;
            let pause = at(start) - at(end);
            assert!((pause - 0.1).abs() <= 1. / 30. + 1e-9, "{before}–{after}: {pause}");
        }
    }

    /// A media read given the wrong shape (a MediaAsset from pm.media.list(),
    /// `{ asset: undefined }`) once reached the host as `{times, quality}`
    /// with no id ("Supply assetId or layerId"). A MediaAsset is now taken
    /// as its asset; a wrong shape throws before any tool call and says what
    /// the function expects.
    #[test]
    fn media_sources_are_checked_before_the_call_and_a_media_asset_is_taken() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let mut sampled = vec![];
        let run = |session: &mut McpSession, script: &str, sampled: &mut Vec<Value>| {
            session.call_script_with(&json!({ "script": script }), |_session, name, args| match name {
                "list_media" => Ok(json!({"assets":[{"id":"clip-1","name":"IMG_0001.MOV","kind":"video","references":[]}],"nextOffset":null})),
                "sample_media_frames" => {
                    sampled.push(args.clone());
                    if args["assetId"].is_null() && args["layerId"].is_null() {
                        return Err(Error::invalid("Supply assetId or layerId."));
                    }
                    Ok(json!([
                        {"type":"text","text":json!({"frames":[{"time":1},{"time":2}]}).to_string()},
                        {"type":"image","data":"AAAA","mimeType":"image/jpeg"},
                        {"type":"image","data":"AAAA","mimeType":"image/jpeg"}
                    ]))
                }
                _ => Err(Error::invalid(format!("unexpected {name}"))),
            })
        };
        let ran = run(
            &mut session,
            "const m = (await pm.media.list())[0];\nconst f = await pm.look.source(m, [1, 2], { quality: 'small' });\nreturn f.map((x) => x.time);",
            &mut sampled,
        );
        assert_eq!(ran["isError"], false, "{ran}");
        assert_eq!(result(&ran)["value"], json!([1, 2]), "{ran}");
        assert_eq!(
            sampled,
            [json!({"assetId":"clip-1","times":[1, 2],"quality":"small"})]
        );
        sampled.clear();
        let ran = run(
            &mut session,
            "const m = (await pm.media.list())[0];\nawait pm.look.source({ asset: (m as any).asset }, [10, 90, 180, 300], { quality: 'small' });",
            &mut sampled,
        );
        assert_eq!(ran["isError"], true, "{ran}");
        let out = result(&ran);
        assert!(
            out["error"].as_str().unwrap().contains(
                "pm.look.source(of): expected { asset: MediaId }, { clip: LayerId } or { path: \"/absolute/file\" }, got { asset: undefined }."
            ),
            "{out}"
        );
        assert!(
            sampled.is_empty(),
            "no tool call with a wrong shape: {sampled:?}"
        );
        assert!(out["failedCall"].is_null(), "{out}");
    }

    /// A read names the composition it reads (never the project's id), and
    /// when the person opens another composition the next read and the
    /// next script's result say so. The revision is one counter for the
    /// whole project (opening a composition is one change of it).
    #[test]
    fn reads_name_their_composition_and_say_when_the_open_one_changed() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let made = session.call(
            script::TOOL,
            json!({"script":"for (let i = 0; i < 40; i++) await pm.layers.add('solid', { name: `Plate ${i}` });\nconst vertical = await pm.compositions.add({ name: 'Vertical', width: 1080, height: 1920, fps: 60 });\nconst s = await pm.project.state();\nreturn { vertical, open: (await pm.compositions.list()).find((c) => c.open), state: { id: s.composition.id, name: s.composition.name, projectId: s.projectId, changed: s.compositionChanged } };"}),
        );
        assert_eq!(made["isError"], false, "{made}");
        let made = result(&made)["value"].clone();
        let (main, vertical) = (
            made["open"]["id"].as_str().unwrap().to_owned(),
            made["vertical"].as_str().unwrap().to_owned(),
        );
        assert_eq!(made["state"]["id"], main.as_str(), "{made}");
        assert_eq!(made["state"]["projectId"], f.project.as_str(), "{made}");
        assert!(made["state"]["changed"].is_null(), "{made}");
        // A direct read names the open composition, as the list does.
        let direct = result(&session.call("get_project_state", json!({"layerLimit":1})));
        assert_eq!(direct["composition"]["id"], main.as_str(), "{direct}");
        assert_eq!(
            direct["composition"]["name"], made["open"]["name"],
            "{direct}"
        );
        assert_eq!(direct["projectId"], f.project.as_str(), "{direct}");
        assert!(direct.get("compositionChanged").is_none(), "{direct}");
        // The person opens Vertical.
        let before = f.revision();
        {
            let mut host = f.host.lock().unwrap();
            let rev = host.revision(&f.project).unwrap();
            host.apply_commands(
                &f.project,
                vec![
                    pm_kernel::CompCommand::Open {
                        comp_id: vertical.clone(),
                    }
                    .into(),
                ],
                "Open Vertical",
                pm_kernel::Origin::Mcp,
                rev,
                9,
            )
            .unwrap();
        }
        assert_eq!(
            f.revision(),
            before + 1,
            "opening a composition is one change"
        );
        let ran = session.call(
            script::TOOL,
            json!({"script":"const s = await pm.project.state();\nreturn { id: s.composition.id, name: s.composition.name, height: s.composition.height, changed: s.compositionChanged, revision: s.revision };"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let out = result(&ran);
        assert_eq!(out["value"]["id"], vertical.as_str(), "{out}");
        assert_eq!(out["value"]["name"], "Vertical", "{out}");
        assert_eq!(out["value"]["height"], 1920, "{out}");
        let said = out["value"]["changed"].as_str().unwrap_or_default();
        assert!(
            said.contains("The open composition is now “Vertical”") && said.contains(&main),
            "{out}"
        );
        // The script's result says it too, once.
        assert_eq!(
            out["compositionChanged"]["to"]["id"],
            vertical.as_str(),
            "{out}"
        );
        assert_eq!(
            out["compositionChanged"]["from"]["id"],
            main.as_str(),
            "{out}"
        );
        let again = session.call(
            script::TOOL,
            json!({"script":"return (await pm.project.state()).compositionChanged;"}),
        );
        assert!(result(&again)["value"].is_null(), "{again}");
        assert!(
            result(&again).get("compositionChanged").is_none(),
            "{again}"
        );
    }

    /// Inside `pm.compositions.with(reel, …)` every family acts on the reel
    /// while Main is open: layers, captions (cues, style, generate), edits
    /// and looks. Ids checked with the outer `pm.ids.layer` are the
    /// project's, as an owner's run wrote them (it failed four times with
    /// "No layer … in this composition").
    #[test]
    fn calls_inside_compositions_with_act_on_that_composition() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let made = session.call(
            script::TOOL,
            json!({"script":"const reel = await pm.compositions.add({ name: 'Reel', width: 1080, height: 1920 });\nreturn await pm.compositions.with(reel, async (p) => {\n  const clip = await p.layers.add('solid', { name: 'Clip', duration: 4 });\n  const cap = await p.captions.add([{ start: 0, end: 1, text: 'A laugh?' }, { start: 1, end: 2, text: 'Yes.' }]);\n  return { reel, clip, cap };\n});"}),
        );
        assert_eq!(made["isError"], false, "{made}");
        let ids = result(&made)["value"].clone();
        let (reel, clip, cap) = (
            ids["reel"].as_str().unwrap(),
            ids["clip"].as_str().unwrap(),
            ids["cap"].as_str().unwrap(),
        );
        let script = format!(
            "const reel = pm.ids.composition({reel:?});\n\
             const cues = await pm.compositions.with(reel, (p) => p.captions.cues(pm.ids.layer({cap:?})));\n\
             await pm.compositions.with(reel, (p) => p.captions.style(pm.ids.layer({cap:?}), 'pop'));\n\
             await pm.compositions.with(reel, (p) => p.edit([{{ type: 'edit_captions', target: pm.ids.layer({cap:?}), op: 'style', style: {{ offsetY: -110 }} }}]));\n\
             await pm.edit([{{ type: 'edit_captions', target: pm.ids.layer({cap:?}), op: 'style', style: {{ offsetY: -120 }} }}], {{ composition: reel }});\n\
             const gen = await pm.compositions.with(reel, (p) => p.captions.generate([pm.ids.layer({clip:?})], {{ style: 'pop' }}));\n\
             const frames = await pm.compositions.with(reel, (p) => p.look.frames([0.5]));\n\
             const names = await pm.compositions.with(reel, async (p) => {{ await p.layers.set(pm.ids.layer({clip:?}), {{ name: 'Renamed in reel' }}); return (await p.layers.list()).map((l) => l.name); }});\n\
             const detail = await pm.compositions.with(reel, (p) => p.layers.get(pm.ids.layer({cap:?})));\n\
             return {{ cues: cues.length, gen: gen.layer, frames: frames.length, names, style: JSON.stringify(detail.content), open: (await pm.layers.list()).length }};"
        );
        let mut asked = vec![];
        let ran = session.call_script_with(&json!({ "script": script }), |session, name, args| match name {
            "generate_captions" | "render_frames" => {
                asked.push((name.to_owned(), args.clone()));
                Ok(if name == "render_frames" {
                    json!([{"type":"text","text":"{\"times\":[0.5]}"},{"type":"image","data":"AAAA","mimeType":"image/png"}])
                } else {
                    json!({"status":"done","layerId":"generated","cues":2})
                })
            }
            _ => session.script_call(name, args),
        });
        assert_eq!(ran["isError"], false, "{ran}");
        let out = result(&ran)["value"].clone();
        assert_eq!(out["cues"], 2, "{out}");
        assert_eq!(out["gen"], "generated", "{out}");
        assert_eq!(out["frames"], 1, "{out}");
        assert!(
            out["names"]
                .as_array()
                .unwrap()
                .contains(&json!("Renamed in reel")),
            "{out}"
        );
        let style = out["style"].as_str().unwrap();
        assert!(style.contains("pop") && style.contains("-120"), "{out}");
        assert_eq!(out["open"], 0, "Main stays untouched: {out}");
        assert_eq!(asked.len(), 2, "{asked:?}");
        for (name, args) in &asked {
            assert_eq!(args["compositionId"], reel, "{name}: {args}");
        }
        assert_eq!(asked[0].1["layerIds"], json!([clip]));
        // An id in no composition still fails, and says where it looked.
        let missing = session.call(script::TOOL, json!({"script":"pm.ids.layer('Lnowhere');"}));
        assert!(
            result(&missing)["error"]
                .as_str()
                .unwrap()
                .contains("No layer \"Lnowhere\" in any composition"),
            "{missing}"
        );
    }

    /// `pm.layers.set` places a layer in the stack, as `add` does.
    #[test]
    fn set_places_a_layer_in_the_stack() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let made = session.call(
            script::TOOL,
            json!({"script":"for (const name of ['C', 'B', 'A']) await pm.layers.add('solid', { name, index: 0 });\nconst a = (await pm.layers.find('A'))!;\nawait pm.layers.set(a.id, { index: 1, name: 'A2' });\nreturn (await pm.layers.list()).map((l) => l.name).slice(0, 3);"}),
        );
        assert_eq!(result(&made)["value"], json!(["B", "A2", "C"]), "{made}");
    }

    /// A composition opened from its own handle is the one the person sees
    /// (an agent's reel stayed behind Main, though it had opened it).
    #[test]
    fn a_composition_opens_from_its_own_handle() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let made = session.call(
            script::TOOL,
            json!({"script":"const reel = await pm.compositions.add({ name: 'Reel', width: 1080, height: 1920 });\nawait pm.compositions.with(reel, async (p) => {\n  await p.layers.add('solid', { name: 'Card' });\n  await p.compositions.open(reel);\n  await p.layers.add('solid', { name: 'Late' });\n});\nreturn { reel, open: (await pm.compositions.list()).find((c) => c.open)?.id, layers: (await pm.layers.list()).map((l) => l.name).sort() };"}),
        );
        assert_eq!(made["isError"], false, "{made}");
        let value = result(&made)["value"].clone();
        assert_eq!(value["open"], value["reel"], "{value}");
        assert_eq!(value["layers"], json!(["Card", "Late"]), "{value}");
        let open = f.host.lock().unwrap().view(&f.project).unwrap().snapshot.open_comp();
        assert_eq!(open.as_deref(), value["reel"].as_str());
    }

    /// A value up to the 64 KB a script returns comes back whole (w255: at
    /// 16 KB agents spent scripts paging around reads this size).
    #[test]
    fn a_return_under_64_kb_comes_back_whole() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"text('read the words');\nreturn { name: 'IMG_6254', words: Array(2400).fill(['hello', 1.234, 1.5]) };"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let out = result(&ran);
        assert!(out["value"]["overflow"].is_null(), "outlined: {}", out["value"]);
        assert_eq!(out["value"]["words"].as_array().unwrap().len(), 2400);
        assert!(out["value"].to_string().len() > 40 * 1024, "{}", out["value"].to_string().len());
        assert!(out["truncated"].is_null() && out["text"] == "read the words", "{out}");
    }

    /// A returned value past the 64 KB a script returns comes back as an
    /// outline with page 1, and the next script reads it whole or by page.
    #[test]
    fn an_oversized_return_comes_back_outlined_and_pages_from_the_next_script() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let big = session.call(
            script::TOOL,
            json!({"script":"return { name: 'IMG_6254', words: Array(12000).fill(['hello', 1.234, 1.5]) };"}),
        );
        assert_eq!(big["isError"], false, "{big}");
        let out = result(&big);
        let value = &out["value"];
        assert!(value["overflow"].as_str().unwrap().contains("pm.result.last()"), "{value}");
        assert!(value["pages"].as_u64().unwrap() >= 5, "{value}");
        assert_eq!(value["outline"]["name"], "IMG_6254", "{value}");
        assert!(value["outline"]["words"].as_str().unwrap().starts_with("array of 12000"), "{value}");
        assert!(value["overflow"].as_str().unwrap().contains("(64.0 KB with its logs)"), "{value}");
        assert!(value["page1"].to_string().len() <= RESULT_PAGE_BYTES + 512);
        assert_eq!(value["page1"]["value"]["name"], "IMG_6254", "{value}");
        assert_eq!(value["page1"]["part"], "words", "{value}");
        assert!(out["truncated"].is_null(), "no log was cut: {out}");
        let sliced = session.call(
            script::TOOL,
            json!({"script":"const v = pm.result.last<{ words: [string, number, number][] }>();\nreturn v?.words.length;"}),
        );
        assert_eq!(result(&sliced)["value"], 12000, "{sliced}");
        let page = session.call(script::TOOL, json!({"script":"return pm.result.page(2);"}));
        let second = &result(&page)["value"];
        assert_eq!(second["value"]["name"], "IMG_6254", "{page}");
        assert_eq!(second["value"]["words"][0][0], "hello", "{page}");
        let past = session.call(script::TOOL, json!({"script":"return pm.result.page(99);"}));
        assert_eq!(past["isError"], true, "{past}");
        assert!(result(&past)["error"].as_str().unwrap().contains("page(s)"), "{past}");
        // Every returned value is kept, a small one too (w232: the next
        // script read undefined after a smaller report), and pages.
        session.call(script::TOOL, json!({"script":"return { name: 'small', n: 1 };"}));
        let again = session.call(
            script::TOOL,
            json!({"script":"return (pm.result.last() as { name: string }).name;"}),
        );
        assert_eq!(result(&again)["value"], "small", "{again}");
        // Reading it (a page, or last) leaves it in place.
        let one = session.call(script::TOOL, json!({"script":"return pm.result.page(1);"}));
        assert_eq!(result(&one)["value"]["value"], json!({"name": "small", "n": 1}), "{one}");
        // A script that returns nothing leaves it.
        session.call(script::TOOL, json!({"script":"const x = 1;"}));
        // The next session of the run still reads it (w222: each agent turn
        // is a new session).
        session.finish(true).unwrap();
        let started = session.call(
            "start_session",
            json!({"prompt":"Next","access":"project","context":"project"}),
        );
        assert_eq!(started["isError"], false, "{started}");
        let after = session.call(script::TOOL, json!({"script":"return pm.result.last();"}));
        assert_eq!(result(&after)["value"], json!({"name":"small","n":1}), "{after}");
    }

    /// w232: a script whose edits cancel out (layers added and taken away,
    /// as pm.look.frames' preview overlay does) changed nothing: no Undo
    /// step, changed: false.
    #[test]
    fn edits_that_cancel_out_leave_no_undo_step() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let undo_before = f.host.lock().unwrap().undo_label(&f.project).unwrap();
        let ran = session.call(
            script::TOOL,
            json!({"script":"const id = await pm.layers.add('solid', { name: 'Preview' });\nawait pm.layers.remove(id);\nreturn 1;","label":"Inspect"}),
        );
        let out = result(&ran);
        assert_eq!(out["changed"], false, "{out}");
        assert!(out["undo"].is_null(), "{out}");
        assert_eq!(f.host.lock().unwrap().undo_label(&f.project).unwrap(), undo_before);
        assert_eq!(f.layers(), 0);
        // A real change still makes its step.
        let ran = session.call(script::TOOL, json!({"script":"await pm.layers.add('solid');","label":"Add"}));
        assert_eq!(result(&ran)["changed"], true, "{ran}");
        assert_eq!(f.layers(), 1);
    }

    /// The engine a test measures with: a speech recording at −19.3 LUFS whose
    /// peaks reach −1 dBTP, mixed with the composition's own master gain and
    /// limiter, as the app's mixer does (limiting costs 0.1 LU per dB held).
    struct MeasuredEngine(Mutex<Vec<Value>>);
    impl crate::EngineHook for MeasuredEngine {
        fn capture(&self, _: &crate::CaptureRequest) -> Result<Value> {
            Ok(json!({}))
        }
        fn resolve_media(
            &self,
            r: &crate::services::MediaRequest,
        ) -> Result<crate::media_tools::MediaSource> {
            Ok(crate::media_tools::MediaSource {
                asset: r.asset.clone().unwrap_or_default(),
                duration: Some(10.0),
                proxy: false,
                layer: None,
            })
        }
        fn probe(
            &self,
            _: &crate::services::MediaRequest,
            _: &crate::media_tools::MediaSource,
        ) -> Result<crate::media_tools::Probe> {
            Ok(crate::media_tools::Probe {
                format: Some("mov".into()),
                duration: Some(10.0),
                start: 0.0,
                bitrate_kbps: None,
                video: vec![],
                audio: vec![json!({"channels":2,"sampleRate":48000})],
                other_streams: 0,
            })
        }
        fn waveform(
            &self,
            r: &crate::media_tools::WaveformRequest,
        ) -> Result<crate::media_tools::Waveform> {
            self.0
                .lock()
                .unwrap()
                .push(json!({"minSilence": r.min_silence, "thresholdDb": r.threshold_db}));
            Ok(crate::media_tools::Waveform {
                loudness: json!({"integratedLufs":-19.3,"peakDb":-1.0,"clipping":false}),
                silences: vec![],
                image: None,
                levels: None,
            })
        }
        fn mix_loudness(
            &self,
            r: &crate::media_tools::MixLoudnessRequest,
        ) -> Result<crate::media_tools::MixLoudness> {
            let comp = &r.request.snapshot.project;
            let gain = comp["audioGain"].as_f64().unwrap_or(1.0);
            let db = 20.0 * gain.log10();
            let peak = -1.0 + db;
            let held = comp["audioLimit"].as_f64().map_or(peak, |c| peak.min(c));
            let fx = comp["layers"].to_string();
            let (voiced, deessed) = (fx.contains("audio.voice"), fx.contains("audio.deesser"));
            Ok(crate::media_tools::MixLoudness {
                integrated_lufs: Some(-19.3 + db - 0.1 * (peak - held)),
                loudness_range_lu: Some(6.0),
                true_peak_db: Some(held),
                sample_peak_db: Some(held),
                clipping: false,
                peak_p95_db: Some((-7.0 + db).min(held)),
                // A hissy room with sharp esses, until Voice Enhance and a
                // de-esser are on the clip.
                noise_floor_lufs: Some(db + if voiced { -62.0 } else { -38.0 }),
                sibilance_db: Some(if deessed { -9.0 } else { 2.5 }),
                master_gain: gain,
                errors: vec![],
                spans: serde_json::Value::Null,
            })
        }
    }
    struct Words;
    impl crate::services::Speech for Words {
        fn transcribe(&self, _: &crate::services::FrozenProject, args: &Value) -> Result<Value> {
            Ok(if args["perceive"] == "dialogue" {
                json!({"words": [["so", 0.2, 0.4], ["um", 1.0333333333, 1.4666666667]]})
            } else if args["cursor"].is_null() {
                json!({"status": "done", "nextCursor": 2, "segments": [{"start": 0.0, "end": 1.0, "text": "Hello there",
                    "words": [["Hello", 0.1234567, 0.5], ["there", 0.55, 0.9876543]]}]})
            } else {
                json!({"status": "done", "nextCursor": null, "segments": [{"start": 1.0, "end": 2.0, "text": "friend",
                    "words": [["friend", 1.1, 1.6666666]]}]})
            })
        }
        fn captions(&self, _: &crate::services::FrozenProject, _: &Value, _: u32) -> Result<Value> {
            Err(Error::invalid("no captions here"))
        }
    }
    /// A project with one talking asset (`voice-1`) measured by
    /// [`MeasuredEngine`] and transcribed by [`Words`].
    fn talking() -> (Fixture, Arc<MeasuredEngine>) {
        let f = Fixture::new();
        let engine = Arc::new(MeasuredEngine(Mutex::default()));
        {
            let mut host = f.host.lock().unwrap();
            host.engine = Some(engine.clone());
            host.speech = Some(Arc::new(Words));
        }
        let doc = json!({
            "id": f.project, "name": "Talk", "compId": "c", "w": 1920, "h": 1080, "fps": 30, "dur": 10,
            "bg": "#000000", "comps": {},
            "assets": {"voice-1": {"id":"voice-1","name":"IMG_6254.MOV","kind":"video","w":1920,"h":1080,"fps":30,"dur":10,"fingerprint":"fv"}},
            "layers": []
        });
        let rev = f.revision();
        f.host.lock().unwrap().restore(&f.project, doc, rev, 7).unwrap();
        (f, engine)
    }

    /// How many pictures it drew, each another one, and what with.
    struct Drawing(Mutex<(u64, Option<&'static str>)>);
    impl crate::EngineHook for Drawing {
        fn capture(&self, request: &crate::CaptureRequest) -> Result<Value> {
            let mut drawn = self.0.lock().unwrap();
            drawn.0 += 1;
            let image = format!("data:image/png;base64,{:08}", drawn.0);
            Ok(json!({"images": vec![image; request.times.len()]}))
        }
        fn drawn_with(&self, _: &str) -> Option<String> {
            self.0.lock().unwrap().1.map(str::to_owned)
        }
    }
    /// A frame looked at again is the one there was, until an extension it is
    /// drawn with changes, which the project's revision says nothing of.
    #[test]
    fn a_frame_looked_at_is_drawn_again_once_an_extension_changed() {
        let f = Fixture::new();
        let engine = Arc::new(Drawing(Mutex::new((0, Some("orange")))));
        f.host.lock().unwrap().engine = Some(engine.clone());
        let mut session = f.session("project");
        let mut look = || {
            let ran = session.call(script::TOOL, json!({"script":"pm.show(await pm.look.frames([0.5]));"}));
            ran["content"][1]["data"].as_str().unwrap_or_else(|| panic!("{ran}")).to_owned()
        };
        let first = look();
        assert_eq!(look(), first);
        engine.0.lock().unwrap().1 = Some("blue");
        let second = look();
        assert_ne!(second, first);
        // While they load nothing is kept.
        engine.0.lock().unwrap().1 = None;
        assert_ne!(look(), look());
    }

    /// Waveform options outside the measurement's limits clamp and say so,
    /// rather than failing the script.
    #[test]
    fn waveform_options_past_their_limits_clamp_with_a_note() {
        let (f, engine) = talking();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"const w = await pm.media.waveform({ asset: pm.ids.media('voice-1') }, { minSilence: 0.03, silenceThresholdDb: -36 });\nreturn w.clamped ?? null;"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        assert_eq!(
            result(&ran)["value"],
            json!(["minSilence 0.03 → 0.05 (limits 0.05 to 10)"]),
            "{ran}"
        );
        assert_eq!(
            engine.0.lock().unwrap()[0],
            json!({"minSilence": 0.05, "thresholdDb": -36.0})
        );
    }

    /// pm.media.words: compact [i, text, start, end] tuples to the millisecond,
    /// the dialogue read's by default (w252: one index space with
    /// pm.media.dialogue and tighten's cuts), the raw transcript's across its
    /// pages with dialogue: false.
    #[test]
    fn words_come_back_as_compact_tuples_from_the_transcript_or_dialogue() {
        let (f, _) = talking();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"const id = pm.ids.media('voice-1');\nconst w = await pm.media.words(id, { dialogue: false });\nconst d = await pm.media.words(id, { dialogue: true, start: 1 });\nconst plain = await pm.media.words(id, { start: 1 });\nreturn { w, d, plain };"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        assert_eq!(
            result(&ran)["value"],
            json!({
                "w": [[0, "Hello", 0.123, 0.5], [1, "there", 0.55, 0.988], [2, "friend", 1.1, 1.667]],
                "d": [[1, "um", 1.033, 1.467]],
                "plain": [[1, "um", 1.033, 1.467]],
            }),
            "{ran}"
        );
    }

    /// pm.review hears hiss between the words and sharp esses, and stops
    /// once Voice Enhance and a de-esser are on the voice.
    #[test]
    fn review_hears_noise_and_sibilance_until_the_voice_is_cleaned() {
        let (f, _) = talking();
        let mut session = f.session("project");
        let placed = session.call(
            "apply_commands",
            json!({"commands":[{"type":"add_layer","id":"voice","layerType":"video","name":"Voice","from":0,"duration":10,
                "content":{"asset":"voice-1","trim":{"v":0,"kf":[],"expr":null},"speed":{"v":1,"kf":[],"expr":null},"embeddedAudio":true}}]}),
        );
        assert_eq!(placed["isError"], false, "{placed}");
        let kinds = "return (await pm.review({ frames: false, transcript: false })).findings.map((x) => x.kind + \": \" + x.message);";
        let before = session.call(script::TOOL, json!({ "script": kinds }));
        let before = result(&before)["value"].to_string();
        assert!(before.contains("noise: Between the words"), "{before}");
        assert!(before.contains("sibilance: Esses peak +2.5 dB"), "{before}");
        let cleaned = session.call(
            script::TOOL,
            json!({"script":"const [v] = await pm.layers.list(); await pm.audio.enhance(v.id); await pm.audio.effects.add(v.id, \"audio.deesser\"); return true;"}),
        );
        assert_eq!(cleaned["isError"], false, "{cleaned}");
        let after = session.call(script::TOOL, json!({ "script": kinds }));
        let after = result(&after)["value"].to_string();
        let heard = after.contains("noise:") || after.contains("sibilance:");
        assert!(!heard, "{after}");
    }

    /// mixLoudness reaches a target the peaks would stop by turning on the
    /// composition's master limiter at the ceiling; `limit: false` stops at
    /// the peaks, and review's advice says which.
    #[test]
    fn mix_loudness_turns_on_the_limiter_when_peaks_stop_the_gain() {
        let (f, _) = talking();
        let mut session = f.session("project");
        let placed = session.call(
            "apply_commands",
            json!({"commands":[{"type":"add_layer","id":"voice","layerType":"video","name":"Voice","from":0,"duration":10,
                "content":{"asset":"voice-1","trim":{"v":0,"kf":[],"expr":null},"speed":{"v":1,"kf":[],"expr":null},"embeddedAudio":true}}]}),
        );
        assert_eq!(placed["isError"], false, "{placed}");
        let review = session.call(
            script::TOOL,
            json!({"script":"return (await pm.review({ frames: false, transcript: false })).findings.map((x) => x.message);"}),
        );
        let advice = result(&review)["value"].to_string();
        assert_eq!(review["isError"], false, "{review}");
        assert!(advice.contains("its master limiter holds the peaks"), "{advice}");
        let held = session.call(
            script::TOOL,
            json!({"script":"return await pm.audio.mixLoudness({ target: -16, limit: false });"}),
        );
        let held = result(&held)["value"].clone();
        assert_eq!(held["peakLimited"], true, "{held}");
        assert_eq!(held["limiter"], Value::Null, "{held}");
        assert!(held["note"].as_str().unwrap().contains("limit: false"), "{held}");
        let ran = session.call(
            script::TOOL,
            json!({"script":"return await pm.audio.mixLoudness({ target: -16 });"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let limited = result(&ran)["value"].clone();
        assert_eq!(limited["limiter"], -1.0, "{limited}");
        assert_eq!(limited["peakLimited"], false, "{limited}");
        let lufs = limited["integratedLufs"].as_f64().unwrap();
        assert!((lufs + 16.0).abs() <= 0.3, "{limited}");
        assert!(limited["truePeakDb"].as_f64().unwrap() <= -1.0, "{limited}");
        assert_eq!(limited["reached"], true, "{limited}");
        // −14 LUFS at −1 dBTP takes more limiting on the transients than the
        // old 9 dB cap allowed; the body of the speech stays under 4 dB.
        let louder = session.call(
            script::TOOL,
            json!({"script":"return await pm.audio.mixLoudness({ target: -14, maxTruePeakDb: -1 });"}),
        );
        let louder = result(&louder)["value"].clone();
        assert_eq!(louder["reached"], true, "{louder}");
        assert!((louder["integratedLufs"].as_f64().unwrap() + 14.0).abs() <= 0.5, "{louder}");
        // The ceiling is the composition's: set_composition turns it off.
        let off = session.call(
            script::TOOL,
            json!({"script":"await pm.compositions.set({ audioLimit: null });\nreturn (await pm.audio.mixLoudness()).limiter;"}),
        );
        assert_eq!(result(&off)["value"], Value::Null, "{off}");
    }

    /// A limiter whose true peak runs `leak` dB over its ceiling (w252: a
    /// sample-peak limiter let −0.4 dBTP through a −1 ceiling); `stuck`
    /// keeps the true peak there whatever the gain.
    struct Leaky {
        inner: MeasuredEngine,
        leak: f64,
        stuck: bool,
    }
    impl crate::EngineHook for Leaky {
        fn capture(&self, r: &crate::CaptureRequest) -> Result<Value> {
            self.inner.capture(r)
        }
        fn resolve_media(&self, r: &crate::services::MediaRequest) -> Result<crate::media_tools::MediaSource> {
            self.inner.resolve_media(r)
        }
        fn probe(&self, r: &crate::services::MediaRequest, m: &crate::media_tools::MediaSource) -> Result<crate::media_tools::Probe> {
            self.inner.probe(r, m)
        }
        fn waveform(&self, r: &crate::media_tools::WaveformRequest) -> Result<crate::media_tools::Waveform> {
            self.inner.waveform(r)
        }
        fn mix_loudness(&self, r: &crate::media_tools::MixLoudnessRequest) -> Result<crate::media_tools::MixLoudness> {
            let mut m = self.inner.mix_loudness(r)?;
            let comp = &r.request.snapshot.project;
            let peak = -1.0 + 20.0 * comp["audioGain"].as_f64().unwrap_or(1.0).log10();
            if let Some(c) = comp["audioLimit"].as_f64() {
                m.true_peak_db = Some(if self.stuck { -1.0 + self.leak } else if peak > c { c + self.leak } else { peak });
            }
            Ok(m)
        }
    }

    /// w252: mixLoudness({ maxTruePeakDb }) holds the ceiling as measured: a
    /// limiter that lets the true peak past it gets the master gain lowered
    /// under it, and one that can't be brought under is said, never
    /// reported as reached.
    #[test]
    fn mix_loudness_honours_the_true_peak_ceiling_as_measured() {
        let run = |stuck: bool| {
            let (f, _) = talking();
            f.host.lock().unwrap().engine = Some(Arc::new(Leaky { inner: MeasuredEngine(Mutex::default()), leak: 0.6, stuck }));
            let mut session = f.session("project");
            let placed = session.call(
                "apply_commands",
                json!({"commands":[{"type":"add_layer","id":"voice","layerType":"video","name":"Voice","from":0,"duration":10,
                    "content":{"asset":"voice-1","trim":{"v":0,"kf":[],"expr":null},"speed":{"v":1,"kf":[],"expr":null},"embeddedAudio":true}}]}),
            );
            assert_eq!(placed["isError"], false, "{placed}");
            let ran = session.call(script::TOOL, json!({"script":"return await pm.audio.mixLoudness({ target: -14, maxTruePeakDb: -1 });"}));
            assert_eq!(ran["isError"], false, "{ran}");
            result(&ran)["value"].clone()
        };
        let held = run(false);
        assert!(held["truePeakDb"].as_f64().unwrap() <= -0.95, "{held}");
        assert_eq!((held["ceiling"]["asked"].as_f64(), held["ceiling"]["met"].clone()), (Some(-1.0), json!(true)), "{held}");
        assert!(held["limiter"].as_f64().unwrap() < -1.0, "the limiter's own ceiling came down: {held}");
        let stuck = run(true);
        assert_eq!(stuck["ceiling"]["met"], false, "{stuck}");
        assert_eq!(stuck["reached"], false, "{stuck}");
        assert!(stuck["note"].as_str().unwrap().contains("dBTP"), "{stuck}");
    }

    /// A cut made by hand (split, trim, move) is recorded with its kind and
    /// reason, listed like any other, revised by recording it again, and
    /// restored.
    #[test]
    fn a_hand_cut_is_recorded_listed_revised_and_restored() {
        let (f, _) = talking();
        let mut session = f.session("project");
        let placed = session.call(
            "apply_commands",
            json!({"commands":[{"type":"add_layer","id":"voice","layerType":"video","name":"Voice","from":0,"duration":10,
                "content":{"asset":"voice-1","trim":{"v":0,"kf":[],"expr":null},"speed":{"v":1,"kf":[],"expr":null},"embeddedAudio":true}}]}),
        );
        assert_eq!(placed["isError"], false, "{placed}");
        let cut = session.call(
            script::TOOL,
            json!({"script":"const v = pm.ids.layer('voice');
const tail = await pm.timeline.split(v, 4);
await pm.timeline.trim(tail, { start: 5 });
await pm.timeline.move(tail, { at: 4 });
const id = await pm.cuts.record({ at: 4, kind: 'filler', reason: 'An um between the two thoughts.', words: 'um' });
const again = await pm.cuts.record({ at: 4, kind: 'retake', reason: 'The first try at the line.' });
return { same: id === again, cuts: await pm.cuts.list() };"}),
        );
        assert_eq!(cut["isError"], false, "{cut}");
        let out = result(&cut)["value"].clone();
        assert_eq!(out["same"], true, "{out}");
        let cuts = out["cuts"].as_array().unwrap();
        assert_eq!(cuts.len(), 1, "{out}");
        assert_eq!(cuts[0]["kind"], "retake", "{out}");
        assert_eq!(cuts[0]["reason"], "The first try at the line.", "{out}");
        assert_eq!(cuts[0]["source"], json!([4, 5]), "{out}");
        assert_eq!(cuts[0]["time"], 4, "{out}");
        let restored = session.call(
            script::TOOL,
            json!({"script":"const [c] = await pm.cuts.list();
const r = await pm.cuts.restore(c.id);
return { seconds: r.seconds, left: (await pm.cuts.list()).length };"}),
        );
        assert_eq!(restored["isError"], false, "{restored}");
        assert_eq!(result(&restored)["value"], json!({"seconds": 1, "left": 0}), "{restored}");
        // A join where nothing was left out has nothing to record.
        let none = session.call(
            script::TOOL,
            json!({"script":"const v = (await pm.layers.list()).find((l) => l.type === 'video')!;
await pm.timeline.split(v.id, 2);
return await pm.cuts.record({ at: 2, kind: 'pause', reason: 'x' });"}),
        );
        assert_eq!(none["isError"], true, "{none}");
        assert!(result(&none)["error"].as_str().unwrap().contains("Nothing was removed"), "{none}");
    }

    /// A host with no window lists the commands a script runs.
    #[test]
    fn list_commands_answers_headless_with_the_script_commands() {
        let listed = headless_commands("seek");
        assert_eq!(listed["commands"][0]["command"], "transport.seek", "{listed}");
        assert_eq!(headless_commands("")["commands"].as_array().unwrap().len(), SCRIPT_ALLOWED_COMMANDS.len());
    }
}

/// `pm.presets.saved` / `pm.presets.save`: house styles kept in the
/// profile, the open project's beside the person's.
fn script_house_call(
    args: &Value,
    project: Option<&str>,
    host_profile: Option<&std::path::Path>,
) -> Result<Value> {
    use pm_agents::skills;
    let kind = args["kind"].as_str().unwrap_or("caption");
    match args["op"].as_str() {
        Some("house") => {
            let user = match host_profile {
                Some(p) => skills::house_in(p, kind, None),
                None => skills::house(kind, None),
            }
            .map(|(s, _)| s);
            let project_style = project
                .and_then(|id| match host_profile {
                    Some(p) => skills::house_in(p, kind, Some(id)),
                    None => skills::house(kind, Some(id)),
                })
                .filter(|(_, w)| *w == "project")
                .map(|(s, _)| s);
            let uses = if project_style.is_some() { json!("project") } else if user.is_some() { json!("user") } else { Value::Null };
            Ok(json!({"kind": kind, "project": project_style, "user": user, "uses": uses}))
        }
        Some("saveHouse") => {
            let scope = args["scope"].as_str().unwrap_or("user");
            let project = match scope {
                "user" => None,
                "project" => Some(project.ok_or_else(|| Error::invalid("No project is open: save the house style for the person (scope: \"user\"), or open a project first."))?),
                other => return Err(Error::invalid(format!("scope is \"project\" or \"user\", not \"{other}\"."))),
            };
            let style = args.get("style").filter(|s| !s.is_null());
            match host_profile {
                Some(p) => skills::save_house_in(p, kind, project, style),
                None => skills::save_house(kind, project, style),
            }
            .map_err(|e| Error::invalid(e.to_string()))?;
            Ok(json!({"kind": kind, "scope": scope, "style": style.cloned().unwrap_or(Value::Null)}))
        }
        _ => Err(Error::invalid("pm.presets: use saved or save.")),
    }
}

/// `pm.skills`: list, read and (after the person's OK) learn into the
/// editing skills, from the one library Aero's `skill` tool also reads.
/// The most a page of `pm.skills.read([...])` holds: well inside a
/// script's return with whatever else the script returns.
const SKILL_PAGE: usize = pm_runtime_v8::OUTPUT_BYTES * 5 / 8;
fn script_skills_call(args: &Value) -> Result<Value> {
    use pm_agents::skills;
    let name = || {
        args["name"]
            .as_str()
            .filter(|n| skills::valid_name(n))
            .ok_or_else(|| Error::invalid("A skill name is lowercase letters, digits and dashes (pm.skills.list() names them)."))
    };
    let missing = |n: &str| Error::invalid(format!("No skill named \"{n}\". pm.skills.list() names them all."));
    match args["op"].as_str() {
        Some("list") => Ok(Value::Array(
            skills::library()
                .into_iter()
                .map(|s| json!({"name": s.name, "description": s.description, "source": s.source.name(), "bytes": s.text.len()}))
                .collect(),
        )),
        Some("read") if args["names"].is_array() || args["name"] == "all" => {
            // Several skills, a page at a time, each whole, so a read fits a
            // script's return (pages of SKILL_PAGE bytes).
            let all = skills::library();
            let names: Vec<String> = if args["name"] == "all" {
                all.iter().map(|s| s.name.to_string()).collect()
            } else {
                args["names"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|n| n.as_str().map(str::to_owned))
                    .collect()
            };
            let mut pages: Vec<String> = vec![String::new()];
            for n in &names {
                let skill = skills::find(n).ok_or_else(|| missing(n))?;
                let part = format!("# skill: {n}\n\n{}\n\n", skill.text.trim_end());
                let last = pages.last_mut().unwrap();
                if !last.is_empty() && last.len() + part.len() > SKILL_PAGE {
                    pages.push(part);
                } else {
                    last.push_str(&part);
                }
            }
            let count = pages.len();
            let page = args["page"].as_u64().unwrap_or(1).max(1) as usize;
            let mut text = pages
                .get(page - 1)
                .cloned()
                .ok_or_else(|| Error::invalid(format!("Skill reads have {count} page(s); page {page} is past the last.")))?;
            if page < count {
                text.push_str(&format!(
                    "(page {page} of {count}: the rest with pm.skills.read(names, {{ page: {} }}))\n",
                    page + 1
                ));
            }
            Ok(json!({"text": text, "page": page, "pages": count}))
        }
        Some("read") => {
            let n = name()?;
            let skill = skills::find(n).ok_or_else(|| missing(n))?;
            Ok(json!({"text": skill.text}))
        }
        Some("learn") => {
            let n = name()?;
            let preference = args["preference"].as_str().unwrap_or_default();
            skills::learn(n, preference).map_err(|e| Error::invalid(e.to_string()))?;
            Ok(json!({"learned": n}))
        }
        _ => Err(Error::invalid("pm.skills: use list, read or learn.")),
    }
}
