//! Scripts that run while the model still writes them. The provider's stream
//! hands in the call's arguments as they grow; whole statements run in the
//! session at once, as one ordinary script, so the person watches the edit
//! being built. The real call then adopts the run and gets its result. A run
//! nothing adopts is taken back whole before anything else runs.
use crate::{Error, Result};
use serde_json::Value;
use std::sync::{Arc, Mutex, mpsc};

pub(crate) type Progress = Box<dyn FnMut(Value) + Send>;
/// What a call that adopts a run brings with it.
struct Call {
    args: Value,
    progress: Option<Progress>,
    checked_ms: u64,
}
/// What a live script asks the call that adopted it.
enum Ask {
    Approve(String, mpsc::Sender<bool>),
    /// The run ended: its result, or none when it was taken back.
    Ended(Option<Result<Value>>),
}
/// One script still being written.
pub struct Script {
    pub(crate) run: Arc<pm_runtime_v8::Live>,
    call: Mutex<Option<Call>>,
    ask: mpsc::Sender<Ask>,
}
impl Script {
    /// The arguments of the call that adopted this run, and how long their
    /// type check took. None: no call did, and none can from here on.
    pub(crate) fn adopted(&self) -> Option<(Value, u64)> {
        self.run.drop_run();
        self.run.deadline()?;
        let call = self.call.lock().unwrap();
        call.as_ref().map(|call| (call.args.clone(), call.checked_ms))
    }
    pub(crate) fn progress(&self) -> Option<Progress> {
        self.run.deadline()?;
        self.call.lock().unwrap().as_mut()?.progress.take()
    }
    /// Asks the person, through the call that adopted this run.
    pub(crate) fn approve(&self, title: &str, stop: &dyn Fn() -> bool) -> bool {
        let (answer, answered) = mpsc::channel();
        self.run.wait_adopted(stop)
            && self.ask.send(Ask::Approve(title.into(), answer)).is_ok()
            && answered.recv().unwrap_or(false)
    }
}

/// Whether a script may make this call before its own call arrived: edits to
/// the project (taken back with the run), and quick reads of it. Everything
/// else waits: slow work, files, exports, the interface, the Store.
pub(crate) fn runs_early(name: &str, args: &Value) -> bool {
    use crate::session::script as s;
    match name {
        "apply_commands" | "edit_layer_strips" | "edit_video" | "edit_3d" | "get_project_state"
        | "get_timeline" | "list_media" | "list_commands" => true,
        s::STATE | s::PROGRESS | s::MODEL => true,
        s::SKILLS => !matches!(args["op"].as_str(), Some("house" | "saveHouse")),
        crate::control_plane::CONTROL => matches!(
            args["op"].as_str(),
            Some("fonts.list" | "fonts.measure" | "layers.bounds" | "tools.getDefaults" | "agentTools.list")
        ),
        _ => false,
    }
}

/// Whether a call only runs the script written in it.
fn plain(args: &Value) -> bool {
    args.get("types").is_none() && args.get("fix").is_none() && args["keepPartial"] != true
}

struct Running {
    call: String,
    /// The call's arguments so far, as JSON text.
    json: String,
    /// None: this call runs only when it arrives.
    script: Option<(Arc<Script>, mpsc::Receiver<Ask>)>,
    started: bool,
}
/// A session's script being written, if any.
#[derive(Clone, Default)]
pub struct Slot(Arc<Mutex<Option<Running>>>);
impl Slot {
    /// The model wrote `json` more of call `call`, or gave it up. `run` runs
    /// a script in the session, on a thread of its own.
    pub fn written(
        &self,
        call: &str,
        json: Option<&str>,
        run: impl FnOnce(&Script) -> Option<Result<Value>> + Send + 'static,
    ) {
        let mut held = self.0.lock().unwrap();
        if held.as_ref().is_some_and(|running| running.call != call) {
            stop(held.take());
        }
        let Some(json) = json else {
            return stop(held.take());
        };
        let running = held.get_or_insert_with(|| Running {
            call: call.into(),
            json: String::new(),
            script: None,
            started: false,
        });
        running.json.push_str(json);
        if running.started && running.script.is_none() {
            return;
        }
        let Some(args) = so_far(&running.json) else {
            return;
        };
        // Aero wraps the script's arguments: {"op":"run","args":{…}}.
        let args = args.get("args").unwrap_or(&args);
        if !plain(args) {
            running.started = true;
            return stop_script(running.script.take());
        }
        // One line is a read more often than not, and is there in no time.
        let Some(source) = args["script"].as_str().filter(|s| s.contains('\n')) else {
            return;
        };
        if !running.started {
            running.started = true;
            let (ask, asked) = mpsc::channel();
            let script = Arc::new(Script {
                run: Default::default(),
                call: Mutex::new(None),
                ask: ask.clone(),
            });
            running.script = Some((script.clone(), asked));
            let spawned = std::thread::Builder::new()
                .name("pm-live-script".into())
                .spawn(move || {
                    let result = (!script.run.dropped()).then(|| run(&script)).flatten();
                    let _ = ask.send(Ask::Ended(result));
                });
            if spawned.is_err() {
                running.script = None;
            }
        }
        if let Some((script, _)) = &running.script {
            script.run.write(source);
        }
    }
    /// The real call arrived. When it is the script that is running, the run
    /// goes on as this call and its result comes back; otherwise the run is
    /// taken back and the call runs as ever (none).
    pub fn adopt(
        &self,
        args: &Value,
        progress: &mut Option<Progress>,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Option<Result<Value>> {
        let (script, asked) = self.0.lock().unwrap().take()?.script?;
        let valid = crate::session::script::validate_script_args(args).is_ok()
            && plain(args);
        let source = args["script"].as_str().filter(|_| valid).unwrap_or_default();
        let from = std::time::Instant::now();
        if script.run.arrived(source) {
            let call = Some(Call {
                args: args.clone(),
                progress: progress.take(),
                checked_ms: from.elapsed().as_millis() as u64,
            });
            *script.call.lock().unwrap() = call;
            script.run.adopt(source, crate::session::script::wall(args));
        }
        loop {
            match asked.recv() {
                Ok(Ask::Approve(title, answer)) => {
                    let _ = answer.send(approve(&title));
                }
                Ok(Ask::Ended(result)) => {
                    if let Some(call) = script.call.lock().unwrap().take() {
                        *progress = call.progress;
                    }
                    return result;
                }
                Err(_) => {
                    return Some(Err(Error::unavailable("The script runner")));
                }
            }
        }
    }
    /// Takes back whatever runs: something else comes first.
    pub fn stop(&self) {
        stop(self.0.lock().unwrap().take());
    }
}
fn stop(running: Option<Running>) {
    stop_script(running.and_then(|running| running.script));
}
fn stop_script(script: Option<(Arc<Script>, mpsc::Receiver<Ask>)>) {
    if let Some((script, _)) = script {
        script.run.drop_run();
    }
}

/// The value of a JSON text that is still being written: what is open is
/// closed, and a value or key only half there is left out unless it is text.
fn so_far(json: &str) -> Option<Value> {
    const NEXT: usize = usize::MAX;
    let (mut open, mut text) = (String::new(), false);
    // The escape being read: where it starts and how much of it is left.
    let mut escape = (0, 0);
    // Where the last whole value ends, and what was open there.
    let mut whole = (0, String::new());
    for (at, byte) in json.bytes().enumerate() {
        match (escape.1, byte) {
            (NEXT, b'u') => escape.1 = 4,
            (NEXT, _) => escape.1 = 0,
            (1.., _) => escape.1 -= 1,
            (0, b'\\') if text => escape = (at, NEXT),
            (0, b'"') => text = !text,
            (0, b'{' | b'[') if !text => {
                open.insert(0, if byte == b'{' { '}' } else { ']' });
                whole = (at + 1, open.clone());
            }
            (0, b'}' | b']') if !text => {
                open.drain(..1.min(open.len()));
            }
            (0, b',') if !text => whole = (at, open.clone()),
            _ => {}
        }
    }
    let end = if escape.1 > 0 { escape.0 } else { json.len() };
    let quote = if text { "\"" } else { "" };
    serde_json::from_str(&format!("{}{quote}{open}", &json[..end]))
        .or_else(|_| serde_json::from_str(&format!("{}{}", &json[..whole.0], whole.1)))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_calls_arguments_read_at_every_byte() {
        let args = json!({"label":"a \"b\", {c}","script":"x('é\n\\');\u{1f600}\ty","frames":[1.5,2],"keepPartial":true});
        for args in [args.clone(), json!({"op":"run","args":args})] {
            let whole = args.to_string();
            let mut seen = 0;
            for at in (1..=whole.len()).filter(|&at| whole.is_char_boundary(at)) {
                let Some(value) = so_far(&whole[..at]) else {
                    continue;
                };
                let inner = |v: &Value| v.get("args").unwrap_or(v)["script"].as_str().unwrap_or("").to_owned();
                assert!(inner(&args).starts_with(&inner(&value)), "{value}");
                assert!(inner(&value).len() + 8 >= seen, "{value}");
                seen = inner(&value).len();
            }
            assert_eq!(so_far(&whole).unwrap(), args);
        }
        // Written with escapes, as providers send non-ASCII text.
        assert_eq!(so_far(r#"{"script":"a\u00e9b\u00"#).unwrap()["script"], "aéb");
    }
}
