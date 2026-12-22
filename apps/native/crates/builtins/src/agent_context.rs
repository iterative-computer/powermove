//! What a run is told of the project with the person's words: what they
//! pointed at, and the notes the project keeps. The rest it reads itself.
use pm_agents::context;
use pm_kernel::{KernelHandle, Published};
use serde_json::{Value, json};
fn json_value(v: &pm_model::Value) -> Value {
    serde_json::from_str(&pm_model::json::to_canonical_string(v)).unwrap_or(Value::Null)
}
/// Where the person was as they pressed Send. A message carries none of it:
/// the run reads it when it needs to know what "here" or "this" means, and
/// must not read where playback has moved to since.
pub(crate) fn asked(
    kernel: &KernelHandle,
    project: &str,
    panel: Option<String>,
) -> Option<pm_agents::launch::Asked> {
    let p = kernel.published(project)?;
    Some(pm_agents::launch::Asked::new(
        project,
        p.ui_state
            .transport
            .get("time")
            .and_then(pm_model::Value::as_f64)
            .unwrap_or(0.),
        p.selection.layers().to_vec(),
        panel,
    ))
}
/// What a message says beyond the person's words: the regions they pointed
/// at, and that there is no project when there is none. Everything else about
/// the project is the agent's to read.
pub(crate) fn pointed_at(kernel: &KernelHandle, project: &str, attached: &[Value]) -> String {
    match kernel.published(project) {
        Some(p) => context::targets(attached, project, p.snapshot.doc_id),
        None => format!(
            "\n\nNO PROJECT OPEN\nDo not edit a previously open project.{}",
            context::targets(attached, project, 0)
        ),
    }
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
    fn a_message_adds_nothing_about_the_project() {
        let actor = actor();
        assert_eq!(pointed_at(&actor.handle(), "context-fixture", &[]), "");
        let asked = asked(&actor.handle(), "context-fixture", None).unwrap();
        assert_eq!((asked.time, asked.selection), (0., vec![]));
    }
    #[test]
    fn a_region_the_person_pointed_at_is_said() {
        let actor = actor();
        let attached = [json!({"name":"Panel.png","targetContext":{"windowId":42,"panelId":"settings","coordinateSpace":"window-points","area":[0,0,200,100]}})];
        let said = pointed_at(&actor.handle(), "context-fixture", &attached);
        assert!(said.contains("SELECTED REGION") && said.contains("settings"), "{said}");
        assert!(!said.contains("NO PROJECT OPEN"));
        let said = pointed_at(&actor.handle(), "missing", &attached);
        assert!(said.contains("NO PROJECT OPEN") && said.contains("SELECTED REGION"), "{said}");
        assert!(super::asked(&actor.handle(), "missing", None).is_none());
    }
}
