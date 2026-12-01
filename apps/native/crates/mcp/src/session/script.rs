//! `run_script` on a session: the script's tool calls are this session's own
//! calls (same access, grant, staging and co-edit rules), and its project
//! changes become one Undo step.
use super::*;
use crate::script::{self, DEFAULT_SECONDS};
use pm_runtime_v8::{ScriptFailure, ScriptLimits, ScriptRun};
use std::time::Duration;

impl McpSession {
    pub(crate) fn scripts_enabled(&self) -> bool {
        self.host.lock().is_ok_and(|host| host.scripts_enabled())
    }

    /// The tool as a direct MCP call: absent while the setting is off.
    pub(super) fn call_script(&mut self, args: &Value) -> Value {
        if !self.scripts_enabled() {
            return failure(Error::invalid(format!(
                "Unknown Powermove tool: {}",
                script::TOOL
            )));
        }
        match self.run_script(args, |session, name, args| session.dispatch(name, &args)) {
            Ok(result) if result["ok"] == false => {
                json!({"content":[{"type":"text","text":result.to_string()}],"isError":true})
            }
            Ok(result) => success(result),
            Err(error) => failure(error),
        }
    }

    /// Runs a script whose tool calls `call` answers (the session's own dispatch).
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
        Ok(Plan::Run(Script {
            source,
            label,
            project,
            document,
            had_transaction,
            start,
            limits: ScriptLimits {
                wall: Duration::from_secs(
                    args["timeoutSeconds"].as_u64().unwrap_or(DEFAULT_SECONDS),
                ),
                ..ScriptLimits::default()
            },
            stop: Some(stop),
        }))
    }

    /// Makes everything the script changed one Undo step, and reports.
    pub(crate) fn settle_script(&mut self, script: Script, run: ScriptRun) -> Result<Value> {
        let mut changed = false;
        if let (Some(id), Some((mark, before))) = (&script.project, script.start) {
            let mut host = Automation::fenced(&self.host, script.document)?;
            let now = host.revision(id)?;
            changed = now != before;
            if changed {
                // Refused only when the person undid meanwhile: their Undo wins.
                host.squash_segments(id, &mark, &format!("Agent · {}", script.label))
                    .ok();
                drop(host);
                if !script.had_transaction
                    && let Some(tx) = self.active.as_mut().and_then(|s| s.transaction.as_mut())
                {
                    tx.label = script.label.clone();
                }
            }
        }
        Ok(outcome(run, changed, &script.label))
    }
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

fn outcome(run: ScriptRun, changed: bool, label: &str) -> Value {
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
    if changed {
        result["undo"] = json!(format!("One Undo step: Agent · {label}"));
    }
    if let Some(failure) = &run.failure {
        result["error"] = json!(failure.to_string());
        if matches!(failure, ScriptFailure::Compile(_)) {
            result["note"] = json!("Nothing ran.");
        } else if changed {
            result["note"] = json!(
                "Changes made before the error stay applied, as one Undo step. Read the project before retrying."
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
        assert_eq!(out["undo"], "One Undo step: Agent · Add three solids");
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
        assert!(out["note"].as_str().unwrap().contains("one Undo step"));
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
