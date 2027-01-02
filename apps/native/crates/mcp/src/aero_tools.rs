//! In-process Aero calls to the same tool bodies used by MCP.
use super::*;
use crate::extensions::{self, Stage};
use pm_agents::aero::{Failing, Failure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path},
    sync::atomic::{AtomicBool, Ordering},
};

/// The bound project was closed, or reopened as another document.
const GONE: &str = "The project this Aero session works on was closed or replaced, so nothing more was changed. Ask the user to reopen it and start a new turn.";
/// The person pressed Stop: nothing new starts.
const HALTED: &str = "The turn was stopped before this tool changed anything.";
/// Another writer changed the project while a script ran: what changed is
/// partly theirs, so nothing found is the model's to repair, and an Undo
/// could take back their work, so the script's edits stay.
const INTERLEAVED: &str = "Another editor changed the project while this script ran. Its edits are kept (one Undo takes them back) but weren't checked, and nothing the other editor did is yours to repair. Read the project again before continuing.";
/// The project check couldn't run around an edit.
const UNCHECKED: &str = "The project check couldn't run for this edit, so it wasn't kept. Read the project again and retry.";
/// An edit the kernel can't take back (it lands in a composition by id: raw
/// ops, PM-734) is never refused; what it introduced is the model's.
const KEPT_WITH_PROBLEMS: &str = "This edit introduced the problems listed in problems. It is applied (one Undo takes it back): fix them, or undo the edit, before finishing.";

#[path = "aero_tools/consent.rs"]
mod consent;
#[path = "aero_tools/files.rs"]
mod files;
/// A script's work on its session's staged extension files.
pub(crate) fn staged_file(
    stage: &crate::extensions::Stage,
    published: &std::collections::BTreeSet<String>,
    op: &str,
    args: &Value,
) -> Result<Value> {
    use crate::extensions::parts;
    let path = args["path"].as_str().unwrap_or("");
    let source = |path: &str| -> Result<String> {
        let file = files::call(stage, "read", &json!({"path": path}))?;
        Ok(file["text"].as_str().unwrap_or_default().to_owned())
    };
    // A folder's own files, without a fork's untouched originals.
    let inside = || -> Result<Vec<String>> {
        let items = files::call(stage, "list", &json!({"path": path}))?;
        Ok(items["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["path"].as_str())
            .filter(|path| !path.split('/').any(|part| part.starts_with('.')))
            .map(str::to_owned)
            .collect())
    };
    match op {
        "list" => files::call(stage, op, args),
        "read" => match args["parts"].as_array() {
            Some(wanted) => Ok(json!({"path": path, "text": parts::read(path, &source(path)?, wanted)?})),
            None => files::call(stage, op, args),
        },
        "write" => {
            files::call(stage, op, args)?;
            Ok(parts::report(path, args["text"].as_str().unwrap_or_default()))
        }
        "edit" => {
            let edits = args["edits"].as_array().ok_or_else(|| Error::invalid("Pass a list of edits."))?;
            let before = source(path)?;
            let (text, failed) = parts::edit(path, &before, edits);
            if text != before {
                files::call(stage, "write", &json!({"path": path, "text": text}))?;
            }
            let mut out = parts::report(path, &text);
            if !failed.is_empty() {
                out["failed"] = json!(failed);
            }
            Ok(out)
        }
        // A file's parts in full, or every file of an extension by its own.
        "map" => {
            if path.contains('/') && parts::is_code(path) {
                return Ok(json!({"text": parts::map(path, &source(path)?, true)}));
            }
            let mut text = String::new();
            for file in inside()?.iter().filter(|file| parts::is_code(file)) {
                text.push_str(&parts::map(file, &source(file)?, false));
            }
            Ok(json!({"text": text}))
        }
        "search" => {
            let wanted = args["text"]
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| Error::invalid("Say what text to find."))?;
            let files = if path.contains('/') && parts::is_code(path) { vec![path.to_owned()] } else { inside()? };
            let mut text = String::new();
            let mut left = 60;
            for file in files.iter().filter(|file| parts::is_code(file)) {
                text.push_str(&parts::search(file, &source(file)?, wanted, &mut left));
            }
            Ok(json!({"text": text}))
        }
        "changes" => {
            let asked = args["extensions"].as_array().cloned().unwrap_or_default();
            let (changes, drafts) = crate::extensions::requested(stage, &asked, published)?;
            Ok(json!({"changes": changes, "drafts": drafts}))
        }
        _ => Err(Error::invalid("Choose read, write, edit, map, search or list.")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input<'a> {
    pub op: &'a str,
    pub revision: Option<u64>,
    #[serde(default)]
    pub args: Value,
}

pub struct Tools {
    session: McpSession,
    pub(crate) check_edits: bool,
    project: String,
    access: pm_agents::Access,
    origin: pm_kernel::Snapshot,
    /// What this turn's own verified edits introduced, by composition. The
    /// gate holds the model to these alone: the project's older findings and
    /// whatever the person changed meanwhile are the person's.
    own: BTreeMap<String, Owned>,
    own_revision: u64,
    undo_safe: bool,
    changed_extensions: BTreeMap<String, String>,
    plan_path: PathBuf,
    plan: Vec<PlanItem>,
    stage_path: PathBuf,
    halt: Arc<AtomicBool>,
    /// True while a script is executing: edits skip per-edit `check_project`
    /// and check once when the script commits.
    in_script: bool,
    /// Pre-script `check_project` baselines per composition touched by the
    /// running script: (findings_before, stride).
    script_baselines: BTreeMap<String, (Value, Option<usize>)>,
    /// The revision the running script's latest write produced, and whether
    /// another writer landed between one of its writes and the next read.
    script_written: Option<u64>,
    script_interleaved: bool,
    /// The session's interface revision when this turn began: interface
    /// changes made by earlier turns are not this turn's to verify.
    ui_turn_base: u64,
    /// Runs between an edit's write and its check (tests: a competing
    /// writer, a project closed mid-edit).
    #[cfg(test)]
    pub(crate) after_write: Option<AfterWrite>,
    /// Runs before each of a script's calls (tests: the person edits
    /// between two scripted edits).
    #[cfg(test)]
    pub(crate) before_script_call: Option<AfterWrite>,
}

/// A composition's findings the turn's own edits introduced, and the
/// sampling stride of its first check (one grid for every comparison).
#[derive(Default)]
struct Owned {
    stride: Option<usize>,
    issues: Vec<Value>,
}

#[cfg(test)]
type AfterWrite = Box<dyn FnMut(&Arc<Mutex<Automation>>) + Send>;

/// The stage's baseline, kept beside it so a later turn resumes the same
/// tree instead of a fresh copy that would drop its drafts.
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct SavedStage {
    project: String,
    baseline: BTreeMap<String, String>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct PlanItem {
    id: String,
    behavior: String,
    check: Check,
    #[serde(default)]
    done: bool,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Check {
    Project,
    State { pointer: String, equals: Value },
}

impl Tools {
    pub fn open(
        host: Arc<Mutex<Automation>>,
        project: &str,
        expected: Option<u64>,
        scope: &Path,
        access: pm_agents::Access,
        token: Option<&str>,
    ) -> Result<Self> {
        let mut session = McpSession::new(host);
        session.aero_project = Some(project.into());
        session.bypass_hold = true;
        if let Some(token) = token {
            session.set_agent_run(token);
        }
        session.start(&json!({"prompt":"Aero project tools"}))?;
        let active = session.active.as_mut().unwrap();
        let guard = Automation::fenced(&session.host, active.document)?;
        assert_project(active, &guard, project)?;
        let origin = guard.original_view(project)?.snapshot;
        let revision = origin.revision;
        if expected.is_some_and(|expected| expected != revision) {
            return Err(Error::conflict(format!(
                "The request names revision {}, but the project is at {revision}. Read the current revision and retry.",
                expected.unwrap()
            )));
        }
        let stage_path = scope.join("stage.json");
        if !access.confined()
            && let Some(host) = guard.extensions.as_deref()
        {
            let staging = scope.join("extensions");
            let saved = match fs::read(&stage_path) {
                Ok(bytes) => Some(serde_json::from_slice::<SavedStage>(&bytes).map_err(|e| {
                    Error::invalid(format!("Read Aero's saved extension stage: {e}"))
                })?),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            let stage = match saved {
                Some(saved) if saved.project == project && staging.is_dir() => {
                    extensions::resume(host, &staging, project, &active.run, saved.baseline)?
                }
                _ => extensions::prepare(host, &staging, project, &active.run)?,
            };
            save_stage(&stage_path, &stage)?;
            active.stage = Some(stage);
        }
        let plan_path = scope.join("plan.json");
        let plan = match fs::read(&plan_path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| Error::invalid(format!("Read Aero's saved plan: {e}")))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        drop(guard);
        Ok(Self {
            session,
            check_edits: true,
            project: project.into(),
            access,
            origin,
            own: BTreeMap::new(),
            own_revision: revision,
            undo_safe: true,
            changed_extensions: BTreeMap::new(),
            plan_path,
            plan,
            stage_path,
            halt: Arc::new(AtomicBool::new(false)),
            in_script: false,
            script_baselines: BTreeMap::new(),
            script_written: None,
            script_interleaved: false,
            ui_turn_base: 0,
            #[cfg(test)]
            after_write: None,
            #[cfg(test)]
            before_script_call: None,
        })
    }

    /// The flag the harness sets when the person presses Stop.
    pub fn halt_flag(&mut self, flag: Arc<AtomicBool>) {
        self.halt = flag;
    }

    fn halted(&self) -> Result<()> {
        if self.halt.load(Ordering::Acquire) {
            return Err(Error::invalid(HALTED));
        }
        Ok(())
    }

    /// The session's document is still the open one: a closed or reopened
    /// project ends the run's changes with a terminal conflict.
    fn bound(&self) -> Result<()> {
        let document = self.active()?.document;
        let host = Automation::fenced(&self.session.host, None)?;
        match host.view(&self.project) {
            Ok(view) if Some(view.document) == document => Ok(()),
            _ => Err(Error::conflict(GONE)),
        }
    }

    fn active(&self) -> Result<&Active> {
        self.session
            .active
            .as_ref()
            .ok_or_else(|| Error::conflict(GONE))
    }

    fn active_mut(&mut self) -> Result<&mut Active> {
        self.session
            .active
            .as_mut()
            .ok_or_else(|| Error::conflict(GONE))
    }

    pub fn context(&mut self) -> Result<Value> {
        let mut state = self.session.dispatch(
            "get_project_state",
            &json!({
                "indexOnly":true,"layerLimit":20
            }),
        )?;
        Ok(json!({
            "composition": state["composition"].take(),
            "layers": state["layers"].take(),
            "layerCount": state["layerCount"].take(),
        }))
    }

    /// A call Aero's model makes. It reaches only the tools
    /// [`pm_agents::agent_surface`] lists for Aero, the same set an MCP
    /// agent sees: any other op (an older thread's `edit`, `export video`, a
    /// panel or extension op) runs only as a script's `pm` call.
    pub fn call(
        &mut self,
        tool: &str,
        input: &str,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Value> {
        self.session.follow_the_person();
        let mut input = parse(tool, input)?;
        if tool == "look"
            && matches!(
                input.op,
                "window" | "toolbar" | "home" | "recents" | "trash" | "store" | "editor"
            )
        {
            let mut next = input.args.as_object().cloned().unwrap_or_default();
            next.entry("panelId").or_insert_with(|| json!(input.op));
            input.args = Value::Object(next);
            input.op = "panel";
        }
        if !pm_agents::agent_surface::aero_lists(tool, input.op) {
            let ops = pm_agents::agent_surface::aero_ops(tool);
            if ops.is_empty() || ROUTES.iter().any(|(t, o, _)| *t == tool && *o == input.op) {
                return Err(Error::invalid(pm_agents::agent_surface::script_only(
                    tool, input.op,
                )));
            }
            return Err(Error::invalid(format!(
                "Choose {tool} op {}.",
                ops.join(", ")
            )));
        }
        self.run(tool, input, approve)
    }

    /// One of a script's project reads (`get_project_state`, `get_timeline`,
    /// `list_media`...) as Aero runs it: the op it maps to, stamped with the
    /// revision its data belongs to. Only reads: anything else is refused.
    pub fn script_read(&mut self, name: &str, args: Value) -> Result<Value> {
        match script_route(name) {
            Some(("project", op)) => self.run(
                "project",
                Input {
                    op,
                    revision: None,
                    args,
                },
                &mut |_| false,
            ),
            _ => Err(Error::invalid(format!("{name} is not a project read."))),
        }
    }

    /// Runs `tool`'s `op` with its permission: a model call [`Self::call`]
    /// admitted, or a script's `pm` call as the op it maps to.
    fn run(
        &mut self,
        tool: &str,
        mut input: Input<'_>,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Value> {
        if input.args.is_null() {
            input.args = json!({});
        }
        use pm_agents::aero::Permission;
        match pm_agents::aero::permission(self.access, tool, input.op) {
            Permission::Allow => {}
            Permission::Approve
                if {
                    let question = consent::question(
                        tool,
                        input.op,
                        &input.args,
                        self.stage().ok().map(|stage| stage.staging.as_path()),
                    );
                    self.session.ask(|| approve(&question))
                } => {}
            Permission::Approve => {
                return Err(Error::invalid(
                    "The person was asked, and said no. Leave it; don’t ask again unless they bring it up.",
                ));
            }
            Permission::Deny => {
                return Err(Error::invalid(if self.access == pm_agents::Access::Held {
                    pm_agents::launch::CLOSED
                } else {
                    "This tool is outside this run's Access. Ask the user to change Access and start a new turn."
                }));
            }
        }
        match tool {
            "project" => self.project(input.op, &input.args),
            "edit" => self.edit(input),
            "look" => self.look(input.op, &input.args),
            "files" if input.op == "check" => self.check_staged(&input.args),
            "files" => files::call(self.stage()?, input.op, &input.args),
            "extension" => self.extension(input.op, &input.args),
            "panel" => self.panel(input.op, &input.args),
            "undo" => self.undo(input.op, &input.args),
            "docs" => docs(&self.session.script_registry(), input.op, &input.args),
            "plan" => self.plan(input.op, &input.args),
            "export" => self.export(input.op, &input.args),
            "script" => self.script(input.op, input.revision, &input.args, approve),
            _ => Err(Error::invalid("Unknown Aero tool. Read docs with op list.")),
        }
    }

    fn project(&mut self, op: &str, args: &Value) -> Result<Value> {
        let backing = route("project", op)?;
        // Not reads of the document: they take their own time, and a pull
        // moves the revision itself.
        if crate::sharing::TOOLS.contains(&backing) {
            return self.session.dispatch(backing, args);
        }
        // A view reads the document in several steps while the editor may
        // write. Its data belongs to a revision only when the revision is
        // the same right before and right after it (revisions only grow).
        let revision_now = |tools: &Self| -> Result<u64> {
            let document = tools.active()?.document;
            Automation::fenced(&tools.session.host, document)?.revision(&tools.project)
        };
        let (mut result, revision) = 'read: {
            for _ in 0..8 {
                let before = revision_now(self)?;
                let result = self.session.dispatch(backing, args)?;
                if revision_now(self)? == before {
                    break 'read (result, before);
                }
            }
            return Err(Error::conflict(
                "The project kept changing while Aero read it. Read it again in a moment.",
            ));
        };
        if !result.is_object() {
            result = json!({"items":result});
        }
        result["revision"] = json!(revision);
        Ok(result)
    }

    /// One of a script's edits (`apply_commands`, `edit_video`, imports,
    /// captions...), at the revision the script planned on. The first edit
    /// in each composition takes its check baseline; nothing is checked
    /// mid-script (valid intermediate states like `assemble` stay alive):
    /// `check_project` runs once when the script commits.
    fn edit(&mut self, mut input: Input<'_>) -> Result<Value> {
        if !self.in_script {
            return Err(Error::invalid(pm_agents::agent_surface::script_only(
                "edit", input.op,
            )));
        }
        let mut backing = route("edit", input.op)?;
        let mut captions = None;
        if input.revision.is_some() && input.op == "captions" {
            // Transcription runs before the edit: only the finished captions
            // are written, at the named revision.
            match self.captions(input.revision, &input.args)? {
                Ok((args, done)) => {
                    input.args = args;
                    backing = "apply_commands";
                    captions = Some(done);
                }
                Err(running) => return Ok(running),
            }
        }
        let expected = input.revision.ok_or_else(|| {
            Error::invalid(
                "Edit needs a revision. Read project state and use the revision you planned on.",
            )
        })?;
        self.halted()?;
        self.bound()?;
        let document = self.active()?.document;
        {
            let host = Automation::fenced(&self.session.host, document)?;
            let actual = host.revision(&self.project)?;
            if actual != expected {
                return Err(Error::conflict(format!(
                    "The project changed from revision {expected} to {actual}. Read its current state and retry."
                )));
            }
        }
        let comp = self.target(&input.args)?;
        if self.check_edits && !self.script_baselines.contains_key(&comp) {
            let before = match self.findings(&comp, self.own.get(&comp).and_then(|own| own.stride))
            {
                Ok(before) => before,
                Err(error) if error.code == "revision_conflict" => return Err(error),
                Err(_) => return Err(Error::invalid(UNCHECKED)),
            };
            let stride = before["sampledEveryFrames"].as_u64().map(|s| s as usize);
            self.script_baselines.insert(comp, (before, stride));
        }
        self.halted()?;
        self.session.aero_revision = Some(expected);
        let edit = self.session.dispatch(backing, &input.args);
        self.session.aero_revision = None;
        #[cfg(test)]
        if let Some(hook) = self.after_write.as_mut() {
            hook(&self.session.host);
        }
        let mut result = edit?;
        if result["results"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["ok"] == false))
        {
            return Err(Error::invalid(format!(
                "The edit could not apply every command. Read the tool errors and retry: {}.",
                result["results"]
            )));
        }
        let now = Automation::fenced(&self.session.host, document)?.revision(&self.project)?;
        // The revision this write produced: a later one is another writer's.
        let revision = result["revision"].as_u64().unwrap_or(now);
        self.script_interleaved |= revision != now;
        self.script_written = Some(revision);
        if let Some(active) = self.session.active.as_mut() {
            active.baseline = revision;
            active.committed |= revision != expected;
        }
        self.undo_safe &= expected == self.own_revision;
        self.own_revision = revision;
        result["revision"] = json!(revision);
        if let (Some(Value::Object(done)), Some(fields)) = (captions, result.as_object_mut()) {
            fields.extend(done);
        }
        Ok(result)
    }

    /// `edit captions` before its write: the transcription job, waited on
    /// outside any edit. While it runs, its progress (the model keeps
    /// waiting with the jobId); once done, the `edit commands` arguments
    /// that add the captions, and what the reply reports about them.
    #[allow(clippy::type_complexity)]
    fn captions(
        &mut self,
        revision: Option<u64>,
        args: &Value,
    ) -> Result<std::result::Result<(Value, Value), Value>> {
        self.halted()?;
        self.bound()?;
        let document = self.active()?.document;
        let actual = Automation::fenced(&self.session.host, document)?.revision(&self.project)?;
        if Some(actual) != revision {
            return Err(Error::conflict(format!(
                "The project is at revision {actual}. Read its current state and retry."
            )));
        }
        self.session.aero_captions = true;
        let job = self.session.dispatch("generate_captions", args);
        self.session.aero_captions = false;
        let mut job = job?;
        if job["status"] != "done" {
            return Ok(Err(job));
        }
        if self.session.script_late() {
            return Err(Error::conflict(
                "The script's time ran out before the captions were added, so they were not added.",
            ));
        }
        let command = job["command"].take();
        let label = job["label"]
            .as_str()
            .or(args["label"].as_str())
            .unwrap_or("Generate Captions")
            .to_owned();
        let mut edit = json!({"commands":[command.clone()],"label":label});
        if let Some(comp) = job.get("compositionId").or(args.get("compositionId")) {
            edit["compositionId"] = comp.clone();
        }
        let done = json!({"status":"done","layerId":command["id"],
            "cues":job["cues"],"language":job["language"]});
        Ok(Ok((edit, done)))
    }

    /// The composition an edit with `args` lands in, resolved as edit
    /// dispatch resolves it: its compositionId, else the run's pinned
    /// composition, else the one open now.
    fn target(&self, args: &Value) -> Result<String> {
        if let Some(comp) = args.get("compositionId") {
            return comp
                .as_str()
                .filter(|comp| !comp.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| Error::invalid("compositionId must be a nonempty string"));
        }
        let active = self.active()?;
        if self.session.agent_token.is_some()
            && let Some(comp) = &active.default_comp
        {
            return Ok(comp.clone());
        }
        let host = Automation::fenced(&self.session.host, active.document)?;
        Ok(host.original_view(&self.project)?.snapshot.render_comp())
    }

    /// Every finding of the project check in composition `comp` of this
    /// session's own document, untruncated, on the sampling grid `stride`.
    fn findings(&self, comp: &str, stride: Option<usize>) -> Result<Value> {
        let document = self.active()?.document;
        let host = Automation::fenced(&self.session.host, document)?;
        let view = host.original_view(&self.project)?;
        if Some(view.document) != document {
            return Err(Error::conflict(GONE));
        }
        let snapshot = crate::automation::composition_snapshot(&view.snapshot, comp)?;
        let p = crate::automation::document_json(&snapshot)?;
        // Each layer's media source, so a media finding can be told apart:
        // the edit switched the source, or the file changed on its own.
        let sources: serde_json::Map<String, Value> = p["layers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|layer| {
                Some((
                    layer["id"].as_str()?.to_owned(),
                    layer["d"]["asset"].clone(),
                ))
            })
            .collect();
        let mut check = crate::inspection::findings(&host, &self.project, p, stride)?;
        check["sources"] = Value::Object(sources);
        Ok(check)
    }

    /// The findings this turn's own edits introduced that are still there.
    /// A composition that can't be checked now is left out: unverifiable is
    /// never a repair instruction.
    /// One the turn fixed is dropped, so whoever brings it back later is
    /// not the turn.
    fn still_owned(&mut self) -> Vec<Value> {
        let mut own = std::mem::take(&mut self.own);
        let mut out = Vec::new();
        for (comp, own) in own.iter_mut() {
            if own.issues.is_empty() {
                continue;
            }
            let Ok(now) = self.findings(comp, own.stride) else {
                continue;
            };
            own.issues = own
                .issues
                .iter()
                .filter_map(|issue| present(issue, &now))
                .collect();
            out.extend(own.issues.iter().cloned().map(|mut issue| {
                issue["compositionId"] = json!(comp);
                issue
            }));
        }
        self.own = own;
        out
    }

    /// `script`: shares the script runner and `KEPT_READS` LRU cache with MCP,
    /// routes every call through Aero's permissions and revision checks, and
    /// runs `check_project` once when the script commits (never per edit).
    fn script(
        &mut self,
        op: &str,
        revision: Option<u64>,
        args: &Value,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Value> {
        if !matches!(op, "run" | "types") {
            return Err(Error::invalid("Choose script op run or types."));
        }
        // Like a direct edit, a script's edits name the revision they were
        // planned on: the one the model read before writing the script,
        // then whatever the script itself reads or writes.
        // Without one, the script plans on the project as it starts.
        if op == "run" {
            self.bound()?;
        }
        let mut planned = match (op, revision) {
            ("run", None) => {
                let document = self.active()?.document;
                Some(Automation::fenced(&self.session.host, document)?.revision(&self.project)?)
            }
            (_, revision) => revision,
        };
        let plan = self
            .session
            .plan_script(args, Some(self.halt.clone()), &reachable)?;
        self.run_script(plan, args, None, &mut planned, approve)
    }

    /// The script the model is writing, run as it is written and ended as
    /// the call that adopts it. None when no call did, and what it changed
    /// was taken back.
    pub(crate) fn live_script(&mut self, live: &crate::live::Script) -> Option<Result<Value>> {
        let halt = self.halt.clone();
        let mut approve =
            |title: &str| live.approve(title, &|| halt.load(std::sync::atomic::Ordering::Acquire));
        self.session.follow_the_person();
        let planned = self.bound().and_then(|()| {
            let document = self.active()?.document;
            let host = Automation::fenced(&self.session.host, document)?;
            host.revision(&self.project)
        });
        let ran = planned.and_then(|revision| {
            let halt = Some(self.halt.clone());
            let plan = self.session.plan_live_script(live, halt, &reachable)?;
            self.run_script(plan, &json!({}), Some(live), &mut Some(revision), &mut approve)
        });
        // One whose changes could not all be taken back says so.
        let left = |ran: &Result<Value>| {
            ran.as_ref()
                .is_err_and(|e| e.message.contains("\"changed\":true"))
        };
        (live.adopted().is_some() || left(&ran)).then_some(ran)
    }

    fn run_script(
        &mut self,
        plan: super::script::Plan,
        args: &Value,
        live: Option<&crate::live::Script>,
        planned: &mut Option<u64>,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Value> {
        let mut script =
            match plan {
                // A script that did not type-check is a failed call; nothing ran.
                super::script::Plan::Answer(value) if value["ok"] == false => {
                    return Err(Error::invalid(value.to_string()));
                }
                super::script::Plan::Answer(value) => return Ok(value),
                super::script::Plan::Run(script) => *script,
            };
        let before_tx_changed = script.before_tx_changed;
        let before_state = script.before_state.clone();
        let script_doc = script.document;
        self.session.script_shown.clear();
        self.session.script_not_shown = 0;
        self.session.forget_watched();
        self.script_baselines.clear();
        self.script_written = None;
        self.script_interleaved = false;
        self.in_script = true;
        let shared = std::cell::RefCell::new((&mut *self, planned, approve));
        let run = script.run(
            &mut |name, args| {
                let mut held = shared.borrow_mut();
                let (tools, planned, approve) = &mut *held;
                tools.session.live_call(live, name, &args)?;
                tools
                    .script_call(name, args, planned, &mut **approve)
                    .map_err(|error| error.message)
            },
            &mut |name, args| {
                let mut held = shared.borrow_mut();
                let (tools, _, approve) = &mut *held;
                tools.session.live_call(live, name, &args)?;
                tools
                    .script_start(name, args, &mut **approve)
                    .map_err(|error| error.message)
            },
        );
        self.in_script = false;
        let baselines = std::mem::take(&mut self.script_baselines);
        let mut result = match live {
            Some(live) => self.session.settle_live_script(live, script, run)?,
            None => self.session.settle_script(script, run)?,
        };
        let finished = live.and_then(|live| live.adopted()).map(|(args, _)| args);
        let args = finished.as_ref().unwrap_or(args);
        let keep_partial = args["keepPartial"] == true;
        if let Ok(host) = Automation::fenced(&self.session.host, script_doc)
            && let Ok(rev) = host.revision(&self.project)
        {
            self.own_revision = rev;
        }
        // A failed script is a failed tool call (already rolled back atomically
        // unless keepPartial: true).
        if result["ok"] == false {
            self.session.script_shown.clear();
            self.session.script_not_shown = 0;
            self.session.forget_watched();
            return Err(Error::invalid(result.to_string()));
        }
        // Another writer between the script's writes and now: the findings
        // would be partly theirs, and an Undo partly their work.
        let interleaved = self.script_interleaved
            || Automation::fenced(&self.session.host, script_doc)
                .and_then(|host| host.revision(&self.project))
                .is_ok_and(|now| self.script_written.is_some_and(|written| written != now));
        if result["changed"] == true && interleaved {
            // undo session would restore over the other writer's work.
            self.undo_safe = false;
            result["note"] = json!(INTERLEAVED);
        }
        // Run `check_project` ONCE on commit for every composition the script
        // edited, never mid-script.
        if result["changed"] == true && self.check_edits && !baselines.is_empty() && !interleaved {
            let open_comp = Automation::fenced(&self.session.host, script_doc)
                .ok()
                .and_then(|host| host.original_view(&self.project).ok())
                .map(|v| v.snapshot.render_comp());
            let mut reported = serde_json::Map::new();
            let mut commit_errors = Vec::new();
            let mut next_own: Vec<(String, Option<usize>, Vec<Value>)> = Vec::new();
            for (comp, (before, stride)) in &baselines {
                let after = match self.findings(comp, *stride) {
                    Ok(after) => after,
                    Err(_) => {
                        if open_comp.as_deref() == Some(comp.as_str()) {
                            commit_errors.push(
                                json!({"code":"unchecked","severity":"error","message":UNCHECKED}),
                            );
                        }
                        continue;
                    }
                };
                let added = introduced(before, &after);
                let errors: Vec<Value> = added
                    .iter()
                    .filter(|issue| issue["severity"] == "error")
                    .cloned()
                    .collect();
                let is_open = open_comp.as_deref() == Some(comp.as_str());
                if !errors.is_empty() && is_open && !keep_partial {
                    commit_errors.extend(errors);
                } else {
                    if !errors.is_empty() {
                        gather(
                            &mut reported,
                            &json!({"problems": errors, "note": KEPT_WITH_PROBLEMS}),
                        );
                    }
                    let mut own: Vec<_> = self
                        .own
                        .get(comp)
                        .into_iter()
                        .flat_map(|own| &own.issues)
                        .filter_map(|issue| present(issue, &after))
                        .collect();
                    merge(&mut own, added);
                    let warnings: Vec<_> = own
                        .iter()
                        .filter(|issue| issue["severity"] != "error")
                        .cloned()
                        .collect();
                    gather(
                        &mut reported,
                        &json!({"warnings": warnings, "checkFrames": [self.active().map(|a| a.time).unwrap_or(0.)]}),
                    );
                    next_own.push((comp.clone(), *stride, own));
                }
            }
            if !commit_errors.is_empty() {
                let _ = self.session.undo_script_step(
                    &self.project,
                    script_doc,
                    None,
                    before_tx_changed,
                    &before_state,
                );
                if let Ok(host) = Automation::fenced(&self.session.host, script_doc)
                    && let Ok(rev) = host.revision(&self.project)
                {
                    self.own_revision = rev;
                }
                self.session.script_shown.clear();
                self.session.script_not_shown = 0;
                self.session.forget_watched();
                return Err(Error::invalid(format!(
                    "Project check failed. Fix these issues before retrying: {}",
                    json!(commit_errors)
                )));
            }
            for (comp, stride, issues) in next_own {
                let entry = self.own.entry(comp).or_default();
                entry.stride = entry.stride.or(stride);
                entry.issues = issues;
            }
            for (key, value) in reported {
                result[key] = value;
            }
        }
        // Images the script showed or watched, and the frames it was asked to
        // finish with, come back as images (Aero stores each as a handle).
        let frames = self.session.frames_after(args, &mut result, &mut |session, name, args| {
            session.dispatch(name, &args)
        });
        if !frames.is_empty()
            || !self.session.script_shown.is_empty()
            || !self.session.script_watched.is_empty()
        {
            let mut content = self.session.with_shown(&result);
            content.extend(frames);
            return Ok(Value::Array(content));
        }
        Ok(result)
    }

    fn script_call(
        &mut self,
        name: &str,
        args: Value,
        planned: &mut Option<u64>,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Value> {
        #[cfg(test)]
        if let Some(hook) = self.before_script_call.as_mut() {
            hook(&self.session.host);
        }
        let cache_key = match self.session.script_call_begin(name, &args)? {
            Ok(hit) => return Ok(hit),
            Err(key) => key,
        };
        let Some((tool, op)) = script_route(name) else {
            return Err(Error::invalid(format!("Aero scripts can't call {name}.")));
        };
        let revision = if tool == "edit" { *planned } else { None };
        let input = Input {
            op,
            revision,
            args,
        };
        let result = self.run(tool, input, approve)?;
        let result = self.session.script_call_end(cache_key, result);
        if let Some(revision) = result["revision"].as_u64() {
            *planned = Some(revision);
        }
        Ok(result)
    }

    /// A script's parallel read, as the op it names: shares `KEPT_READS` LRU
    /// cache and host-side frame registration with MCP.
    fn script_start(
        &mut self,
        name: &str,
        args: Value,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<pm_runtime_v8::Job> {
        let cache_key = match self.session.script_start_begin(name, &args)? {
            Ok(hit) => return Ok(hit),
            Err(key) => key,
        };
        let Some((tool, op)) = script_route(name) else {
            self.session.defer_reads = false;
            return Err(Error::invalid(format!("Aero scripts can't call {name}.")));
        };
        let input = Input {
            op,
            revision: None,
            args,
        };
        let result = self.run(tool, input, approve);
        self.session.script_start_end(cache_key, result)
    }

    fn look(&mut self, op: &str, args: &Value) -> Result<Value> {
        let backing = route("look", op)?;
        if matches!(
            op,
            "window" | "toolbar" | "home" | "recents" | "trash" | "store" | "editor"
        ) {
            let mut next = args.as_object().cloned().unwrap_or_default();
            next.insert("panelId".into(), json!(op));
            return self.session.dispatch(backing, &Value::Object(next));
        }
        self.session.dispatch(backing, args)
    }

    fn export(&mut self, op: &str, args: &Value) -> Result<Value> {
        let backing = route("export", op)?;
        if op == "video" {
            self.halted()?;
            self.bound()?;
        }
        self.session.dispatch(backing, args)
    }

    fn stage(&self) -> Result<&Stage> {
        self.session
            .active
            .as_ref()
            .and_then(|session| session.stage.as_ref())
            .ok_or_else(|| Error::unavailable("session extension staging"))
    }

    /// `files check`: compiles and activates a staged package in a scratch
    /// copy, as publishing would, without installing anything.
    fn check_staged(&self, args: &Value) -> Result<Value> {
        let stage = self.stage()?;
        let id = args["id"]
            .as_str()
            .ok_or_else(|| Error::invalid("Name the staged extension id."))?;
        let host = self
            .session
            .host
            .lock()
            .unwrap()
            .extensions
            .clone()
            .ok_or_else(|| Error::unavailable("extension compiler"))?;
        let scratch = tempfile::tempdir_in(stage.staging.parent().unwrap())?;
        let manifest = extensions::preview_source(host.as_ref(), stage, id, scratch.path())?;
        host.check(&extensions::origin(stage, id, scratch.path()), &manifest).map_err(|message| Error::invalid(
            format!("{id} failed its compile or activation check. Fix the reported source and run files check again. {message}")
        ))?;
        Ok(json!({"id":id,"checked":true}))
    }

    /// A script's extension call (`pm.extensions.*`, the Store): publishing
    /// adds the session's staged health and probe checks.
    fn extension(&mut self, op: &str, args: &Value) -> Result<Value> {
        match op {
            "publish" => {
                let declared = args.clone();
                self.halted()?;
                self.bound()?;
                let mut result = self.session.dispatch("publish_extensions", &declared)?;
                // Publication renewed the stage from the new installed trees.
                if let Ok(stage) = self.stage() {
                    save_stage(&self.stage_path, stage)?;
                }
                if result["changeSetId"].is_string() {
                    for extension in declared["extensions"].as_array().into_iter().flatten() {
                        if let Some(name) = extension["id"].as_str() {
                            self.changed_extensions.insert(
                                name.into(),
                                extension["action"].as_str().unwrap_or("updated").into(),
                            );
                        }
                    }
                    result["health"] = self.extension_health()?;
                    let document = self.active()?.document;
                    let host = Automation::fenced(&self.session.host, document)?;
                    let view = host.view(&self.project)?;
                    let engine = host.engine.clone();
                    drop(host);
                    let ids = declared["extensions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|change| change["action"] != "removed")
                        .filter_map(|change| change["id"].as_str().map(str::to_owned))
                        .collect::<Vec<_>>();
                    if let Some(engine) = engine
                        && !ids.is_empty()
                    {
                        match engine.extension_probe(
                            &self.project,
                            view.document,
                            view.revision,
                            &ids,
                        ) {
                            Ok(probes) => result["probes"] = probes,
                            Err(error) => {
                                return Err(Error::invalid(format!(
                                    "The extension was published, but its probe frame failed: {error}. Inspect the registration and publish a fix."
                                )));
                            }
                        }
                    }
                }
                Ok(result)
            }
            _ => self.session.dispatch(route("extension", op)?, args),
        }
    }

    fn extension_health(&self) -> Result<Value> {
        if self.changed_extensions.is_empty() {
            return Ok(json!([]));
        }
        let document = self.active()?.document;
        let host = Automation::fenced(&self.session.host, document)?;
        let view = host.view(&self.project)?;
        let extensions = host
            .extensions
            .clone()
            .ok_or_else(|| Error::unavailable("extension loader"))?;
        let engine = host.engine.clone();
        drop(host);
        if let Some(engine) = engine {
            engine.prepare_definitions(&self.project, view.document, view.revision)?;
        }
        Ok(json!(extensions.health()?))
    }

    fn panel(&mut self, op: &str, args: &Value) -> Result<Value> {
        let backing = route("panel", op)?;
        let mut result = self.session.dispatch(backing, args)?;
        if op == "build" && args["event"] == "ready" {
            result["capture"] = self
                .session
                .dispatch("capture_panel", &json!({"panelId":args["panelId"]}))?;
        }
        Ok(result)
    }

    fn undo(&mut self, op: &str, args: &Value) -> Result<Value> {
        if op == "extension" {
            let id = args["changeSetId"]
                .as_str()
                .ok_or_else(|| Error::invalid("Supply the extension changeSetId."))?;
            let host = self
                .session
                .host
                .lock()
                .unwrap()
                .extensions
                .clone()
                .ok_or_else(|| Error::unavailable("extension history"))?;
            let result = extensions::restore(host.as_ref(), &self.project, id, Some("Aero"))?;
            // Only the restored extensions follow the installed trees again;
            // the session's other drafts stay staged.
            let restored: Vec<String> = result["changes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|change| change["id"].as_str().map(str::to_owned))
                .collect();
            let stage_path = self.stage_path.clone();
            let stage = self
                .active_mut()?
                .stage
                .as_mut()
                .ok_or_else(|| Error::unavailable("session extension staging"))?;
            extensions::refresh(host.as_ref(), stage, &restored)?;
            save_stage(&stage_path, stage)?;
            return Ok(result);
        }
        if op != "session" {
            return Err(Error::invalid("Choose undo op session or extension."));
        }
        self.bound()?;
        let document = self.active()?.document;
        let mut host = Automation::fenced(&self.session.host, document)?;
        if !self.undo_safe || host.revision(&self.project)? != self.own_revision {
            return Err(Error::conflict(
                "Another editor changed the project. Use the editor's Undo history to keep those edits.",
            ));
        }
        if self.origin.revision != self.own_revision {
            // The native snapshot, not its JSON projection: authored text
            // (lone surrogates included) comes back byte for byte.
            self.own_revision = host.restore_snapshot(
                &self.project,
                &self.origin,
                self.own_revision,
                self.session.writer,
            )?;
            drop(host);
            let revision = self.own_revision;
            self.active_mut()?.baseline = revision;
            // Every edit of this session is reverted, and with it what they
            // introduced.
            self.own.clear();
        }
        Ok(json!({"revision":self.own_revision,"undone":"session project edits"}))
    }

    fn check(&mut self, check: &Check) -> Result<bool> {
        match check {
            Check::Project => Ok(self.still_owned().is_empty()),
            Check::State { pointer, equals } => {
                let document = self.active()?.document;
                let host = Automation::fenced(&self.session.host, document)?;
                Ok(host.read_document(&self.project)?.pointer(pointer) == Some(equals))
            }
        }
    }

    fn plan(&mut self, op: &str, args: &Value) -> Result<Value> {
        match op {
            "list" => {}
            "add" => {
                let mut item: PlanItem = serde_json::from_value(args.clone()).map_err(|e| {
                    Error::invalid(format!("Plan items need id, behavior and check: {e}"))
                })?;
                if item.id.is_empty()
                    || item.behavior.is_empty()
                    || self.plan.iter().any(|old| old.id == item.id)
                    || self.plan.len() >= 32
                {
                    return Err(Error::invalid(
                        "Use a unique id and a behavior. A plan holds at most 32 items.",
                    ));
                }
                item.done = false;
                let mut next = std::mem::take(&mut self.plan);
                next.push(item);
                let saved = self.save_plan(&next);
                if saved.is_err() {
                    next.pop();
                }
                self.plan = next;
                saved?;
            }
            "verify" => {
                let index = self
                    .plan
                    .iter()
                    .position(|item| !item.done)
                    .ok_or_else(|| Error::invalid("No plan item is waiting for verification."))?;
                if args["id"] != self.plan[index].id {
                    return Err(Error::invalid(
                        "Verify the first unfinished plan item before moving to the next.",
                    ));
                }
                let mut next = std::mem::take(&mut self.plan);
                let saved = self.check(&next[index].check).and_then(|ok| {
                    if !ok {
                        return Err(Error::invalid(
                            "The current item failed its check. Fix the result and verify again.",
                        ));
                    }
                    next[index].done = true;
                    self.save_plan(&next)
                });
                if saved.is_err() {
                    next[index].done = false;
                }
                self.plan = next;
                saved?;
            }
            _ => return Err(Error::invalid("Choose plan op list, add or verify.")),
        }
        Ok(
            json!({"items":self.plan,"active":self.plan.iter().find(|item| !item.done).map(|item| &item.id)}),
        )
    }

    fn save_plan(&self, plan: &[PlanItem]) -> Result<()> {
        let parent = self.plan_path.parent().unwrap();
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut file, plan).map_err(|e| Error::invalid(e.to_string()))?;
        file.as_file().sync_all()?;
        file.persist(&self.plan_path).map_err(|e| e.error)?;
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }

    pub fn failures(&mut self) -> Vec<Failure> {
        let failure = |kind, detail: String| Failure { kind, detail };
        // Only what this turn's own edits introduced: the project's older
        // findings (a layer hidden on purpose) and the person's changes are
        // never the model's to repair.
        let mut failures: Vec<_> = self
            .still_owned()
            .into_iter()
            .map(|issue| {
                let kind = match issue["code"].as_str() {
                    Some("never-visible") => Failing::HiddenLayer,
                    Some(code) if BLANK.contains(&code) => Failing::BlankFrames,
                    _ => Failing::ProjectProblem,
                };
                let mut detail = issue["message"]
                    .as_str()
                    .unwrap_or("The project check found a new problem.")
                    .to_owned();
                let place = issue["layerId"]
                    .as_str()
                    .map(|layer| format!("layer {layer}, "))
                    .unwrap_or_default();
                detail.push_str(&format!(
                    " ({place}composition {})",
                    issue["compositionId"].as_str().unwrap_or("")
                ));
                failure(kind, detail)
            })
            .collect();
        let plan = std::mem::take(&mut self.plan);
        for item in plan.iter().filter(|item| item.done) {
            if !matches!(self.check(&item.check), Ok(true)) {
                failures.push(failure(
                    Failing::PlanCheck,
                    format!(
                        "Plan item {} no longer passes. Restore its check: {}.",
                        item.id, item.behavior
                    ),
                ));
            }
        }
        self.plan = plan;
        if let Ok(stage) = self.stage() {
            match files::dirty(stage) {
                Ok(ids) if ids.is_empty() => {}
                Ok(ids) => failures.push(failure(
                    Failing::Drafts,
                    format!(
                        "Unpublished staging changes in {}. Publish them or discard the drafts.",
                        ids.join(", ")
                    ),
                )),
                Err(error) => failures.push(failure(
                    Failing::Unchecked,
                    format!("Staging check failed: {error}"),
                )),
            }
        }
        if !self.changed_extensions.is_empty() {
            match self.extension_health() {
                Ok(health) => {
                    for (id, action) in &self.changed_extensions {
                        let row = health
                            .as_array()
                            .into_iter()
                            .flatten()
                            .find(|row| row["id"] == *id);
                        if action == "removed" && row.is_none() {
                            continue;
                        }
                        if !row
                            .and_then(|row| row["health"].as_object())
                            .is_some_and(|windows| {
                                !windows.is_empty()
                                    && windows
                                        .values()
                                        .all(|window| window == "ok" || window["state"] == "ok")
                            })
                        {
                            failures.push(failure(Failing::Extension, format!("Could not confirm {id} loaded in every window. Inspect its activation errors and publish a fix.")));
                        }
                    }
                }
                Err(error) => failures.push(failure(
                    Failing::Unchecked,
                    format!("Extension health is unavailable: {error}"),
                )),
            }
        }
        // Interface work is checked in the real window, not by the model's
        // say-so: a change after the last whole-window capture fails.
        let ui = self.session.ui_verification();
        if ui.revision > self.ui_turn_base && self.session.owes_ui_capture() {
            failures.push(failure(
                Failing::UiUnverified,
                format!(
                    "{} Changed since the last capture: {}.",
                    pm_agents::ui_gate::UNVERIFIED,
                    ui.pending.join(", ")
                ),
            ));
        }
        failures
    }

    pub fn finish(&mut self) -> Result<()> {
        self.session.finish(true)?;
        Ok(())
    }
}

/// A call's input: op, optional revision, and an args object.
fn parse<'a>(tool: &str, input: &'a str) -> Result<Input<'a>> {
    let mut input: Input<'_> = serde_json::from_str(input).map_err(|e| {
        Error::invalid(format!(
            "{tool} input is invalid: {e}. Send op, optional revision, and an args object."
        ))
    })?;
    if input.args.is_null() {
        input.args = json!({});
    }
    if !input.args.is_object() {
        return Err(Error::invalid(
            "Pass tool-specific fields in the args object.",
        ));
    }
    Ok(input)
}

/// The op each host tool runs as in Aero, as (tool, op, the MCP tool whose
/// body it runs): its permission, Pause/Stop and planned-revision checks.
/// Aero's model calls only the ops [`pm_agents::agent_surface`] lists (the
/// MCP agent tools' counterparts); the rest run only as a script's `pm`
/// calls. `edit captions` runs `generate_captions`, then writes its captions
/// with `apply_commands`; `extension publish` adds the staged health and
/// probe checks; `files`, `undo`, `docs` and `plan` are Aero's own.
pub(crate) const ROUTES: &[(&str, &str, &str)] = &[
    ("project", "layer", "get_project_state"),
    ("project", "timeline", "get_timeline"),
    ("project", "media", "list_media"),
    ("project", "check", "check_project"),
    ("project", "scene", "get_3d_scene"),
    ("project", "commands", "list_commands"),
    ("project", "history", "project_history"),
    ("project", "pull", "pull_project"),
    ("project", "push", "push_project"),
    ("project", "library", "library_sync"),
    ("project", "workspaces", "list_workspaces"),
    ("project", "restore", "restore_version"),
    ("project", "branch", "change_branch"),
    ("project", "name_version", "name_version"),
    ("project", "ask", "ask_person"),
    ("edit", "commands", "apply_commands"),
    ("edit", "strips", "edit_layer_strips"),
    ("edit", "video", "edit_video"),
    ("edit", "3d", "edit_3d"),
    ("edit", "selection", "select_layers"),
    ("edit", "import", "import_media_to_timeline"),
    ("edit", "import_asset", "import_media"),
    ("edit", "replace_media", "replace_media"),
    ("edit", "manage_media", "manage_media"),
    ("edit", "update_svg", "update_svg_from_file"),
    ("edit", "captions", "generate_captions"),
    ("edit", "command", "run_command"),
    ("look", "frames", "render_frames"),
    ("look", "sample", "sample_media_frames"),
    ("look", "contact_sheet", "media_contact_sheet"),
    ("look", "waveform", "media_waveform"),
    ("look", "panel", "capture_panel"),
    ("look", "effect_lab", "render_effect_lab"),
    ("look", "transcribe", "transcribe_media"),
    ("look", "probe", "probe_media"),
    ("export", "video", "export_video"),
    ("export", "status", "export_status"),
    ("export", "captions", "export_captions"),
    ("export", "project", "export_project"),
    ("panel", "open", "open_panel"),
    ("panel", "read", "get_panel_state"),
    ("panel", "interact", "interact_panel"),
    ("panel", "begin", "panel_begin"),
    ("panel", "build", "panel_build"),
    ("panel", "layout", "get_panel_layout"),
    ("panel", "set_layout", "set_panel_layout"),
    ("panel", "pointer", "computer_use_panel"),
    ("panel", "workspace", "get_workspace_state"),
    ("extension", "publish", "publish_extensions"),
    ("extension", "fork", "fork_builtin_extension"),
    ("extension", "rebase", "stage_fork_rebase"),
    ("extension", "validate", "validate_effect"),
    (
        "extension",
        "inspect_workspace",
        "inspect_creative_workspace",
    ),
    (
        "extension",
        "inspect_extension",
        "inspect_creative_extension",
    ),
    ("extension", "store_search", "store_search"),
    ("extension", "store_info", "store_extension"),
    ("extension", "store_source", "store_source"),
    ("extension", "store_library", "store_library"),
    ("extension", "store_install", "store_install"),
    ("extension", "store_update", "store_update"),
    ("extension", "store_uninstall", "store_uninstall"),
    (
        "extension",
        "store_publish_prepare",
        "store_publish_prepare",
    ),
    ("extension", "store_publish", "store_publish"),
    ("script", "run", crate::script::TOOL),
    ("script", "types", crate::script::TOOL),
];

/// Adds an edit's project-check report (its note, warnings, problems and
/// check frames) to what a script's result carries.
fn gather(into: &mut serde_json::Map<String, Value>, result: &Value) {
    if let Some(note) = result["note"].as_str() {
        let notes = into
            .entry("editNotes")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap();
        if !notes.iter().any(|n| n == note) {
            notes.push(json!(note));
        }
    }
    for key in ["warnings", "problems", "checkFrames"] {
        let Some(items) = result[key].as_array() else {
            continue;
        };
        let list = into
            .entry(key)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap();
        for item in items {
            if !list.contains(item) {
                list.push(item.clone());
            }
        }
    }
}

/// The Aero op a script's host call `name` runs as, with that op's
/// permission, Pause/Stop and planned-revision checks: the route whose MCP
/// tool it is (`get_project_state` as `project layer`, which passes its
/// arguments through). None for a tool Aero leaves to the person.
fn script_route(name: &str) -> Option<(&'static str, &'static str)> {
    if name == "get_project_state" {
        return Some(("project", "layer"));
    }
    if name == crate::script::TOOL {
        return None;
    }
    ROUTES
        .iter()
        .find(|(_, _, backing)| *backing == name)
        .map(|(tool, op, _)| (*tool, *op))
}

/// The name an op Aero answers itself shows as in the Agent panel (the
/// panel words each name as a person would: `read_docs` is "Read the docs").
fn own_name(tool: &str, op: &str) -> Option<&'static str> {
    Some(match (tool, op) {
        ("look", "view") => "view_image",
        ("docs", _) => "read_docs",
        ("files", "list" | "grep" | "read") => "read_extension_files",
        ("files", "check") => "check_extension",
        ("files", _) => "edit_extension_files",
        ("plan", _) => "update_plan",
        ("undo", "extension") => "undo_extension_change",
        ("undo", _) => "rollback_changes",
        _ => return None,
    })
}

/// The MCP tool `tool`'s `op` runs, or the ops it has.
fn route(tool: &str, op: &str) -> Result<&'static str> {
    ROUTES
        .iter()
        .find(|(t, o, _)| *t == tool && *o == op)
        .map(|(_, _, backing)| *backing)
        .ok_or_else(|| {
            let ops: Vec<&str> = ROUTES
                .iter()
                .filter(|(t, _, _)| *t == tool)
                .map(|(_, o, _)| *o)
                .collect();
            Error::invalid(format!("Choose {tool} op {}.", ops.join(", ")))
        })
}

/// Blank-frame findings: they carry time ranges, not a layer.
const BLANK: [&str; 2] = ["no-visuals", "empty-frames"];
/// Findings a media file's own state raises (it went offline, it is still
/// in the cloud): the edit caused one only when it switched that layer's
/// source; otherwise the file changed on its own.
const MEDIA_STATE: [&str; 3] = ["media-failed", "media-offline", "media-in-cloud"];

fn ranges(issue: &Value) -> Vec<(f64, f64)> {
    issue["ranges"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| Some((r[0].as_f64()?, r[1].as_f64()?)))
        .collect()
}

fn blank_ranges(check: &Value) -> Vec<(f64, f64)> {
    check["issues"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|issue| BLANK.contains(&issue["code"].as_str().unwrap_or("")))
        .flat_map(ranges)
        .collect()
}

/// `range` without the parts inside any of `cut`.
fn subtract(range: (f64, f64), cut: &[(f64, f64)]) -> Vec<(f64, f64)> {
    cut.iter().fold(vec![range], |pieces, &(c0, c1)| {
        pieces
            .into_iter()
            .flat_map(|(a, b)| [(a, b.min(c0)), (a.max(c1), b)])
            .filter(|(a, b)| b > a)
            .collect()
    })
}

/// A finding naming only `pieces`, the newly blank time (never the older
/// blank frames around it).
fn blank_issue(pieces: Vec<(f64, f64)>) -> Value {
    let total: f64 = pieces.iter().map(|(a, b)| b - a).sum();
    json!({"code":"empty-frames","severity":"error",
    "ranges":pieces.iter().map(|(a, b)| [a, b]).collect::<Vec<_>>(),
    "message":format!(
        "No layer is visible in {} newly blank {} totaling {}s, from {}s; those frames showed something before this edit.",
        pieces.len(),
        if pieces.len() == 1 { "span" } else { "spans" },
        (total * 1000.).round() / 1000.,
        pieces[0].0
    )})
}

/// How far a gap's edge can move between two checks: nothing beyond
/// rounding on one sampling grid, a sampling step otherwise.
fn slack(before: &Value, now: &Value) -> f64 {
    let stride = |check: &Value| check["sampledEveryFrames"].as_f64().unwrap_or(1.);
    let same = before["span"] == now["span"] && stride(before) == stride(now);
    let fps = now["fps"].as_f64().unwrap_or(30.).max(1.);
    let moved = if same {
        0.
    } else {
        stride(before).max(stride(now)) / fps
    };
    moved + 1e-3
}

/// The findings in `now` that `before` did not have. A layer's finding is
/// known by its code and layer, not its words (a rename rewords it). Blank
/// frames count only where frames that showed something before are now
/// blank, and the finding names those ranges alone.
fn introduced(before: &Value, now: &Value) -> Vec<Value> {
    let list = |check: &Value| check["issues"].as_array().cloned().unwrap_or_default();
    let (old, new) = (list(before), list(now));
    let code = |issue: &Value| issue["code"].as_str().unwrap_or("").to_owned();
    let known: std::collections::HashSet<_> = old
        .iter()
        .filter_map(|issue| Some((code(issue), issue["layerId"].as_str()?.to_owned())))
        .collect();
    let blank = blank_ranges(before);
    let slack = slack(before, now);
    let switched = |layer: &str| before["sources"][layer] != now["sources"][layer];
    // A media file's state that changed under a layer whose source the edit
    // left alone: blank frames it leaves can't be told from the edit's.
    let media_key = |issue: &Value| {
        let code = code(issue);
        let layer = issue["layerId"].as_str()?.to_owned();
        (MEDIA_STATE.contains(&code.as_str()) && !switched(&layer)).then_some((code, layer))
    };
    let media_old: std::collections::HashSet<_> = old.iter().filter_map(media_key).collect();
    let media_new: std::collections::HashSet<_> = new.iter().filter_map(media_key).collect();
    let media_moved = media_old != media_new;
    let mut out: Vec<Value> = new
        .into_iter()
        .filter(|issue| {
            let code = code(issue);
            if BLANK.contains(&code.as_str()) {
                return false;
            }
            match issue["layerId"].as_str() {
                Some(layer) if MEDIA_STATE.contains(&code.as_str()) => {
                    switched(layer) && !known.contains(&(code, layer.to_owned()))
                }
                Some(layer) => !known.contains(&(code, layer.to_owned())),
                None => !old.contains(issue),
            }
        })
        .collect();
    let pieces: Vec<_> = blank_ranges(now)
        .into_iter()
        .flat_map(|range| subtract(range, &blank))
        .filter(|(a, b)| b - a > slack)
        .collect();
    if !pieces.is_empty() && !media_moved {
        out.push(blank_issue(pieces));
    }
    out
}

/// `issue` (one the turn introduced) as it stands in `now`, or None once it
/// is gone: a layer's finding by code and layer, newly blank time by the
/// part of it that is still blank.
fn present(issue: &Value, now: &Value) -> Option<Value> {
    let code = issue["code"].as_str().unwrap_or("");
    if BLANK.contains(&code) {
        let blank = blank_ranges(now);
        let pieces: Vec<_> = ranges(issue)
            .into_iter()
            .flat_map(|(a, b)| {
                blank
                    .iter()
                    .map(move |&(c, d)| (a.max(c), b.min(d)))
                    .filter(|(x, y)| y - x > 1e-3)
            })
            .collect();
        return (!pieces.is_empty()).then(|| blank_issue(pieces));
    }
    now["issues"]
        .as_array()?
        .iter()
        .find(|found| match issue["layerId"].as_str() {
            Some(layer) => found["code"] == code && found["layerId"] == layer,
            None => *found == issue,
        })
        .cloned()
}

/// Adds `added` to what the turn introduced, one entry per layer finding.
fn merge(own: &mut Vec<Value>, added: Vec<Value>) {
    for issue in added {
        let same = |old: &Value| {
            issue["layerId"].is_string()
                && old["code"] == issue["code"]
                && old["layerId"] == issue["layerId"]
        };
        own.retain(|old| !same(old));
        own.push(issue);
    }
}

/// Keeps the stage's baseline beside it, owner-only, replaced atomically.
fn save_stage(path: &Path, stage: &Stage) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let parent = path.parent().unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    serde_json::to_writer(
        &mut file,
        &SavedStage {
            project: stage.project.clone(),
            baseline: stage.baseline.clone(),
        },
    )
    .map_err(|e| Error::invalid(e.to_string()))?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// Aero's docs: the live `pm` API and installed catalog (generated from the
/// same registry as the script declarations), then the API-pack topics.
fn docs(registry: &crate::script::Registry, op: &str, args: &Value) -> Result<Value> {
    let name = args["topic"].as_str().unwrap_or("");
    if op == "list" {
        let mut topics = vec![
            json!({"name":"types","purpose":"The pm API for scripts: every function and the installed effects, transitions and presets"}),
            json!({"name":"effects","purpose":"Every installed effect's typed parameters (effect:<id> for one)"}),
        ];
        topics.extend(
            TOPICS
                .iter()
                .map(|(name, purpose, _)| json!({"name":name,"purpose":purpose})),
        );
        return Ok(json!({ "topics": topics }));
    }
    if op != "read" {
        return Err(Error::invalid("Choose docs op list or read."));
    }
    let live = match name {
        "types" => Some("overview"),
        "effects" => Some("effects"),
        _ if name.starts_with("effect:") || name.starts_with("transition:") => Some(name),
        _ => None,
    };
    if let Some(topic) = live {
        return crate::script::topic(registry, topic)
            .map(|body| json!({"topic": name, "body": body}))
            .map_err(Error::invalid);
    }
    TOPICS
        .iter()
        .find(|(topic, _, _)| *topic == name)
        .map(|(topic, _, body)| json!({"topic":topic,"body":pm_environment::words::local(body)}))
        .ok_or_else(|| Error::invalid("Unknown API pack topic. Call docs list."))
}

const TOPICS: &[(&str, &str, &str)] = &[
    (
        "handoff",
        "Extension workflow, effect and transition authoring",
        include_str!("../../../js/compat/api-pack/HANDOFF.md"),
    ),
    (
        "extensions",
        "Extension package shape, effect and transition APIs",
        include_str!("../../../js/compat/api-pack/EXTENSIONS.md"),
    ),
    (
        "panels",
        "Native v4 controls and panels",
        include_str!("../../../js/v4/api-pack/EXTENSIONS.md"),
    ),
    (
        "project",
        "Project types including text, 3D and colour",
        include_str!("../../../js/compat/api-pack/project.ts"),
    ),
    (
        "commands",
        "Editable commands and parameter names",
        include_str!("../../../js/compat/api-pack/commands.ts"),
    ),
    (
        "api",
        "Compatibility API declarations",
        include_str!("../../../js/compat/api-pack/api.ts"),
    ),
    (
        "sample-panel",
        "Minimal native panel",
        include_str!("../../../js/v4/api-pack/samples/hello-panel/index.tsx"),
    ),
    (
        "sample-effect",
        "Minimal gradient effect",
        include_str!("../../../js/compat/api-pack/samples/gradient-tint/index.ts"),
    ),
    (
        "v4/ui.ts",
        "v4 native UI runtime types and primitives",
        include_str!("../../../js/v4/src/ui.ts"),
    ),
    (
        "v4/hooks.ts",
        "v4 React-like hook primitives for native extension panels",
        include_str!("../../../js/v4/src/hooks.ts"),
    ),
    (
        "v4/protocol.ts",
        "v4 native panel RPC and surface protocol types",
        include_str!("../../../js/v4/src/protocol.ts"),
    ),
    (
        "v4/host-api.ts",
        "v4 host API surface exposed to native extensions",
        include_str!("../../../js/v4/src/host-api.ts"),
    ),
    (
        "v4/schemas.ts",
        "v4 schema validators for native extension manifests and controls",
        include_str!("../../../js/v4/src/schemas.ts"),
    ),
    (
        "v4/builtin.ts",
        "v4 built-in surface slot & extension API bindings",
        include_str!("../../../js/v4/src/builtin.ts"),
    ),
    (
        "v4/effect-definition.ts",
        "v4 typed shader & effect definition helpers",
        include_str!("../../../js/v4/src/effect-definition.ts"),
    ),
];

/// Whether Aero's scripts can call the host tool `name`.
fn reachable(name: &str) -> bool {
    script_route(name).is_some()
}
fn routed(tool: &str, input: &str) -> Option<String> {
    let input: Input<'_> = serde_json::from_str(input).ok()?;
    route(tool, input.op)
        .ok()
        .or_else(|| own_name(tool, input.op))
        .map(str::to_owned)
}
/// A tool's value as Aero's model gets it.
fn answer(value: Result<Value>) -> std::result::Result<pm_agents::aero::ToolResult, String> {
    use base64::Engine;
    let value = value.map_err(|e| e.to_string())?;
    let mut result = pm_agents::aero::ToolResult::text(value.to_string());
    if let Some(parts) = value.as_array()
        && parts.iter().any(|part| part["type"] == "image" || part["type"] == "audio")
    {
        let mut text = Vec::new();
        for part in parts {
            if let Some(data) = part["data"].as_str().filter(|_| part["type"] == "image") {
                let mime = part["mimeType"].as_str().unwrap_or("image/png");
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|e| format!("The renderer returned an unreadable image: {e}"))?;
                result.images.push((mime.into(), bytes));
            } else if part["type"] == "audio" {
                // Aero's models take no sound (pm_agents::hearing::AERO_SOUND).
                text.push(json!({"type":"text","text":"(sound left out: Aero passes no sound to its models yet)"}));
            } else {
                text.push(part.clone());
            }
        }
        result.text = json!(text).to_string();
    }
    Ok(result)
}

/// Aero's tools as the running app hands them out: a script starts while the
/// model writes it, and every script holds what `during` returns.
pub struct LiveTools {
    tools: Arc<Mutex<Tools>>,
    slot: crate::live::Slot,
    during: fn() -> Box<dyn std::any::Any>,
    _listening: Option<pm_agents::live::Listening>,
}
impl LiveTools {
    pub fn new(tools: Tools, token: &str, during: fn() -> Box<dyn std::any::Any>) -> Self {
        let edits = tools.access != pm_agents::Access::Editor;
        let tools = Arc::new(Mutex::new(tools));
        let slot = crate::live::Slot::default();
        let _listening = edits.then(|| {
            let (tools, slot) = (Arc::downgrade(&tools), slot.clone());
            pm_agents::live::listen(token, Arc::new(move |call, json| {
                let Some(tools) = tools.upgrade() else { return };
                slot.written(call, json, move |script| {
                    let mut tools = tools.lock().unwrap();
                    let _during = during();
                    tools.live_script(script)
                });
            }))
        });
        Self { tools, slot, during, _listening }
    }
    /// The tools, once no script the model is writing holds them.
    fn tools(&self) -> std::sync::MutexGuard<'_, Tools> {
        self.slot.stop();
        self.tools.lock().unwrap()
    }
}
impl pm_agents::aero::Session for LiveTools {
    fn context(&mut self) -> std::result::Result<Value, String> {
        pm_agents::aero::Session::context(&mut *self.tools())
    }
    fn call(
        &mut self,
        tool: &str,
        input: &str,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> std::result::Result<pm_agents::aero::ToolResult, String> {
        let script = serde_json::from_str::<Input<'_>>(input)
            .ok()
            .filter(|input| (tool, input.op) == ("script", "run"));
        // One planned on a revision runs as its own call, which checks it.
        if let Some(input) = script.as_ref().filter(|input| input.revision.is_none())
            && let Some(result) = self.slot.adopt(&input.args, &mut None, approve)
        {
            return answer(result);
        }
        let mut tools = self.tools();
        let _during = script.map(|_| (self.during)());
        pm_agents::aero::Session::call(&mut *tools, tool, input, approve)
    }
    fn failures(&mut self) -> Vec<Failure> {
        Tools::failures(&mut self.tools())
    }
    fn ui_changed(&self) -> bool {
        pm_agents::aero::Session::ui_changed(&*self.tools())
    }
    fn finish(&mut self) -> std::result::Result<(), String> {
        pm_agents::aero::Session::finish(&mut *self.tools())
    }
    fn halt(&mut self, flag: Arc<AtomicBool>) {
        self.tools().halt_flag(flag);
    }
    fn is_paused(&self) -> bool {
        self.tools().session.is_paused()
    }
    fn begin(&mut self) {
        pm_agents::aero::Session::begin(&mut *self.tools());
    }
    fn routed(&self, tool: &str, input: &str) -> Option<String> {
        routed(tool, input)
    }
    fn label(&self, tool: &str, input: &str) -> Option<String> {
        // Only a look has one; a script that runs already is left alone.
        (tool == "look").then(|| pm_agents::aero::Session::label(&*self.tools(), tool, input))?
    }
}

impl pm_agents::aero::Session for Tools {
    fn routed(&self, tool: &str, input: &str) -> Option<String> {
        routed(tool, input)
    }
    fn label(&self, tool: &str, input: &str) -> Option<String> {
        let input: Input<'_> = serde_json::from_str(input).ok()?;
        if (tool, input.op) != ("look", "effect_lab") {
            return None;
        }
        let id = input.args["effectId"].as_str()?;
        let document = self.active().ok()?.document;
        let effects = Automation::fenced(&self.session.host, document)
            .ok()?
            .effects(Some(&self.project));
        let label = effects
            .iter()
            .find(|e| e["id"] == id)
            .and_then(|e| e["label"].as_str())
            .unwrap_or(id);
        Some(format!("Previewed the {label} effect"))
    }
    fn context(&mut self) -> std::result::Result<Value, String> {
        Tools::context(self).map_err(|e| e.to_string())
    }
    fn halt(&mut self, flag: Arc<AtomicBool>) {
        self.halt_flag(flag);
    }
    fn is_paused(&self) -> bool {
        self.session.is_paused()
    }

    fn call(
        &mut self,
        tool: &str,
        input: &str,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> std::result::Result<pm_agents::aero::ToolResult, String> {
        answer(Tools::call(self, tool, input, approve))
    }

    fn failures(&mut self) -> Vec<Failure> {
        Tools::failures(self)
    }
    fn ui_changed(&self) -> bool {
        self.session.ui_verification().revision > self.ui_turn_base
    }
    fn begin(&mut self) {
        self.own.clear();
        self.ui_turn_base = self.session.ui_verification().revision;
    }
    fn finish(&mut self) -> std::result::Result<(), String> {
        Tools::finish(self).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        profile: tempfile::TempDir,
        host: Arc<Mutex<Automation>>,
        project: String,
        revision: u64,
    }

    fn fixture() -> Fixture {
        let profile = tempfile::Builder::new()
            .prefix("pm-aero-unit-")
            .tempdir()
            .unwrap();
        let root = profile.path();
        let mut host = Automation::new(root.into(), root.join("exports")).unwrap();
        let project = host
            .create_project(&json!({"name":"Synthetic","duration":4}))
            .unwrap()["projectId"]
            .as_str()
            .unwrap()
            .to_owned();
        let host = Arc::new(Mutex::new(host));
        let mut seed = McpSession::new(host.clone());
        seed.dispatch("start_session", &json!({"prompt":"Seed"}))
            .unwrap();
        seed.dispatch(
            "apply_commands",
            &json!({"commands":[{"type":"add_layer","id":"keeper","name":"Keep",
                "layerType":"solid","from":0,"duration":4}]}),
        )
        .unwrap();
        seed.finish(true).unwrap();
        let revision = host.lock().unwrap().revision(&project).unwrap();
        Fixture {
            profile,
            host,
            project,
            revision,
        }
    }

    fn tools(fixture: &Fixture) -> Tools {
        let scope = fixture.profile.path().join("aero");
        fs::create_dir_all(&scope).unwrap();
        Tools::open(
            fixture.host.clone(),
            &fixture.project,
            None,
            &scope,
            pm_agents::Access::Project,
            None,
        )
        .unwrap()
    }

    /// w255: a script's return up to its 64 KB reaches Aero's model whole:
    /// the text Aero hands the core (value, trace and all) fits the core's
    /// tool-result limit, which refuses a bigger result outright.
    #[test]
    fn a_64_kb_script_return_reaches_aero_whole() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        let input = json!({"op":"run","args":{"script":"return { words: Array(2400).fill(['hello', 1.234, 1.5]) };"}}).to_string();
        let result = pm_agents::aero::Session::call(&mut tools, "script", &input, &mut |_| true).unwrap();
        let value: Value = serde_json::from_str(&result.text).unwrap();
        assert!(value["value"]["overflow"].is_null(), "outlined: {}", result.text.len());
        assert_eq!(value["value"]["words"].as_array().unwrap().len(), 2400);
        assert!(result.text.len() > 40 * 1024, "{}", result.text.len());
        assert!(
            pm_runtime_v8::OUTPUT_BYTES * 2 <= pm_agents::aero::MAX_TOOL_RESULT_BYTES as usize,
            "Aero's limit must hold a full return with its trace"
        );
    }

    /// A colour grade through a script: the script's types name the
    /// installed grading effects, an id that names no effect is refused with
    /// the right one (an owner's turn guessed "curves"), and effects go on by
    /// id.
    #[test]
    fn aero_adds_colour_effects_by_id_through_a_script() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        let overview = tools
            .call(
                "script",
                &json!({"op":"types","args":{"types":["overview"]}}).to_string(),
                &mut |_| true,
            )
            .unwrap()
            .to_string();
        for id in [
            "colorWheels",
            "colorCurves",
            "levels",
            "exposure",
            "colorSpaceTransform",
        ] {
            assert!(overview.contains(id), "{id} in the overview");
        }
        let mut run = |commands: &str| {
            let script =
                format!("await pm.edit({commands} as unknown as Command[], {{ label: 'Grade' }});");
            tools.call(
                "script",
                &json!({"op":"run","args":{"script":script}}).to_string(),
                &mut |_| true,
            )
        };
        let wrong = run(r#"[{type:"add_effect",target:"keeper",effect:"curves"}]"#).unwrap_err();
        assert!(
            wrong.message.contains("Did you mean colorCurves?"),
            "{}",
            wrong.message
        );
        let added = run(
            r#"[{type:"add_effect",target:"keeper",effect:"colorWheels"},
            {type:"add_effect",target:"keeper",effect:"colorCurves"}]"#,
        )
        .unwrap();
        assert_eq!(added["ok"], true, "{added}");
        let doc = fixture
            .host
            .lock()
            .unwrap()
            .read_document(&fixture.project)
            .unwrap();
        let kinds = doc["layers"][0]["fx"]
            .as_array()
            .unwrap()
            .iter()
            .map(|fx| fx["type"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(kinds, ["colorWheels", "colorCurves"]);
    }

    /// Aero's model reaches only what an MCP agent sees. Every op that runs
    /// only inside a script (an older thread's `edit`, an export, a media
    /// import, a panel, extension or Store op) is refused with a plain
    /// pointer to script and changes nothing; an op a listed tool doesn't
    /// have names the ones it does.
    #[test]
    fn ops_outside_the_agent_surface_point_to_script_and_change_nothing() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        let revision = fixture.revision;
        let mut refused = 0;
        for (tool, op, _) in ROUTES {
            if pm_agents::agent_surface::aero_lists(tool, op) {
                continue;
            }
            let input = json!({"op":op,"revision":revision,"args":{
                "commands":[{"type":"set_layer","target":"keeper","patch":{"name":"Direct"}}],
                "path":"/synthetic/clip.mov","layerId":"keeper","operation":"cut","ranges":[[1,2]]
            }});
            let error = tools
                .call(tool, &input.to_string(), &mut |_| true)
                .unwrap_err();
            assert_eq!(
                error.message,
                pm_agents::agent_surface::script_only(tool, op),
                "{tool} {op}"
            );
            assert!(error.message.contains("script op run"), "{}", error.message);
            refused += 1;
        }
        assert!(refused > 40, "{refused}");
        for tool in ["edit", "project", "panel", "extension"] {
            let error = tools
                .call(tool, &json!({"op":"anything"}).to_string(), &mut |_| true)
                .unwrap_err();
            assert!(
                error
                    .message
                    .starts_with(&format!("Aero has no {tool} anything tool"))
            );
        }
        let host = fixture.host.lock().unwrap();
        assert_eq!(host.revision(&fixture.project).unwrap(), revision);
        assert_eq!(
            host.view(&fixture.project).unwrap().snapshot.layers(None)[0].name,
            "Keep"
        );
        drop(host);
        let wrong = tools
            .call("look", &json!({"op":"show"}).to_string(), &mut |_| true)
            .unwrap_err();
        assert_eq!(
            wrong.message,
            "Choose look op frames, panel, effect_lab, view."
        );
        let wrong = tools
            .call("undo", &json!({"op":"all"}).to_string(), &mut |_| true)
            .unwrap_err();
        assert_eq!(wrong.message, "Choose undo op session, extension.");
    }

    /// Aero and MCP agents see the same Powermove tools, from one table
    /// (`pm_agents::agent_surface`). For every tool an MCP agent lists, Aero
    /// lists its counterpart, admits it and runs that tool's body, or says
    /// why it has none; every Powermove op Aero's model may call is such a
    /// counterpart or one of Aero's own, none of which runs an MCP tool; and
    /// no edit, import, export, panel or extension op is callable outside a
    /// script.
    #[test]
    fn aero_sees_exactly_the_tools_an_mcp_agent_sees() {
        use pm_agents::agent_surface::{self as surface, Aero};
        let fixture = fixture();
        // What an MCP agent's tools/list shows.
        let listed = McpSession::new(fixture.host.clone()).tools();
        let mut mcp: Vec<&str> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        let mut table: Vec<&str> = surface::MCP.iter().map(|(name, _)| *name).collect();
        mcp.sort_unstable();
        table.sort_unstable();
        assert_eq!(mcp, table);
        // Aero's Powermove tools as its model gets them, coding tools aside.
        for access in [pm_agents::Access::Project, pm_agents::Access::Computer] {
            let aero: Vec<&str> = pm_agents::aero::tool_names(access)
                .into_iter()
                .filter(|tool| !pm_agents::aero::is_coding_tool(tool))
                .collect();
            assert_eq!(aero, surface::aero_tools(), "{access:?}");
        }
        let mut tools = tools(&fixture);
        for (name, aero) in surface::MCP {
            match aero {
                Aero::Op(tool, op) => {
                    assert!(surface::aero_lists(tool, op), "{name}");
                    let runs = route(tool, op).ok().or_else(|| own_name(tool, op));
                    assert_eq!(runs, Some(*name), "Aero's {tool} {op} runs {runs:?}");
                    let input = json!({"op":op,"args":{"unreachable":true}}).to_string();
                    let error = tools
                        .call(tool, &input, &mut |_| true)
                        .err()
                        .map(|e| e.message)
                        .unwrap_or_default();
                    assert!(
                        !error.starts_with("Aero has no") && !error.starts_with("Choose"),
                        "{name}: {error}"
                    );
                }
                Aero::Without(why) => {
                    assert!(!why.is_empty(), "{name}");
                    assert!(
                        !ROUTES.iter().any(|(_, _, backing)| backing == name),
                        "{name} has an Aero route but the table says Aero has none"
                    );
                }
            }
        }
        // Vice versa: a listed op that runs an MCP tool runs the one an MCP
        // agent sees for it.
        for (tool, op, backing) in ROUTES {
            if surface::aero_lists(tool, op) && (*tool, *op) != ("script", "types") {
                assert!(
                    surface::MCP
                        .iter()
                        .any(|(name, aero)| *aero == Aero::Op(tool, op) && name == backing),
                    "Aero lists {tool} {op} ({backing}), which no MCP agent sees"
                );
            }
        }
        // Aero's own ops run no MCP tool of their own.
        for (tool, op, instead) in surface::AERO_OWN {
            assert!(!instead.is_empty());
            assert!(
                (*tool, *op) == ("script", "types")
                    || !ROUTES
                        .iter()
                        .any(|(t, o, _)| t == tool && (*op == "*" || o == op)),
                "{tool} {op} is Aero's own but routes to an MCP tool"
            );
        }
        // Edits, imports, exports, panels and extensions run only in scripts.
        for (tool, op, _) in ROUTES {
            if ["edit", "panel", "extension"].contains(tool) || (*tool, *op) == ("export", "video")
            {
                assert!(!surface::aero_lists(tool, op), "{tool} {op}");
            }
        }
        assert_eq!(surface::MCP[0].0, crate::script::TOOL);
    }

    /// A previewed effect's row names it, as the Effects panel does.
    #[test]
    fn an_effect_preview_is_labelled_with_the_effect() {
        use pm_agents::aero::Session;
        let fixture = fixture();
        let tools = tools(&fixture);
        let lab = |id: &str| json!({"op":"effect_lab","args":{"effectId":id}}).to_string();
        assert_eq!(
            tools.label("look", &lab("colorWheels")).as_deref(),
            Some("Previewed the Color Wheels effect")
        );
        assert_eq!(
            tools.label("look", &lab("mine")).as_deref(),
            Some("Previewed the mine effect")
        );
        assert_eq!(
            tools.label("look", &json!({"op":"frames"}).to_string()),
            None
        );
        assert_eq!(
            tools.routed("look", &lab("colorWheels")).as_deref(),
            Some("render_effect_lab")
        );
    }

    /// The project's name reaches a script from its own project's state: Aero
    /// has no library list, where it was looked up before.
    #[test]
    fn an_aero_script_reads_and_sets_the_projects_name() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        let script = json!({"op":"run","args":{"script":
            "const before = (await pm.project.settings.get()).name;\nconst after = (await pm.project.settings.set({ name: 'Renamed' })).name;\nreturn [before, after];"}}).to_string();
        let ran = tools.call("script", &script, &mut |_| true).unwrap();
        assert_eq!(ran["ok"], true, "{ran}");
        assert_eq!(ran["value"], json!(["Synthetic", "Renamed"]), "{ran}");
    }

    /// The person is asked once: their no is not a reason to ask again.
    #[test]
    fn a_push_they_said_no_to_is_left() {
        let fixture = fixture();
        let mut asked = vec![];
        let push = json!({"op":"run","args":{"script":"const keeper = pm.ids.layer('keeper');\nawait pm.edit([{ type: 'set_property', target: keeper, path: 'rotation', value: 4 }]);\nreturn await pm.sharing.push();"}}).to_string();
        let error = tools(&fixture).call("script", &push, &mut |title| {
            asked.push(title.to_owned());
            false
        });
        assert_eq!(asked, ["Push this project to everyone it’s shared with?"]);
        let said = error.unwrap_err().message;
        assert!(said.contains("said no") && !said.contains("Ask the user"), "{said}");
    }

    #[test]
    fn stop_reaches_a_push_that_is_on_its_way() {
        struct Pushing(Arc<AtomicBool>, AtomicBool);
        impl crate::sharing::Sharing for Pushing {
            fn call(&self, _: &str, _: &str, _: &Value, stopped: &(dyn Fn() -> bool + Sync)) -> Result<Value> {
                assert!(!stopped());
                self.0.store(true, Ordering::Release);
                self.1.store(stopped(), Ordering::Release);
                Err(Error::invalid("stopped"))
            }
        }
        let (fixture, halt) = (fixture(), Arc::new(AtomicBool::new(false)));
        let app = Arc::new(Pushing(halt.clone(), AtomicBool::new(false)));
        fixture.host.lock().unwrap().sharing = Some(app.clone());
        let mut tools = tools(&fixture);
        tools.halt_flag(halt);
        let push = json!({"op":"run","args":{"script":"return await pm.sharing.push();"}}).to_string();
        tools.call("script", &push, &mut |_| true).unwrap_err();
        assert!(app.1.load(Ordering::Acquire));
    }

    /// Aero's script runs each call as the op it names (permission,
    /// revision and project checks), and the whole script is one Undo step.
    #[test]
    fn an_aero_script_edits_through_its_ops_as_one_undo_step() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        let script = json!({"op":"run","revision":fixture.revision,"args":{"script":
            "const keeper = pm.ids.layer('keeper');\nfor (const name of ['One', 'Two', 'Three']) {\n  await pm.layers.set(keeper, { name });\n}\nreturn (await pm.project.state()).layerCount;",
            "label":"Rename"}}).to_string();
        let ran = tools.call("script", &script, &mut |_| false).unwrap();
        assert_eq!(ran["ok"], true, "{ran}");
        assert_eq!(ran["value"], 1);
        assert_eq!(
            ran["calls"],
            "get_timeline, apply_commands ×3, get_project_state"
        );
        let name = |host: &Arc<Mutex<Automation>>| {
            let host = host.lock().unwrap();
            let view = host.view(&fixture.project).unwrap();
            view.snapshot.layers(None)[0].name.clone()
        };
        assert_eq!(name(&fixture.host), "Three");
        fixture
            .host
            .lock()
            .unwrap()
            .undo(&fixture.project, pm_kernel::Origin::Interface, 7)
            .unwrap();
        assert_eq!(name(&fixture.host), "Keep");
        let retired = json!({"op":"run","args":{"script":"return await pm.project.memory()"}});
        assert!(tools.call("script", &retired.to_string(), &mut |_| false).is_err());
        let blocked = json!({"op":"run","args":{"script":"await pm.export_video({})"}});
        let error = tools
            .call("script", &blocked.to_string(), &mut |_| false)
            .unwrap_err()
            .message;
        assert!(error.contains("Property 'export_video' does not exist"), "{error}");
        assert!(error.contains("\"ok\":false"), "{error}");
    }

    /// Every op Aero's model no longer calls is reached by pm: a script
    /// calls its MCP tool, which runs as that op (its permission, Pause/Stop
    /// and revision checks). None of Aero's abilities was dropped.
    #[test]
    fn every_op_aero_no_longer_lists_is_reached_by_pm() {
        let reachable = crate::script::api_tools();
        for (tool, op, backing) in ROUTES {
            if pm_agents::agent_surface::aero_lists(tool, op) {
                continue;
            }
            assert!(
                reachable.iter().any(|n| n == backing),
                "{tool} {op}: pm never calls {backing}"
            );
            assert_eq!(
                script_route(backing).map(|(t, _)| t),
                Some(*tool),
                "{backing}"
            );
        }
        assert_eq!(
            script_route("get_project_state"),
            Some(("project", "layer"))
        );
        assert_eq!(script_route("apply_commands"), Some(("edit", "commands")));
        assert_eq!(script_route("edit_video"), Some(("edit", "video")));
        assert_eq!(script_route("project_memory"), None);
        assert_eq!(script_route("import_media"), Some(("edit", "import_asset")));
        assert_eq!(script_route("manage_media"), Some(("edit", "manage_media")));
        assert_eq!(
            script_route("replace_media"),
            Some(("edit", "replace_media"))
        );
        assert_eq!(script_route("list_commands"), Some(("project", "commands")));
        assert_eq!(script_route("export_video"), Some(("export", "video")));
        assert_eq!(script_route("export_project"), Some(("export", "project")));
        assert_eq!(script_route("panel_build"), Some(("panel", "build")));
        assert_eq!(
            script_route("publish_extensions"),
            Some(("extension", "publish"))
        );
        assert_eq!(
            script_route("store_install"),
            Some(("extension", "store_install"))
        );
        assert_eq!(
            script_route("get_workspace_state"),
            Some(("panel", "workspace"))
        );
    }

    /// Item 1: Aero runs `check_project` ONCE when a script commits, never
    /// mid-script, so valid intermediate states (such as growing the
    /// composition before inserting layers to cover it) succeed, while a
    /// script that leaves a real error at commit rolls back atomically.
    #[test]
    fn aero_script_checks_project_once_at_commit_allowing_intermediate_states() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        // Extending duration first leaves blank frames temporarily until the
        // solid is added to cover the new span; per-edit check_project would
        // abort the first edit, but commit-only check_project lets it pass.
        let ok_script = json!({"op":"run","args":{"script":
            "await pm.compositions.set({ duration: 10 });\nawait pm.layers.add('solid', { name: 'Cover', start: 0, duration: 10 });\nreturn (await pm.project.state()).composition.duration;",
            "label":"Extend and cover"}});
        let ran = tools
            .call("script", &ok_script.to_string(), &mut |_| true)
            .unwrap();
        assert_eq!(ran["ok"], true, "{ran}");
        assert_eq!(ran["value"], 10);
        // Throwing mid-script in Aero rolls back atomically by default.
        let before_layers = fixture
            .host
            .lock()
            .unwrap()
            .view(&fixture.project)
            .unwrap()
            .snapshot
            .layers(None)
            .len();
        let throw_script = json!({"op":"run","args":{"script":
            "await pm.layers.add('solid', { name: 'Temp', start: 0, duration: 10 });\nthrow new Error('abort');"}});
        let err = tools
            .call("script", &throw_script.to_string(), &mut |_| true)
            .unwrap_err();
        assert!(err.message.contains("\"rolledBack\":true"), "{}", err.message);
        let after_layers = fixture
            .host
            .lock()
            .unwrap()
            .view(&fixture.project)
            .unwrap()
            .snapshot
            .layers(None)
            .len();
        assert_eq!(after_layers, before_layers);
        // Sol #4: pm.media.add(..., { place: false }) and AV files route
        // through Aero's `import_media` instead of saying "can't call import_media".
        let add_media = json!({"op":"run","args":{"script":
            "return await pm.media.add('/nonexistent/clip.mp4', { place: false });"}});
        let add_err = tools
            .call("script", &add_media.to_string(), &mut |_| true)
            .unwrap_err()
            .message;
        assert!(
            !add_err.contains("can't call import_media")
                && !add_err.contains("is not available to this run's scripts"),
            "Aero must route pm.media.add -> import_media: {add_err}"
        );
    }

    /// A scripted edit names the revision the script planned on: when the
    /// person edits between two scripted edits, the second is refused as a
    /// direct edit at a stale revision would be.
    #[test]
    fn a_scripted_edit_after_the_persons_edit_is_refused_as_stale() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        let mut calls = 0;
        tools.before_script_call = Some(Box::new(move |host| {
            calls += 1;
            if calls == 3 {
                let mut person = McpSession::new(host.clone());
                person
                    .dispatch("start_session", &json!({"prompt":"The editor"}))
                    .unwrap();
                person
                    .dispatch("apply_commands", &json!({"commands":[
                        {"type":"add_layer","id":"theirs","name":"Theirs","layerType":"solid","from":0,"duration":4}]}))
                    .unwrap();
                person.finish(true).unwrap();
            }
        }));
        let script = json!({"op":"run","revision":fixture.revision,"args":{"script":
            "const keeper = pm.ids.layer('keeper');\nawait pm.layers.set(keeper, { name: 'One' });\nawait pm.layers.set(keeper, { name: 'Two' });"}});
        let error = tools
            .call("script", &script.to_string(), &mut |_| false)
            .unwrap_err()
            .message;
        assert!(
            error.contains("Line 3") && error.contains("changed from revision"),
            "{error}"
        );
        let host = fixture.host.lock().unwrap();
        let layers = host.view(&fixture.project).unwrap().snapshot.layers(None);
        // What it had done is taken back around the person's own edit.
        assert!(!layers.iter().any(|l| l.name == "One" || l.name == "Two"));
        assert!(layers.iter().any(|l| l.name == "Theirs"));
        // A script without a revision plans on the project as it starts.
        drop(host);
        let unplanned = json!({"op":"run","args":{"script":"return 1"}});
        assert!(
            tools
                .call("script", &unplanned.to_string(), &mut |_| false)
                .is_ok()
        );
    }

    /// PM-730 through a script: the person writes between a script's edit
    /// and its commit check. Nothing they did (here a broken layer) reaches
    /// the model as the script's finding.
    #[test]
    fn a_write_during_a_script_sends_the_model_none_of_the_persons_findings() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        tools.after_write = Some(Box::new(|host| {
            let mut human = McpSession::new(host.clone());
            human
                .dispatch("start_session", &json!({"prompt":"The editor"}))
                .unwrap();
            human
                .dispatch(
                    "apply_commands",
                    &json!({"commands":[
                        {"type":"add_layer","id":"ghost","name":"Ghost","layerType":"video",
                            "from":0,"duration":2,"content":{"asset":"ghost"}}
                    ]}),
                )
                .unwrap();
            human.finish(true).unwrap();
        }));
        let script = json!({"op":"run","args":{"script":
            "await pm.layers.set(pm.ids.layer('keeper'), { name: 'Aero' });"}});
        let outcome = tools.call("script", &script.to_string(), &mut |_| false);
        let text = match &outcome {
            Ok(value) => value.to_string(),
            Err(error) => error.message.clone(),
        };
        for finding in ["Ghost", "ghost", "missing-media"] {
            assert!(!text.contains(finding), "{text}");
        }
        assert!(text.contains(INTERLEAVED), "{text}");
        // undo session would restore over the person's layer: refused.
        let undo = tools
            .call("undo", &json!({"op":"session"}).to_string(), &mut |_| true)
            .unwrap_err();
        assert_eq!(undo.code, "revision_conflict", "{}", undo.message);
        // The person's layer stays.
        let host = fixture.host.lock().unwrap();
        let layers = host.view(&fixture.project).unwrap().snapshot.layers(None);
        assert!(layers.iter().any(|l| l.name == "Ghost"), "{text}");
    }

    /// The editor closes the project during a script: the script ends with
    /// a conflict, nothing panics, and Aero's next script says the project
    /// is gone.
    #[test]
    fn closing_the_project_during_a_script_ends_it_with_a_conflict() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        tools.after_write = Some(Box::new(move |host| {
            let _ = host.lock().unwrap().close_headless();
        }));
        let script = json!({"op":"run","args":{"script":
            "const keeper = pm.ids.layer('keeper');\nawait pm.layers.set(keeper, { name: 'One' });\nawait pm.layers.set(keeper, { name: 'Two' });"}});
        let _ = tools.call("script", &script.to_string(), &mut |_| false);
        tools.after_write = None;
        let _ = fixture.host.lock().unwrap().close_headless();
        let next = json!({"op":"run","args":{"script":
            "await pm.layers.set(pm.ids.layer('keeper'), { name: 'Again' });"}});
        let error = tools
            .call("script", &next.to_string(), &mut |_| false)
            .unwrap_err();
        assert_eq!(error.code, "revision_conflict", "{}", error.message);
    }

    /// PM-730: a file that goes offline between an edit's checks, under a
    /// layer whose source the edit left alone, is not the edit's, and nor
    /// are the blank frames it leaves. Switching the source to it is.
    #[test]
    fn media_going_offline_on_its_own_is_never_the_edits() {
        let offline =
            json!({"code":"media-offline","severity":"error","layerId":"clip","message":"offline"});
        let blank = json!({"code":"empty-frames","severity":"error","ranges":[[0.0, 2.0]]});
        let before = json!({"fps":10,"sampledEveryFrames":1,"issues":[],"sources":{"clip":"a"}});
        let on_its_own = json!({"fps":10,"sampledEveryFrames":1,
            "issues":[offline.clone(), blank.clone()],"sources":{"clip":"a"}});
        assert_eq!(introduced(&before, &on_its_own), Vec::<Value>::new());
        let switched = json!({"fps":10,"sampledEveryFrames":1,
            "issues":[offline.clone(), blank],"sources":{"clip":"b"}});
        let found = introduced(&before, &switched);
        assert_eq!(found[0], offline, "{found:?}");
        assert_eq!(found.len(), 2, "{found:?}");
    }

    /// A finding counts against the turn only when it is new: a rename
    /// rewords an old finding, a fix removes one, and blank frames count
    /// only where frames that showed something before are now blank.
    #[test]
    fn only_findings_the_turn_added_count() {
        let hidden = |name: &str| {
            json!({"code":"never-visible","severity":"warning","layerId":"veil",
                "message":format!("“{name}” is fully transparent")})
        };
        let blank =
            |ranges: Value| json!({"code":"empty-frames","severity":"error","ranges":ranges});
        let check = |issues: Vec<Value>| json!({"fps":10,"sampledEveryFrames":1,"issues":issues});
        let before = check(vec![
            hidden("Loading veil"),
            json!({"code":"no-media","severity":"warning","layerId":"clip","message":"“Clip” has no media"}),
            blank(json!([[1.0, 2.0]])),
        ]);
        // Renamed, the media fixed, the same blank second.
        let after = check(vec![hidden("Harness veil"), blank(json!([[1.0, 2.0]]))]);
        assert_eq!(introduced(&before, &after), Vec::<Value>::new());
        // Fewer blank frames than before is no failure.
        let shrunk = check(vec![blank(json!([[1.2, 1.8]]))]);
        assert_eq!(introduced(&before, &shrunk), Vec::<Value>::new());
        // One more blank frame is; so is a finding on another layer.
        let grown = check(vec![
            blank(json!([[1.0, 2.1]])),
            json!({"code":"never-visible","severity":"warning","layerId":"title","message":"“Title”"}),
        ]);
        let found = introduced(&before, &grown);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0]["layerId"], "title");
        // Only the newly blank tenth, never the older blank second.
        assert_eq!(found[1]["ranges"], json!([[2.0, 2.1]]));
    }

    /// A grouped call is named as the Powermove tool it runs, so the Agent
    /// panel words it as that tool (PM-763); an op with no tool has none.
    #[test]
    fn a_call_is_named_as_the_tool_it_runs() {
        use pm_agents::aero::Session;
        let fixture = fixture();
        let tools = tools(&fixture);
        let named = |tool: &str, op: &str| tools.routed(tool, &json!({"op":op}).to_string());
        assert_eq!(named("edit", "commands").as_deref(), Some("apply_commands"));
        assert_eq!(
            named("look", "transcribe").as_deref(),
            Some("transcribe_media")
        );
        assert_eq!(named("export", "video").as_deref(), Some("export_video"));
        assert_eq!(named("plan", "add").as_deref(), Some("update_plan"));
        assert_eq!(named("docs", "read").as_deref(), Some("read_docs"));
        assert_eq!(named("files", "check").as_deref(), Some("check_extension"));
        assert_eq!(
            named("undo", "session").as_deref(),
            Some("rollback_changes")
        );
        assert_eq!(
            named("files", "write").as_deref(),
            Some("edit_extension_files")
        );
        assert_eq!(named("look", "nonsense"), None);
        assert_eq!(tools.routed("edit", "not json"), None);
    }

    /// Every tool in the MCP catalog (the pinned main catalog with its
    /// native replacements, and the native tools) is reachable through one
    /// of Aero's grouped tools, or left out below on purpose, with why. A
    /// tool added to the catalog fails here until it is routed or excluded.
    #[test]
    fn every_catalog_tool_is_routed_through_aero_or_excluded_on_purpose() {
        // MCP agent tools Aero has no counterpart for, each with why.
        let excluded: Vec<(&str, &str)> = pm_agents::agent_surface::MCP
            .iter()
            .filter_map(|(name, aero)| match aero {
                pm_agents::agent_surface::Aero::Without(why) => Some((*name, *why)),
                pm_agents::agent_surface::Aero::Op(..) => None,
            })
            .collect();
        // Every tool `pm` calls in a script must be reachable from Aero.
        for tool in crate::script::api_tools() {
            assert!(
                script_route(&tool).is_some(),
                "pm calls {tool} which is missing from Aero ROUTES"
            );
        }
        // The catalog, run_script included.
        let names = crate::catalog::names();
        // Routed for scripts, or an MCP agent tool Aero has its own op for
        // (rollback_changes is undo session).
        let mut routed: std::collections::HashSet<&str> =
            ROUTES.iter().map(|(_, _, tool)| *tool).collect();
        routed.extend(
            pm_agents::agent_surface::MCP
                .iter()
                .filter(|(_, aero)| matches!(aero, pm_agents::agent_surface::Aero::Op(..)))
                .map(|(name, _)| *name),
        );
        let missing: Vec<&String> = names
            .iter()
            .filter(|name| {
                !routed.contains(name.as_str()) && !excluded.iter().any(|(e, _)| e == name)
            })
            .collect();
        assert!(
            missing.is_empty(),
            "Route these through an Aero tool (ROUTES) or exclude them with a reason: {missing:?}"
        );
        for (name, why) in &excluded {
            assert!(!why.is_empty());
            assert!(names.iter().any(|n| n == name), "{name} left the catalog");
            assert!(!routed.contains(name), "{name} is routed and excluded");
        }
        for (tool, op, backing) in ROUTES {
            assert!(names.iter().any(|n| n == backing), "{tool} {op}: {backing}");
            assert_eq!(route(tool, op).unwrap(), *backing);
        }
        // Every route is dispatched as a script's call runs it: an argument
        // no tool takes gets past Aero's dispatch to the tool body, which
        // refuses it.
        let fixture = fixture();
        let mut tools = tools(&fixture);
        for (tool, op, _) in ROUTES {
            let revision = fixture
                .host
                .lock()
                .unwrap()
                .revision(&fixture.project)
                .unwrap();
            let refused = op_call(
                &mut tools,
                tool,
                op,
                Some(revision),
                json!({"unreachable":true}),
            )
            .err();
            let message = refused.map(|e| e.message).unwrap_or_default();
            assert!(
                !message.starts_with("Unknown Aero tool")
                    && !message.starts_with(&format!("Choose {tool} op"))
                    && !message.contains("outside this run's Access"),
                "{tool} {op} is declared but Aero never dispatches it: {message}"
            );
        }
    }

    /// A speech service standing in for the app's: it echoes what reached
    /// it, and finishes a caption job on its second call.
    struct Speech;
    impl crate::services::Speech for Speech {
        fn transcribe(&self, _: &crate::services::FrozenProject, args: &Value) -> Result<Value> {
            Ok(json!({"timeBase":"composition","heard":args}))
        }
        fn captions(
            &self,
            _: &crate::services::FrozenProject,
            args: &Value,
            _: u32,
        ) -> Result<Value> {
            if args.get("jobId").is_none() {
                return Ok(json!({"status":"running","jobId":"captions-1","progress":0.5}));
            }
            Ok(json!({"status":"done","cues":1,"language":"en","command":{
                "type":"add_captions","id":"subs","name":"Captions","from":0,
                "cues":[{"start":0.5,"end":1.5,"text":"Hello there"}]}}))
        }
    }

    /// `tool`'s `op` as a script's `pm` call runs it (edits run inside a
    /// script only).
    fn op_call(
        tools: &mut Tools,
        tool: &str,
        op: &str,
        revision: Option<u64>,
        args: Value,
    ) -> Result<Value> {
        let input = Input { op, revision, args };
        tools.in_script = tool == "edit";
        let result = tools.run(tool, input, &mut |_| true);
        tools.in_script = false;
        result
    }

    fn script(tools: &mut Tools, script: &str) -> Result<Value> {
        let input = json!({"op":"run","args":{"script":script}}).to_string();
        tools.call("script", &input, &mut |_| true)
    }

    /// Each new op reaches its MCP tool's body: transcription, captions (one
    /// checked edit, one Undo), the project check, caption export, and the
    /// host-backed tools (import, command, export), which answer as their
    /// MCP tools do when this headless host lacks the capability.
    #[test]
    fn aero_ops_forward_to_their_mcp_tools() {
        let fixture = fixture();
        fixture.host.lock().unwrap().speech = Some(Arc::new(Speech));
        let mut tools = tools(&fixture);
        let revision = fixture.revision;

        let heard = op_call(
            &mut tools,
            "look",
            "transcribe",
            None,
            json!({"layerId":"keeper","output":true,"query":"hello"}),
        )
        .unwrap();
        assert_eq!(heard["heard"]["output"], true, "{heard}");
        assert_eq!(heard["heard"]["query"], "hello");

        let check = op_call(&mut tools, "project", "check", None, json!({})).unwrap();
        assert!(
            check["issues"].is_array() && check["revision"] == json!(revision),
            "{check}"
        );

        // Captions through a script: it waits on the transcription job,
        // then writes the captions as one checked edit.
        let done = script(
            &mut tools,
            "return await pm.captions.generate([pm.ids.layer('keeper')], { style: 'boxed' });",
        )
        .unwrap();
        assert_eq!(done["ok"], true, "{done}");
        let layers = |f: &Fixture| {
            f.host.lock().unwrap().read_document(&f.project).unwrap()["layers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| l["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert!(layers(&fixture).contains(&"subs".to_owned()));

        let srt = op_call(
            &mut tools,
            "export",
            "captions",
            None,
            json!({"layerId":"subs","format":"srt"}),
        )
        .unwrap();
        assert!(srt.to_string().contains("Hello there"), "{srt}");

        // One Undo takes the captions back.
        fixture
            .host
            .lock()
            .unwrap()
            .undo(&fixture.project, pm_kernel::Origin::Interface, 0)
            .unwrap();
        assert_eq!(layers(&fixture), vec!["keeper".to_owned()]);

        // Host-backed tools this headless host lacks: a script reaches
        // them, and they refuse as their MCP tools refuse.
        for call in [
            "await pm.media.add('/synthetic/clip.mov', { at: 0 });",
            "await pm.commands.run('rippleDelete');",
        ] {
            let error = script(&mut tools, call).unwrap_err().message;
            assert!(
                !error.contains("can't call") && !error.contains("Choose"),
                "{call}: {error}"
            );
        }
    }

    /// Editor access reaches what MCP inspection reaches: transcription,
    /// the check and caption text, never edits, captions, import or export.
    #[test]
    fn editor_access_reaches_only_what_mcp_inspection_reaches() {
        let fixture = fixture();
        fixture.host.lock().unwrap().speech = Some(Arc::new(Speech));
        let scope = fixture.profile.path().join("aero-editor");
        fs::create_dir_all(&scope).unwrap();
        let mut tools = Tools::open(
            fixture.host.clone(),
            &fixture.project,
            None,
            &scope,
            pm_agents::Access::Editor,
            None,
        )
        .unwrap();
        let revision = fixture.revision;
        assert!(
            op_call(
                &mut tools,
                "look",
                "transcribe",
                None,
                json!({"layerId":"keeper"})
            )
            .is_ok()
        );
        assert!(op_call(&mut tools, "project", "check", None, json!({})).is_ok());
        for (tool, op) in [
            ("edit", "captions"),
            ("edit", "import"),
            ("edit", "command"),
            ("edit", "video"),
            ("export", "video"),
            ("export", "status"),
        ] {
            let error = op_call(&mut tools, tool, op, Some(revision), json!({})).unwrap_err();
            assert!(
                error.message.contains("outside this run's Access"),
                "{tool} {op}: {}",
                error.message
            );
        }
        assert_eq!(
            fixture
                .host
                .lock()
                .unwrap()
                .revision(&fixture.project)
                .unwrap(),
            revision
        );
    }

    /// A cut through a script is one checked edit: the clip closes up, the
    /// check finds no new blank frames, and one Undo restores everything.
    #[test]
    fn aero_cuts_ranges_in_one_checked_script_and_one_undo() {
        let fixture = fixture();
        {
            let mut host = fixture.host.lock().unwrap();
            let revision = host.revision(&fixture.project).unwrap();
            host.apply_commands(&fixture.project, vec![pm_kernel::MediaCommand::AddAsset{
                asset_id:"a".into(),
                asset:pm_model::json::parse(r#"{"id":"a","name":"Talk","kind":"video","dur":30,"w":640,"h":360,"persisted":true,"sourcePath":"/synthetic/talk.mp4"}"#).unwrap()}.into()],
                "Synthetic fixture", pm_kernel::Origin::Mcp, revision, 1).unwrap();
        }
        let mut seed = McpSession::new(fixture.host.clone());
        seed.dispatch("start_session", &json!({"prompt":"Seed"}))
            .unwrap();
        seed.dispatch(
            "apply_commands",
            &json!({"commands":[{"type":"add_layer","id":"talk",
            "layerType":"video","name":"Talk","from":0,"duration":4,
            "content":{"asset":"a","trim":0,"speed":1,"embeddedAudio":false}}]}),
        )
        .unwrap();
        seed.finish(true).unwrap();
        let read = || {
            fixture
                .host
                .lock()
                .unwrap()
                .read_document(&fixture.project)
                .unwrap()
        };
        let before = read();
        let mut tools = tools(&fixture);
        let cut = script(
            &mut tools,
            "return await pm.timeline.cut(pm.ids.layer('talk'), [[1, 1.5], [1.51, 2]]);",
        )
        .unwrap();
        assert_eq!(cut["ok"], true, "{cut}");
        assert_eq!(cut["value"]["cuts"], 1, "{cut}");
        assert!(
            (cut["value"]["removed"].as_f64().unwrap() - 1.0).abs() < 1e-6,
            "{cut}"
        );
        // The solid under the clip still runs to 4 s, so the composition
        // keeps its length.
        assert_eq!(read()["dur"], 4.0);
        fixture
            .host
            .lock()
            .unwrap()
            .undo(&fixture.project, pm_kernel::Origin::Interface, 0)
            .unwrap();
        let after = read();
        assert_eq!(
            (&after["layers"], &after["dur"]),
            (&before["layers"], &before["dur"])
        );
    }

    #[test]
    fn docs_list_and_read_include_all_seven_v4_ts_topics() {
        let reg = crate::script::registry(&pm_kernel::state::StateSnapshot::seeded(), None);
        let listed = docs(&reg, "list", &json!({})).unwrap();
        let names: Vec<&str> = listed["topics"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        for topic in [
            "v4/ui.ts",
            "v4/hooks.ts",
            "v4/protocol.ts",
            "v4/host-api.ts",
            "v4/schemas.ts",
            "v4/builtin.ts",
            "v4/effect-definition.ts",
        ] {
            assert!(names.contains(&topic), "missing topic {topic} in {names:?}");
            let read = docs(&reg, "read", &json!({ "topic": topic })).unwrap();
            assert_eq!(read["topic"], topic);
            assert!(
                !read["body"].as_str().unwrap_or_default().is_empty(),
                "empty topic body for {topic}"
            );
        }
    }
}
