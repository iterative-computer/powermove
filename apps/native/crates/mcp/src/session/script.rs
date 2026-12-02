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
/// The most images one script hands back with its result.
const SHOWN_MAX: usize = 16;
/// Reads of an asset's own file that are kept: the same file read the same
/// way answers at once (`pm.media.understand` a second time).
const KEPT_READS: &[&str] = &[
    "probe_media",
    "media_waveform",
    "transcribe_media",
    "sample_media_frames",
];

/// Kept reads, by tool, arguments and the asset's file fingerprint.
fn kept() -> &'static std::sync::Mutex<std::collections::HashMap<String, Value>> {
    static KEPT: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Value>>> =
        std::sync::OnceLock::new();
    KEPT.get_or_init(Default::default)
}
fn keep(key: &str, value: &Value) {
    // Speech still running is not an answer to keep.
    if ["transcribing", "running"].contains(&value["status"].as_str().unwrap_or("")) {
        return;
    }
    let mut kept = kept().lock().unwrap();
    if kept.len() >= 512 {
        kept.clear();
    }
    kept.insert(key.to_owned(), value.clone());
}

impl McpSession {
    /// The tool as a direct MCP call.
    pub(super) fn call_script(&mut self, args: &Value) -> Value {
        self.call_script_with(args, |session, name, args| session.script_call(name, args))
    }

    /// The key of a read of an asset's own file that may be kept: the tool,
    /// its arguments and the file's fingerprint. None for anything else.
    fn read_key(&self, name: &str, args: &Value) -> Option<String> {
        if !KEPT_READS.contains(&name)
            || args.get("layerId").is_some()
            || args["target"] == "composition"
        {
            return None;
        }
        let asset = args["assetId"].as_str()?;
        let project = self.active.as_ref()?.project.clone()?;
        let document = self.host.lock().ok()?.read_document(&project).ok()?;
        let fingerprint = document["assets"][asset]["fingerprint"]
            .as_str()?
            .to_owned();
        let mut args = args.clone();
        args.as_object_mut()?.remove("_waitMs");
        Some(format!("{name}\n{fingerprint}\n{args}"))
    }

    /// `pm.show(...)`: images the script hands back with its result.
    pub(crate) fn script_show(&mut self, args: &Value) -> Result<Value> {
        for image in args["images"].as_array().into_iter().flatten() {
            if self.script_shown.len() >= SHOWN_MAX {
                return Err(Error::invalid(format!(
                    "A script hands back at most {SHOWN_MAX} images."
                )));
            }
            let (Some(data), Some(mime)) = (image["data"].as_str(), image["mimeType"].as_str())
            else {
                return Err(Error::invalid(
                    "Show frames that pm.look or pm.media returned.",
                ));
            };
            self.script_shown
                .push(json!({"type":"image","data":data,"mimeType":mime}));
        }
        Ok(json!({"shown": self.script_shown.len()}))
    }

    /// The script's result as MCP content: its text, then the images it
    /// showed.
    pub(crate) fn with_shown(&mut self, result: &Value) -> Vec<Value> {
        let text = pm_model::json::to_canonical_string(&crate::model(result));
        let mut parts = vec![json!({"type":"text","text":text})];
        parts.append(&mut self.script_shown);
        parts
    }

    /// [`Self::call_script`], with the host's own admission around each of
    /// the script's calls (the app's operation fence): `call` ends in
    /// [`Self::script_call`].
    pub fn call_script_with(
        &mut self,
        args: &Value,
        call: impl FnMut(&mut Self, &str, Value) -> Result<Value>,
    ) -> Value {
        self.script_shown.clear();
        match self.run_script(args, call) {
            Ok(result) => {
                let failed = result["ok"] == false;
                json!({"content": self.with_shown(&result), "isError": failed})
            }
            Err(error) => failure(error),
        }
    }

    /// One of a script's tool calls, as a direct call is answered: Pause is
    /// checked first, and a write the person's editing holds is settled
    /// (landed, or dropped at the script's deadline or Stop) before the
    /// script goes on.
    pub fn script_call(&mut self, name: &str, args: Value) -> Result<Value> {
        if name == SHOW {
            return self.script_show(&args);
        }
        self.wait_for_pause()?;
        let key = self.read_key(name, &args);
        if let Some(found) = key
            .as_ref()
            .and_then(|key| kept().lock().unwrap().get(key).cloned())
        {
            return Ok(found);
        }
        let result = self.dispatch(name, &args)?;
        let result = self.settle_hold().unwrap_or(result);
        if let Some(key) = key {
            keep(&key, &result);
        }
        Ok(result)
    }

    /// A script's parallel read (probe, waveform, transcription): checked
    /// exactly as a direct call is, then handed back as work to run off this
    /// thread. A tool that answers at once is a job holding its answer.
    pub fn script_start(&mut self, name: &str, args: Value) -> Result<pm_runtime_v8::Job> {
        self.wait_for_pause()?;
        let key = self.read_key(name, &args);
        if let Some(found) = key
            .as_ref()
            .and_then(|key| kept().lock().unwrap().get(key).cloned())
        {
            let value = script_value(found);
            return Ok(Box::new(move || Ok(value)));
        }
        self.defer_reads = true;
        let result = self.dispatch(name, &args);
        self.defer_reads = false;
        let deferred = self.deferred.take();
        let value = result?;
        Ok(match deferred {
            Some(job) => Box::new(move || {
                job()
                    .inspect(|value| {
                        if let Some(key) = &key {
                            keep(key, value);
                        }
                    })
                    .map(script_value)
                    .map_err(|e| e.message)
            }),
            None => {
                if let Some(key) = &key {
                    keep(key, &value);
                }
                let value = script_value(value);
                Box::new(move || Ok(value))
            }
        })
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

    /// The script's time is up.
    pub(crate) fn script_late(&self) -> bool {
        self.script_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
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

    /// Runs a script whose tool calls `call` answers.
    pub(crate) fn run_script(
        &mut self,
        args: &Value,
        mut call: impl FnMut(&mut Self, &str, Value) -> Result<Value>,
    ) -> Result<Value> {
        let mut script = match self.plan_script(args, None, &|_| true)? {
            Plan::Answer(value) => return Ok(value),
            Plan::Run(script) => script,
        };
        let session = std::cell::RefCell::new(&mut *self);
        let run = script.run(
            &mut |name, args| call(&mut session.borrow_mut(), name, args).map_err(|e| e.message),
            &mut |name, args| {
                session
                    .borrow_mut()
                    .script_start(name, args)
                    .map_err(|e| e.message)
            },
        );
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
        catalog::validate_schema(&script::spec()["inputSchema"], args)?;
        let registry = self.script_registry();
        if let Some(types) = args["types"].as_array() {
            if args.get("script").is_some() {
                return Err(Error::invalid("Pass script or types, not both."));
            }
            let mut out = vec![];
            for name in types.iter().filter_map(Value::as_str) {
                out.push(script::topic(&registry, name).map_err(Error::invalid)?);
            }
            return Ok(Plan::Answer(json!({"declarations": out.join("\n\n")})));
        }
        let source = args["script"]
            .as_str()
            .ok_or_else(|| Error::invalid("Pass script, or types to read declarations."))?
            .to_owned();
        let wrapped = format!("async function __main() {{{source}\n}}");
        let started = Instant::now();
        let found = pm_runtime_v8::type_check(&script::declarations(&registry), &wrapped)
            .map_err(Error::invalid)?;
        let checked_ms = started.elapsed().as_millis() as u64;
        if !found.is_empty() {
            return Ok(Plan::Answer(type_errors(&found, checked_ms)));
        }
        let label = args["label"]
            .as_str()
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .unwrap_or("Run script")
            .to_owned();
        let session = self
            .active
            .as_ref()
            .ok_or_else(|| Error::invalid("Call start_session before using Powermove tools."))?;
        let (project, document) = (session.project.clone(), session.document);
        let had_transaction = session.transaction.is_some();
        let start = match &project {
            Some(id) => {
                let mut host = Automation::fenced(&self.host, document)?;
                Some((host.history_mark(id, self.writer)?, host.revision(id)?))
            }
            None => None,
        };
        // The watchdog ends the script when its run ends (Stop, or the run's
        // grant expires).
        let grants = self
            .host
            .lock()
            .ok()
            .and_then(|host| host.agent_grants.clone());
        let token = self.agent_token.clone();
        let stop: Box<dyn Fn() -> bool + Send> = Box::new(move || {
            halt.as_ref()
                .is_some_and(|halt| halt.load(std::sync::atomic::Ordering::Acquire))
                || token
                    .as_deref()
                    .zip(grants.as_ref())
                    .is_some_and(|(token, grants)| grants(token).is_none())
        });
        let wall = Duration::from_secs(args["timeoutSeconds"].as_u64().unwrap_or(DEFAULT_SECONDS));
        self.script_deadline = Some(Instant::now() + wall);
        Ok(Plan::Run(Script {
            source,
            api: ScriptApi {
                library: script::library(&registry),
                tools: script::script_tools(allowed),
            },
            checked_ms,
            label,
            project,
            document,
            had_transaction,
            start,
            limits: ScriptLimits {
                wall,
                ..ScriptLimits::default()
            },
            stop: Some(stop),
        }))
    }

    /// Makes everything the script changed one Undo step, and reports.
    pub(crate) fn settle_script(&mut self, script: Script, run: ScriptRun) -> Result<Value> {
        // Nothing the script asked for lands after it: a write still held
        // is dropped now.
        self.script_deadline = Some(Instant::now());
        self.settle_hold();
        self.script_deadline = None;
        let mut changed = false;
        let mut grouping = Grouping::None;
        if let (Some(id), Some((mark, before))) = (&script.project, script.start) {
            let mut host = Automation::fenced(&self.host, script.document)?;
            let now = host.revision(id)?;
            changed = now != before;
            if changed {
                let label = format!("Agent · {}", script.label);
                // `None` when the mark left the history (it is full) or the
                // person undid or is mid-drag; a step named "(cont.)" on top
                // means another edit split the script's changes.
                let squashed = host.squash_segments(id, &mark, &label).ok().flatten();
                grouping = match (squashed, host.undo_label(id)?) {
                    (None, _) => Grouping::None,
                    (Some(_), Some(top)) if top == label => Grouping::One,
                    (Some(_), Some(top)) if top == format!("{label} (cont.)") => Grouping::Split,
                    (Some(_), _) => Grouping::Under,
                };
                drop(host);
                if !script.had_transaction
                    && let Some(tx) = self.active.as_mut().and_then(|s| s.transaction.as_mut())
                {
                    tx.label = script.label.clone();
                }
            }
        }
        let mut result = outcome(run, changed, grouping, &script.label);
        result["typeCheckMs"] = json!(script.checked_ms);
        Ok(result)
    }
}

/// A script that did not type-check: each error at its line, and nothing ran.
fn type_errors(found: &[pm_runtime_v8::Diagnostic], checked_ms: u64) -> Value {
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
            format!("Line {}:{column}: {}", d.line, d.message)
        })
        .collect();
    json!({"ok": false, "error": format!("The script did not type-check:\n{}", errors.join("\n")),
        "note": "Nothing ran. Fix these and run again; types: [\"overview\"] lists every pm function, effect and preset.",
        "calls": "none", "changed": false, "typeCheckMs": checked_ms})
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
    Run(Script),
}
pub(crate) struct Script {
    source: String,
    api: ScriptApi,
    checked_ms: u64,
    label: String,
    project: Option<String>,
    document: Option<u64>,
    had_transaction: bool,
    start: Option<(ActorHistoryMark, u64)>,
    limits: ScriptLimits,
    stop: Option<Box<dyn Fn() -> bool + Send>>,
}
impl Script {
    pub(crate) fn run(
        &mut self,
        call: &mut pm_runtime_v8::Call<'_>,
        start: &mut pm_runtime_v8::Start<'_>,
    ) -> ScriptRun {
        let mut data = |name: &str, args: Value| call(name, args).map(script_value);
        pm_runtime_v8::run_script(
            &self.source,
            &self.api,
            &self.limits,
            &mut data,
            Some(start),
            self.stop.take(),
        )
    }
}

/// What a script gets back: media tools answer with MCP content parts
/// (`[{type:"text",text:"{…}"}, {type:"image",…}]`); a script gets the data in
/// the text part, with the images under `__images` (the pm library turns
/// them into frame handles a script can `pm.show`).
pub(crate) fn script_value(value: Value) -> Value {
    let Some(parts) = value
        .as_array()
        .filter(|parts| !parts.is_empty() && parts.iter().all(|part| part["type"].is_string()))
    else {
        return value;
    };
    let images: Vec<Value> = parts
        .iter()
        .filter(|part| part["type"] == "image")
        .map(|part| json!({"data": part["data"], "mimeType": part["mimeType"]}))
        .collect();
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

fn outcome(run: ScriptRun, changed: bool, grouping: Grouping, label: &str) -> Value {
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
    result["changed"] = json!(changed);
    let undo = match grouping {
        Grouping::One => format!("One Undo step: Agent · {label}."),
        Grouping::Under => format!("One Undo step (Agent · {label}), under a later edit."),
        Grouping::Split => format!("Another edit landed while the script ran, so its changes are more than one Undo step (Agent · {label}, then “(cont.)”)."),
        Grouping::None => "The script's changes are not grouped: the person undid or was dragging meanwhile, or the history is full. Undo takes them back step by step.".into(),
    };
    if changed {
        result["undo"] = json!(undo);
    }
    if let Some(failure) = &run.failure {
        result["error"] = json!(failure.to_string());
        if matches!(failure, ScriptFailure::Compile(_)) {
            result["note"] = json!("Nothing ran.");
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
    fn a_throw_reports_what_completed_and_keeps_it_as_one_step() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"await pm.layers.add('solid');\nawait pm.layers.add('solid');\ntext('two added');\nthrow new Error('stop here');"}),
        );
        assert_eq!(ran["isError"], true);
        let out = result(&ran);
        assert_eq!(out["error"], "Line 4: Error: stop here");
        assert_eq!(out["text"], "two added");
        assert_eq!(out["calls"], "apply_commands ×2");
        assert_eq!(out["changed"], true);
        assert!(out["note"].as_str().unwrap().contains("stay applied"));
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

    /// pm.compositions.use points every later read and edit at another
    /// composition without opening it; null goes back.
    #[test]
    fn a_script_works_inside_another_composition_with_use() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"const v = await pm.compositions.add({ name: 'Vertical', width: 1080, height: 1920 });\npm.compositions.use(v);\nawait pm.layers.add('solid', { name: 'In vertical' });\nconst inside = (await pm.layers.list()).map((l) => l.name);\nconst size = (await pm.project.state()).composition.height;\npm.compositions.use(null);\nreturn { inside, size, open: (await pm.layers.list()).length, all: (await pm.compositions.list()).length };"}),
        );
        assert_eq!(ran["isError"], false, "{ran}");
        let out = result(&ran);
        assert_eq!(out["value"]["inside"], json!(["In vertical"]), "{out}");
        assert_eq!(out["value"]["size"], 1920, "{out}");
        assert_eq!(out["value"]["open"], 0, "{out}");
        assert_eq!(out["value"]["all"], 2, "{out}");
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
        let parts = json!([{"type":"text","text":"{\"silences\":[[1,2]]}"},{"type":"image","data":"x","mimeType":"image/png"}]);
        assert_eq!(
            script_value(parts),
            json!({"silences":[[1,2]],"__images":[{"data":"x","mimeType":"image/png"}]})
        );
        assert_eq!(script_value(json!([1, 2])), json!([1, 2]));
        assert_eq!(script_value(json!({"layers":[]})), json!({"layers":[]}));
    }

    #[test]
    fn the_call_summary_counts_and_flags_failures() {
        let calls =
            [("a", true), ("b", true), ("b", true), ("b", false)].map(|(n, ok)| (n.to_owned(), ok));
        assert_eq!(summary(&calls), "a, b ×3 (1 failed)");
        assert_eq!(summary(&[]), "none");
    }
}
