//! `ctx.exports`: an extension starts, follows and stops exports. Renders run
//! as an agent's do (`pm_mcp::extension_exports`); the person's own, from the
//! Export sheet and the render queue, are listed and followed beside them.
use crate::session::Controller;
use gpui::{Context, WeakEntity};
use pm_mcp::Automation;
use pm_promedia::tasks::{Task, TaskId, TaskKind, TaskState};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Mutex, time::Duration};

/// How often a running export is looked at for those following it.
const LOOK: Duration = Duration::from_millis(200);

/// What this window's extensions have been told of each export.
#[derive(Default)]
pub struct Following {
    running: bool,
    /// An export was started since the last look: look once more at least.
    again: bool,
    told: HashMap<String, Value>,
}

/// Exports the person's own runs wrote, by task: the row says how it went, not
/// where the file is.
fn written() -> &'static Mutex<HashMap<u64, String>> {
    static WRITTEN: std::sync::OnceLock<Mutex<HashMap<u64, String>>> = std::sync::OnceLock::new();
    WRITTEN.get_or_init(Default::default)
}
pub(crate) fn wrote(id: TaskId, path: &str) {
    written().lock().unwrap().insert(id.0, path.to_owned());
}

fn state(task: &Task) -> &'static str {
    match task.state {
        TaskState::Queued => "queued",
        TaskState::Running | TaskState::PauseRequested | TaskState::Paused => "running",
        TaskState::CancelRequested => "cancelling",
        TaskState::Cancelled => "cancelled",
        TaskState::Completed => "done",
        TaskState::Failed => "failed",
    }
}
/// The person's own export as `exports.list()` gives one.
fn row(task: &Task) -> Value {
    let mut row = json!({
        "id": format!("task-{}", task.id.0),
        "status": state(task),
        "name": task.title,
        "by": "Person",
    });
    if !task.state.terminal() {
        row["progress"] = progress(task.completed, task.total);
    }
    if let Some(path) = written().lock().unwrap().get(&task.id.0) {
        row["path"] = json!(path);
    }
    if task.state == TaskState::Failed {
        row["error"] = json!(task.diagnostic_for_log().unwrap_or("The export failed."));
    }
    row
}
fn progress(frames: u64, total: u64) -> Value {
    json!({
        "frames": frames,
        "totalFrames": total,
        "fraction": if total > 0 { (frames as f64 / total as f64).min(1.) } else { 0. },
    })
}
fn persons(project: &str) -> Vec<Value> {
    crate::export_coordinator::tasks()
        .lock()
        .unwrap()
        .iter()
        .filter(|t| t.kind == TaskKind::Export && t.project == project)
        .filter(|t| !crate::export_coordinator::asked_by_tool(t.id))
        .map(row)
        .collect()
}
/// A job as extensions see it: `id`, and a failure's message in `error`.
fn job(mut value: Value) -> Value {
    value["id"] = value["jobId"].take();
    if let Some(fields) = value.as_object_mut() {
        fields.remove("jobId");
        fields.remove("next");
    }
    if let Some(message) = value["error"]["message"].as_str().map(str::to_owned) {
        value["error"] = json!(message);
    }
    if value["progress"].is_object() {
        let (frames, total) = (
            value["progress"]["frames"].as_u64().unwrap_or(0),
            value["progress"]["totalFrames"].as_u64().unwrap_or(0),
        );
        let left = value["progress"]["secondsRemaining"].take();
        value["progress"] = progress(frames, total);
        if !left.is_null() {
            value["progress"]["secondsRemaining"] = left;
        }
    }
    value
}
fn ended(row: &Value) -> bool {
    matches!(
        row["status"].as_str(),
        Some("done" | "failed" | "cancelled")
    )
}

fn task_id(id: &str) -> Option<TaskId> {
    id.strip_prefix("task-")?.parse().ok().map(TaskId)
}
fn list(host: &Mutex<Automation>, project: &str) -> Result<Vec<Value>, String> {
    let mut rows = persons(project);
    rows.extend(
        pm_mcp::extension_exports::list(host, project)
            .map_err(|e| e.message)?
            .into_iter()
            .map(job),
    );
    Ok(rows)
}
fn status(host: &Mutex<Automation>, project: &str, id: &str) -> Result<Value, String> {
    if task_id(id).is_some() {
        return persons(project)
            .into_iter()
            .find(|row| row["id"] == id)
            .ok_or_else(|| "No such export.".into());
    }
    pm_mcp::extension_exports::find(host, id)
        .and_then(|pending| pending.described())
        .map(job)
        .map_err(|_| "No such export.".into())
}

impl Controller {
    /// Answers one `ext.exports.*` call. The work is off the main thread: the
    /// tool host's lock is held by agents' calls, which may wait for a window.
    pub(crate) fn extension_export(
        &mut self,
        panel: &str,
        operation: &str,
        input: Value,
        reply: impl FnOnce(Result<Value, String>) + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let (Some(host), Some(published)) = (crate::mcp::automation(), self.published.clone())
        else {
            return reply(Err("Open a project to export.".into()));
        };
        let project = published.project.clone();
        let document = published.snapshot.doc_id;
        let id = input["id"].as_str().unwrap_or_default().to_owned();
        let executor = cx.background_executor().clone();
        match operation {
            "ext.exports.start" => {
                let path = match input["path"].as_str() {
                    Some(path) => match crate::ext_capabilities::expand_path(path) {
                        Ok(path) => Some(path),
                        Err(error) => return reply(Err(error)),
                    },
                    None => None,
                };
                let ask = pm_mcp::extension_exports::Ask {
                    project,
                    document,
                    options: input,
                    path,
                    by: self.extension_name(panel),
                };
                cx.spawn(async move |this, cx| {
                    let started = executor
                        .spawn(async move {
                            pm_mcp::extension_exports::start(&host, ask)
                                .map(job)
                                .map_err(|e| e.message)
                        })
                        .await;
                    if started.is_ok() {
                        let _ = this.update(cx, |v, cx| v.follow_exports(cx));
                    }
                    reply(started);
                })
                .detach();
            }
            "ext.exports.list" => executor
                .clone()
                .spawn(async move { reply(list(&host, &project).map(Value::Array)) })
                .detach(),
            "ext.exports.status" => executor
                .clone()
                .spawn(async move { reply(status(&host, &project, &id)) })
                .detach(),
            // Answers once the export has ended, however it ended.
            "ext.exports.wait" => executor
                .clone()
                .spawn(async move {
                    let last = loop {
                        match status(&host, &project, &id) {
                            Ok(row) if !ended(&row) => executor.timer(LOOK).await,
                            last => break last,
                        }
                    };
                    reply(last);
                })
                .detach(),
            "ext.exports.cancel" => executor
                .clone()
                .spawn(async move {
                    let stopped = match task_id(&id) {
                        Some(task) => {
                            crate::export_coordinator::cancel_export(task);
                            Ok(())
                        }
                        None => pm_mcp::extension_exports::find(&host, &id)
                            .and_then(|pending| pending.cancel())
                            .map(|_| ())
                            .map_err(|_| "No such export.".to_owned()),
                    };
                    reply(stopped.and_then(|()| status(&host, &project, &id)));
                })
                .detach(),
            _ => reply(Err(format!("Native service unavailable: {operation}"))),
        }
    }

    /// Tells the extensions listening (`exports.on`, and the events
    /// `exportStart` and `exportComplete`) how every export of this project
    /// goes, until none runs. Called wherever one starts.
    pub(crate) fn follow_exports(&mut self, cx: &mut Context<Self>) {
        self.builtins.exports.again = true;
        if std::mem::replace(&mut self.builtins.exports.running, true) {
            return;
        }
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            loop {
                let Ok(Some((host, project))) = this.update(cx, |v, _| {
                    v.builtins.exports.again = false;
                    Some((
                        crate::mcp::automation()?,
                        v.published.as_ref()?.project.clone(),
                    ))
                }) else {
                    break;
                };
                let rows = cx
                    .background_executor()
                    .spawn(async move { list(&host, &project).unwrap_or_default() })
                    .await;
                let going = this
                    .update(cx, |v, _| v.tell_exports(rows))
                    .unwrap_or(false);
                if !going {
                    break;
                }
                cx.background_executor().timer(LOOK).await;
            }
            let _ = this.update(cx, |v, _| v.builtins.exports.running = false);
        })
        .detach();
    }

    /// Whether to look again.
    fn tell_exports(&mut self, rows: Vec<Value>) -> bool {
        let going = self.builtins.exports.again
            || self.builtins.export_job.is_some()
            || rows.iter().any(|row| !ended(row));
        let Some(runtime) = self.builtins.runtime.clone() else {
            return going;
        };
        for row in rows {
            let id = row["id"].as_str().unwrap_or_default().to_owned();
            let last = self.builtins.exports.told.insert(id, row.clone());
            if last.as_ref() == Some(&row) {
                continue;
            }
            if last.is_none() {
                runtime.emit_event("exportStart", &row);
            }
            runtime.emit_event("export", &row);
            if ended(&row) {
                runtime.emit_event("exportComplete", &row);
            }
        }
        going
    }
}
