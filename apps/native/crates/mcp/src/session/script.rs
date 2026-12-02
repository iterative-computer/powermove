//! `run_script` on a session: the script's tool calls are this session's own
//! calls (same access, grant, staging and co-edit rules), and its project
//! changes become one Undo step.
use super::*;
use crate::script::{self, DEFAULT_SECONDS};
use pm_runtime_v8::{ScriptFailure, ScriptLimits, ScriptRun};
use std::time::{Duration, Instant};

/// A script's speech calls wait at most this long, so Stop and the time
/// limit reach the script between them; it calls again while they run.
const SCRIPT_WAIT: Duration = Duration::from_secs(5);
const OFF: &str = "Agent Scripts was turned off in Settings › Experimental, so the script stopped.";

impl McpSession {
    pub(crate) fn scripts_enabled(&self) -> bool {
        self.host.lock().is_ok_and(|host| host.scripts_enabled())
    }

    /// The tool as a direct MCP call: absent while the setting is off.
    pub(super) fn call_script(&mut self, args: &Value) -> Value {
        self.call_script_with(args, |session, name, args| session.script_call(name, args))
    }

    /// [`Self::call_script`], with the host's own admission around each of
    /// the script's calls (the app's operation fence): `call` ends in
    /// [`Self::script_call`].
    pub fn call_script_with(
        &mut self,
        args: &Value,
        call: impl FnMut(&mut Self, &str, Value) -> Result<Value>,
    ) -> Value {
        if !self.scripts_enabled() {
            return failure(Error::invalid(format!(
                "Unknown Powermove tool: {}",
                script::TOOL
            )));
        }
        match self.run_script(args, call) {
            Ok(result) if result["ok"] == false => {
                json!({"content":[{"type":"text","text":result.to_string()}],"isError":true})
            }
            Ok(result) => success(result),
            Err(error) => failure(error),
        }
    }

    /// One of a script's tool calls, as a direct call is answered: the
    /// switch and Pause are checked first, and a write the person's editing
    /// holds is settled (landed, or dropped at the script's deadline or Stop)
    /// before the script goes on.
    pub fn script_call(&mut self, name: &str, args: Value) -> Result<Value> {
        if !self.scripts_enabled() {
            return Err(Error::invalid(OFF));
        }
        self.wait_for_pause()?;
        let result = self.dispatch(name, &args)?;
        Ok(self.settle_hold().unwrap_or(result))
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
        let mut script = match self.plan_script(args, None)? {
            Plan::Answer(value) => return Ok(value),
            Plan::Run(script) => script,
        };
        let run = script.run(&mut |name, args| call(self, name, args).map_err(|e| e.message));
        self.settle_script(script, run)
    }

    /// Checks the arguments and the session, and marks where the script's
    /// changes start. `halt` also ends the script (Aero's Stop).
    pub(crate) fn plan_script(
        &mut self,
        args: &Value,
        halt: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> Result<Plan> {
        self.check_agent_grant()?;
        if self.closed {
            return Err(Error::invalid("This MCP connection is closed."));
        }
        catalog::validate_schema(&script::spec()["inputSchema"], args)?;
        if let Some(types) = args["types"].as_array() {
            if args.get("script").is_some() {
                return Err(Error::invalid("Pass script or types, not both."));
            }
            let names: Vec<String> = types
                .iter()
                .filter_map(|t| t.as_str().map(str::to_owned))
                .collect();
            return Ok(Plan::Answer(
                json!({"declarations": script::declarations(&names)}),
            ));
        }
        let source = args["script"]
            .as_str()
            .ok_or_else(|| Error::invalid("Pass script, or types to read declarations."))?
            .to_owned();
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
        Ok(outcome(run, changed, grouping, &script.label))
    }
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
    label: String,
    project: Option<String>,
    document: Option<u64>,
    had_transaction: bool,
    start: Option<(ActorHistoryMark, u64)>,
    limits: ScriptLimits,
    stop: Option<Box<dyn Fn() -> bool + Send>>,
}
impl Script {
    pub(crate) fn run(&mut self, call: &mut pm_runtime_v8::Call<'_>) -> ScriptRun {
        let tools = script::script_tools();
        let mut data = |name: &str, args: Value| call(name, args).map(script_value);
        pm_runtime_v8::run_script(
            &self.source,
            &tools,
            &self.limits,
            &mut data,
            self.stop.take(),
        )
    }
}

/// What a script gets back: media tools answer with MCP content parts
/// (`[{type:"text",text:"{…}"}, {type:"image",…}]`); a script gets the data in
/// the text part, with how many images it left out.
fn script_value(value: Value) -> Value {
    let Some(parts) = value
        .as_array()
        .filter(|parts| !parts.is_empty() && parts.iter().all(|part| part["type"].is_string()))
    else {
        return value;
    };
    let images = parts.iter().filter(|part| part["type"] == "image").count();
    let texts: Vec<&str> = parts
        .iter()
        .filter_map(|part| part["text"].as_str())
        .collect();
    let mut data = match texts.as_slice() {
        [one] => serde_json::from_str(one).unwrap_or_else(|_| json!({"text": one})),
        _ => json!({"text": texts.join("\n")}),
    };
    if images > 0 && data.is_object() {
        data["imagesOmitted"] = json!(images);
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
    use pm_kernel::state::{StateOp, StateTransaction};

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
        fn scripts(&self, on: bool) {
            let mut host = self.host.lock().unwrap();
            host.kernel_mut()
                .state_transaction(StateTransaction {
                    ops: vec![StateOp::Setting {
                        key: script::SETTING.into(),
                        value: Some(crate::model(&json!(on))),
                    }],
                    ..Default::default()
                })
                .unwrap();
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
    const THREE_SOLIDS: &str = "for (const name of ['a', 'b', 'c']) {\n  await pm.apply_commands({commands: [{type: 'add_layer', layerType: 'solid', name}]});\n}\nconst state = await pm.get_project_state({indexOnly: true});\nreturn state.layerCount ?? state.layers.length;";

    #[test]
    fn the_setting_shows_and_hides_the_tool() {
        let f = Fixture::new();
        let mut session = f.session("project");
        let listed = |session: &McpSession| {
            session
                .tools()
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == script::TOOL)
        };
        assert!(!listed(&session));
        let refused = session.call(script::TOOL, json!({"script":"return 1"}));
        assert_eq!(refused["isError"], true);
        assert_eq!(
            refused["content"][0]["text"],
            "Unknown Powermove tool: run_script"
        );
        f.scripts(true);
        assert!(listed(&session));
        let ran = session.call(script::TOOL, json!({"script":"return 1 + 1"}));
        assert_eq!(ran["isError"], false, "{ran}");
        assert_eq!(result(&ran)["value"], 2);
        f.scripts(false);
        assert!(!listed(&session));
        assert_eq!(
            session.call(script::TOOL, json!({"script":"return 1"}))["isError"],
            true
        );
    }

    #[test]
    fn a_script_cannot_do_more_than_its_session_could() {
        let f = Fixture::new();
        f.scripts(true);
        let mut session = f.session("editor");
        let before = f.revision();
        // A direct call is refused...
        let direct = session.call(
            "apply_commands",
            json!({"commands":[{"type":"add_layer","layerType":"solid"}]}),
        );
        assert_eq!(direct["isError"], true);
        let refusal = direct["content"][0]["text"].as_str().unwrap().to_owned();
        // ...and so is the same call from a script, with the same words.
        let ran = session.call(
            script::TOOL,
            json!({"script":"const s = await pm.get_project_state({indexOnly: true});\ntext('read', s.revision);\nawait pm.apply_commands({commands: [{type: 'add_layer', layerType: 'solid'}]});"}),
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
        // Tools outside the script set are refused even when the session has them.
        let mut editor = f.session("project");
        let ran = editor.call(
            script::TOOL,
            json!({"script":"await pm.finish_session({commit: true})"}),
        );
        assert!(
            result(&ran)["error"]
                .as_str()
                .unwrap()
                .contains("pm.finish_session is not a function"),
            "{ran}"
        );
    }

    #[test]
    fn the_whole_script_is_one_undo_step() {
        let f = Fixture::new();
        f.scripts(true);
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
        f.scripts(true);
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"await pm.apply_commands({commands: [{type: 'add_layer', layerType: 'solid'}]});\nawait pm.apply_commands({commands: [{type: 'add_layer', layerType: 'solid'}]});\ntext('two added');\nthrow new Error('stop here');"}),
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
    fn types_returns_declarations_from_the_catalog() {
        let f = Fixture::new();
        f.scripts(true);
        let mut session = f.session("project");
        let typed = session.call(script::TOOL, json!({"types":["edit_video"]}));
        let declarations = result(&typed)["declarations"].as_str().unwrap().to_owned();
        assert_eq!(declarations, script::declarations(&["edit_video".into()]));
        assert!(declarations.contains("edit_video(args: {"));
        let unknown = session.call(script::TOOL, json!({"types":["start_session"]}));
        assert_eq!(unknown["isError"], true);
    }

    fn set_scripts(host: &Arc<Mutex<Automation>>, on: bool) {
        host.lock()
            .unwrap()
            .kernel_mut()
            .state_transaction(StateTransaction {
                ops: vec![StateOp::Setting {
                    key: script::SETTING.into(),
                    value: Some(crate::model(&json!(on))),
                }],
                ..Default::default()
            })
            .unwrap();
    }

    /// Turning the switch off stops a script that is already running, at
    /// its next call.
    #[test]
    fn turning_the_switch_off_stops_a_running_script() {
        let f = Fixture::new();
        f.scripts(true);
        let mut session = f.session("project");
        let host = f.host.clone();
        let flip = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            set_scripts(&host, false);
        });
        let ran = session.call(
            script::TOOL,
            json!({"script":"for (;;) { const t = Date.now(); while (Date.now() - t < 20) {} await pm.get_project_state({indexOnly: true}); }","timeoutSeconds":5}),
        );
        flip.join().unwrap();
        let error = result(&ran)["error"].as_str().unwrap().to_owned();
        assert!(error.contains("Agent Scripts was turned off"), "{error}");
    }

    /// Another writer's edit in the middle splits the script's changes: the
    /// result says so instead of claiming one step.
    #[test]
    fn an_edit_in_the_middle_is_reported_as_a_split() {
        let f = Fixture::new();
        f.scripts(true);
        let mut session = f.session("project");
        let host = f.host.clone();
        let mut calls = 0;
        let out = session
            .run_script(
                &json!({"script":"await pm.apply_commands({commands: [{type: 'add_layer', layerType: 'solid'}]});\nawait pm.get_project_state({indexOnly: true});\nawait pm.apply_commands({commands: [{type: 'add_layer', layerType: 'solid'}]});","label":"Two"}),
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

    /// Project memory notes are not part of Undo, so a script can't write them.
    #[test]
    fn project_memory_stays_a_direct_call() {
        let f = Fixture::new();
        f.scripts(true);
        let mut session = f.session("project");
        let ran = session.call(
            script::TOOL,
            json!({"script":"await pm.project_memory({action: 'add', note: 'x'})"}),
        );
        assert_eq!(ran["isError"], true);
        assert!(
            result(&ran)["error"]
                .as_str()
                .unwrap()
                .contains("not a function"),
            "{ran}"
        );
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
        f.scripts(true);
        let speech = Arc::new(SlowSpeech(Mutex::default()));
        f.host.lock().unwrap().speech = Some(speech.clone());
        let mut session = f.session("project");
        session.call("transcribe_media", json!({"assetId":"a"}));
        session.call(
            script::TOOL,
            json!({"script":"return (await pm.transcribe_media({assetId: 'a'})).status"}),
        );
        let seen = speech.0.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert!(
            seen[0].get("_waitMs").is_none(),
            "a direct call waits its usual time"
        );
        assert!(
            seen[1]["_waitMs"].as_u64().is_some_and(|ms| ms <= 5000),
            "{}",
            seen[1]
        );
        let late = session.call(
            script::TOOL,
            json!({"script":"await pm.generate_captions({layerIds: ['x']})","timeoutSeconds":1}),
        );
        assert_eq!(late["isError"], true);
        assert_eq!(
            f.layers(),
            0,
            "captions landed after the script's time: {late}"
        );
    }

    #[test]
    fn media_results_reach_scripts_as_their_data() {
        let parts = json!([{"type":"text","text":"{\"silences\":[[1,2]]}"},{"type":"image","data":"x","mimeType":"image/png"}]);
        assert_eq!(
            script_value(parts),
            json!({"silences":[[1,2]],"imagesOmitted":1})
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
        assert!(script::SCRIPT_TOOLS.contains(&"edit_video"));
    }
}
