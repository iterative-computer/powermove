//! Store contributions go to the kernel's real provider stacks. Callback
//! continuations return to the confined owner after releasing the kernel lock.
use crate::{StoreAuthority, StoreDispatch};
use pm_kernel::{
    state::{Registration, StateOp, StateTransaction},
    tx::Writer,
};
use pm_runtime_v8::{Error, Generation, HostBudget, Result};
use pm_store_host::adapter::StoreSession;
use serde_json::{Value, json};
use std::sync::Mutex;

pub struct KernelStoreDispatch {
    owner: Writer,
    project: Option<String>,
    as_written: bool,
    session: StoreSession,
    failures: Mutex<Vec<String>>,
}
impl KernelStoreDispatch {
    /// The kernel/session coordinator supplies a unique non-native writer.
    /// A replacement helper needs a new writer, even for the same release.
    pub fn new(owner: Writer, session: StoreSession) -> Result<Self> {
        if owner.realm == 0 || owner.generation == 0 {
            return Err(Error::Invalid("Store writer"));
        }
        Ok(Self {
            owner,
            project: None,
            as_written: false,
            session,
            failures: Mutex::new(Vec::new()),
        })
    }
    pub(crate) fn for_project(mut self, project: &str) -> Self {
        self.project = Some(project.to_owned());
        self
    }
    /// For a local extension's files run in the sandbox: the project's layers
    /// name its effects, transitions and layer types as it wrote them.
    pub(crate) fn with_ids_as_written(mut self) -> Self {
        self.as_written = true;
        self
    }
    pub fn failures(&self) -> Vec<String> {
        self.failures.lock().unwrap().clone()
    }
    /// Registrations of this extension, from any window's helper.
    fn prefix(&self) -> String {
        format!("store:{}:", self.session.data_store.extension.as_str())
    }
    fn token(&self, token: &str) -> Result<String> {
        if token.is_empty() || token.encode_utf16().count() > 128 {
            return Err(Error::Invalid("Store registration token"));
        }
        Ok(format!(
            "{}{}:{}:{token}",
            self.prefix(),
            self.owner.realm,
            self.owner.generation
        ))
    }
    fn qualify(&self, id: &str) -> String {
        let owner = self.session.data_store.extension.as_str();
        if id == owner || id.starts_with(&format!("{owner}.")) {
            id.into()
        } else {
            format!("{owner}.{id}")
        }
    }
    /// Registrations commute, so these never wait on anyone else's revision.
    fn apply(&self, kernel: &dyn StoreAuthority, ops: Vec<StateOp>) -> Result<()> {
        kernel
            .transact(StateTransaction {
                expected_revision: None,
                ops,
            })
            .map_err(Error::Host)
    }
    /// The kernel's copy of a definition, checked per kind, its id in this
    /// extension's namespace. Kinds whose facade sends no id get one: a
    /// binding is its chord and command, as the realm names it; a palette
    /// provider, a menu contribution and the import defaults are one each.
    fn definition(&self, registry: &str, token: &str, value: &Value) -> Result<Value> {
        let schema = |ok: bool| ok.then_some(()).ok_or(Error::Invalid("Store definition schema"));
        let mut definition = match registry {
            "commands" => {
                command(value)?;
                value.clone()
            }
            "keybindings" => {
                let object = value.as_object().ok_or(Error::Invalid("Store keybinding"))?;
                schema(object.keys().all(|key| {
                    ["key", "command", "args", "priority", "inFields", "repeat", "looseModifiers"]
                        .contains(&key.as_str())
                }))?;
                let key = chord(text(value, "key", 128)?)
                    .ok_or(Error::Invalid("Store keybinding key"))?;
                let command = self.qualify(text(value, "command", 128)?);
                schema(value.get("args").is_none_or(Value::is_array))?;
                schema(value.get("priority").is_none_or(|p| p.as_i64().is_some_and(|p| p.abs() <= 1000)))?;
                // A Store binding never comes before the app's own: the app
                // sorts a contributed binding at its floor plus this
                // `priority`, so that is never negative here. It answers its
                // exact chord only, and never while a text field has focus. A
                // release that asks for more still registers, without it.
                json!({"id": format!("{key}::{command}"), "key": key, "chord": key,
                    "command": command, "args": value.get("args").cloned().unwrap_or(json!([])),
                    "priority": value.get("priority").and_then(Value::as_i64).unwrap_or(0).max(0),
                    "inFields": false, "repeat": value.get("repeat").is_some_and(|v| v == true),
                    "looseModifiers": false})
            }
            "palette" => {
                schema(value.as_object().is_some_and(|o| o.len() == 1) && handle(&value["provider"]))?;
                json!({"id": format!("palette.{token}"), "provider": value["provider"]})
            }
            "menus" => {
                schema(value.as_object().is_some_and(|o| o.len() == 2) && handle(&value["items"]))?;
                let location = text(value, "location", 128)?;
                json!({"id": format!("menu.{token}"), "location": location, "items": value["items"]})
            }
            "services" => {
                let unit = |axis: &str| {
                    value["anchor"][axis]
                        .as_f64()
                        .filter(|v| (0.0..=1.0).contains(v))
                        .ok_or(Error::Invalid("Import anchor x and y must be numbers between 0 and 1"))
                };
                json!({"id": "media.importDefaults",
                    "anchor": {"x": unit("x")?, "y": unit("y")?}})
            }
            _ => {
                text(value, "id", 128)?;
                value.clone()
            }
        };
        if !(self.as_written && ["effects", "transitions", "layerTypes"].contains(&registry)) {
            definition["id"] = json!(self.qualify(definition["id"].as_str().unwrap()));
        }
        Ok(definition)
    }
    fn check(&self, session: &StoreSession) -> Result<()> {
        if session.data_store != self.session.data_store
            || session.release != self.session.release
            || session.revision != self.session.revision
        {
            return Err(Error::Invalid("Store dispatcher identity"));
        }
        Ok(())
    }
}
fn text<'a>(value: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|text| !text.is_empty() && text.encode_utf16().count() <= max)
        .ok_or(Error::Invalid("Store registration string"))
}
/// Native registry of a Store contribution kind. Each is declarative data; the
/// callbacks a definition names stay handles into the confined helper. Every
/// kind the frozen facade registers has one (`every_facade_kind_has_a_backend`).
fn registry(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "commands" => "commands",
        "effects" => "effects",
        "transitions" => "transitions",
        "layers" => "layerTypes",
        "panels" => "panels",
        "theme" => "themes",
        "status" => "status",
        "keybindings" => "keybindings",
        "palette" => "palette",
        "menus" => "menus",
        "media-defaults" => "services",
        _ => return None,
    })
}
/// A chord in the realm's canonical form (`cmd+ctrl+alt+shift+key`), as the
/// compat kernel's `normalizeChord` writes it; `None` for no key.
fn chord(input: &str) -> Option<String> {
    if input.trim().is_empty() && input != " " {
        return None;
    }
    let mut tokens: Vec<String> = input
        .split('+')
        .map(|token| if token == " " { "space".into() } else { token.trim().to_owned() })
        .collect();
    let mut plus = false;
    while tokens.len() > 1 && tokens.last().is_some_and(String::is_empty) {
        tokens.pop();
        plus = true;
    }
    if tokens.len() == 1 && tokens[0].is_empty() {
        plus = true;
    }
    let modifier = |token: &str| match token.to_lowercase().as_str() {
        "cmd" | "command" | "meta" | "super" | "win" | "⌘" => Some(0),
        "ctrl" | "control" | "^" | "⌃" => Some(1),
        "alt" | "option" | "opt" | "⌥" => Some(2),
        "shift" | "⇧" => Some(3),
        _ => None,
    };
    let (mut mods, mut key) = ([false; 4], String::new());
    let last = tokens.len().saturating_sub(1);
    for (i, token) in tokens.iter().enumerate() {
        if token.is_empty() {
            continue;
        }
        match modifier(token) {
            Some(at) if i < last || plus => mods[at] = true,
            _ => {
                let lower = token.to_lowercase();
                key = match lower.as_str() {
                    " " | "spacebar" | "space" => "space",
                    "esc" | "escape" => "escape",
                    "return" | "enter" => "enter",
                    "del" => "delete",
                    "arrowup" => "up",
                    "arrowdown" => "down",
                    "arrowleft" => "left",
                    "arrowright" => "right",
                    "pgup" => "pageup",
                    "pgdn" => "pagedown",
                    "plus" => "+",
                    "minus" => "-",
                    "equal" | "equals" => "=",
                    other => other,
                }
                .to_owned();
            }
        }
    }
    if plus {
        key = "+".into();
    }
    if key.is_empty() {
        return None;
    }
    let mut chord: String = ["cmd+", "ctrl+", "alt+", "shift+"]
        .iter()
        .zip(mods)
        .filter(|(_, on)| *on)
        .map(|(name, _)| *name)
        .collect();
    chord.push_str(&key);
    Some(chord)
}
fn handle(value: &Value) -> bool {
    value.as_u64().is_some_and(|id| id < (1 << 53))
}
fn command(value: &Value) -> Result<()> {
    let object = value.as_object().ok_or(Error::Invalid("Store command"))?;
    if object
        .keys()
        .any(|key| !["id", "label", "category", "kb", "run", "when"].contains(&key.as_str()))
        || !handle(&value["run"])
        || value.get("when").is_some_and(|v| !handle(v))
        || value
            .get("category")
            .is_some_and(|v| v.as_str().is_none_or(|v| v.encode_utf16().count() > 4096))
        || value.get("kb").is_some_and(|v| {
            !v.is_null() && v.as_str().is_none_or(|v| v.encode_utf16().count() > 4096)
        })
    {
        return Err(Error::Invalid("Store command schema"));
    }
    text(value, "id", 128)?;
    text(value, "label", 512)?;
    Ok(())
}
impl StoreDispatch for KernelStoreDispatch {
    fn call(
        &self,
        kernel: &dyn StoreAuthority,
        session: &StoreSession,
        method: &str,
        args: &Value,
        budget: &HostBudget,
    ) -> Result<Value> {
        budget.check()?;
        self.check(session)?;
        let args = args
            .as_array()
            .ok_or(Error::Invalid("Store dispatch arguments"))?;
        match method {
            // Listeners stay in the helper; every project change reaches it.
            "register" if args.first().is_some_and(|kind| kind == "events") => Ok(json!({})),
            "register" => {
                let registry = args
                    .first()
                    .and_then(Value::as_str)
                    .filter(|_| args.len() == 3)
                    .and_then(registry)
                    .ok_or_else(|| {
                        Error::Host("Store registration backend not attached for this kind".into())
                    })?;
                let raw = args[1].as_str().ok_or(Error::Invalid("Store token"))?;
                let token = self.token(raw)?;
                let definition = self.definition(registry, raw, &args[2])?;
                let id = definition["id"].as_str().unwrap().to_owned();
                let state = kernel.state();
                if state
                    .registries
                    .values()
                    .flatten()
                    .filter(|entry| entry.owner == self.owner)
                    .count()
                    >= 200
                {
                    return Err(Error::Quota("Store registrations"));
                }
                // The kernel is app-wide and each window runs its own helper, so
                // this extension's other helpers may hold the id; no one else may.
                let scoped = self
                    .project
                    .as_deref()
                    .map(|project| state.for_project(project));
                if scoped
                    .as_ref()
                    .unwrap_or(&state)
                    .provider(registry, &id)
                    .is_some_and(|entry| {
                        entry.owner != self.owner && !entry.token.starts_with(&self.prefix())
                    })
                {
                    return Err(Error::Invalid("Store registration collision"));
                }
                self.apply(
                    kernel,
                    vec![StateOp::Register {
                        registry: registry.into(),
                        entry: Registration {
                            project: self.project.clone(),
                            token,
                            owner: self.owner,
                            id,
                            definition: pm_model::json::parse(&definition.to_string())
                                .map_err(|_| Error::Invalid("Store definition"))?,
                        },
                    }],
                )?;
                Ok(json!({}))
            }
            "dispose-registration" => {
                if args.len() != 1 {
                    return Err(Error::Invalid("Store dispose arity"));
                }
                let token = self.token(args[0].as_str().ok_or(Error::Invalid("Store token"))?)?;
                self.apply(kernel, vec![StateOp::Dispose { token }])?;
                Ok(json!({}))
            }
            "invoke" if args.len() == 3 && args[0] == "commands" && args[1] == "run" => {
                let params = args[2]
                    .as_array()
                    .filter(|args| !args.is_empty())
                    .ok_or(Error::Invalid("Store command arguments"))?;
                let id = self.qualify(
                    params[0]
                        .as_str()
                        .ok_or(Error::Invalid("Store command id"))?,
                );
                let state = kernel.state();
                let entry = state
                    .registries
                    .get("commands")
                    .into_iter()
                    .flatten()
                    .rev()
                    .find(|entry| entry.id == id && entry.owner == self.owner)
                    .ok_or(Error::Invalid("Store command owner"))?;
                let definition: Value =
                    serde_json::from_str(&pm_model::json::to_canonical_string(&entry.definition))
                        .map_err(|_| Error::Invalid("Store command"))?;
                Ok(
                    json!({"callback":{"run":definition["run"],"when":definition.get("when"),"args":&params[1..]}}),
                )
            }
            // Its own bindings only: another extension's keys are not its to take.
            "invoke" if args.len() == 3 && args[0] == "keybindings" && args[1] == "unbind" => {
                let key = args[2]
                    .as_array()
                    .and_then(|params| params.first())
                    .and_then(Value::as_str)
                    .and_then(chord)
                    .ok_or(Error::Invalid("Store keybinding key"))?;
                let state = kernel.state();
                let ops: Vec<_> = state
                    .registries
                    .get("keybindings")
                    .into_iter()
                    .flatten()
                    .filter(|entry| entry.owner == self.owner)
                    .filter(|entry| {
                        entry.definition.get("chord").and_then(pm_model::Value::as_str)
                            == Some(key.as_str())
                    })
                    .map(|entry| StateOp::Dispose {
                        token: entry.token.clone(),
                    })
                    .collect();
                if !ops.is_empty() {
                    self.apply(kernel, ops)?;
                }
                Ok(json!({}))
            }
            _ => Err(Error::Host("Store operation backend not attached".into())),
        }
    }
    fn revoke(&self, kernel: &dyn StoreAuthority, session: &StoreSession, _: &Generation) {
        let result = self
            .check(session)
            .and_then(|()| self.apply(kernel, vec![StateOp::DisposeOwner { owner: self.owner }]));
        if let Err(error) = result {
            let mut failures = self.failures.lock().unwrap();
            if failures.len() < 256 {
                failures.push(error.to_string());
            }
        }
    }
    fn seal(&self, _: &dyn StoreAuthority, _: &StoreSession, _: &Generation) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kinds the frozen facade registers, read from its source: a new
    /// kind without a backend would stop every extension that uses it.
    #[test]
    fn every_facade_kind_has_a_backend() {
        let source = include_str!("../../../js/compat/src/frozen/host/store-api.js");
        let mut kinds = std::collections::BTreeSet::new();
        for opener in ["registration(", "simpleRegister("] {
            for (at, _) in source.match_indices(opener) {
                if let Some(rest) = source[at + opener.len()..].trim_start().strip_prefix('"') {
                    kinds.insert(&rest[..rest.find('"').unwrap()]);
                }
            }
        }
        assert!(kinds.len() >= 12 && kinds.contains("keybindings"), "{kinds:?}");
        for kind in kinds {
            assert!(
                kind == "events" || registry(kind).is_some_and(|r| pm_kernel::state::REGISTRIES.contains(&r)),
                "{kind} has no Store backend"
            );
        }
    }

    #[test]
    fn chords_take_the_realms_canonical_form() {
        for (input, chord_) in [
            ("alt+shift+e", "alt+shift+e"),
            ("Shift+Option+E", "alt+shift+e"),
            ("⌘+K", "cmd+k"),
            ("cmd++", "cmd++"),
            (" ", "space"),
            ("ctrl+Esc", "ctrl+escape"),
            ("shift", "shift"),
        ] {
            assert_eq!(chord(input).as_deref(), Some(chord_), "{input}");
        }
        assert_eq!(chord(""), None);
        assert_eq!(chord("cmd+"), Some("cmd++".into()));
    }
}
