//! A tool call's arguments as the model writes them. Providers that stream a
//! call's JSON hand each piece in; the run's tool session listens, to start
//! a script's edits before the call itself arrives (`pm_mcp::live`).
use serde_json::Value;
use std::sync::{Arc, Mutex};

/// Takes a call's id and the next piece of its arguments, or none when the
/// call will not come after all.
pub type Listener = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;

static LISTENERS: Mutex<Vec<(String, u64, Listener)>> = Mutex::new(Vec::new());

/// Stops listening on drop.
pub struct Listening(u64);
impl Drop for Listening {
    fn drop(&mut self) {
        LISTENERS.lock().unwrap().retain(|(_, id, _)| *id != self.0);
    }
}
/// Hears the scripts of the run `token` was granted to.
pub fn listen(token: &str, listener: Listener) -> Listening {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    LISTENERS.lock().unwrap().push((token.into(), id, listener));
    Listening(id)
}
/// The model of `run` wrote `json` more of the script call `call`.
pub fn written(run: &str, call: &str, json: Option<&str>) {
    let listeners: Vec<Listener> = LISTENERS
        .lock()
        .unwrap()
        .iter()
        .filter(|(token, ..)| {
            crate::launch::grants::resolve(token).is_some_and(|(owner, _)| owner == run)
        })
        .map(|(.., listener)| listener.clone())
        .collect();
    for listener in listeners {
        listener(call, json);
    }
}

/// The label of a script whose arguments so far are `json`, once it is
/// written, when it comes first.
pub fn label(json: &str) -> Option<String> {
    let rest = json.trim_start().strip_prefix('{')?.trim_start();
    let rest = rest.strip_prefix("\"label\"")?.trim_start().strip_prefix(':')?;
    serde_json::Deserializer::from_str(rest).into_iter::<String>().next()?.ok()
}

/// Reads the script call out of a model response's event stream. Only a
/// response's first tool call counts: the ones after it run after it.
#[derive(Default)]
pub struct Stream {
    pending: Vec<u8>,
    /// The first tool call, and whether it is a script.
    first: Option<(String, bool)>,
}
impl Stream {
    /// The next bytes of the response, in either form Aero's models answer.
    pub fn feed(&mut self, bytes: &[u8], written: &dyn Fn(&str, Option<&str>)) {
        self.pending.extend_from_slice(bytes);
        while let Some(end) = self.pending.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let Some(event) = line
                .strip_prefix(b"data:")
                .and_then(|data| serde_json::from_slice::<Value>(data).ok())
            else {
                continue;
            };
            match event["type"].as_str() {
                Some("tool-input-start") => self.call(&event["id"], &event["toolName"]),
                Some("tool-input-delta") => self.piece(Some(&event["id"]), &event["delta"], written),
                _ => {
                    for call in event["choices"][0]["delta"]["tool_calls"].as_array().into_iter().flatten() {
                        self.call(&call["id"], &call["function"]["name"]);
                        if call["index"].as_u64().unwrap_or(0) == 0 {
                            self.piece(None, &call["function"]["arguments"], written);
                        }
                    }
                }
            }
        }
    }
    fn call(&mut self, id: &Value, name: &Value) {
        if let (None, Some(id), Some(name)) = (&self.first, id.as_str(), name.as_str()) {
            self.first = Some((id.into(), name == "script"));
        }
    }
    fn piece(&self, id: Option<&Value>, json: &Value, written: &dyn Fn(&str, Option<&str>)) {
        if let (Some((first, true)), Some(json)) = (&self.first, json.as_str())
            && id.is_none_or(|id| id == first.as_str())
        {
            written(first, Some(json));
        }
    }
    /// The response broke off: its call will not come.
    pub fn broken(&self, written: &dyn Fn(&str, Option<&str>)) {
        if let Some((first, true)) = &self.first {
            written(first, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    fn heard(events: &[Value], cut: usize) -> Vec<(String, Option<String>)> {
        let heard = RefCell::new(vec![]);
        let written = |call: &str, json: Option<&str>| {
            heard.borrow_mut().push((call.to_owned(), json.map(str::to_owned)));
        };
        let text: String = events.iter().map(|e| format!("data: {e}\r\n\r\n")).collect();
        let mut stream = Stream::default();
        for bytes in text.as_bytes().chunks(cut) {
            stream.feed(bytes, &written);
        }
        stream.broken(&written);
        heard.into_inner()
    }

    #[test]
    fn a_label_is_read_once_it_is_whole() {
        assert_eq!(label(r#"{"label": "Build \"it"#), None);
        assert_eq!(label(r#"{"label": "Build \"it\"", "scr"#).as_deref(), Some("Build \"it\""));
        assert_eq!(label(r#"{"script":"a","label":"Late"#), None);
    }

    #[test]
    fn a_responses_first_script_is_heard_as_it_is_written() {
        let chat = |call: Value| json!({"choices":[{"delta":{"tool_calls":[call]}}]});
        let some = |id: &str, text: &str| (id.to_owned(), Some(text.to_owned()));
        for cut in [1, 7, 4096] {
            assert_eq!(
                heard(&[
                    json!({"choices":[{"delta":{"content":"Now"}}]}),
                    chat(json!({"index":0,"id":"a","function":{"name":"script","arguments":""}})),
                    chat(json!({"index":0,"function":{"arguments":"{\"op\":"}})),
                    chat(json!({"index":1,"id":"b","function":{"name":"script","arguments":"{}"}})),
                    chat(json!({"index":0,"function":{"arguments":"\"run\"}"}})),
                ], cut),
                [some("a", ""), some("a", "{\"op\":"), some("a", "\"run\"}"), ("a".into(), None)]
            );
            assert_eq!(
                heard(&[
                    json!({"type":"tool-input-start","id":"a","toolName":"script"}),
                    json!({"type":"tool-input-delta","id":"a","delta":"{}"}),
                ], cut),
                [some("a", "{}"), ("a".into(), None)]
            );
        }
        // After another call the script waits its turn.
        assert_eq!(
            heard(&[
                json!({"type":"tool-input-start","id":"a","toolName":"look"}),
                json!({"type":"tool-input-start","id":"b","toolName":"script"}),
                json!({"type":"tool-input-delta","id":"b","delta":"{}"}),
            ], 64),
            []
        );
    }

    #[test]
    fn a_listener_hears_only_its_own_run() {
        use crate::{Access, launch::grants};
        let grant = grants::issue_for_workspace("live-run", Access::Project, None, None, None, None).unwrap();
        let count = Arc::new(Mutex::new(0));
        let seen = count.clone();
        let listening = listen(grant.token(), Arc::new(move |_, _| *seen.lock().unwrap() += 1));
        written("live-run", "a", Some("{"));
        written("another-run", "a", Some("{"));
        assert_eq!(*count.lock().unwrap(), 1);
        drop(listening);
        written("live-run", "a", Some("{"));
        assert_eq!(*count.lock().unwrap(), 1);
    }
}
