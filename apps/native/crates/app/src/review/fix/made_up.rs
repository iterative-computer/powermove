//! An agent for the debug screens. It takes a moment, makes the smallest line
//! of text larger and says so.
use super::{run::{Given, Heard, Running, Starts}, *};
use serde_json::{Value, json};

const WORKS: Duration = Duration::from_millis(2600);

struct Acts {
    kernel: KernelHandle,
    draft: String,
    began: Instant,
}
impl Running for Acts {
    fn hear(&self) -> Heard {
        if self.began.elapsed() < WORKS { Heard::Something } else { Heard::Ended(larger(&self.kernel, &self.draft)) }
    }
    fn stop(&self) {}
}
fn larger(kernel: &KernelHandle, draft: &str) -> Result<String, String> {
    let now = kernel.published(draft).ok_or(CLOSED)?;
    let root = now.snapshot.root().ok_or(CLOSED)?.to_value();
    let mut project: Value = serde_json::from_str(&pm_model::json::to_canonical_string(&root)).map_err(|e| e.to_string())?;
    let mut was = f64::MAX;
    sizes(&mut project, &mut |size| was = was.min(size.as_f64().unwrap_or(f64::MAX)));
    if was == f64::MAX {
        return Ok("There is no text in this edit. The words are in the footage.".into());
    }
    let is = (was * 1.6).round();
    sizes(&mut project, &mut |size| if size.as_f64() == Some(was) { *size = json!(is) });
    let call = Call::Restore {
        project: pm_model::json::parse(&project.to_string()).map_err(|e| e.to_string())?,
        label: LABEL.into(),
        fonts: None,
        expected_revision: now.revision(),
        expected_document: now.snapshot.doc_id,
    };
    kernel.call_blocking(draft, Request::new(Caller::native(), call)).map_err(|e| e.to_string())?;
    Ok(format!("The line is bigger now: {is}, it was {was}."))
}
/// The size of each layer of text.
fn sizes(of: &mut Value, each: &mut dyn FnMut(&mut Value)) {
    match of {
        Value::Object(all) if all.get("text").is_some_and(Value::is_string) => {
            if let Some(size) = all.get_mut("size") {
                each(size);
            }
        }
        Value::Object(all) => all.values_mut().for_each(|one| sizes(one, each)),
        Value::Array(all) => all.iter_mut().for_each(|one| sizes(one, each)),
        _ => {}
    }
}
pub fn start(controller: &mut Controller, review: &Uuid, note: &Uuid, agent: &Agent, cx: &mut Context<Controller>) {
    cx.global_mut::<Fixes>().used = Some(agent.id.clone());
    let Some(at) = Place::of(controller) else { return };
    let kernel = at.kernel.clone();
    let starts: Starts = Arc::new(move |given: &Given| Ok(Box::new(Acts { kernel: kernel.clone(), draft: given.draft.clone(), began: Instant::now() }) as _));
    begin(&at, review, vec![note.clone()], &Ok(starts), cx);
}
