//! Worker-side application adapter; typed plans and actual actor receipts only.
use crate::LockShared;
use pm_kernel::*;
use pm_panel_inspector::{
    EffectClipboard, Inspector,
    v4_effects::{EffectsPanel, Presentation},
};
use pm_surface::{
    host_api::*,
    host_data::{KernelData, QuerySnapshot},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
        mpsc::SyncSender,
    },
};
pub(crate) fn wire(value: &pm_model::Value) -> Value {
    serde_json::from_str(&pm_model::json::to_canonical_string(value)).expect("model JSON")
}
/// The most layers one `layer.values` reads.
const VALUE_LAYERS: usize = 64;
/// `{ time, layers: { id: { path: { value, keyframes? } } } }` for the layers
/// of the open composition named in `args.layers`, evaluated at `time`
/// (composition seconds). `args.paths` keeps only those properties. Keyframe
/// times are composition seconds; a property without any has none listed.
fn layer_values(snapshot: &pm_kernel::Snapshot, args: &Value, time: f64) -> Result<Value, String> {
    let names = |key: &str| {
        args[key].as_array().map(|list| list.iter().filter_map(Value::as_str).collect::<Vec<_>>())
    };
    let ids = names("layers").ok_or("layer.values takes { layers: [id, ...], paths?, time? }")?;
    if ids.len() > VALUE_LAYERS {
        return Err(format!("layer.values reads at most {VALUE_LAYERS} layers at a time"));
    }
    let paths = names("paths");
    let model = |v: Value| pm_model::json::parse(&v.to_string()).map_err(|e| e.to_string());
    let open = snapshot.open_comp();
    let root = snapshot.root().ok_or("No open project")?;
    let comp = open.as_deref().and_then(|id| root.get("comps")?.get(id)).unwrap_or(root);
    let layers = match comp.get("layers").map(pm_model::Node::kind) {
        Some(pm_model::NodeKind::Array(items)) => items,
        _ => return Ok(json!({ "time": time, "layers": {} })),
    };
    // The engine's own name for the open composition: the project's id when
    // its layers sit at the root.
    let engine_comp = snapshot.render_comp();
    let mut queries = pm_kernel::QueryContext::new(&snapshot.document);
    let mut out = serde_json::Map::new();
    for (index, node) in layers.iter().enumerate() {
        let layer_id = match node.get("id").map(pm_model::Node::kind) {
            Some(pm_model::NodeKind::String(id)) => id.to_string_lossy(),
            _ => continue,
        };
        if !ids.contains(&&*layer_id) {
            continue;
        }
        let layer = wire(&node.to_value());
        let from = layer["from"].as_f64().unwrap_or(0.);
        let at = json!({ "comp": engine_comp, "open": engine_comp, "layer": index, "t": time });
        let mut ask = |op: &str, more: Value| -> Result<Value, String> {
            let mut request = at.clone();
            request["op"] = json!(op);
            for (key, value) in more.as_object().into_iter().flatten() {
                request[key] = value.clone();
            }
            queries.query(&model(request)?).map(|v| wire(&v)).map_err(|e| e.to_string())
        };
        let entries = ask("allProps", json!({}))?;
        let mut values = serde_json::Map::new();
        for entry in entries.as_array().into_iter().flatten() {
            let Some(path) = entry["key"].as_str() else { continue };
            if paths.as_ref().is_some_and(|p| !p.contains(&path)) {
                continue;
            }
            let stored = entry["path"].get("value").or_else(|| {
                entry["path"].as_array()?.iter().try_fold(&layer, |v, step| match step.as_str() {
                    Some(key) => v.get(key),
                    None => v.get(step.as_u64()? as usize),
                })
            });
            let Some(stored) = stored else { continue };
            let value = if stored.is_object() {
                ask("evP", json!({ "key": path, "prop": stored }))?
            } else {
                stored.clone()
            };
            let mut read = json!({ "value": value });
            if let Some(keys) = stored["kf"].as_array().filter(|k| !k.is_empty()) {
                read["keyframes"] = keys
                    .iter()
                    .map(|k| json!({ "time": from + k["t"].as_f64().unwrap_or(0.), "value": k["v"] }))
                    .collect();
            }
            values.insert(path.to_owned(), read);
        }
        out.insert(layer_id, Value::Object(values));
    }
    Ok(json!({ "time": time, "layers": out }))
}
/// The effect parameter rows a binding writes, or `None` if it may not. A
/// row's own binding writes that row. A group writes several rows of one
/// effect at once (a colour wheel's red, green and blue, a curve's count and
/// points): its channels are those rows' ids, every row editable, and its
/// handle is their own bindings joined by `+`, so the projection alone says
/// which groups exist.
///
/// One stop of a ramp is written through its ramp's row, by `stop_binding`.
pub(crate) fn effect_binding_rows<'a>(
    projection: &'a Value,
    handle: &str,
    channels: &[String],
) -> Option<Vec<&'a Value>> {
    if let Some((ramp, index, _)) = stop_binding(handle) {
        let rows = effect_binding_rows(projection, ramp, channels)?;
        let there = rows.len() == 1 && rows[0]["value"].as_array().is_some_and(|s| index < s.len());
        return there.then_some(rows);
    }
    // Every editable parameter the panel shows: its own rows, and those a
    // summary row edits (Effect Controls' wheel master) or a point row does
    // (its X and Y).
    let parameters: Vec<&Value> = projection["rows"]
        .as_array()?
        .iter()
        .flat_map(|r| match r["kind"].as_str() {
            Some("parameter") => vec![&r["parameter"]],
            Some("summary" | "point" | "ramp" | "stops") => r["parameters"]
                .as_array()
                .map(|list| list.iter().collect())
                .unwrap_or_default(),
            _ => vec![],
        })
        .filter(|p| p["readonly"] == false)
        .collect();
    let found = channels
        .iter()
        .map(|id| parameters.iter().copied().find(|p| p["id"] == id.as_str()))
        .collect::<Option<Vec<_>>>()?;
    let handles = found
        .iter()
        .map(|p| p["binding"].as_str())
        .collect::<Option<Vec<_>>>()?;
    let effect = &found.first()?["effect"];
    let distinct = channels
        .iter()
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        == channels.len();
    (distinct && handles.join("+") == handle && found.iter().all(|p| p["effect"] == *effect))
        .then_some(found)
}
/// A handle on one stop of a ramp: `<the ramp's binding>#stop:<index>:<field>`,
/// its field `color` (a hex colour, or its four channels) or `position` (a
/// percentage). The rest of the ramp stays as it is.
fn stop_binding(handle: &str) -> Option<(&str, usize, &str)> {
    let (ramp, stop) = handle.rsplit_once("#stop:")?;
    let (index, field) = stop.split_once(':')?;
    matches!(field, "color" | "position").then_some((ramp, index.parse().ok()?, field))
}
/// `ramp` with one stop's field set.
fn write_stop(ramp: &Value, index: usize, field: &str, value: &Value) -> Result<Value, String> {
    let mut stops = pm_fx_defs::handles::validate_stops(ramp)?;
    let stop = stops.get_mut(index).ok_or("No such color stop")?;
    if field == "position" {
        let percent = value.as_f64().filter(|v| v.is_finite()).ok_or("A stop's position is a number")?;
        stop.position = (percent / 100.).clamp(0., 1.);
    } else {
        stop.color = match value.as_str() {
            Some(hex) => pm_fx_defs::ramp::parse_hex(hex).ok_or("A stop's color is #RRGGBB or #RRGGBBAA")?,
            None => serde_json::from_value::<[f64; 4]>(value.clone())
                .map_err(|e| e.to_string())?
                .map(|v| v.clamp(0., 1.)),
        };
    }
    serde_json::to_value(stops).map_err(|e| e.to_string())
}
pub(crate) fn model(value: &Value) -> Result<pm_model::Value, String> {
    pm_model::json::parse(&value.to_string()).map_err(|e| format!("{e:?}"))
}
static NEXT_WRITER: AtomicU32 = AtomicU32::new(10_000);
struct Inflight {
    request: HostRequest,
    reply: SyncSender<HostAck>,
    pending: Pending<Result<Ack, KernelFailure>>,
    plan: Option<pm_panel_inspector::v4_effects::Plan>,
    delete_message: Option<String>,
}
struct StateInflight {
    request: HostRequest,
    reply: SyncSender<HostAck>,
    pending: Pending<Result<state::StateAck, KernelFailure>>,
}
pub(crate) struct Backend {
    pub(crate) kernel: KernelHandle,
    pub(crate) identity: Identity,
    pub(crate) caller: Caller,
    pub(crate) model: Option<Inspector>,
    pub(crate) application: bool,
    /// The document session this worker was mounted on; a reopen never rebinds.
    document: Option<u64>,
    panel: EffectsPanel,
    extension: String,
    bindings: BTreeMap<String, Vec<String>>,
    binding_owners: BTreeMap<String, (u64, Arc<[String]>)>,
    binding_selection: Option<(u64, Arc<[String]>)>,
    pending: Vec<Inflight>,
    states: Vec<StateInflight>,
    retired: bool,
    pub(crate) native: super::models::Models,
    pub(crate) panel_id: String,
    pub(crate) service_revision: u64,
    last_effects_hash: Option<u64>,
    pub(crate) last_publication: Option<super::publication::Inputs>,
    /// When a panel skipped republishing across unchanged revisions, this
    /// temporarily records the panel's last published revision while an
    /// incoming command/edit is validated against the current revision.
    pub(crate) promoted_from_revision: Option<u64>,
    pub(crate) properties_reads_time: bool,
    effects_read_time: bool,
    pub(crate) presets: Vec<Value>,
    last_registries: Option<Arc<BTreeMap<String, Vec<state::Registration>>>>,
    timeline_waiter: Option<(HostRequest, SyncSender<HostAck>)>,
}
/// The settings key a built-in panel keeps its own values under. A store key
/// takes no second dot.
pub fn panel_storage(panel: &str) -> String {
    format!("ext.builtin-{panel}")
}
impl Backend {
    #[cfg(test)]
    pub fn new(
        kernel: KernelHandle,
        identity: Identity,
        panel: &str,
        application: bool,
    ) -> Result<Self, String> {
        Self::new_with_agent(kernel, identity, panel, application, None)
    }
    pub fn new_with_agent(
        kernel: KernelHandle,
        identity: Identity,
        panel: &str,
        application: bool,
        carried_agent: Option<crate::agent_host::SharedAgent>,
    ) -> Result<Self, String> {
        let published = if application {
            None
        } else {
            kernel.published(&identity.project)
        };
        if !application && published.is_none() {
            return Err("project closed".into());
        }
        let mut presentation = Presentation::default();
        for (id, label) in [
            ("shape", "Shape"),
            ("solid", "Solid"),
            ("text", "Text"),
            ("image", "Image"),
            ("video", "Video"),
            ("audio", "Audio"),
            ("group", "Group"),
            ("null", "Null"),
            ("precomp", "Composition"),
        ] {
            presentation
                .layer_type_labels
                .insert(id.into(), label.into());
        }
        let realm = NEXT_WRITER.fetch_add(1, Ordering::Relaxed);
        if realm == u32::MAX {
            return Err("writer identity exhausted".into());
        }
        let native = super::models::Models::new(
            kernel.clone(),
            &identity.project,
            Caller::realm(realm, 1, Origin::Interface),
            application,
            panel == "agent",
            carried_agent,
        )?;
        let document = published.as_ref().map(|p| p.snapshot.doc_id);
        Ok(Self {
            kernel,
            identity,
            application,
            document,
            caller: Caller::realm(realm, 1, Origin::Interface),
            // Only panels that inspect/edit effect & layer properties need an
            // Inspector + EffectCatalog eagerly; all other panels lazily
            // instantiate one on first use via `ensure_model()`, avoiding
            // ~6 MB × N panels of duplicated GLSL effect catalogs.
            model: if matches!(panel, "inspector" | "layer-effects" | "color") {
                published.map(|p| Inspector::new(p, EffectClipboard::default()))
            } else {
                None
            },
            // Effect Controls folds a grade's wheels and curve points into
            // summary rows; the Color panel draws them itself.
            panel: EffectsPanel::new(
                presentation,
                0..if panel == "inspector" { usize::MAX } else { 96 },
            )
            .folding_grades(panel == "layer-effects")
            .grouping_points(panel == "inspector")
            .adding_to_selection(panel == "inspector"),
            extension: panel_storage(panel),
            native,
            panel_id: panel.into(),
            service_revision: 0,
            last_effects_hash: None,
            last_publication: None,
            promoted_from_revision: None,
            properties_reads_time: true,
            effects_read_time: true,
            presets: Vec::new(),
            last_registries: None,
            timeline_waiter: None,
            bindings: BTreeMap::new(),
            binding_owners: BTreeMap::new(),
            binding_selection: None,
            pending: vec![],
            states: vec![],
            retired: false,
        })
    }
    pub(crate) fn tool_snapshot(&self, published: Option<&Arc<Published>>) -> Value {
        let state = self.kernel.state();
        let ui = state
            .ui
            .get(&self.identity.project)
            .or_else(|| published.map(|p| &p.ui_state));
        let mut tool_value = ui
            .map(|u| wire(&u.tool))
            .unwrap_or_else(|| wire(&pm_kernel::state::UiState::default().tool));
        if let Some(fact) = self.native.facts.get("tool") {
            if let Some(active) = fact.as_str() {
                tool_value["tool"] = json!(active);
            } else if let Some(active) = fact.get("tool").and_then(Value::as_str) {
                tool_value["tool"] = json!(active);
            }
            if let Some(shape) = fact.get("toolShape").and_then(Value::as_str) {
                tool_value["toolShape"] = json!(shape);
            }
        }
        let defaults = ui
            .map(pm_kernel::state::tool_defaults_from_ui)
            .unwrap_or_default();
        let active = tool_value["tool"].as_str().unwrap_or("select");
        let tool_shape = tool_value["toolShape"]
            .as_str()
            .unwrap_or(defaults.shape.variant.as_str());
        json!({
            "tool": active,
            "toolShape": tool_shape,
            "defaults": defaults,
        })
    }
    /// Every comment thread as Properties lists it with the Comment tool:
    /// the open composition's first, each composition in playing order.
    pub(crate) fn comments_snapshot(published: Option<&Arc<Published>>) -> Value {
        let threads = published.and_then(|p| {
            let root = p.snapshot.root()?;
            let all = wire(&root.get("comments")?.to_value());
            let open = p.snapshot.open_comp();
            let name = |node: Option<&pm_model::Node>| {
                node.and_then(|n| n.get("name"))
                    .map(|n| wire(&n.to_value()))
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default()
            };
            // "Timeline · Add Keyframe": where in the interface it is.
            let place = |t: &Value| {
                let on = &t["interface"];
                [&on["name"], &on["label"]]
                    .into_iter()
                    .filter_map(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ")
            };
            let mut rows: Vec<(bool, String, f64, Value)> = vec![];
            for (i, t) in all.as_array()?.iter().enumerate() {
                let comp_id = t["comp"].as_str();
                let Some(comp) = pm_kernel::model::comp_node(root, comp_id) else { continue };
                let elsewhere = comp_id != open.as_deref();
                let time = t["t"].as_f64().unwrap_or(0.);
                let layer = t["layer"].as_str().and_then(|id| {
                    pm_kernel::model::layers_of(comp).find(|l| {
                        l.get("id").is_some_and(|v| wire(&v.to_value()) == json!(id))
                    })
                });
                let messages = t["messages"].as_array().map_or(&[][..], Vec::as_slice);
                // The newest message tells where the thread stands; its first
                // is what was asked.
                let answered = messages.len() > 1
                    && messages.last().is_some_and(|m| m["author"] == "agent");
                rows.push((elsewhere, comp_id.unwrap_or_default().to_owned(), time, json!({
                    "id": t["id"],
                    "number": i + 1,
                    "resolved": t["status"] == "resolved",
                    "time": time,
                    "text": messages.first().map_or(json!(""), |m| m["text"].clone()),
                    "layer": name(layer),
                    "place": place(t),
                    "composition": if elsewhere && t["interface"].is_null() { name(Some(comp)) } else { String::new() },
                    "replies": messages.len().saturating_sub(1),
                    "answered": answered,
                })));
            }
            rows.sort_by(|a, b| {
                (a.0, &a.1).cmp(&(b.0, &b.1)).then(a.2.total_cmp(&b.2))
            });
            Some(rows.into_iter().map(|r| r.3).collect::<Vec<_>>())
        });
        json!({"threads": threads.unwrap_or_default()})
    }
    /// pm.edit's typed commands as kernel commands, planned on the
    /// published document with its selection and the playhead.
    pub(crate) fn plan_typed(&self, typed: &[Value]) -> Result<Vec<pm_kernel::Command>, String> {
        if typed.is_empty() {
            return Ok(vec![]);
        }
        let planner = crate::EDIT_PLANNER
            .get()
            .ok_or("Typed edits are unavailable in this host")?;
        let published = self.published().ok_or("No open project")?;
        let selection = published.selection.layers().to_vec();
        let state = self.kernel.state();
        planner(&published.snapshot, &selection, typed, self.time(), Some(&state))
    }
    pub(crate) fn published(&self) -> Option<Arc<Published>> {
        if self.application {
            None
        } else {
            self.kernel
                .published(&self.identity.project)
                .filter(|p| Some(p.snapshot.doc_id) == self.document)
                .map(|p| self.native.timeline_chrome.published(p))
        }
    }
    /// Lazily create and synchronize `self.model` (`Inspector` + `EffectCatalog`)
    /// on first demand for panels that do not allocate one at startup.
    pub(crate) fn ensure_model(&mut self) -> Result<&mut Inspector, String> {
        if self.model.is_none() {
            let published = self.published().ok_or("No open project")?;
            self.model = Some(Inspector::new(published.clone(), EffectClipboard::default()));
            self.last_registries = None;
            self.last_effects_hash = None;
            self.sync_model(published)?;
        }
        self.model.as_mut().ok_or_else(|| "No open project".into())
    }
    pub(crate) fn sync(&mut self) -> Result<(), String> {
        // A sign-in or sign-out of the Powermove account: Aero reads its plan again.
        self.native
            .agent_link
            .follow_account(self.native.facts["cloud"]["revision"].as_u64().unwrap_or(0));
        let published = self.published();
        if self.application || self.document.is_none() {
            let accounts = self.native.agent_link.accounts_revision();
            // Where the Agent panel is shown (popover or dock) is part of
            // its publication too: its header and width follow it.
            let stamp = format!(
                "{}:{accounts}:{}:{}:{}:{}:{}:{}:{}",
                self.kernel.state().revision,
                self.native.facts["cloud"]["revision"],
                self.native.facts["provider"]["revision"],
                self.native.facts["agentClients"]["revision"],
                crate::speech::revision(),
                media_stamp(&self.native.facts),
                self.native.facts["agentPopover"],
                self.native.facts["interfaceMods"]["revision"]
            );
            let stamp = format!("{stamp}:{}", self.native.facts["agentAtMinimumDockWidth"]);
            if self.native.stamp != stamp {
                self.native.stamp = stamp;
                self.native.settings_sequence += 1;
                self.native.agent_link.touch();
            }
            return Ok(());
        }
        let published = published.ok_or("project closed")?;
        if matches!(self.panel_id.as_str(), "export" | "agent" | "settings") {
            let stamp = format!(
                "{}:{}:{}:{}:{:?}:{}:{}:{}:{}:{}:{}:{}:{}",
                published.snapshot.doc_id,
                published.revision(),
                published.metadata_revision,
                self.kernel.state().revision,
                published.selection.primary(),
                self.native.agent_link.accounts_revision(),
                self.native.facts["cloud"]["revision"],
                self.native.facts["provider"]["revision"],
                self.native.facts["agentClients"]["revision"],
                crate::speech::revision(),
                media_stamp(&self.native.facts),
                self.native.facts["agentPopover"],
                self.native.facts["interfaceMods"]["revision"]
            );
            // A page's own Agent suggestions change with the page; a turn's
            // Changes card with what it changed, undid or plays.
            let stamp = format!(
                "{stamp}:{}:{}:{}",
                self.native.facts["agentStarters"], self.native.facts["agentChanges"]["revision"],
                self.native.facts["agentAtMinimumDockWidth"]
            );
            // A finished encoder check is news for the Export sheet.
            let stamp = format!(
                "{stamp}:{}",
                self.native
                    .export_probe
                    .lock()
                    .unwrap()
                    .done
                    .as_ref()
                    .map_or("", |(key, _)| key.as_str())
            );
            // The composer's Comment button shows whether the tool is on.
            let commenting = self.native.facts["tool"]["tool"] == "comment";
            let stamp = format!("{stamp}:{commenting}");
            if self.native.stamp != stamp {
                self.native.stamp = stamp;
                self.native.agent_link.touch();
                self.native.settings_sequence += 1;
                if !self.native.export.is_null() {
                    self.native.export["sequence"] =
                        json!(self.native.export["sequence"].as_u64().unwrap_or(0) + 1);
                }
            }
        }
        if self.model.is_some() {
            self.sync_model(published)?;
        }
        Ok(())
    }
    fn sync_model(&mut self, published: Arc<Published>) -> Result<(), String> {
        self.model
            .as_mut()
            .ok_or("No open project")?
            .sync(published);
        let state = self.kernel.state();
        // Definitions carry whole shaders; only a new registry pays to convert them.
        if self
            .last_registries
            .as_ref()
            .is_some_and(|last| Arc::ptr_eq(last, &state.registries))
        {
            return Ok(());
        }
        let registries = state.registries.clone();
        // Contributed layer types' parameters, for their Properties rows.
        let layer_types = state
            .registries
            .get("layerTypes")
            .into_iter()
            .flatten()
            .filter(|registration| registration.visible_to(&self.identity.project))
            .map(|registration| {
                let d = wire(&registration.definition);
                let params = d["params"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(layer_param)
                    .collect();
                (registration.id.clone(), params)
            })
            .collect();
        self.model
            .as_mut()
            .ok_or("No open project")?
            .set_layer_types(layer_types);
        let mut latest = BTreeMap::new();
        for registration in state
            .registries
            .get("effects")
            .into_iter()
            .flatten()
            .filter(|registration| registration.visible_to(&self.identity.project))
        {
            latest.insert(registration.id.clone(), wire(&registration.definition));
        }
        let next_hash = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            latest.len().hash(&mut h);
            for (k, v) in &latest {
                k.hash(&mut h);
                v.to_string().hash(&mut h);
            }
            h.finish()
        };
        if self.last_effects_hash == Some(next_hash) {
            self.last_registries = Some(registries);
            return Ok(());
        }
        // Rendering owns its own provider snapshots. This catalog carries
        // complete program definitions only; display-only descriptors retain
        // the existing Inspector registration path below.
        let definitions = latest
            .iter()
            .filter(|(_, d)| d["frag"].is_string())
            .map(|(id, d)| {
                let mut d = d.clone();
                if d.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|value| value != id)
                {
                    return Err("Effect definition id does not match its registry entry".into());
                }
                if d.get("id").is_none() {
                    d["id"] = json!(id);
                }
                serde_json::from_value::<pm_fx_defs::Definition>(d).map_err(|e| e.to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let catalog =
            pm_fx_defs::catalog::EffectCatalog::new(definitions).map_err(|e| e.to_string())?;
        for id in self
            .model
            .as_mut()
            .ok_or("No open project")?
            .effect_definitions()
            .keys()
            .filter(|id| !latest.contains_key(*id))
            .cloned()
            .collect::<Vec<_>>()
        {
            self.model
                .as_mut()
                .ok_or("No open project")?
                .remove_definition(&id);
        }
        self.panel.presentation.parameters.clear();
        self.panel.presentation.ui.clear();
        for (id, d) in latest {
            if let Some(ui) = d.get("ui").filter(|ui| ui.is_array()) {
                self.panel.presentation.ui.insert(id.clone(), ui.clone());
            }
            let mut params = vec![];
            for p in d["params"].as_array().into_iter().flatten() {
                let Some(key) = p["k"].as_str() else {
                    continue;
                };
                let kind = p["type"].as_str().unwrap_or("number");
                params.push(pm_panel_inspector::ParamDefinition {
                    key: key.into(),
                    kind: kind.into(),
                    default: model(p.get("def").unwrap_or(&Value::Null))?,
                    min: p["min"].as_f64(),
                    max: p["max"].as_f64(),
                    reference: matches!(kind, "layer" | "texture"),
                });
                if let Some(label) = p["label"].as_str() {
                    self.panel.presentation.parameters.insert(
                        (id.clone(), key.into()),
                        pm_panel_inspector::v4_effects::ParameterPresentation {
                            label: label.into(),
                            control: match kind {
                                "number" => "number",
                                "toggle" => "toggle",
                                "color" => "color",
                                "text" => "text",
                                "select" => "choice",
                                _ => "opaque",
                            }
                            .into(),
                            step: p["step"].as_f64(),
                            unit: p["unit"].as_str().map(str::to_owned),
                            precision: p["precision"].as_u64().map(|n| n as usize),
                            options: p["options"]
                                .as_array()
                                .map(|a| a.iter().map(model).collect())
                                .transpose()?
                                .unwrap_or_default(),
                            advanced: p["advanced"].as_bool(),
                        },
                    );
                }
            }
            self.model
                .as_mut()
                .ok_or("No open project")?
                .register_effect(pm_panel_inspector::EffectDefinition {
                    effect_type: id.clone(),
                    version: d["version"].as_u64().unwrap_or(1) as u32,
                    label: d["label"].as_str().unwrap_or(&id).into(),
                    params,
                    source_processing: d["sourceProcessing"].as_bool().unwrap_or(false),
                    backdrop: d["backdrop"].as_bool().unwrap_or(false),
                });
        }
        self.model
            .as_mut()
            .ok_or("No open project")?
            .install_effect_catalog(catalog)
            .map_err(|e| e.to_string())?;
        self.native.properties.effect_params = self.panel.presentation.parameters.clone();
        self.last_effects_hash = Some(next_hash);
        // Only now: a failed conversion must fail every sync, not just the first.
        self.last_registries = Some(registries);
        Ok(())
    }
    pub(crate) fn projection(&mut self) -> Result<Value, String> {
        self.sync()?;
        self.ensure_model()?;
        let model = self.model.as_mut().ok_or("No open project")?;
        model.begin_readout();
        let projection = self
            .panel
            .project(model, self.native.facts["time"].as_f64().unwrap_or(0.));
        self.effects_read_time = model.reads_time();
        projection.map(|v| wire(&v)).map_err(|e| e.to_string())
    }
    pub(crate) fn reads_time(&self) -> bool {
        match self.panel_id.as_str() {
            "inspector" => self.properties_reads_time || self.effects_read_time,
            "layer-effects" | "color" => self.effects_read_time,
            "viewer" => self.native.facts["timelineShown"] != true,
            "timeline" => true,
            _ => false,
        }
    }
    pub(crate) fn has_pending_publication_work(&self) -> bool {
        !self.pending.is_empty()
            || !self.states.is_empty()
            || self.timeline_waiter.is_some()
            || !self.native.platform.is_empty()
            || !self.native.typed_platform.is_empty()
    }
    pub fn registry(&self) -> Value {
        let state = self.kernel.state();
        // Registration order, the winning provider's presentation in its first slot.
        let mut order = Vec::new();
        let mut items = BTreeMap::new();
        let mut groups: Vec<String> = Vec::new();
        for (registry, kind) in [("effects", "effect"), ("transitions", "transition")] {
            for entry in state.registries.get(registry).into_iter().flatten()
                .filter(|entry| entry.visible_to(&self.identity.project))
            {
                let text = |key: &str| entry.definition.get(key).and_then(pm_model::Value::as_str);
                let group = if kind == "transition" {
                    "Transitions"
                } else {
                    text("group").unwrap_or("")
                }
                .to_owned();
                if !groups.contains(&group) {
                    groups.push(group.clone());
                }
                // Registry namespaces may contain the same id.
                let key = format!("{kind}:{}", entry.id);
                if !items.contains_key(&key) {
                    order.push(key.clone());
                }
                items.insert(key, json!({"id":if kind == "transition" { format!("transition:{}", entry.id) } else { entry.id.clone() },"label":text("label").unwrap_or(&entry.id), "group":group, "kind":kind,"installed":true}));
            }
        }
        let items = order
            .iter()
            .filter_map(|id| items.remove(id))
            .collect::<Vec<_>>();
        json!({"items":items,"groups":groups})
    }
    pub(crate) fn transition_commands(
        &mut self,
        definition: &str,
        target: &str,
        time: f64,
        pair: bool,
    ) -> Result<Vec<pm_kernel::Command>, String> {
        let state = self.kernel.state();
        let entry = state
            .registries
            .get("transitions")
            .into_iter()
            .flatten()
            .rev()
            .find(|entry| entry.id == definition)
            .ok_or("Transition not found")?;
        let def = wire(&entry.definition);
        let params = def["params"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                Ok(pm_kernel::commands::effects::ParamDefinition {
                    key: p["k"].as_str().ok_or("Transition parameter key")?.into(),
                    kind: p["type"].as_str().unwrap_or("number").into(),
                    default: model(&p["def"])?,
                    min: p["min"].as_f64(),
                    max: p["max"].as_f64(),
                    reference: false,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let publication = self.published().ok_or("No open project")?;
        let root = publication.snapshot.root().ok_or("No document")?;
        let clip = self
            .ensure_model()?
            .layer(target)
            .map_err(|e| e.to_string())?;
        let start = clip
            .get("from")
            .and_then(pm_model::Value::as_f64)
            .unwrap_or(0.);
        let end = start
            + clip
                .get("dur")
                .and_then(pm_model::Value::as_f64)
                .unwrap_or(0.);
        let edge = if (time - start).abs() <= (time - end).abs() {
            pm_kernel::commands::effects::Edge::In
        } else {
            pm_kernel::commands::effects::Edge::Out
        };
        let mut view = pm_panel_timeline::TimelineModel::default();
        view.restore_ui(&publication.ui_state);
        let pair = pair && view.mode == pm_panel_timeline::TimelineMode::Tracks;
        return pm_kernel::commands::transition_edges::plan(
            root,
            target,
            edge,
            Some(pm_kernel::commands::effects::TransitionSpec {
                definition: pm_kernel::commands::effects::TransitionDefinition {
                    transition_type: definition.into(),
                    params,
                },
                duration: Some(0.5),
                params: Default::default(),
            }),
            pair,
        );
    }
    pub fn target(&mut self) -> Result<Value, String> {
        self.sync()?;
        let published = self.published().ok_or("No open project")?;
        let Some(id) = published.selection.primary() else {
            return Ok(Value::Null);
        };
        let Some(root) = published.snapshot.root() else {
            return Ok(Value::Null);
        };
        let Some(loc) = pm_kernel::model::find_layer(root, id) else {
            return Ok(Value::Null);
        };
        let Some(layer) = pm_kernel::model::layer_at(root, &loc) else {
            return Ok(Value::Null);
        };
        use pm_model::{Node, NodeKind};
        fn text(node: Option<&Node>) -> Option<&str> {
            pm_eval::node::string(node).and_then(pm_model::JsString::as_str)
        }
        if text(layer.get("type")) == Some("audio") {
            return Ok(Value::Null);
        }
        // Check lock status (layer or ancestor group) without instantiating Inspector.
        if matches!(layer.get("lock").map(Node::kind), Some(NodeKind::Bool(true))) {
            return Ok(Value::Null);
        }
        let mut group_id = text(layer.get("group"));
        let mut hops = 0;
        while let Some(gid) = group_id {
            hops += 1;
            if hops > 64 {
                break;
            }
            let Some(gloc) = pm_kernel::model::find_layer(root, gid) else {
                break;
            };
            let Some(group) = pm_kernel::model::layer_at(root, &gloc) else {
                break;
            };
            if matches!(group.get("lock").map(Node::kind), Some(NodeKind::Bool(true))) {
                return Ok(Value::Null);
            }
            group_id = text(group.get("group"));
        }
        let fx = match layer.get("fx").map(Node::kind) {
            Some(NodeKind::Array(effects)) => effects
                .iter()
                .filter_map(|effect| text(effect.get("type")))
                .collect::<Vec<_>>(),
            _ => vec![],
        };
        Ok(json!({"id":id,"effects":fx}))
    }
    pub(crate) fn validate_binding_owner(&self, handle: &str) -> Result<(), String> {
        let (document, selection) = self
            .binding_owners
            .get(handle)
            .ok_or("Unregistered binding")?;
        let inspector = self.model.as_ref().ok_or("No open project")?;
        if *document != inspector.document_id() || selection.as_ref() != inspector.selected_layers()
        {
            return Err("Binding selection changed".into());
        }
        Ok(())
    }
    pub(crate) fn parameter_write(
        &mut self,
        handle: &str,
        value: &Value,
        time: f64,
    ) -> Result<Request, String> {
        self.validate_binding_owner(handle)?;
        let channels = self
            .bindings
            .get(handle)
            .ok_or("Disposed effect binding")?
            .clone();
        let projection = self.projection()?;
        let rows = effect_binding_rows(&projection, handle, &channels)
            .ok_or("Effect binding no longer editable")?;
        // One row takes the value; a group (a wheel's red, green and blue,
        // a curve's points) takes one value per row, in one batch.
        let values = if let Some((_, index, field)) = stop_binding(handle) {
            vec![model(&write_stop(&rows[0]["value"], index, field, value)?)?]
        } else if rows.len() == 1 {
            vec![model(value)?]
        } else {
            let values = value.as_array().ok_or("A grouped binding takes a list")?;
            if values.len() != rows.len() {
                return Err("A grouped binding takes one value per row".into());
            }
            values.iter().map(model).collect::<Result<Vec<_>, _>>()?
        };
        let bindings = rows
            .iter()
            .map(|row| {
                let address = model(&row["id"])?;
                pm_panel_inspector::PropertyId::from_value(
                    &pm_model::json::parse(address.as_str().ok_or("Effect property id")?)
                        .map_err(|e| e.to_string())?,
                )
                .map(pm_panel_inspector::Binding::Property)
                .map_err(|e| e.to_string())
            })
            .collect::<Result<Vec<_>, String>>()?;
        self.model
            .as_mut()
            .ok_or("No open project")?
            .set_many(self.caller, &bindings, &values, time)
            .map_err(|e| e.to_string())
    }
    pub fn local_fields(&mut self) {
        self.bindings.insert("effects.search".into(), vec![]);
        self.bindings.insert("effects.scope".into(), vec![]);
    }
    fn reply(
        &self,
        request: HostRequest,
        tx: SyncSender<HostAck>,
        result: Result<Value, String>,
    ) -> Result<(), String> {
        let revision = self
            .published()
            .map(|p| p.revision())
            .unwrap_or(request.expected_revision);
        let state_revision = request
            .expected_state_revision
            .map(|_| self.kernel.state().revision);
        let (value, error) = match result {
            Ok(v) => (Some(v), None),
            Err(e) => (None, Some(e)),
        };
        // Traced runs: when a panel's request is answered (its queue waits on it).
        if crate::tracing() {
            crate::trace(
                json!({"panel": self.panel_id, "replied": operation_name(&request.operation), "id": request.request_id, "accepted": error.is_none()}),
            );
        }
        tx.try_send(HostAck {
            version: HOST_API_VERSION,
            realm: request.realm,
            generation: request.generation,
            project: request.project,
            request_id: request.request_id,
            revision,
            state_revision,
            accepted: error.is_none(),
            value,
            error,
        })
        .map_err(|e| e.to_string())
    }
    pub fn tick(&mut self) -> Result<(), String> {
        if let Some(result) = self.poll_timeline()
            && let Some((request, reply)) = self.timeline_waiter.take()
        {
            self.reply(request, reply, result)?;
        }
        let mut index = 0;
        while index < self.pending.len() {
            let Some(result) = self.pending[index].pending.try_take() else {
                index += 1;
                continue;
            };
            let item = self.pending.remove(index);
            self.sync()?;
            let result = result.map_err(|e| format!("{e:?}")).and_then(|ack| {
                if let Reply::Throw(error) = &ack.reply {
                    return Err(format!("{error:?}"));
                }
                if matches!(&ack.reply, Reply::Memory { .. })
                    && let Some(pm_kernel::Notice::NotDurable { message }) = &ack.notice
                {
                    return Err(format!("Notes remain applied but could not be saved: {message}. Read the latest notes before retrying."));
                }
                if matches!(&item.request.operation, HostOperation::Command { command, .. } if command == "panel.project")
                    && matches!(ack.reply, Reply::Applied { .. })
                    && let Some(message) = item.delete_message
                    && let Some(p) = self.published()
                    && p.revision() == ack.revision
                {
                    self.native
                        .typed_platform
                        .push(crate::PlatformAction::Project(pm_panel_media::HostRequest {
                            owner: pm_panel_media::Stamp {
                                project: p.project.clone(),
                                document: p.snapshot.doc_id,
                                revision: ack.revision,
                            },
                            effect: pm_panel_media::Effect::Deleted { message },
                        }));
                }
                if let Some(plan) = item.plan {
                    self.panel
                        .acknowledge(self.model.as_mut().ok_or("No open project")?, plan, &ack)
                        .map_err(|e| e.to_string())?;
                }
                match &item.request.operation {
                    HostOperation::Command { command, .. } => self.command_reply(command),
                    HostOperation::Gesture { action, .. } if action == "begin" => match &ack.reply {
                        Reply::Gesture(id) => Ok(json!({ "gesture": id })),
                        _ => Err("gesture acknowledgement".into()),
                    },
                    HostOperation::Gesture { .. } => Ok(json!({ "revision": ack.revision })),
                    _ => self.projection(),
                }
            });
            self.reply(item.request, item.reply, result)?;
        }
        let mut index = 0;
        while index < self.states.len() {
            let Some(result) = self.states[index].pending.try_take() else {
                index += 1;
                continue;
            };
            let item = self.states.remove(index);
            let result =
                result
                    .map_err(|e| format!("{e:?}"))
                    .and_then(|_| match &item.request.operation {
                        HostOperation::Command { command, .. }
                            if command == "tool.setDefaults" =>
                        {
                            Ok(self.tool_snapshot(self.published().as_ref()))
                        }
                        HostOperation::Command { command, .. } => self.command_reply(command),
                        _ => Ok(Value::Null),
                    });
            self.reply(item.request, item.reply, result)?;
        }
        Ok(())
    }
}
/// A request's kind for the traces: a command by its name.
fn operation_name(operation: &HostOperation) -> String {
    match operation {
        HostOperation::Command { command, .. } => command.clone(),
        other => serde_json::to_value(other)
            .ok()
            .and_then(|v| v["type"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "?".into()),
    }
}
/// A mark of what the timeline's own chrome shows of its saved view: the
/// mode, the graph, snapping, hidden shy layers and which rows are open. A
/// menu, key or palette command changes these from outside the panel and
/// moves no document revision; the panel reads its rows again when this does.
fn timeline_view(p: &Published) -> String {
    use std::hash::{Hash, Hasher};
    let view = &p.ui_state.timeline;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let shown = [
        "mode",
        "graph",
        "graphCombined",
        "graphMode",
        "trackSnap",
        "hideShy",
    ]
    .iter()
    .map(|key| view.get(key))
    .chain([view.get("nativeModel").and_then(|n| n.get("disclosure"))]);
    for part in shown {
        part.map(pm_model::json::to_canonical_string)
            .hash(&mut hasher);
    }
    format!("{:x}", hasher.finish())
}
pub(crate) struct Data(pub Arc<Mutex<Backend>>);
impl KernelData for Data {
    fn query(
        &mut self,
        identity: &Identity,
        query: &Query,
        channels: Option<&[String]>,
        _: Option<f64>,
    ) -> Result<QuerySnapshot, String> {
        let mut b = self.0.shared();
        if b.retired || identity != &b.identity {
            return Err("retired/foreign data service".into());
        }
        b.sync()?;
        let p = b.published();
        let revision = p.as_ref().map_or(0, |p| p.revision());
        let value = if channels == Some(&["tool".into()][..]) {
            b.tool_snapshot(p.as_ref())
        } else if channels == Some(&["comments".into()][..])
            && crate::builtin_panel(&b.panel_id).is_some()
        {
            Backend::comments_snapshot(p.as_ref())
        } else if let Some(value) = b.extra_query(query, channels)? {
            value
        } else {
            match query {
                Query::Evaluated if channels == Some(&["panel:layer-effects".into()][..]) => {
                    b.projection()?
                }
                Query::Project => {
                    let p = p.as_ref().ok_or("No open project")?;
                    // The timeline's workspace facts too: a chrome change
                    // alone moves no document revision.
                    let timeline_chrome = p
                        .workspace
                        .get("chrome")
                        .and_then(|c| c.get("timeline"))
                        .map(wire);
                    let tool = b.native.facts["tool"]["tool"]
                        .as_str()
                        .unwrap_or("toolSelect");
                    // Built-in panels read their own structured endpoints and never
                    // consume the full extension layer/media/composition JSON dumps.
                    // Omitting those multi-megabyte arrays for built-ins saves
                    // hundreds of MB of transient allocations and V8 heap per panel.
                    if crate::builtin_panel(&b.panel_id).is_some() {
                        json!({
                            "project": p.project,
                            "document": p.snapshot.doc_id.to_string(),
                            "revision": p.revision(),
                            "layerNumbers": crate::models::layer_numbers(p),
                            "timelineView": timeline_view(p),
                            "timelineChrome": timeline_chrome,
                            "tool": tool,
                            "time": b.time(),
                            "playing": b.playhead().1,
                        })
                    } else {
                        let composition = b.extension_composition_snapshot(p);
                        let compositions = b.extension_compositions_list(p);
                        let layers = b.extension_layers_snapshot(p);
                        let media = b.extension_media_snapshot(p);
                        json!({
                            "project": p.project,
                            "document": p.snapshot.doc_id.to_string(),
                            "revision": p.revision(),
                            "layerNumbers": crate::models::layer_numbers(p),
                            "timelineView": timeline_view(p),
                            "timelineChrome": timeline_chrome,
                            "composition": composition.clone(),
                            "activeComposition": composition,
                            "compositions": compositions,
                            "layers": layers,
                            "media": media,
                            "tool": tool,
                            "time": b.time(),
                            "playing": b.playhead().1,
                        })
                    }
                }
                Query::Selection => {
                    let p = p.as_ref().ok_or("No open project")?;
                    let ids = p.selection.layers();
                    let selected_layers = b.extension_selected_layers_snapshot(p);
                    let first = selected_layers.first().cloned().unwrap_or(Value::Null);
                    json!({
                        "primary": p.selection.primary(),
                        "count": ids.len(),
                        "layers": ids,
                        "layerIds": ids,
                        "keys": p.selection.keys(),
                        "channel": p.selection.channel(),
                        "first": first,
                        "selectedLayers": selected_layers,
                    })
                }
                _ => return Err("unknown built-in query channel".into()),
            }
        };
        b.service_revision = revision;
        Ok(QuerySnapshot { revision, value })
    }
    fn current_revision(&mut self, identity: &Identity) -> Result<u64, String> {
        let mut b = self.0.shared();
        if b.retired || identity != &b.identity {
            return Err("retired/foreign data service".into());
        }
        b.sync()?;
        let revision = b.published().as_ref().map_or(0, |p| p.revision());
        b.service_revision = revision;
        Ok(revision)
    }
    fn enqueue(&mut self, request: HostRequest, reply: SyncSender<HostAck>) -> Result<(), String> {
        let mut b = self.0.shared();
        let skipped_last = if matches!(
            &request.operation,
            HostOperation::Command { .. }
                | HostOperation::Edit { .. }
                | HostOperation::Gesture { .. }
                | HostOperation::SetSetting { .. }
        ) {
            b.last_publication.take()
        } else {
            None
        };
        if b.retired {
            return Err("built-in retired".into());
        }
        b.sync()?;
        if crate::tracing() {
            crate::trace(
                json!({"panel": b.panel_id, "request": operation_name(&request.operation), "id": request.request_id}),
            );
        }
        let revision = b.published().as_ref().map_or(0, |p| p.revision());
        let state_revision = b.kernel.state().revision;
        let unchanged_from_last = skipped_last
            .as_ref()
            .filter(|last| {
                (last.revision() != revision || last.state_revision() != state_revision)
                    && super::publication::Inputs::read(&b)
                        .is_some_and(|current| last.unchanged(&current, &b.panel_id, b.reads_time()))
            })
            .map(|last| (last.revision(), last.state_revision()));
        let effective_revision = if unchanged_from_last.map(|(r, _)| r) == Some(request.expected_revision) {
            revision
        } else {
            request.expected_revision
        };
        let needs_current = match &request.operation {
            HostOperation::Edit { .. } => true,
            // The Export sheet's commands edit no document (Cancel, above
            // all, must reach a running export whatever changed meanwhile).
            HostOperation::Command { command, .. } => {
                !(matches!(
                    command.as_str(),
                    "profile.get"
                        | "panel.agent.read"
                        | "panel.project"
                        | "tool.get"
                        | "tool.setDefaults"
                        | "selection.set"
                        | "media.waveform"
                        | "layer.values"
                ) || command.starts_with("export."))
            }
            _ => false,
        };
        if needs_current && effective_revision != revision {
            return b.reply(
                request,
                reply,
                Err("Kernel changed; retry from its latest publication".into()),
            );
        }
        b.promoted_from_revision = unchanged_from_last.map(|(r, _)| r);
        let mut plan = None;
        let mut kernel = None;
        let mut asynchronous = false;
        let result = (|| -> Result<Value, String> {
            match &request.operation {
                HostOperation::RegisterBinding { handle, channels } => {
                    let projection = b.projection()?;
                    let valid = effect_binding_rows(&projection, handle, channels).is_some()
                        || b.native.properties.valid(handle, channels);
                    if !valid {
                        return Err("unknown model binding".into());
                    }
                    let inspector = b.model.as_ref().ok_or("No open project")?;
                    if !b
                        .binding_selection
                        .as_ref()
                        .is_some_and(|(doc, selection)| {
                            *doc == inspector.document_id()
                                && selection.as_ref() == inspector.selected_layers()
                        })
                    {
                        b.binding_selection =
                            Some((inspector.document_id(), inspector.selected_layers().into()));
                    }
                    let owner = b
                        .binding_selection
                        .as_ref()
                        .ok_or("No binding selection")?
                        .clone();
                    b.binding_owners.insert(handle.clone(), owner);
                    b.bindings.insert(handle.clone(), channels.clone());
                }
                HostOperation::DisposeBinding { handle } => {
                    b.bindings.remove(handle);
                    b.binding_owners.remove(handle);
                }
                HostOperation::GetSetting { key } => {
                    let state = b.kernel.state();
                    return Ok(state
                        .settings
                        .get(&b.extension)
                        .and_then(|v| v.get(key))
                        .map(wire)
                        .unwrap_or(Value::Null));
                }
                HostOperation::SetSetting { key, value } => {
                    let state = b.kernel.state();
                    let promoted_state = unchanged_from_last
                        .map(|(_, s)| s)
                        .is_some_and(|s| request.expected_state_revision == Some(s));
                    if request.expected_state_revision != Some(state.revision) && !promoted_state {
                        return Err("Kernel settings changed".into());
                    }
                    let mut storage = state
                        .settings
                        .get(&b.extension)
                        .cloned()
                        .unwrap_or(pm_model::Value::Object(Default::default()));
                    storage
                        .as_object_mut()
                        .ok_or("extension storage is not an object")?
                        .insert(key.clone(), model(value)?);
                    let pending = b.kernel.state_transaction(state::StateTransaction {
                        expected_revision: Some(state.revision),
                        ops: vec![state::StateOp::Setting {
                            key: b.extension.clone(),
                            value: Some(storage),
                        }],
                    });
                    b.states.push(StateInflight {
                        request: request.clone(),
                        reply: reply.clone(),
                        pending,
                    });
                    asynchronous = true;
                }
                HostOperation::Gesture { action, label, gesture, commands } => {
                    let caller = b.caller;
                    let call: pm_kernel::Call = match action.as_str() {
                        "begin" => pm_kernel::GestureCall::Begin {
                            label: label.clone().unwrap_or_else(|| "Edit".into()),
                        }
                        .into(),
                        "step" => pm_kernel::GestureCall::Step {
                            gesture: gesture.ok_or("A step names its gesture")?,
                            body: pm_kernel::WriteBody::Commands(
                                b.plan_typed(commands.as_deref().unwrap_or_default())?,
                            ),
                            replace: true,
                        }
                        .into(),
                        "commit" => pm_kernel::GestureCall::Commit {
                            gesture: gesture.ok_or("A commit names its gesture")?,
                        }
                        .into(),
                        "cancel" => pm_kernel::GestureCall::Cancel {
                            gesture: gesture.ok_or("A cancel names its gesture")?,
                        }
                        .into(),
                        other => return Err(format!("Unknown gesture action {other}: begin, step, commit or cancel")),
                    };
                    kernel = Some(pm_kernel::Request::new(caller, call));
                }
                HostOperation::Edit { label, commands } => {
                    let mut all = vec![];
                    for command in commands {
                        // pm.edit's typed commands: everything an agent's
                        // script can do, as one undoable transaction.
                        if command.command == "commands" {
                            let typed = command.args["commands"]
                                .as_array()
                                .ok_or("commands is a list of pm.edit commands")?;
                            all.extend(b.plan_typed(typed)?);
                            continue;
                        }
                        if command.command == "preset.apply" {
                            let saved = b
                                .presets
                                .iter()
                                .find(|p| p["id"] == command.args["preset"])
                                .cloned()
                                .ok_or("Preset not found")?;
                            let saved = model(&saved)?;
                            let caller = b.caller;
                            let time = b.time();
                            let m = b.ensure_model()?;
                            let targets = m.selected_layers().to_vec();
                            let next = m
                                .apply_preset(caller, &saved, &targets, time)
                                .map_err(|e| e.to_string())?;
                            if let pm_kernel::Call::Transact {
                                body: pm_kernel::WriteBody::Commands(commands),
                                ..
                            } = next.call
                            {
                                all.extend(commands);
                            }
                            continue;
                        }
                        if command.command != "effect.add" && command.command != "transition.add" {
                            return Err("Unregistered built-in edit".into());
                        }
                        let target = command.args["target"].as_str().ok_or("effect target")?;
                        if b.ensure_model()?.primary() != Some(target) {
                            return Err("Effect target selection changed".into());
                        }
                        let definition = command.args["definition"]
                            .as_str()
                            .ok_or("effect definition")?;
                        let caller = b.caller;
                        let time = b.time();
                        if command.command == "transition.add" {
                            all.extend(b.transition_commands(definition, target, time, false)?);
                            continue;
                        }
                        let model = b.ensure_model()?;
                        let targets = model.selected_layers().to_vec();
                        for layer in targets {
                            if !model.editable(&layer)
                                || model.layer(&layer).ok().is_none_or(|node| {
                                    node.get("type").and_then(pm_model::Value::as_str) == Some("audio")
                                })
                            {
                                continue;
                            }
                            let request = model
                                .add_effect_at(caller, &layer, definition, time)
                                .map_err(|e| e.to_string())?;
                            if let pm_kernel::Call::Transact {
                                body: pm_kernel::WriteBody::Commands(commands),
                                ..
                            } = request.call
                            {
                                all.extend(commands);
                            }
                        }
                    }
                    kernel = Some(pm_kernel::Request::new(
                        b.caller,
                        pm_kernel::Call::Transact {
                            label: Some(label.clone()),
                            body: pm_kernel::WriteBody::Commands(all),
                            expected_revision: Some(effective_revision),
                        },
                    ));
                }
                HostOperation::Command { command, args } if command == "panel.effect-controls" => {
                    let caller = b.caller;
                    let time = b.time();
                    b.ensure_model()?;
                    let promoted_args;
                    let plan_args = if unchanged_from_last
                        .map(|(r, _)| r)
                        .is_some_and(|r| args.get("revision").and_then(Value::as_u64) == Some(r))
                    {
                        let mut updated = args.clone();
                        if let Some(obj) = updated.as_object_mut() {
                            obj.insert("revision".into(), json!(revision));
                        }
                        promoted_args = updated;
                        &promoted_args
                    } else {
                        args
                    };
                    let Backend {
                        panel, model: m, ..
                    } = &mut *b;
                    let mut next = panel
                        .plan(
                            m.as_mut().ok_or("No open project")?,
                            caller,
                            &model(plan_args)?,
                            time,
                        )
                        .map_err(|e| e.to_string())?;
                    kernel = next.request.take();
                    plan = Some(next);
                    // A plan the kernel need not run (a disclosure, a
                    // selection, the rows' window) is answered at once with
                    // the projection it changed: the panel adopts only that.
                    if kernel.is_none() {
                        return b.projection();
                    }
                }
                // An asset's waveform as peaks, for a panel that draws its
                // own clips: `{ peaks }`, or `{ pending: true }` while read.
                HostOperation::Command { command, args } if command == "media.waveform" => {
                    let reader = crate::WAVEFORM_READER.get().ok_or("Waveforms are unavailable in this host")?;
                    let asset = args["asset"].as_str().ok_or("media.waveform takes { asset, from, to, count }")?;
                    let published = b.published().ok_or("No open project")?;
                    let from = args["from"].as_f64().unwrap_or(0.);
                    let to = args["to"].as_f64().ok_or("media.waveform needs `to` (media seconds)")?;
                    let count = args["count"].as_u64().unwrap_or(100) as usize;
                    return Ok(match reader(published.snapshot.root(), asset, from, to, count)? {
                        Some(peaks) => json!({ "peaks": peaks }),
                        None => json!({ "pending": true }),
                    });
                }
                // What layers' properties are now, for a panel with controls of
                // its own: every property a script can set, 3D ones included.
                HostOperation::Command { command, args } if command == "layer.values" => {
                    let published = b.published().ok_or("No open project")?;
                    let time = args["time"].as_f64().unwrap_or_else(|| b.time());
                    return layer_values(&published.snapshot, &args, time);
                }
                // Selecting clips by id, as clicking them does.
                HostOperation::Command { command, args } if command == "selection.set" => {
                    let ids: Vec<String> = args["ids"]
                        .as_array()
                        .ok_or("selection.set takes { ids: [...] }")?
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect();
                    let add = args["add"].as_bool().unwrap_or(false);
                    kernel = Some(pm_kernel::Request::new(
                        b.caller,
                        pm_kernel::SelectionCall::Layers { ids, add },
                    ));
                }
                HostOperation::Command { command, args } if command == "tool.get" => {
                    return Ok(b.tool_snapshot(b.published().as_ref()));
                }
                HostOperation::Command { command, args } if command == "tool.setDefaults" => {
                    let tool_kind = args["tool"]
                        .as_str()
                        .or_else(|| args["kind"].as_str())
                        .ok_or("Missing tool kind")?;
                    let patch = args.get("patch").unwrap_or(&Value::Null);
                    let state = b.kernel.state();
                    let mut next_ui = state
                        .ui
                        .get(&b.identity.project)
                        .cloned()
                        .or_else(|| b.published().map(|p| p.ui_state.clone()))
                        .unwrap_or_default();
                    pm_kernel::state::merge_tool_defaults(
                        &mut next_ui.tool,
                        tool_kind,
                        &model(patch)?,
                    )?;
                    let pending = b.kernel.state_transaction(state::StateTransaction {
                        expected_revision: Some(state.revision),
                        ops: vec![state::StateOp::Ui {
                            project: b.identity.project.clone(),
                            next: next_ui,
                        }],
                    });
                    b.states.push(StateInflight {
                        request: request.clone(),
                        reply: reply.clone(),
                        pending,
                    });
                    asynchronous = true;
                }
                HostOperation::Command { command, args } => {
                    match b.native_command(command, args)? {
                        super::models::NativeCommand::Value(value) => return Ok(value),
                        super::models::NativeCommand::Kernel(request) => kernel = Some(request),
                        super::models::NativeCommand::State(tx) => {
                            let pending = b.kernel.state_transaction(tx);
                            b.states.push(StateInflight {
                                request: request.clone(),
                                reply: reply.clone(),
                                pending,
                            });
                            asynchronous = true;
                        }
                        super::models::NativeCommand::Timeline(intent) => {
                            b.start_timeline(intent)?;
                            b.timeline_waiter = Some((request.clone(), reply.clone()));
                            asynchronous = true;
                        }
                    }
                }
                _ => return Err("unregistered built-in host operation".into()),
            }
            Ok(Value::Null)
        })();
        b.promoted_from_revision = None;
        if let Some(mut next) = kernel {
            if let Some(published) = b.published() {
                let view = b.native.timeline_view.shared().clone();
                if let Err(error) = super::models::pin_speed_request(view, &published, &mut next) {
                    return b.reply(request, reply, Err(error));
                }
            }
            next.txid = Some(request.request_id);
            if let Call::Transact {
                expected_revision, ..
            } = &mut next.call
            {
                // The revision the plan was checked against: the latest one
                // when the panel skipped publications that showed it nothing
                // new, so its own older revision is still current for it.
                *expected_revision = Some(effective_revision);
            }
            let pending = b.kernel.call(&b.identity.project, next);
            let delete_message = if matches!(&request.operation, HostOperation::Command { command, .. } if command == "panel.project") {
                b.native.project_reply.as_mut().and_then(|v| v.as_object_mut()).and_then(|v| v.remove("delete_message")).and_then(|v| v.as_str().map(str::to_owned))
            } else { None };
            b.pending.push(Inflight {
                delete_message,
                request,
                reply,
                pending,
                plan,
            });
            return Ok(());
        }
        if asynchronous {
            return Ok(());
        }
        b.reply(request, reply, result)
    }
    fn retire(&mut self, identity: &Identity) -> Result<(), String> {
        let mut b = self.0.shared();
        if &b.identity != identity {
            return Err("foreign retirement".into());
        }
        if !b.retired {
            drop(
                b.kernel
                    .call(&identity.project, Request::new(b.caller, Call::RealmFailed)),
            );
            b.bindings.clear();
            b.binding_owners.clear();
            b.binding_selection = None;
            b.retired = true;
        }
        Ok(())
    }
}

pub(crate) fn kind_label(kind: &str) -> &'static str {
    match kind {
        "shape" => "Shape",
        "solid" => "Solid",
        "text" => "Text",
        "audio" => "Audio",
        "video" => "Video",
        "image" => "Image",
        "group" => "Group",
        "null" => "Null",
        "precomp" => "Composition",
        "camera" => "Camera",
        _ => "Layer",
    }
}

/// One contributed layer type parameter in main's schema: options make it a
/// choice; else `type` color, toggle or select, else a number with `min`,
/// `max` and `step`.
fn layer_param(param: &Value) -> Option<pm_panel_inspector::LayerParam> {
    use pm_panel_inspector::FieldType;
    let key = param["k"].as_str()?.to_owned();
    let options = param["options"].as_array().filter(|o| !o.is_empty());
    let kind = match param["type"].as_str() {
        _ if options.is_some() => FieldType::Choice,
        Some("color") => FieldType::Color,
        Some("toggle") => FieldType::Boolean,
        Some("select") => FieldType::Choice,
        Some("number") | None => {
            let (min, max) = (param["min"].as_f64(), param["max"].as_f64());
            FieldType::Number(pm_panel_inspector::input::NumericSpec {
                step: param["step"].as_f64().unwrap_or(match (min, max) {
                    (Some(a), Some(b)) if a != b => (b - a) / 200.0,
                    _ => 0.01,
                }),
                min,
                max,
                ..Default::default()
            })
        }
        Some(_) => return None,
    };
    Some(pm_panel_inspector::LayerParam {
        label: param["label"].as_str().unwrap_or(&key).to_owned(),
        key,
        kind,
        options: options
            .into_iter()
            .flatten()
            .filter_map(|o| model(o).ok())
            .collect(),
        default: param.get("def").and_then(|d| model(d).ok()),
        default_from: matches!(param["type"].as_str(), None | Some("number"))
            .then(|| {
                let from = &param["defaultFrom"];
                let factor = from["factor"].as_f64().filter(|f| f.is_finite())?;
                match from["dimension"].as_str()? {
                    "width" => Some((true, factor)),
                    "height" => Some((false, factor)),
                    _ => None,
                }
            })
            .flatten(),
    })
}

/// Settings › Media's and › Storage's facts (rows, storage use, folders) change
/// the Settings publication: they have no revision of their own, so their
/// content is the stamp.
fn media_stamp(facts: &Value) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    facts["mediaSettings"].to_string().hash(&mut hash);
    // Settings › Storage: a new measurement or a removal redraws its rows.
    facts["storageSettings"].to_string().hash(&mut hash);
    // Settings › Workspaces and Approved Computers: another one is chosen, the
    // cloud answers, someone joins.
    facts["workspaces"].to_string().hash(&mut hash);
    // Settings › General › Timeline › Hover to Scrub follows View ▸ Skimming.
    facts["skimming"].as_bool().hash(&mut hash);
    // Settings › General › Interface › Reduce Interface Motion.
    facts["reduceInterfaceMotion"].as_bool().hash(&mut hash);
    // Settings › General › Interface › Split Side Panels Evenly.
    facts["evenSidePanels"].as_bool().hash(&mut hash);
    // Settings › Shortcuts: its page is rebuilt with a new stamp.
    facts["shortcuts"]["stamp"].as_u64().hash(&mut hash);
    // Settings › Project's header: the poster, the path, the open projects.
    facts["settingsHeader"].to_string().hash(&mut hash);
    // Settings › Extensions: the History an extension's page asked for.
    facts["extensionHistory"].to_string().hash(&mut hash);
    hash.finish()
}

#[cfg(test)]
mod tests {
    use crate::{Builtins, tests::finish};
    use pm_kernel::{Caller, KernelActor, KernelConfig, OpenSource, Request, SelectionCall};
    use serde_json::Value;

    #[test]
    fn properties_show_text_after_many_selection_changes() {
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let project = pm_model::json::parse(
            r##"{
                "id":"synthetic","name":"Text test","compId":"c",
                "w":1920,"h":1080,"fps":30,"dur":60,"bg":"#000000","assets":{},"comps":{},
                "layers":[{
                    "id":"title","type":"text","name":"Headline","from":0,"dur":60,"on":true,
                    "p":{"opacity":{"v":100,"kf":[]},"position.x":{"v":320,"kf":[]},"position.y":{"v":180,"kf":[]}},
                    "d":{"text":"Headline","font":"Helvetica","weight":400,"align":"left",
                         "size":72,"tracking":0,"leading":1.2,"color":"#FFFFFF"},
                    "fx":[]
                }]
            }"##,
        )
        .unwrap();
        kernel
            .open("synthetic", OpenSource::Untitled(project))
            .wait()
            .unwrap()
            .unwrap();

        let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
        finish(panels.mount("inspector").unwrap());
        // Character starts closed.
        finish(
            panels
                .realms
                .lock()
                .unwrap()
                .get("inspector")
                .unwrap()
                .eval("__pmBuiltin.command('panel.inspector',{\"type\":\"collapse\",\"section\":\"content\",\"collapsed\":false})")
                .unwrap(),
        );
        let publish = |selection, visible: &str| {
            kernel
                .call("synthetic", Request::new(Caller::native(), selection))
                .wait()
                .unwrap()
                .unwrap();
            for (_, ticket) in panels.publish() {
                finish(ticket.unwrap());
            }
            let errors = panels.take_errors();
            assert!(errors.is_empty(), "{errors:?}");
            let publications = panels.take_publications();
            let surface = &publications
                .last()
                .expect("updated Properties panel")
                .surface;
            assert!(
                surface
                    .nodes()
                    .values()
                    .any(|node| node.props.get("id").and_then(Value::as_str) == Some(visible)),
                "Properties did not show {visible}"
            );
        };

        // Each selection admits a new set of binding handles and releases the
        // previous set. This crosses the old 4,096-request lifetime cap.
        for _ in 0..100 {
            publish(
                SelectionCall::Layers {
                    ids: vec!["title".into()],
                    add: false,
                },
                "value:content.text",
            );
            publish(SelectionCall::Clear, "section:composition");
        }
        panels.close();
        actor.shutdown();
    }

    /// A panel that skipped a publication because it showed nothing new still
    /// edits from the revision it last saw: the edit lands on the latest one.
    #[test]
    fn an_edit_after_a_skipped_publication_lands() {
        use pm_kernel::Call;
        use pm_surface::host_api::{EditCommand, HostOperation, HostRequest};
        use pm_surface::host_data::KernelData;
        use std::sync::mpsc;

        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let layer = |id: &str| {
            format!(
                r##"{{"id":"{id}","type":"solid","name":"{id}","from":0,"dur":6,"on":true,"lock":false,"p":{{"opacity":{{"v":100,"kf":[]}}}},"d":{{"w":10,"h":10,"color":"#112233"}},"fx":[]}}"##
            )
        };
        let project = pm_model::json::parse(&format!(
            r##"{{"id":"synthetic","name":"Skip test","compId":"c","w":640,"h":360,"fps":30,"dur":6,"bg":"#000000","assets":{{}},"comps":{{}},"layers":[{},{}]}}"##,
            layer("a"),
            layer("b")
        ))
        .unwrap();
        kernel.open("synthetic", OpenSource::Untitled(project)).wait().unwrap().unwrap();
        kernel
            .call(
                "synthetic",
                Request::new(
                    Caller::native(),
                    SelectionCall::Layers { ids: vec!["a".into()], add: false },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let identity = pm_surface::host_api::Identity {
            realm: "test-skip".into(),
            generation: 1,
            project: "synthetic".into(),
        };
        let mut data = super::Data(std::sync::Arc::new(std::sync::Mutex::new(
            super::Backend::new(kernel.clone(), identity.clone(), "layer-effects", false).unwrap(),
        )));
        // The Layer Effects panel's last publication, at the revision it saw.
        let seen = {
            let mut b = data.0.lock().unwrap();
            b.sync().unwrap();
            b.last_publication = crate::publication::Inputs::read(&b);
            b.published().unwrap().revision()
        };
        // Renaming a layer the panel doesn't show skips its publication.
        let ack = kernel
            .call(
                "synthetic",
                Request::new(
                    Caller::native(),
                    Call::Transact {
                        label: Some("Rename".into()),
                        expected_revision: Some(seen),
                        body: vec![pm_kernel::Command::SetLayerName {
                            layer_id: "b".into(),
                            name: "renamed".into(),
                        }]
                        .into(),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert!(
            matches!(ack.reply, pm_kernel::Reply::Applied { changed: true, .. }),
            "{:?}",
            ack.reply
        );
        {
            let mut b = data.0.lock().unwrap();
            b.sync().unwrap();
            assert!(b.published().unwrap().revision() > seen);
            let now = crate::publication::Inputs::read(&b).unwrap();
            assert!(
                b.last_publication.as_ref().unwrap().unchanged(&now, "layer-effects", false),
                "the rename must be one the panel skips"
            );
        }
        let (tx, rx) = mpsc::sync_channel(1);
        data.enqueue(
            HostRequest {
                version: 1,
                realm: identity.realm.clone(),
                generation: identity.generation,
                project: identity.project.clone(),
                request_id: 1,
                expected_revision: seen,
                expected_state_revision: None,
                operation: HostOperation::Edit {
                    label: "Add Blur".into(),
                    commands: vec![EditCommand {
                        command: "effect.add".into(),
                        args: serde_json::json!({"target": "a", "definition": "blur"}),
                    }],
                },
            },
            tx,
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let ack = loop {
            data.0.lock().unwrap().tick().unwrap();
            if let Ok(ack) = rx.try_recv() {
                break ack;
            }
            assert!(std::time::Instant::now() < deadline, "the edit timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(ack.accepted, "{:?}", ack.error);
        let published = kernel.published("synthetic").unwrap();
        let root = crate::data::wire(&published.snapshot.root().unwrap().to_value());
        let fx = &root["comps"]["c"]["layers"].as_array().unwrap().iter().find(|l| l["id"] == "a").unwrap()["fx"];
        assert_eq!(fx.as_array().map(Vec::len), Some(1), "{fx}");
        actor.shutdown();
    }

    #[test]
    fn tool_query_and_set_defaults_work_and_inspector_tracks_tool_changes() {
        use pm_surface::host_api::{HostOperation, HostRequest, Query};
        use pm_surface::host_data::KernelData;
        use std::sync::mpsc;

        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let project = pm_model::json::parse(
            r##"{"id":"synthetic","name":"Tool test","compId":"c","w":1920,"h":1080,"fps":30,"dur":60,"bg":"#000000","assets":{},"comps":{},"layers":[]}"##,
        )
        .unwrap();
        kernel
            .open("synthetic", OpenSource::Untitled(project))
            .wait()
            .unwrap()
            .unwrap();

        let identity = pm_surface::host_api::Identity {
            realm: "test-tool".into(),
            generation: 1,
            project: "synthetic".into(),
        };
        let backend = super::Backend::new(kernel.clone(), identity.clone(), "inspector", false).unwrap();
        let initial_inputs = crate::publication::Inputs::read(&backend).unwrap();
        let mut data = super::Data(std::sync::Arc::new(std::sync::Mutex::new(
            super::Backend::new(kernel.clone(), identity.clone(), "inspector", false).unwrap(),
        )));
        let snap = data
            .query(&identity, &Query::Project, Some(&["tool".into()]), None)
            .unwrap();
        assert_eq!(snap.value["tool"], "select");
        let default_font = if cfg!(target_os = "linux") { "Inter" } else { "SF Pro Display" };
        assert_eq!(snap.value["defaults"]["text"]["font"], default_font);

        // The comments channel: every thread, as the sidebar lists it.
        let comments = |data: &mut super::Data| {
            data.query(&identity, &Query::Project, Some(&["comments".into()]), None).unwrap().value
        };
        assert_eq!(comments(&mut data), serde_json::json!({"threads": []}));
        let new = pm_kernel::NewComment {
            id: "one".into(),
            message_id: "m".into(),
            comp: None,
            time: 0.,
            area: [0., 0., 10., 10.],
            layer: None,
            anchor: None,
            place: None,
            text: "Too dark".into(),
            author: pm_kernel::CommentAuthor::person(),
            at: 0.,
            ink: vec![],
            files: vec![],
        };
        let reply = pm_kernel::CommentCommand::Reply {
            files: vec![],
            id: "one".into(),
            message_id: "r".into(),
            text: "Lifted it.".into(),
            author: pm_kernel::CommentAuthor::agent("Claude"),
            at: 1.,
        };
        kernel
            .call(
                "synthetic",
                pm_kernel::Request::new(
                    pm_kernel::Caller::native(),
                    pm_kernel::Call::Transact {
                        label: None,
                        body: pm_kernel::WriteBody::Commands(vec![
                            pm_kernel::CommentCommand::Add(Box::new(new)).into(),
                            reply.into(),
                        ]),
                        expected_revision: None,
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(
            comments(&mut data)["threads"],
            serde_json::json!([{"id": "one", "number": 1, "resolved": false, "time": 0.0,
                "text": "Too dark", "layer": "", "place": "", "composition": "", "replies": 1, "answered": true}])
        );
        let initial_inputs = crate::publication::Inputs::read(&backend).unwrap_or(initial_inputs);

        let (tx, rx) = mpsc::sync_channel(1);
        data.enqueue(
            HostRequest {
                version: 1,
                realm: identity.realm.clone(),
                generation: identity.generation,
                project: identity.project.clone(),
                request_id: 1,
                expected_revision: 0,
                expected_state_revision: None,
                operation: HostOperation::Command {
                    command: "tool.setDefaults".into(),
                    args: serde_json::json!({
                        "tool": "shape",
                        "patch": { "variant": "star", "sides": 8 }
                    }),
                },
            },
            tx,
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let ack = loop {
            data.0.lock().unwrap().tick().unwrap();
            if let Ok(ack) = rx.try_recv() {
                break ack;
            }
            assert!(std::time::Instant::now() < deadline, "tool.setDefaults timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(ack.accepted, "{:?}", ack.error);
        let updated = ack.value.unwrap();
        assert_eq!(updated["toolShape"], "star");
        assert_eq!(updated["defaults"]["shape"]["sides"], 8);

        let next_inputs = crate::publication::Inputs::read(&backend).unwrap();
        assert!(!initial_inputs.unchanged(&next_inputs, "inspector", false));
        actor.shutdown();
    }

    #[test]
    fn a_panel_reads_what_a_layers_properties_are_now() {
        use pm_kernel::Snapshot;
        use serde_json::json;
        use std::sync::Arc;
        let light = |v: f64| json!({ "v": v, "kf": [], "expr": null });
        let doc = json!({
            "id": "p1", "name": "Read", "w": 1920, "h": 1080, "fps": 30, "dur": 10, "assets": {},
            "layers": [{
                "id": "beam", "type": "solid", "name": "Beam", "from": 1, "dur": 8, "on": true,
                "p": {
                    "rotation": light(30.),
                    "opacity": { "v": 0, "expr": null, "kf": [
                        { "id": "a", "t": 0, "v": 0, "e": [0, 0, 1, 1] }, { "id": "b", "t": 2, "v": 100, "e": [0, 0, 1, 1] }
                    ] }
                },
                "d": { "color": light(0.), "w": 100, "h": 100 }, "fx": []
            }, { "id": "other", "type": "null", "name": "Other", "from": 0, "dur": 10, "on": true }]
        });
        let value = pm_model::json::parse(&doc.to_string()).unwrap();
        let snapshot = Snapshot {
            doc_id: 1,
            revision: 1,
            document: Arc::new(pm_model::Document::new(Some(value), 1)),
        };
        let read = super::layer_values(&snapshot, &json!({ "layers": ["beam"] }), 2.).unwrap();
        assert!(read["layers"].get("other").is_none(), "only what was asked for");
        let beam = &read["layers"]["beam"];
        assert_eq!(beam["rotation"]["value"].as_f64(), Some(30.), "{beam}");
        assert!(beam["rotation"].get("keyframes").is_none(), "{beam}");
        // One second into the layer: halfway up its fade, its keys in composition time.
        assert_eq!(beam["opacity"]["value"].as_f64(), Some(50.), "{beam}");
        assert_eq!(beam["opacity"]["keyframes"][1]["time"].as_f64(), Some(3.));
        let one = super::layer_values(&snapshot, &json!({ "layers": ["beam"], "paths": ["rotation"] }), 2.).unwrap();
        assert_eq!(one["layers"]["beam"].as_object().unwrap().len(), 1);
        assert!(super::layer_values(&snapshot, &json!({}), 0.).is_err());
        let many: Vec<String> = (0..65).map(|n| n.to_string()).collect();
        assert!(super::layer_values(&snapshot, &json!({ "layers": many }), 0.).is_err());
    }
}
