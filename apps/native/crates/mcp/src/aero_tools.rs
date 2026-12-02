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
/// Another writer changed the project while an edit ran: the edit is not
/// kept, and nothing found meanwhile is the model's to repair.
const CHANGED: &str =
    "The project changed while this edit ran, so it wasn't kept. Read the project again and retry.";
/// The project check couldn't run around an edit.
const UNCHECKED: &str = "The project check couldn't run for this edit, so it wasn't kept. Read the project again and retry.";
/// An edit the kernel can't take back (it lands in a composition by id: raw
/// ops, PM-734) is never refused; what it introduced is the model's.
const KEPT_WITH_PROBLEMS: &str = "This edit introduced the problems listed in problems. It is applied (one Undo takes it back): fix them, or undo the edit, before finishing.";

#[path = "aero_tools/files.rs"]
mod files;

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
        if access != pm_agents::Access::Editor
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
            "selection": state["selection"].take(),
            "layers": state["layers"].take(),
            "layerCount": state["layerCount"].take(),
        }))
    }

    pub fn call(
        &mut self,
        tool: &str,
        input: &str,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Value> {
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
        use pm_agents::aero::Permission;
        match pm_agents::aero::permission(self.access, tool, input.op) {
            Permission::Allow => {}
            Permission::Approve if approve(&format!("Allow Aero to {tool} {}?", input.op)) => {}
            Permission::Approve => {
                return Err(Error::invalid(
                    "This change needs approval. Ask the user to approve it in the Agent panel.",
                ));
            }
            Permission::Deny => {
                return Err(Error::invalid(
                    "This tool is outside this run's Access. Ask the user to change Access and start a new turn.",
                ));
            }
        }
        match tool {
            "project" => self.project(input.op, &input.args),
            "edit" => self.edit(input),
            "look" => self.look(input.op, &input.args),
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
        if op == "effects" {
            return self.effects(args);
        }
        if op == "memory"
            && args["operation"].as_str().unwrap_or("list") != "list"
            && self.access == pm_agents::Access::Editor
        {
            return Err(Error::invalid(
                "This tool is outside this run's Access. Ask the user to change Access and start a new turn.",
            ));
        }
        let backing = route("project", op)?;
        // A view reads the document in several steps while the editor may
        // write. Its data belongs to a revision only when the revision is
        // the same right before and right after it (revisions only grow).
        let revision_now = |tools: &Self| -> Result<u64> {
            let document = tools.active()?.document;
            Automation::fenced(&tools.session.host, document)?.revision(&tools.project)
        };
        // Summary is the paged layer index its description names; a layer's
        // properties come from op layer. Every later model call carries
        // this result, so the full state stays opt-in (indexOnly:false).
        let mut args = args.clone();
        if op == "summary" {
            for (key, value) in [("indexOnly", json!(true)), ("layerLimit", json!(40))] {
                if args.get(key).is_none() {
                    args[key] = value;
                }
            }
        }
        let (mut result, revision) = 'read: {
            for _ in 0..8 {
                let before = revision_now(self)?;
                let result = self.session.dispatch(backing, &args)?;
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
        if op == "markers" {
            result = json!({"markers":result["markers"].take()});
        }
        result["revision"] = json!(revision);
        Ok(result)
    }

    fn edit(&mut self, mut input: Input<'_>) -> Result<Value> {
        let mut backing = route("edit", input.op)?;
        let media = matches!(
            input.op,
            "import" | "import_asset" | "replace_media" | "manage_media" | "update_svg"
        );
        let mut captions = None;
        if input.revision.is_some() && input.op == "captions" {
            // Transcription runs before the edit: only the finished captions
            // are written, as one checked edit at the named revision.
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
        // Inside a script: capture each touched composition's pre-script check
        // baseline once, apply the edit without mid-script `check_project`
        // aborts (valid intermediate states like `assemble` stay alive), and
        // run `check_project` once when the script commits.
        if self.in_script {
            let comp = self.target(&input.args)?;
            if self.check_edits && !self.script_baselines.contains_key(&comp) {
                let before = match self.findings(&comp, self.own.get(&comp).and_then(|own| own.stride)) {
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
            let revision = Automation::fenced(&self.session.host, document)?.revision(&self.project)?;
            if let Some(active) = self.session.active.as_mut() {
                active.baseline = revision;
                active.committed |= revision != expected;
            }
            self.undo_safe &= expected == self.own_revision;
            self.own_revision = revision;
            result["revision"] = json!(revision);
            if let (Some(Value::Object(done)), Some(fields)) =
                (captions, result.as_object_mut())
            {
                fields.extend(done);
            }
            return Ok(result);
        }
        // The composition the edit lands in, and its findings right before
        // the write: an edit is answerable only for what it changes there.
        let comp = self.target(&input.args)?;
        // Dispatch writes an edit aimed at a composition by id as raw ops,
        // which an abort doesn't take back yet (PM-734): such an edit is
        // committed and warned about, never refused.
        let scoped = media
            || input.args.get("compositionId").is_some()
            || (self.session.agent_token.is_some() && self.active()?.default_comp.is_some());
        let before = if self.check_edits {
            match self.findings(&comp, self.own.get(&comp).and_then(|own| own.stride)) {
                Ok(before) => before,
                Err(error) if error.code == "revision_conflict" => return Err(error),
                Err(_) => return Err(Error::invalid(UNCHECKED)),
            }
        } else {
            Value::Null
        };
        let stride = before["sampledEveryFrames"].as_u64().map(|s| s as usize);
        let mut added = Vec::new();
        // What the turn's own edits introduced here and still stands after
        // this edit: one the turn fixed is dropped, so whoever brings it
        // back later is not the turn.
        let mut standing = Vec::new();
        // The revision this edit's own write produced, and whether its
        // findings were checked.
        let mut written = None;
        let mut checked = !self.check_edits;
        let previous_focus = self.active()?.focus.clone();
        let label = input.args["label"]
            .as_str()
            .filter(|label| !label.trim().is_empty())
            .unwrap_or("Aero edit");
        let label = label.trim().chars().take(80).collect::<String>();
        let writer = self.session.writer;
        // The last point where Stop cancels the edit: past it, the mutation is
        // admitted and settles as one transaction before the turn ends.
        self.halted()?;
        // SVG file changes use native media Undo. They atomically attach a
        // retained source and its layer edits in their own guarded transaction.
        let lease = if media || backing == "select_layers" {
            None
        } else {
            let mut host = Automation::fenced(&self.session.host, document)?;
            Some(host.begin_checked_edit(&self.project, writer, &label, expected)?)
        };

        self.session.aero_revision = Some(expected);
        let edit = self.session.dispatch(backing, &input.args);
        self.session.aero_revision = None;
        #[cfg(test)]
        if let Some(hook) = self.after_write.as_mut() {
            hook(&self.session.host);
        }
        let result = edit.and_then(|mut result| {
            if result["results"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item["ok"] == false))
            {
                return Err(Error::invalid(format!(
                    "The edit could not apply every command. Read the tool errors and retry: {}.",
                    result["results"]
                )));
            }
            written = result["revision"].as_u64();
            let after = if self.check_edits {
                match self.findings(&comp, stride) {
                    Ok(after) => after,
                    Err(_) if scoped => {
                        result["note"] = json!("The project check couldn't run after this edit. It is applied (one Undo takes it back).");
                        return Ok(result);
                    }
                    Err(_) => return Err(Error::invalid(UNCHECKED)),
                }
            } else {
                Value::Null
            };
            checked = true;
            // The write is verified (no other writer between the two checks,
            // or it does not commit), so what is new is this edit's doing. It
            // is refused for an error; its warnings are what this turn's own
            // edits introduced in this composition and have not fixed yet.
            added = introduced(&before, &after);
            let errors: Vec<_> = added
                .iter()
                .filter(|issue| issue["severity"] == "error")
                .collect();
            if !errors.is_empty() && !scoped {
                return Err(Error::invalid(format!(
                    "Project check failed. Fix these issues before retrying: {}",
                    json!(errors)
                )));
            }
            if !errors.is_empty() {
                result["problems"] = json!(errors);
                result["note"] = json!(KEPT_WITH_PROBLEMS);
            }
            let mut own: Vec<_> = self
                .own
                .get(&comp)
                .into_iter()
                .flat_map(|own| &own.issues)
                .filter_map(|issue| present(issue, &after))
                .collect();
            merge(&mut own, added.clone());
            standing = own.clone();
            result["warnings"] = json!(
                own.iter()
                    .filter(|issue| issue["severity"] != "error")
                    .collect::<Vec<_>>()
            );
            result["checkFrames"] = json!([self.active()?.time]);
            Ok(result)
        });

        // Settle against the document the edit began on, even when the
        // session has meanwhile let go of a closed or replaced project.
        let gone = self.session.active.is_none();
        let mut host = Automation::fenced(&self.session.host, document)?;
        let checked_revision = written.unwrap_or(expected);
        let current = host.revision(&self.project);
        // Another writer between this edit's write and now.
        let moved = written.is_some() && current.as_ref().ok() != Some(&checked_revision);
        let commit = !gone && result.is_ok() && !moved;
        let settled = match lease {
            Some(lease) => host.finish_checked_edit(&self.project, writer, lease, commit),
            None => current.map(|revision| (revision, None)),
        };
        drop(host);
        let (revision, notice) = match settled {
            Ok(settled) => settled,
            Err(_) if gone || self.session.active.is_none() => {
                return Err(Error::conflict(GONE));
            }
            Err(error) => return Err(error),
        };
        // What an abort could not take back stays applied: say so.
        let kept = notice.map(|reason| {
            format!(
                " Part of this edit stayed applied because another editor changed the same values meanwhile ({reason}); the project is at revision {revision}. Read it before continuing."
            )
        });
        let Some(active) = self.session.active.as_mut() else {
            return Err(Error::conflict(format!(
                "{GONE}{}",
                kept.unwrap_or_default()
            )));
        };
        active.transaction = None;
        active.baseline = revision;
        // A confirmed clean abort leaves the project as this run left it.
        let clean_abort = !commit && kept.is_none() && revision == expected;
        // An abort that left the revision moved without saying why (raw ops
        // it can't take back, PM-734): say so rather than claim nothing kept.
        let kept = kept.or_else(|| {
            (!commit && written.is_some() && revision != expected).then(|| {
                format!(
                    " Part of this edit may still be applied; the project is at revision {revision}. Read it before continuing."
                )
            })
        });
        self.undo_safe &= expected == self.own_revision && (commit || clean_abort);
        self.own_revision = revision;
        if !commit {
            active.focus = previous_focus;
        }
        match result {
            Ok(mut result) if commit => {
                active.committed |= revision != expected;
                let own = self.own.entry(comp).or_default();
                own.stride = own.stride.or(stride);
                if self.check_edits && checked {
                    own.issues = standing;
                } else {
                    merge(&mut own.issues, added);
                }
                result["revision"] = json!(revision);
                if let (Some(Value::Object(done)), Some(fields)) =
                    (captions, result.as_object_mut())
                {
                    fields.extend(done);
                }
                Ok(result)
            }
            // Whatever was found meanwhile may be the other writer's: only
            // the fixed message goes back.
            _ if moved => Err(Error::conflict(format!(
                "{CHANGED}{}",
                kept.unwrap_or_default()
            ))),
            Ok(_) => Err(Error::conflict(format!(
                "The project changed during verification. Read its current state before retrying.{}",
                kept.unwrap_or_default()
            ))),
            Err(mut error) => {
                if let Some(kept) = kept {
                    error.message.push_str(&kept);
                }
                Err(error)
            }
        }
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
        if op == "run" && args.get("types").is_some()
            || op == "types" && args.get("script").is_some()
        {
            return Err(Error::invalid("op run takes script; op types takes types."));
        }
        // Like a direct edit, a script's edits name the revision they were
        // planned on: the one the model read before writing the script,
        // then whatever the script itself reads or writes.
        // Without one, the script plans on the project as it starts.
        let mut planned = match (op, revision) {
            ("run", None) => {
                let document = self.active()?.document;
                Some(Automation::fenced(&self.session.host, document)?.revision(&self.project)?)
            }
            (_, revision) => revision,
        };
        let reachable = |name: &str| script_route(name).is_some();
        let mut script =
            match self
                .session
                .plan_script(args, Some(self.halt.clone()), &reachable)?
            {
                // A script that did not type-check is a failed call; nothing ran.
                super::script::Plan::Answer(value) if value["ok"] == false => {
                    return Err(Error::invalid(value.to_string()));
                }
                super::script::Plan::Answer(value) => return Ok(value),
                super::script::Plan::Run(script) => *script,
            };
        let keep_partial = script.keep_partial;
        let before_tx_changed = script.before_tx_changed;
        let before_state = script.before_state.clone();
        let script_doc = script.document;
        self.session.script_shown.clear();
        self.script_baselines.clear();
        self.in_script = true;
        let shared = std::cell::RefCell::new((&mut *self, &mut planned, approve));
        let run = script.run(
            &mut |name, args| {
                let mut held = shared.borrow_mut();
                let (tools, planned, approve) = &mut *held;
                tools
                    .script_call(name, args, planned, &mut **approve)
                    .map_err(|error| error.message)
            },
            &mut |name, args| {
                let mut held = shared.borrow_mut();
                let (tools, _, approve) = &mut *held;
                tools
                    .script_start(name, args, &mut **approve)
                    .map_err(|error| error.message)
            },
        );
        self.in_script = false;
        let baselines = std::mem::take(&mut self.script_baselines);
        let mut result = self.session.settle_script(script, run)?;
        if let Ok(host) = Automation::fenced(&self.session.host, script_doc)
            && let Ok(rev) = host.revision(&self.project)
        {
            self.own_revision = rev;
        }
        // A failed script is a failed tool call (already rolled back atomically
        // unless keepPartial: true).
        if result["ok"] == false {
            self.session.script_shown.clear();
            return Err(Error::invalid(result.to_string()));
        }
        // Run `check_project` ONCE on commit for every composition the script
        // edited, never mid-script.
        if result["changed"] == true && self.check_edits && !baselines.is_empty() {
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
                            commit_errors.push(json!({"code":"unchecked","severity":"error","message":UNCHECKED}));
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
                    before_tx_changed,
                    &before_state,
                );
                if let Ok(host) = Automation::fenced(&self.session.host, script_doc)
                    && let Ok(rev) = host.revision(&self.project)
                {
                    self.own_revision = rev;
                }
                self.session.script_shown.clear();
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
        // Images the script showed come back as images (Aero stores each as
        // a handle the model views).
        if !self.session.script_shown.is_empty() {
            return Ok(Value::Array(self.session.with_shown(&result)));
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
        let input = json!({"op": op, "revision": revision, "args": args}).to_string();
        let result = Tools::call(self, tool, &input, approve)?;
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
        let input = json!({"op": op, "args": args}).to_string();
        let result = Tools::call(self, tool, &input, approve);
        self.session.script_start_end(cache_key, result)
    }

    /// `project effects`: the effects `add_effect` takes, by id, label and
    /// group (args.group narrows them); args.id gives one effect's
    /// parameters with their defaults and ranges.
    fn effects(&self, args: &Value) -> Result<Value> {
        let document = self.active()?.document;
        let effects =
            Automation::fenced(&self.session.host, document)?.effects(Some(&self.project));
        if let Some(id) = args["id"].as_str() {
            let effect = effects.iter().find(|e| e["id"] == id).ok_or_else(|| {
                let ids = effects
                    .iter()
                    .filter_map(|e| e["id"].as_str())
                    .collect::<Vec<_>>();
                Error::invalid(format!(
                    "Unknown effect \"{id}\". Use one of these effect ids: {}.",
                    ids.join(", ")
                ))
            })?;
            let parameters = effect["params"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    let mut row = json!({"key":p["k"],"label":p["label"],"type":p.get("type").cloned().unwrap_or(json!("number")),"default":p["def"]});
                    for (from, to) in [("min", "min"), ("max", "max"), ("unit", "unit"), ("options", "options"), ("group", "section"), ("defaultFrom", "defaultFrom")] {
                        if let Some(value) = p.get(from).filter(|v| !v.is_null()) {
                            row[to] = value.clone();
                        }
                    }
                    row
                })
                .collect::<Vec<_>>();
            return Ok(
                json!({"id":id,"label":effect["label"],"group":effect["group"],"parameters":parameters}),
            );
        }
        let group = args["group"].as_str().map(str::to_lowercase);
        let rows = effects
            .iter()
            .filter(|e| {
                group
                    .as_deref()
                    .is_none_or(|g| e["group"].as_str().is_some_and(|eg| eg.to_lowercase() == g))
            })
            .map(|e| json!({"id":e["id"],"label":e["label"],"group":e["group"]}))
            .collect::<Vec<_>>();
        Ok(json!({"effects":rows}))
    }

    fn look(&mut self, op: &str, args: &Value) -> Result<Value> {
        self.session.dispatch(route("look", op)?, args)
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

    fn extension(&mut self, op: &str, args: &Value) -> Result<Value> {
        match op {
            "list" => {
                let document = self.active()?.document;
                let installed =
                    Automation::fenced(&self.session.host, document)?.installed_extensions();
                Ok(json!({"installed":installed}))
            }
            "check" => {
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
                let manifest =
                    extensions::preview_source(host.as_ref(), stage, id, scratch.path())?;
                host.check(scratch.path(), &manifest).map_err(|message| Error::invalid(
                    format!("{id} failed its compile or activation check. Fix the reported source and run extension check again. {message}")
                ))?;
                Ok(json!({"id":id,"checked":true}))
            }
            "publish" | "remove" => {
                let declared = if op == "remove" {
                    json!({"extensions":[{"id":args["id"],"action":"removed"}]})
                } else {
                    args.clone()
                };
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
            let result = extensions::restore(host.as_ref(), &self.project, id)?;
            extensions::record_restore(
                host.as_ref(),
                &result,
                &pm_ext_history::Author::agent("Aero"),
            );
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
            extensions::refresh(stage, &restored)?;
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
        failures
    }

    pub fn finish(&mut self) -> Result<()> {
        self.session.finish(true)?;
        Ok(())
    }
}

/// Each forwarding op of Aero's grouped tools, as (tool, op, the MCP tool
/// whose body it runs). `edit captions` runs `generate_captions`, then writes
/// its captions with `apply_commands`; `extension publish/remove` add the
/// staged health and probe checks; `extension check` compiles without an MCP
/// tool; `files`, `undo`, `docs` and `plan` are Aero's own.
pub(crate) const ROUTES: &[(&str, &str, &str)] = &[
    ("project", "summary", "get_project_state"),
    ("project", "layer", "get_project_state"),
    ("project", "markers", "get_project_state"),
    ("project", "timeline", "get_timeline"),
    ("project", "media", "list_media"),
    ("project", "check", "check_project"),
    ("project", "scene", "get_3d_scene"),
    ("project", "memory", "project_memory"),
    ("project", "commands", "list_commands"),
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
    ("panel", "capture", "capture_panel"),
    ("panel", "begin", "panel_begin"),
    ("panel", "build", "panel_build"),
    ("panel", "layout", "get_panel_layout"),
    ("panel", "set_layout", "set_panel_layout"),
    ("panel", "pointer", "computer_use_panel"),
    ("panel", "workspace", "get_workspace_state"),
    ("extension", "publish", "publish_extensions"),
    ("extension", "remove", "publish_extensions"),
    ("extension", "fork", "fork_builtin_extension"),
    ("extension", "rebase", "stage_fork_rebase"),
    ("extension", "validate", "validate_effect"),
    ("extension", "inspect_workspace", "inspect_creative_workspace"),
    ("extension", "inspect_extension", "inspect_creative_extension"),
    ("extension", "store_search", "store_search"),
    ("extension", "store_info", "store_extension"),
    ("extension", "store_source", "store_source"),
    ("extension", "store_library", "store_library"),
    ("extension", "store_install", "store_install"),
    ("extension", "store_update", "store_update"),
    ("extension", "store_uninstall", "store_uninstall"),
    ("extension", "store_publish_prepare", "store_publish_prepare"),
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

/// Ops Aero answers itself, without an MCP tool of their own.
const OWN_OPS: &[(&str, &str)] = &[
    ("project", "effects"),
    ("extension", "list"),
    ("extension", "check"),
];

/// The name an op Aero answers itself shows as in the Agent panel (the
/// panel words each name as a person would: `read_docs` is "Read the docs").
fn own_name(tool: &str, op: &str) -> Option<&'static str> {
    Some(match (tool, op) {
        ("project", "effects") => "list_effects",
        ("extension", "list") => "list_extensions",
        ("extension", "check") => "check_extension",
        ("look", "view") => "view_image",
        ("docs", _) => "read_docs",
        ("files", "list" | "grep" | "read") => "read_extension_files",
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
            let mut ops: Vec<&str> = ROUTES
                .iter()
                .filter(|(t, _, _)| *t == tool)
                .map(|(_, o, _)| *o)
                .collect();
            ops.extend(OWN_OPS.iter().filter(|(t, _)| *t == tool).map(|(_, o)| *o));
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
        .map(|(topic, _, body)| json!({"topic":topic,"body":body}))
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
];

impl pm_agents::aero::Session for Tools {
    fn routed(&self, tool: &str, input: &str) -> Option<String> {
        let input: Input<'_> = serde_json::from_str(input).ok()?;
        route(tool, input.op)
            .ok()
            .or_else(|| own_name(tool, input.op))
            .map(str::to_owned)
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
        use base64::Engine;
        let value = Tools::call(self, tool, input, approve).map_err(|e| e.to_string())?;
        let mut result = pm_agents::aero::ToolResult::text(value.to_string());
        if let Some(parts) = value.as_array()
            && parts.iter().any(|part| part["type"] == "image")
        {
            let mut text = Vec::new();
            for part in parts {
                if let Some(data) = part["data"].as_str().filter(|_| part["type"] == "image") {
                    let mime = part["mimeType"].as_str().unwrap_or("image/png");
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .map_err(|e| format!("The renderer returned an unreadable image: {e}"))?;
                    result.images.push((mime.into(), bytes));
                } else {
                    text.push(part.clone());
                }
            }
            result.text = json!(text).to_string();
        }
        Ok(result)
    }

    fn failures(&mut self) -> Vec<Failure> {
        Tools::failures(self)
    }
    fn begin(&mut self) {
        self.own.clear();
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

    fn rename(revision: u64, name: &str) -> String {
        json!({"op":"commands","revision":revision,"args":{"commands":[
            {"type":"set_layer","target":"keeper","patch":{"name":name}}
        ]}})
        .to_string()
    }

    /// A colour grade through Aero's own ops: it finds the grading effects
    /// ids and parameters, adds them by id, and an id that names no effect
    /// is refused with the right ones (an owner's turn guessed "curves").
    #[test]
    fn aero_finds_colour_effects_and_adds_them_by_id() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        let mut call =
            |tool: &str, input: Value| tools.call(tool, &input.to_string(), &mut |_| true);
        let colour = call("project", json!({"op":"effects","args":{"group":"Color"}})).unwrap();
        let ids = colour["effects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        for id in [
            "colorWheels",
            "colorCurves",
            "levels",
            "exposure",
            "colorSpaceTransform",
        ] {
            assert!(ids.contains(&id), "{id} in {ids:?}");
        }
        assert!(
            colour["effects"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["group"] == "Color")
        );
        let wheels = call(
            "project",
            json!({"op":"effects","args":{"id":"colorWheels"}}),
        )
        .unwrap();
        assert_eq!(wheels["label"], "Color Wheels");
        let parameters = wheels["parameters"].as_array().unwrap();
        assert!(
            parameters
                .iter()
                .any(|p| p["key"].is_string() && p["min"].is_number() && p["max"].is_number()),
            "{wheels}"
        );
        let unknown = call("project", json!({"op":"effects","args":{"id":"curves"}})).unwrap_err();
        assert!(
            unknown.message.contains("colorCurves"),
            "{}",
            unknown.message
        );

        let revision = fixture.revision;
        let wrong = call(
            "edit",
            json!({"op":"commands","revision":revision,"args":{"commands":[
            {"type":"add_effect","target":"keeper","effect":"curves"}]}}),
        )
        .unwrap_err();
        assert_eq!(wrong.code, "invalid_arguments");
        assert!(
            wrong.message.contains("Did you mean colorCurves?"),
            "{}",
            wrong.message
        );
        let added = call(
            "edit",
            json!({"op":"commands","revision":revision,"args":{"commands":[
            {"type":"add_effect","target":"keeper","effect":"colorWheels"},
            {"type":"add_effect","target":"keeper","effect":"colorCurves"}]}}),
        )
        .unwrap();
        assert!(added["revision"].as_u64().unwrap() > revision, "{added}");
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

    /// `extension list` lists the installed extensions; an op a group
    /// doesn't have names every op it does have, its own ones included.
    #[test]
    fn extension_list_and_unknown_ops_name_what_exists() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        let listed = tools
            .call("extension", &json!({"op":"list"}).to_string(), &mut |_| {
                true
            })
            .unwrap();
        assert!(listed["installed"].is_array(), "{listed}");
        let wrong = tools
            .call("extension", &json!({"op":"show"}).to_string(), &mut |_| {
                true
            })
            .unwrap_err();
        assert!(
            wrong.message.starts_with("Choose extension op publish, remove, fork, rebase,")
                && wrong.message.ends_with(", list, check."),
            "{}",
            wrong.message
        );
        let wrong = tools
            .call("project", &json!({"op":"effect"}).to_string(), &mut |_| {
                true
            })
            .unwrap_err();
        assert!(wrong.message.ends_with(", effects."), "{}", wrong.message);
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
        // Every `pm` call that type-checks is reachable from Aero (e.g.
        // pm.project.memory), while a name pm doesn't have is a type error
        // and nothing runs.
        let mem_script = json!({"op":"run","args":{"script":"return await pm.project.memory()"}});
        let mem = tools.call("script", &mem_script.to_string(), &mut |_| false).unwrap();
        assert_eq!(mem["ok"], true, "{mem}");
        let blocked = json!({"op":"run","args":{"script":"await pm.export_video({})"}});
        let error = tools
            .call("script", &blocked.to_string(), &mut |_| false)
            .unwrap_err()
            .message;
        assert!(error.contains("Property 'export_video' does not exist"), "{error}");
        assert!(error.contains("\"ok\":false"), "{error}");
    }

    /// `project` and `edit` left Aero's tool list: their routes are reached
    /// only through scripts, so pm must call each one.
    #[test]
    fn the_routes_aero_no_longer_lists_are_reached_by_pm() {
        let reachable = crate::script::api_tools();
        for (tool, op, backing) in ROUTES {
            if ["project", "edit"].contains(tool) {
                assert!(
                    reachable.iter().any(|n| n == backing),
                    "{tool} {op}: {backing}"
                );
                assert!(script_route(backing).is_some(), "{backing}");
            }
        }
        assert_eq!(
            script_route("get_project_state"),
            Some(("project", "layer"))
        );
        assert_eq!(script_route("apply_commands"), Some(("edit", "commands")));
        assert_eq!(script_route("project_memory"), Some(("project", "memory")));
        assert_eq!(script_route("import_media"), Some(("edit", "import_asset")));
        assert_eq!(script_route("manage_media"), Some(("edit", "manage_media")));
        assert_eq!(script_route("replace_media"), Some(("edit", "replace_media")));
        assert_eq!(script_route("list_commands"), Some(("project", "commands")));
        assert_eq!(script_route("export_project"), Some(("export", "project")));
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
        assert!(layers.iter().any(|l| l.name == "One"));
        assert!(!layers.iter().any(|l| l.name == "Two"));
        // A script without a revision plans on the project as it starts.
        drop(host);
        let unplanned = json!({"op":"run","args":{"script":"return 1"}});
        assert!(
            tools
                .call("script", &unplanned.to_string(), &mut |_| false)
                .is_ok()
        );
    }

    /// P1-3: another editor writes the same value between Aero's write and
    /// its check, and its write fails the check. The abort cannot take Aero's
    /// work back, and the tool says so instead of reporting a clean failure.
    #[test]
    fn a_failed_check_with_a_competing_writer_reports_what_stayed_applied() {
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
                        {"type":"set_layer","target":"keeper","patch":{"name":"Human"}},
                        {"type":"add_layer","id":"ghost","name":"Ghost","layerType":"video",
                            "from":0,"duration":2,"content":{"asset":"ghost"}}
                    ]}),
                )
                .unwrap();
            human.finish(true).unwrap();
        }));
        let error = tools
            .call("edit", &rename(fixture.revision, "Aero"), &mut |_| false)
            .unwrap_err();
        assert!(
            error.message.contains("stayed applied"),
            "the model was not told what stayed applied: {}",
            error.message
        );
    }

    /// PM-730: the person writes between an edit's write and its check.
    /// The edit isn't kept, and the model gets a fixed message: none of what
    /// the person did (here a broken layer) reaches it as a finding.
    #[test]
    fn a_write_between_the_checks_sends_the_model_no_findings() {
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
        let error = tools
            .call("edit", &rename(fixture.revision, "Aero"), &mut |_| false)
            .unwrap_err();
        assert!(error.message.starts_with(CHANGED), "{}", error.message);
        for finding in ["Ghost", "ghost", "missing-media", "[", "{"] {
            assert!(!error.message.contains(finding), "{}", error.message);
        }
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

    /// P1-5: the editor tries to close the project while an edit's lease
    /// is open. The kernel refuses until the edit settles; the edit settles
    /// against its own document; once the project closes, Aero's next edit
    /// ends with a terminal conflict and nothing panics.
    #[test]
    fn closing_the_project_around_an_edit_settles_it_then_ends_with_a_conflict() {
        let fixture = fixture();
        let mut tools = tools(&fixture);
        let refused = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = refused.clone();
        tools.after_write = Some(Box::new(move |host| {
            let closed = host.lock().unwrap().close_headless();
            seen.store(closed.is_err(), Ordering::SeqCst);
        }));
        let edited = tools
            .call("edit", &rename(fixture.revision, "Aero"), &mut |_| false)
            .expect("the edit settles");
        assert!(
            refused.load(Ordering::SeqCst),
            "the kernel closed under a lease"
        );
        tools.after_write = None;
        fixture.host.lock().unwrap().close_headless().unwrap();
        let revision = edited["revision"].as_u64().unwrap();
        let next = tools.call("edit", &rename(revision, "Again"), &mut |_| false);
        assert_eq!(next.unwrap_err().code, "revision_conflict");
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
        assert_eq!(
            named("extension", "list").as_deref(),
            Some("list_extensions")
        );
        assert_eq!(named("project", "effects").as_deref(), Some("list_effects"));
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
        const EXCLUDED: &[(&str, &str)] = &[
            // Aero works inside the one project its session is bound to:
            // choosing, creating, saving or packaging projects is the person's.
            ("list_projects", "project choice is the person's"),
            ("create_project", "project choice is the person's"),
            ("open_project", "project choice is the person's"),
            ("manage_project", "project choice is the person's"),
            (
                "save_project",
                "saving is the person's; Aero edits stay in Undo",
            ),
            // Aero's session is opened and closed by the harness, and `undo
            // session` restores its edits.
            ("start_session", "the harness opens Aero's session"),
            ("finish_session", "the harness ends Aero's session"),
            (
                "rollback_changes",
                "undo session takes the turn's edits back",
            ),
            // Delegation and threads belong to provider runs (Claude Code,
            // Codex); an Aero turn is one model with its own review tool.
            (
                "orchestrator_capabilities",
                "delegation is for provider runs",
            ),
            ("delegate_task", "delegation is for provider runs"),
            ("task_status", "delegation is for provider runs"),
            (
                "task_cancel",
                "delegation is for provider runs; Stop ends an Aero turn",
            ),
            ("task_send", "delegation is for provider runs"),
            ("thread_launch", "threads are for provider runs"),
            ("thread_list", "threads are for provider runs"),
            ("thread_read", "threads are for provider runs"),
            ("thread_send", "threads are for provider runs"),
            ("thread_watch", "threads are for provider runs"),
            ("thread_unwatch", "threads are for provider runs"),
            ("thread_cancel", "threads are for provider runs"),
            (
                "publish_visual_reply",
                "the Agent panel shows Aero's captures itself",
            ),
        ];
        // Every tool `pm` calls in a script must be reachable from Aero.
        for tool in crate::script::api_tools() {
            assert!(
                script_route(&tool).is_some(),
                "pm calls {tool} which is missing from Aero ROUTES"
            );
        }
        // The catalog, run_script included.
        let names = crate::catalog::names();
        let routed: std::collections::HashSet<&str> =
            ROUTES.iter().map(|(_, _, tool)| *tool).collect();
        let missing: Vec<&String> = names
            .iter()
            .filter(|name| {
                !routed.contains(name.as_str()) && !EXCLUDED.iter().any(|(e, _)| e == name)
            })
            .collect();
        assert!(
            missing.is_empty(),
            "Route these through an Aero tool (ROUTES) or exclude them with a reason: {missing:?}"
        );
        for (name, why) in EXCLUDED {
            assert!(!why.is_empty());
            assert!(names.iter().any(|n| n == name), "{name} left the catalog");
            assert!(!routed.contains(name), "{name} is routed and excluded");
        }
        for (tool, op, backing) in ROUTES {
            assert!(names.iter().any(|n| n == backing), "{tool} {op}: {backing}");
            assert_eq!(route(tool, op).unwrap(), *backing);
        }
        // Every route is reached through Tools::call: an argument no tool
        // takes gets past Aero's dispatch to the tool body, which refuses it.
        let fixture = fixture();
        let mut tools = tools(&fixture);
        for (tool, op, _) in ROUTES {
            let revision = fixture
                .host
                .lock()
                .unwrap()
                .revision(&fixture.project)
                .unwrap();
            let input =
                json!({"op":op,"revision":revision,"args":{"unreachable":true}}).to_string();
            let refused = tools.call(tool, &input, &mut |_| true).err();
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

    fn call(
        tools: &mut Tools,
        tool: &str,
        op: &str,
        revision: Option<u64>,
        args: Value,
    ) -> Result<Value> {
        let input = json!({"op":op,"revision":revision,"args":args}).to_string();
        tools.call(tool, &input, &mut |_| true)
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

        let heard = call(
            &mut tools,
            "look",
            "transcribe",
            None,
            json!({"layerId":"keeper","output":true,"query":"hello"}),
        )
        .unwrap();
        assert_eq!(heard["heard"]["output"], true, "{heard}");
        assert_eq!(heard["heard"]["query"], "hello");

        let check = call(&mut tools, "project", "check", None, json!({})).unwrap();
        assert!(
            check["issues"].is_array() && check["revision"] == json!(revision),
            "{check}"
        );

        // Captions: the first call waits on the job and writes nothing.
        let running = call(
            &mut tools,
            "edit",
            "captions",
            Some(revision),
            json!({"layerIds":["keeper"],"style":"boxed"}),
        )
        .unwrap();
        assert_eq!(running["status"], "running");
        assert_eq!(
            fixture
                .host
                .lock()
                .unwrap()
                .revision(&fixture.project)
                .unwrap(),
            revision
        );
        let done = call(
            &mut tools,
            "edit",
            "captions",
            Some(revision),
            json!({"jobId":"captions-1"}),
        )
        .unwrap();
        assert_eq!(
            (&done["status"], &done["layerId"], &done["cues"]),
            (&json!("done"), &json!("subs"), &json!(1)),
            "{done}"
        );
        let layers = |f: &Fixture| {
            f.host.lock().unwrap().read_document(&f.project).unwrap()["layers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| l["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert!(layers(&fixture).contains(&"subs".to_owned()));

        let srt = call(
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

        // Host-backed tools this headless host lacks: forwarded, refused as
        // their MCP tools refuse, never "Choose ... op".
        let now = fixture
            .host
            .lock()
            .unwrap()
            .revision(&fixture.project)
            .unwrap();
        for (tool, op, revision, args) in [
            (
                "edit",
                "import",
                Some(now),
                json!({"path":"/synthetic/clip.mov","at":0}),
            ),
            (
                "edit",
                "command",
                Some(now),
                json!({"command":"rippleDelete"}),
            ),
        ] {
            let error = call(&mut tools, tool, op, revision, args).unwrap_err();
            assert!(
                !error.message.starts_with("Choose"),
                "{tool} {op}: {}",
                error.message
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
            call(
                &mut tools,
                "look",
                "transcribe",
                None,
                json!({"layerId":"keeper"})
            )
            .is_ok()
        );
        assert!(call(&mut tools, "project", "check", None, json!({})).is_ok());
        for (tool, op) in [
            ("edit", "captions"),
            ("edit", "import"),
            ("edit", "command"),
            ("edit", "video"),
            ("export", "video"),
            ("export", "status"),
        ] {
            let error = call(&mut tools, tool, op, Some(revision), json!({})).unwrap_err();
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

    /// Aero's edit video cut is one checked edit: the clip closes up, the
    /// check finds no new blank frames, and one Undo restores everything.
    #[test]
    fn aero_cuts_ranges_in_one_checked_edit_and_one_undo() {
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
        let revision = fixture
            .host
            .lock()
            .unwrap()
            .revision(&fixture.project)
            .unwrap();
        let mut tools = tools(&fixture);
        let cut = call(
            &mut tools,
            "edit",
            "video",
            Some(revision),
            json!({"operation":"cut","layerId":"talk","ranges":[[1,1.5],[1.51,2]]}),
        )
        .unwrap();
        assert_eq!(cut["clip"]["cut"], json!([[1.0, 2.0]]), "{cut}");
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
}
