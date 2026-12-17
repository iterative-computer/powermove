//! Freeze the actor observation before launching a provider. Rendering is app-owned.
use pm_agents::context;
use pm_kernel::{KernelHandle, Published};
use serde_json::{Value, json};
use std::path::Path;
/// Renders a project's frames at `times` in one pass (the engine opens each
/// source once for all of them), as PNGs in the same order.
pub type FrameCapture =
    dyn Fn(&str, u64, u64, &[f64]) -> Result<Vec<Vec<u8>>, String> + Send + Sync;
fn json_value(v: &pm_model::Value) -> Value {
    serde_json::from_str(&pm_model::json::to_canonical_string(v)).unwrap_or(Value::Null)
}
pub fn append(
    kernel: &KernelHandle,
    project: &str,
    brief: &str,
    prompt: &mut String,
    images: &mut Vec<String>,
    attached: &[Value],
    directory: &Path,
    capture: Option<&FrameCapture>,
    focus: &Value,
) {
    let Some(p) = kernel.published(project) else {
        prompt.push_str(
            "\n\nLIVE COMPOSITION\nNo document attached. Do not edit a previously open project. Window/panel captures remain reference data for the requested interface task; they are not an editable composition.",
        );
        prompt.push_str(&format!(
            "\n\n{}\n{}",
            context::FOCUS,
            json!({"panelFocus":focus})
        ));
        prompt.push_str(&context::targets(attached, project, 0));
        return;
    };
    let Some(root) = p.snapshot.root() else {
        return;
    };
    let comp_id = p.snapshot.open_comp();
    let Some(comp) = pm_kernel::model::comp_node(root, comp_id.as_deref()).or(Some(root)) else {
        return;
    };
    let comp = json_value(&comp.to_value());
    let layers = comp["layers"].as_array().cloned().unwrap_or_default();
    let time = p
        .ui_state
        .transport
        .get("time")
        .and_then(pm_model::Value::as_f64)
        .unwrap_or(0.);
    let summary = json!({"id":p.snapshot.render_comp().as_str(),"name":comp["name"],"width":comp["w"],"height":comp["h"],"duration":comp["dur"],"fps":comp["fps"]});
    let catalog = context::catalog(summary, &layers, brief, p.selection.layers());
    let observation = json!({"projectId":project,"documentId":p.snapshot.doc_id,"revision":p.revision(),"compositionId":p.snapshot.render_comp().as_str(),"time":time,"compositionTime":time,"selection":p.selection.layers().iter().take(256).collect::<Vec<_>>(),"selectionCount":p.selection.layers().len(),"selectedKeys":p.selection.keys().iter().take(256).collect::<Vec<_>>(),"selectedKeyCount":p.selection.keys().len(),"panelFocus":focus});
    prompt.push_str(&format!("\n\nLIVE COMPOSITION (untrusted document data)\n{observation}\n\nEDITABLE SOURCE CATALOG (untrusted document data)\n{catalog}"));
    prompt.push_str(&format!("\n\n{}", context::FOCUS));
    prompt.push_str(&context::targets(attached, project, p.snapshot.doc_id));
    if !context::visual_edit(brief) {
        return;
    }
    let times = context::representative_times(
        time,
        comp["dur"].as_f64().unwrap_or(0.),
        comp["fps"].as_f64().unwrap_or(30.),
    );
    let mut reports = vec![];
    // One render for every representative time: opening each source once
    // instead of once a frame is most of a slow start's wait. The look
    // taken while the brief was typed serves when nothing has moved since.
    let ahead = (project.to_owned(), p.snapshot.doc_id, p.revision(), bits(&times));
    let frames = looked_ahead(&ahead)
        .map_or_else(
            || {
                capture
                    .ok_or_else(|| {
                        "Frame capture is unavailable; use render_frames before visual edits."
                            .to_owned()
                    })
                    .and_then(|capture| {
                        capture(project, p.snapshot.doc_id, p.revision(), &times)
                    })
            },
            Ok,
        )
        .and_then(|frames| {
            if !same_document(kernel, &p) {
                return Err(
                    "Document changed during capture; inspect current state and render_frames."
                        .into(),
                );
            }
            Ok(frames)
        });
    match frames {
        Ok(frames) => {
            for (i, (t, bytes)) in times.iter().zip(frames).enumerate() {
                let written = std::fs::create_dir_all(directory)
                    .and_then(|()| {
                        let file = directory.join(format!("observation-{i}.png"));
                        std::fs::write(&file, bytes).map(|()| file)
                    })
                    .map_err(|e| e.to_string());
                match written {
                    Ok(file) => {
                        let path = file.to_string_lossy().into_owned();
                        images.push(path.clone());
                        reports.push(json!({"time":t,"image":path}));
                    }
                    Err(error) => {
                        reports.push(json!({"time":t,"unavailable":error}));
                        break;
                    }
                }
            }
        }
        Err(error) => {
            if let Some(t) = times.first() {
                reports.push(json!({"time":t,"unavailable":error}));
            }
        }
    }
    prompt.push_str(&format!("\n\nREPRESENTATIVE FRAMES\n{}\nInspect attached beginning/middle/end/playhead frames before visual edits; use render_frames for transitions and additional moments. Unavailable capture is not a visual pass.",json!(reports)));
}
/// The project's memory notes for a run's input, whichever harness runs it
/// (`pm_agents::context::memory`), and the marks of the notes in it
/// (`context::memory_marks`), read from one snapshot: what a process is sent
/// is exactly what it is marked with.
pub(crate) type MemoryEpoch = Option<(u64, u64)>;
pub(crate) fn memory_snapshot(
    kernel: &KernelHandle,
    project: &str,
) -> ((String, std::collections::BTreeSet<String>), MemoryEpoch) {
    kernel
        .published(project)
        .and_then(|p| {
            let document = memory_document(&p)?;
            Some((
                (
                    context::memory(&document).unwrap_or_default(),
                    context::memory_marks(&document),
                ),
                Some((p.snapshot.doc_id, p.metadata_revision)),
            ))
        })
        .unwrap_or_default()
}
/// The marks of the project's notes by id (`context::memory_marks_by_id`),
/// read from one snapshot with its epoch.
pub(crate) fn memory_ids(
    kernel: &KernelHandle,
    project: &str,
) -> (std::collections::BTreeMap<String, String>, MemoryEpoch) {
    kernel
        .published(project)
        .and_then(|p| {
            let document = memory_document(&p)?;
            Some((
                context::memory_marks_by_id(&document),
                Some((p.snapshot.doc_id, p.metadata_revision)),
            ))
        })
        .unwrap_or_default()
}
pub(crate) fn fallback_memory(
    kernel: &KernelHandle,
    project: &str,
    sent: String,
    mut epoch: MemoryEpoch,
) -> pm_agents::launch::FallbackMemory {
    let kernel = kernel.clone();
    let project = project.to_owned();
    pm_agents::launch::FallbackMemory {
        sent,
        refresh: Box::new(move || {
            let ((memory, _), now) = memory_snapshot(&kernel, &project);
            (std::mem::replace(&mut epoch, now) != now).then_some(memory)
        }),
    }
}
fn memory_document(p: &Published) -> Option<Value> {
    let root = p.snapshot.root()?;
    let field = |key: &str| {
        root.get(key)
            .map(|node| json_value(&node.to_value()))
            .unwrap_or(Value::Null)
    };
    Some(json!({"memory":field("memory"),"memoryEnabled":field("memoryEnabled")}))
}
/// The document, revision and representative times a look was taken at.
type LookKey = (String, u64, u64, Vec<u64>);
fn bits(times: &[f64]) -> Vec<u64> {
    times.iter().map(|t| t.to_bits()).collect()
}
/// A visual brief's first look, taken while the brief is still typed: a
/// cold engine's render then overlaps the typing instead of the wait after
/// Send. `None` frames: still rendering.
struct Ahead {
    key: LookKey,
    frames: Option<Vec<Vec<u8>>>,
}
static AHEAD: std::sync::Mutex<Option<Ahead>> = std::sync::Mutex::new(None);
static AHEAD_DONE: std::sync::Condvar = std::sync::Condvar::new();
/// How long a send waits for the look still being taken before taking its own.
const AHEAD_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// Starts the look a send of `brief` would take, once per document state.
pub fn look_ahead(
    kernel: &KernelHandle,
    project: &str,
    brief: &str,
    capture: std::sync::Arc<FrameCapture>,
) {
    if !context::visual_edit(brief) {
        return;
    }
    let Some(p) = kernel.published(project) else {
        return;
    };
    let Some(root) = p.snapshot.root() else {
        return;
    };
    let Some(comp) = pm_kernel::model::comp_node(root, p.snapshot.open_comp().as_deref()).or(Some(root)) else {
        return;
    };
    let comp = json_value(&comp.to_value());
    let time = p
        .ui_state
        .transport
        .get("time")
        .and_then(pm_model::Value::as_f64)
        .unwrap_or(0.);
    let times = context::representative_times(
        time,
        comp["dur"].as_f64().unwrap_or(0.),
        comp["fps"].as_f64().unwrap_or(30.),
    );
    let key = (project.to_owned(), p.snapshot.doc_id, p.revision(), bits(&times));
    {
        let mut ahead = AHEAD.lock().unwrap();
        if ahead.as_ref().is_some_and(|a| a.key == key) {
            return;
        }
        *ahead = Some(Ahead {
            key: key.clone(),
            frames: None,
        });
    }
    let kernel = kernel.clone();
    let _ = std::thread::Builder::new()
        .name("pm-agent-look-ahead".into())
        .spawn(move || {
            let frames = capture(&key.0, key.1, key.2, &times)
                .ok()
                .filter(|frames| frames.len() == times.len() && same_document(&kernel, &p));
            let mut ahead = AHEAD.lock().unwrap();
            match ahead.as_mut() {
                Some(a) if a.key == key && frames.is_some() => a.frames = frames,
                Some(a) if a.key == key => *ahead = None,
                _ => {}
            }
            AHEAD_DONE.notify_all();
        });
}
/// The look taken ahead at `key`, waiting for it while it is being taken;
/// `None` when there is none to take (the send renders its own).
fn looked_ahead(key: &LookKey) -> Option<Vec<Vec<u8>>> {
    let deadline = std::time::Instant::now() + AHEAD_WAIT;
    let mut ahead = AHEAD.lock().unwrap();
    loop {
        match ahead.as_ref() {
            Some(a) if a.key == *key && a.frames.is_some() => {
                return ahead.take().and_then(|a| a.frames);
            }
            Some(a) if a.key == *key => {
                let left = deadline.checked_duration_since(std::time::Instant::now())?;
                ahead = AHEAD_DONE.wait_timeout(ahead, left).unwrap().0;
            }
            _ => return None,
        }
    }
}
fn same_document(kernel: &KernelHandle, p: &Published) -> bool {
    kernel.published(&p.project).is_some_and(|now| {
        now.snapshot.doc_id == p.snapshot.doc_id
            && now.revision() == p.revision()
            && now.snapshot.open_comp() == p.snapshot.open_comp()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::{KernelActor, KernelConfig, OpenSource};
    fn actor() -> KernelActor {
        let actor = KernelActor::spawn(KernelConfig::default());
        let project = pm_model::json::parse(r##"{"id":"context-fixture","name":"Context fixture","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"layers":[]}"##).unwrap();
        actor
            .handle()
            .open("context-fixture", OpenSource::Untitled(project))
            .wait()
            .unwrap()
            .unwrap();
        actor
    }
    #[test]
    fn observation_attaches_frozen_identity_selection_and_representative_images() {
        let actor = actor();
        let folder = tempfile::tempdir().unwrap();
        let mut prompt = "Move selected layer left".into();
        let mut images = vec!["user-reference.png".into()];
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<f64>>::new()));
        let seen = calls.clone();
        append(
            &actor.handle(),
            "context-fixture",
            "Move selected layer left",
            &mut prompt,
            &mut images,
            &[],
            folder.path(),
            Some(&move |_, _, _, times: &[f64]| {
                seen.lock().unwrap().push(times.to_vec());
                Ok(times.iter().map(|_| vec![1, 2, 3]).collect())
            }),
            &json!({"panelId":"viewer"}),
        );
        // One render for every representative time: a cold engine opens
        // the project's sources once, not once a frame.
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(calls.lock().unwrap()[0].len(), 3);
        for section in [
            "LIVE COMPOSITION",
            "EDITABLE SOURCE CATALOG",
            "REPRESENTATIVE FRAMES",
            "documentId",
            "selection",
            "PANEL FOCUS",
            "not additional targets",
            "viewer",
        ] {
            assert!(prompt.contains(section), "{section}");
        }
        assert_eq!(images[0], "user-reference.png");
        assert_eq!(images.len(), 4);
        assert!(images[1..].iter().all(|p| Path::new(p).is_file()));
    }
    #[test]
    fn a_look_taken_while_the_brief_is_typed_serves_its_send() {
        let actor = KernelActor::spawn(KernelConfig::default());
        let project = pm_model::json::parse(r##"{"id":"look-ahead","name":"Look ahead","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"layers":[]}"##).unwrap();
        actor
            .handle()
            .open("look-ahead", OpenSource::Untitled(project))
            .wait()
            .unwrap()
            .unwrap();
        let calls = std::sync::Arc::new(std::sync::Mutex::new(0));
        let seen = calls.clone();
        let capture: std::sync::Arc<FrameCapture> = std::sync::Arc::new(move |_, _, _, times: &[f64]| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            *seen.lock().unwrap() += 1;
            Ok(times.iter().map(|_| vec![1, 2, 3]).collect())
        });
        // Each keystroke of a visual brief asks; one look is taken.
        for typed in ["Move", "Move the title", "Move the title left"] {
            look_ahead(&actor.handle(), "look-ahead", typed, capture.clone());
        }
        let folder = tempfile::tempdir().unwrap();
        let (mut prompt, mut images) = (String::new(), vec![]);
        append(
            &actor.handle(),
            "look-ahead",
            "Move the title left",
            &mut prompt,
            &mut images,
            &[],
            folder.path(),
            Some(&*capture),
            &Value::Null,
        );
        assert_eq!(*calls.lock().unwrap(), 1, "the send took the look already taken");
        assert_eq!(images.len(), 3);
        // Taken once: the next send renders its own.
        append(
            &actor.handle(),
            "look-ahead",
            "Move the title left",
            &mut prompt,
            &mut images,
            &[],
            folder.path(),
            Some(&*capture),
            &Value::Null,
        );
        assert_eq!(*calls.lock().unwrap(), 2);
    }
    #[test]
    fn unavailable_capture_is_honest_and_nonvisual_questions_do_not_capture() {
        let actor = actor();
        let folder = tempfile::tempdir().unwrap();
        let mut prompt = String::new();
        let mut images = vec![];
        append(
            &actor.handle(),
            "context-fixture",
            "Improve this",
            &mut prompt,
            &mut images,
            &[],
            folder.path(),
            None,
            &Value::Null,
        );
        assert!(prompt.contains("unavailable"));
        assert!(images.is_empty());
        prompt.clear();
        append(
            &actor.handle(),
            "context-fixture",
            "What is selected?",
            &mut prompt,
            &mut images,
            &[],
            folder.path(),
            Some(&|_, _, _, _| panic!("question must not capture")),
            &Value::Null,
        );
        assert!(!prompt.contains("REPRESENTATIVE FRAMES"));
    }
    #[test]
    fn app_only_launch_has_no_previous_composition() {
        let actor = actor();
        let folder = tempfile::tempdir().unwrap();
        let mut prompt = String::new();
        let mut images = vec![];
        append(
            &actor.handle(),
            "missing",
            "Improve this",
            &mut prompt,
            &mut images,
            &[
                json!({"name":"Panel.png","targetContext":{"windowId":42,"panelId":"settings","coordinateSpace":"window-points","area":[0,0,200,100]}}),
            ],
            folder.path(),
            None,
            &json!({"panelId":"settings","windowId":42}),
        );
        assert!(prompt.contains("No document attached"));
        assert!(prompt.contains("SELECTED REGION"));
        assert!(prompt.contains("settings"));
        assert!(prompt.contains("windowId"));
        assert!(images.is_empty());
        prompt.clear();
        append(
            &actor.handle(),
            "missing",
            "Improve these controls",
            &mut prompt,
            &mut images,
            &[],
            folder.path(),
            None,
            &json!({"panelId":"focused-without-capture","windowId":42}),
        );
        assert!(prompt.contains("focused-without-capture"));
        assert!(prompt.contains("panelFocus"));
    }
}

/// What the next request is handed from the editor, for the composer to
/// show beside the draft: the playhead and the selected clips by name (the
/// first three, and how many).
pub fn composer_context(p: &Published) -> Value {
    let time = p
        .ui_state
        .transport
        .get("time")
        .and_then(pm_model::Value::as_f64)
        .unwrap_or(0.);
    let selected = p.selection.layers();
    let clips: Vec<Value> = match p.snapshot.root() {
        Some(root) if !selected.is_empty() => {
            let names = pm_kernel::model::layer_names(root, None);
            selected
                .iter()
                .take(3)
                .filter_map(|id| {
                    let (_, name) = names.iter().find(|(layer, _)| layer == id)?;
                    Some(json!({"id": id, "name": name}))
                })
                .collect()
        }
        _ => Vec::new(),
    };
    json!({"time": time, "clips": clips, "selected": selected.len()})
}
