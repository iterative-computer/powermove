//! Session-local unified editor control plane and host hook delegation.
//!
//! Owns a live `pm_shell::control_plane::EditorControlPlane`, typed kernel
//! `ToolDefaults`, viewer viewport state, timeline UI/chrome state, and panel
//! replacement mappings so headless MCP sessions support all 12 editor control
//! surfaces and atomic rollback out of the box, while delegating to `Automation::services`
//! (`McpServices`) when a live GPUI host installs overrides.
use crate::{Automation, Error, McpSession, Result, model};
use pm_builtins::{BUILTIN_SLOTS, is_protected_surface};
use pm_design::{
    Scheme,
    theme_override::ThemeOverride,
    Accessibility,
};
use pm_kernel::{
    Origin,
    commands::{
        pro_edit::{Edge, ProEditCommand, TrackTarget},
        pro_links::ProLinkCommand,
    },
    state::{ToolDefaults, default_tool_state, merge_tool_defaults, tool_defaults_from_value},
};
use pm_model::{Node, NodeKind};
use pm_shell::{
    control_plane::{
        EditorControlPlane, FloatingPanelRect, StatusBarOverride, ToolbarOverride, UiSnapshot,
    },
    keymap,
    layout::PANELS,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Pseudo-tool routed directly to `SessionControlPlane` inside `run_script`.
pub const CONTROL: &str = "script.control";

/// Viewport overlay and framing state mirrored in MCP sessions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewportState {
    pub zoom: f64,
    pub pan: [f64; 2],
    pub fit: bool,
    pub rulers: bool,
    pub grid: bool,
    pub guides: bool,
    pub safe_areas: bool,
    pub channels: String,
    pub layer_controls: bool,
    pub popout: bool,
    pub current_time: f64,
}

impl Default for ViewportState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: [0.0, 0.0],
            fit: true,
            rulers: false,
            grid: false,
            guides: false,
            safe_areas: false,
            channels: "rgba".into(),
            layer_controls: true,
            popout: false,
            current_time: 0.0,
        }
    }
}

/// Timeline scroll, zoom, mode, snapping, and visible column state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineUiState {
    pub pps: f64,
    pub scroll_time: f64,
    pub scroll_y: f64,
    pub layer_column: f64,
    pub mode: String,
    pub snapping: bool,
    pub shy: bool,
    pub graph: bool,
    pub disclosed_layers: Vec<String>,
    pub columns: Vec<String>,
    pub current_time: f64,
    pub playing: bool,
}

impl Default for TimelineUiState {
    fn default() -> Self {
        Self {
            pps: 80.0,
            scroll_time: 0.0,
            scroll_y: 0.0,
            layer_column: 240.0,
            mode: "layers".into(),
            snapping: true,
            shy: false,
            graph: false,
            disclosed_layers: Vec::new(),
            columns: vec!["label".into(), "blendMode".into(), "parent".into()],
            current_time: 0.0,
            playing: false,
        }
    }
}

/// Timeline chrome spacing, geometry, and per-section visibility customization.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineChromeState {
    pub row_height: f64,
    pub clip_radius: f64,
    pub gutter_width: f64,
    pub ruler_height: f64,
    pub keyframe_size: f64,
    #[serde(default = "default_true_bool")]
    pub show_transport: bool,
    #[serde(default = "default_true_bool")]
    pub show_timecode: bool,
    #[serde(default = "default_true_bool")]
    pub show_zoom_slider: bool,
    #[serde(default = "default_true_bool")]
    pub show_footer: bool,
    #[serde(default = "default_true_bool")]
    pub show_graph_toggle: bool,
    #[serde(default = "default_true_bool")]
    pub show_mode_switch: bool,
    #[serde(default = "default_true_bool")]
    pub show_comp_tabs: bool,
    #[serde(default = "default_true_bool")]
    pub show_empty_prompt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<String>>,
    #[serde(default)]
    pub show_column_headers: bool,
    #[serde(default = "default_true_bool")]
    pub show_headers: bool,
    #[serde(default)]
    pub magnetic_style: bool,
    #[serde(default)]
    pub clip_colors: Option<BTreeMap<String, String>>,
    #[serde(default = "default_clip_color_mode")]
    pub clip_color_mode: String,
    #[serde(default)]
    pub timecode_size: Option<f64>,
}

fn default_clip_color_mode() -> String { "type".into() }

fn default_true_bool() -> bool {
    true
}

impl TimelineChromeState {
    pub fn from_override(tl: &pm_shell::control_plane::TimelineChromeOverride) -> Self {
        let mut s = Self::default();
        if let Some(n) = tl.row_height {
            s.row_height = n;
        }
        if let Some(n) = tl.clip_radius {
            s.clip_radius = n;
        }
        if let Some(n) = tl.gutter_width {
            s.gutter_width = n;
        }
        if let Some(n) = tl.ruler_height {
            s.ruler_height = n;
        }
        if let Some(n) = tl.keyframe_size {
            s.keyframe_size = n;
        }
        if let Some(b) = tl.show_transport {
            s.show_transport = b;
        }
        if let Some(b) = tl.show_timecode {
            s.show_timecode = b;
        }
        if let Some(b) = tl.show_zoom_slider {
            s.show_zoom_slider = b;
        }
        if let Some(b) = tl.show_footer {
            s.show_footer = b;
        }
        if let Some(b) = tl.show_graph_toggle {
            s.show_graph_toggle = b;
        }
        if let Some(b) = tl.show_mode_switch {
            s.show_mode_switch = b;
        }
        if let Some(b) = tl.show_comp_tabs {
            s.show_comp_tabs = b;
        }
        if let Some(b) = tl.show_empty_prompt {
            s.show_empty_prompt = b;
        }
        if tl.columns.is_some() {
            s.columns = tl.columns.clone();
        }
        if let Some(b) = tl.show_column_headers {
            s.show_column_headers = b;
        }
        if let Some(b) = tl.show_headers {
            s.show_headers = b;
            if !b {
                s.gutter_width = 0.0;
            }
        } else if s.gutter_width <= 0.5 {
            s.show_headers = false;
        }
        if let Some(b) = tl.magnetic_style {
            s.magnetic_style = b;
        }
        s.clip_colors = tl.clip_colors.clone();
        s.clip_color_mode = tl.clip_color_mode.clone().unwrap_or_else(default_clip_color_mode);
        s.timecode_size = tl.timecode_size;
        s
    }
}

impl Default for TimelineChromeState {
    fn default() -> Self {
        Self {
            row_height: 28.0,
            clip_radius: 4.0,
            gutter_width: 220.0,
            ruler_height: 24.0,
            keyframe_size: 8.0,
            show_transport: true,
            show_timecode: true,
            show_zoom_slider: true,
            show_footer: true,
            show_graph_toggle: true,
            show_mode_switch: true,
            show_comp_tabs: true,
            show_empty_prompt: true,
            columns: None,
            show_column_headers: false,
            show_headers: true,
            magnetic_style: false,
            clip_colors: None,
            clip_color_mode: default_clip_color_mode(),
            timecode_size: None,
        }
    }
}

/// Atomic UI snapshot captured at script entry / `pm.change` entry for rollback.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UiControlSnapshot {
    pub editor: UiSnapshot,
    pub tool_state: pm_model::Value,
    pub tool_defaults: ToolDefaults,
    pub viewport: ViewportState,
    pub timeline_ui: TimelineUiState,
    pub timeline_chrome: TimelineChromeState,
    pub panel_replacements: BTreeMap<String, String>,
    pub host_snapshot: Option<Value>,
}

/// Scoped sub-transaction checkpoint pushed by `pm.change`.
pub(crate) struct SubTransaction {
    pub mark: Option<(String, pm_kernel::ActorHistoryMark, u64)>,
    pub ui: UiControlSnapshot,
    pub state: BTreeMap<String, Value>,
    pub focus: Option<crate::session::script::FocusMark>,
}

/// Session-owned live UI control plane state.
pub(crate) struct SessionControlPlane {
    pub editor: EditorControlPlane,
    pub tool_state: pm_model::Value,
    pub tool_defaults: ToolDefaults,
    pub viewport: ViewportState,
    pub timeline_ui: TimelineUiState,
    pub timeline_chrome: TimelineChromeState,
    pub panel_replacements: BTreeMap<String, String>,
    pub sub_transactions: Vec<SubTransaction>,
    interface_undo: Vec<(UiControlSnapshot, UiControlSnapshot)>,
    interface_redo: Vec<(UiControlSnapshot, UiControlSnapshot)>,
}

impl Default for SessionControlPlane {
    fn default() -> Self {
        let tool_state = default_tool_state();
        let tool_defaults = tool_defaults_from_value(&tool_state);
        Self {
            editor: EditorControlPlane::default(),
            tool_state,
            tool_defaults,
            viewport: ViewportState::default(),
            timeline_ui: TimelineUiState::default(),
            timeline_chrome: TimelineChromeState::default(),
            panel_replacements: BTreeMap::new(),
            sub_transactions: Vec::new(),
            interface_undo: Vec::new(),
            interface_redo: Vec::new(),
        }
    }
}

impl SessionControlPlane {
    pub fn capture_snapshot(&self, host_snapshot: Option<Value>) -> UiControlSnapshot {
        UiControlSnapshot {
            editor: self.editor.capture_ui_snapshot(),
            tool_state: self.tool_state.clone(),
            tool_defaults: self.tool_defaults.clone(),
            viewport: self.viewport.clone(),
            timeline_ui: self.timeline_ui.clone(),
            timeline_chrome: self.timeline_chrome.clone(),
            panel_replacements: self.panel_replacements.clone(),
            host_snapshot,
        }
    }

    pub fn restore_snapshot(&mut self, snap: &UiControlSnapshot) -> Result<()> {
        self.editor
            .restore_ui_snapshot(&snap.editor)
            .map_err(Error::invalid)?;
        self.tool_state = snap.tool_state.clone();
        self.tool_defaults = snap.tool_defaults.clone();
        self.viewport = snap.viewport.clone();
        self.timeline_ui = snap.timeline_ui.clone();
        self.timeline_chrome = snap.timeline_chrome.clone();
        self.panel_replacements = snap.panel_replacements.clone();
        Ok(())
    }

    pub fn summary(&self) -> Value {
        json!({
            "tool": self.editor.active_tool,
            "shapeVariant": self.editor.active_shape_variant,
            "workspace": self.editor.active_workspace_id,
            "themeMode": theme_mode_str(&self.editor.theme),
            "keymapPreset": self.editor.keymap.preset,
        })
    }
}

impl McpSession {
    /// Captures the live UI state (plus optional `McpServices` host snapshot).
    pub(crate) fn capture_ui_snapshot(&self) -> UiControlSnapshot {
        let project = self.active.as_ref().and_then(|s| s.project.clone());
        let host_snapshot = self
            .host
            .lock()
            .ok()
            .and_then(|h| h.services.as_ref()?.capture_ui_snapshot(project.as_deref()))
            .and_then(std::result::Result::ok);
        self.control_plane.capture_snapshot(host_snapshot)
    }

    /// Restores UI state (and any host-side UI snapshot) atomically.
    pub(crate) fn restore_ui_snapshot(&mut self, snap: &UiControlSnapshot) -> Result<()> {
        if let Some(host_snap) = &snap.host_snapshot {
            let project = self.active.as_ref().and_then(|s| s.project.clone());
            let service = self
                .host
                .lock()
                .map_err(|_| Error::unavailable("headless host stopped"))?
                .services
                .clone();
            if let Some(services) = service
                && let Some(res) = services.restore_ui_snapshot(project.as_deref(), host_snap)
            {
                res?;
            }
        }
        self.control_plane.restore_snapshot(snap)
    }

    /// One history entry per completed script/tool, not per operation.
    /// The live host owns the window's history; headless sessions keep their own.
    pub(crate) fn record_interface_change(&mut self, before: UiControlSnapshot) -> Result<bool> {
        let after = self.capture_ui_snapshot();
        if before == after { return Ok(false); }
        if let (Some(b), Some(a)) = (&before.host_snapshot, &after.host_snapshot) {
            let project = self.active.as_ref().and_then(|s| s.project.clone());
            let service = self.host.lock().map_err(|_| Error::unavailable("headless host stopped"))?.services.clone();
            if let Some(service) = service
                && let Some(result) = service.record_ui_history(project.as_deref(), b, a)
            {
                result?;
                return Ok(true);
            }
        }
        let cp = &mut self.control_plane;
        cp.interface_redo.clear();
        if cp.interface_undo.len() == 32 { cp.interface_undo.remove(0); }
        cp.interface_undo.push((before, after));
        Ok(true)
    }

    /// Headless history is separate from document history.
    #[allow(dead_code)]
    pub(crate) fn restore_interface_history(&mut self, redo: bool) -> Result<bool> {
        let from = if redo { &self.control_plane.interface_redo } else { &self.control_plane.interface_undo };
        let Some((before, after)) = from.last().cloned() else { return Ok(false); };
        self.restore_ui_snapshot(if redo { &after } else { &before })?;
        let cp = &mut self.control_plane;
        if redo {
            cp.interface_redo.pop();
            cp.interface_undo.push((before, after));
        } else {
            cp.interface_undo.pop();
            cp.interface_redo.push((before, after));
        }
        Ok(true)
    }

    /// Executes a `script.control` call against `McpServices` (if present) or `self.control_plane`.
    pub(crate) fn script_control_call(&mut self, args: &Value) -> Result<Value> {
        let op = args["op"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::invalid("script.control requires a non-empty op"))?;
        let payload = args.get("args").unwrap_or(&Value::Null);

        if matches!(op, "change.begin" | "change.commit" | "change.rollback") {
            return self.handle_change_op(op, payload);
        }
        if matches!(
            op,
            "timeline.ripple" | "timeline.roll" | "timeline.slide" | "timeline.link" | "timeline.unlink"
        ) {
            return self.handle_timeline_pro_op(op, payload);
        }
        if op == "media.wait" {
            return self.handle_media_wait(payload);
        }
        if op == "context.get" {
            return self.handle_context_get();
        }
        if op == "script.help" {
            let topic = payload["topic"].as_str().unwrap_or("overview");
            let text = crate::script::topic(&self.script_registry(), topic).map_err(Error::invalid)?;
            return Ok(json!({ "text": text }));
        }

        self.wait_for_pause()?;

        if is_mutating_control_op(op) {
            if let Some(token) = self.agent_token.as_deref() {
                let host = self
                    .host
                    .lock()
                    .map_err(|_| Error::unavailable("headless host stopped"))?;
                let access = host
                    .agent_grants
                    .as_ref()
                    .and_then(|grants| grants(token))
                    .map(|(_, access)| access);
                match access.as_deref() {
                    None if host.agent_grants.is_some() => {
                        return Err(Error::invalid("This agent run is no longer active."));
                    }
                    Some("editor") => {
                        return Err(Error::invalid(
                            "This run has Composition-only access. Switch Approvals to Supervised, Auto, or Full access to use this tool.",
                        ));
                    }
                    _ => {}
                }
            }
            if self.script_ui.is_none() {
                self.script_ui = Some(self.capture_ui_snapshot());
            }
        }

        // Delegate to live host services when attached and the service handles this op.
        let project = self.active.as_ref().and_then(|s| s.project.clone());
        let service = self
            .host
            .lock()
            .map_err(|_| Error::unavailable("headless host stopped"))?
            .services
            .clone();
        if let Some(services) = service
            && let Some(res) = services.control_call(project.as_deref(), op, payload)
        {
            if res.is_ok() && is_visible_ui_op(op) {
                self.note_ui_change(op);
            }
            return res;
        }

        let res = dispatch_local_control(&mut self.control_plane, op, payload);
        if res.is_ok() && is_visible_ui_op(op) {
            self.note_ui_change(op);
        }
        res
    }

    fn handle_change_op(&mut self, op: &str, args: &Value) -> Result<Value> {
        match op {
            "change.begin" => {
                let ui = self.capture_ui_snapshot();
                let state = self.script_state.clone();
                let focus = self.script_focus.clone();
                let mark = if let Some(active) = &self.active
                    && let Some(project_id) = active.project.clone()
                {
                    let mut host = Automation::fenced(&self.host, active.document)?;
                    let m = host.history_mark(&project_id, self.writer)?;
                    let rev = host.revision(&project_id)?;
                    Some((project_id, m, rev))
                } else {
                    None
                };
                self.control_plane
                    .sub_transactions
                    .push(SubTransaction { mark, ui, state, focus });
                let label = args["label"].as_str().unwrap_or("Change");
                Ok(json!({ "ok": true, "label": label }))
            }
            "change.commit" => {
                let Some(tx) = self.control_plane.sub_transactions.pop() else {
                    return Ok(json!({ "ok": true }));
                };
                let label = args["label"].as_str().unwrap_or("Change");
                if let Some((project_id, mark, rev)) = tx.mark {
                    let doc = self.active.as_ref().and_then(|a| a.document);
                    let mut host = Automation::fenced(&self.host, doc)?;
                    let now = host.revision(&project_id)?;
                    if now != rev {
                        let _ = host.squash_segments(&project_id, &mark, &format!("Agent · {label}"));
                    }
                }
                Ok(json!({ "ok": true }))
            }
            "change.rollback" => {
                let Some(tx) = self.control_plane.sub_transactions.pop() else {
                    return Ok(json!({ "rolledBack": false }));
                };
                let mut rolled = false;
                if let Some((project_id, mark, rev)) = tx.mark {
                    let doc = self.active.as_ref().and_then(|a| a.document);
                    let mut host = Automation::fenced(&self.host, doc)?;
                    let now = host.revision(&project_id)?;
                    if now != rev {
                        let _ = host.squash_segments(&project_id, &mark, "Agent · Sub-tx");
                        let _ = host.undo(&project_id, Origin::Mcp, self.writer);
                        let after = host.revision(&project_id)?;
                        if let Some(active) = &mut self.active
                            && let Some(session_tx) = active.transaction.as_mut()
                        {
                            session_tx.revision = after;
                        }
                        rolled = true;
                    }
                }
                self.restore_ui_snapshot(&tx.ui)?;
                self.script_state = tx.state;
                self.script_focus = tx.focus;
                Ok(json!({ "rolledBack": rolled || true }))
            }
            _ => Err(Error::invalid(format!("Unknown change op: {op}"))),
        }
    }

    fn handle_timeline_pro_op(&mut self, op: &str, args: &Value) -> Result<Value> {
        let project_id = self
            .active
            .as_ref()
            .and_then(|a| a.project.clone())
            .ok_or_else(|| Error::invalid("No project open for timeline pro-edit."))?;
        let document = self.active.as_ref().and_then(|a| a.document);
        let mut host = Automation::fenced(&self.host, document)?;
        let view = host.view(&project_id)?;
        let expected = view.revision;
        let snapshot = view.snapshot;
        let root = snapshot
            .root()
            .ok_or_else(|| Error::invalid("Missing document root"))?;
        let comp = pm_kernel::model::comp_node(root, pm_kernel::model::open_comp_id(root).as_deref())
            .ok_or_else(|| Error::invalid("Missing composition"))?;

        let layer_info = |id: &str| -> Option<(f64, f64, Option<String>, i32)> {
            let l = pm_kernel::model::layers_of(comp).find(|n| node_str(n.get("id")) == Some(id))?;
            let from = node_num(l.get("from")).unwrap_or(0.0);
            let dur = node_num(l.get("dur")).unwrap_or(0.0);
            let group = node_str(l.get("group")).map(str::to_owned);
            let track = node_num(l.get("track")).map(|n| n.round() as i32).unwrap_or(0);
            Some((from, dur, group, track))
        };
        let all_tracks = |target_ids: &[&str]| -> Vec<TrackTarget> {
            let mut out: Vec<TrackTarget> = Vec::new();
            for id in target_ids {
                if let Some((_, _, g, t)) = layer_info(id) {
                    if !out.iter().any(|x| x.group_id == g && x.track == t) {
                        out.push(TrackTarget { group_id: g, track: t, area: None });
                    }
                }
            }
            if out.is_empty() {
                out.push(TrackTarget { group_id: None, track: 0, area: None });
            }
            out
        };

        let linked = args.get("linked").and_then(Value::as_bool).unwrap_or(true);
        let (label, cmd): (&str, pm_kernel::Command) = match op {
            "timeline.ripple" => {
                let ids: Vec<String> = args["layerIds"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                    .or_else(|| args["layerId"].as_str().map(|s| vec![s.to_owned()]))
                    .unwrap_or_default();
                let tracks: Vec<TrackTarget> = if let Some(arr) = args["tracks"].as_array() {
                    arr.iter()
                        .filter_map(|v| {
                            let t = v.get("track")?.as_i64()? as i32;
                            let g = v.get("groupId").and_then(Value::as_str).map(str::to_owned);
                            Some(TrackTarget { group_id: g, track: t, area: None })
                        })
                        .collect()
                } else {
                    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
                    all_tracks(&refs)
                };
                if let Some(delta) = args.get("delta").and_then(Value::as_f64) {
                    let layer_id = ids
                        .into_iter()
                        .next()
                        .ok_or_else(|| Error::invalid("timeline.ripple requires layerId"))?;
                    let edge = match args["edge"].as_str().unwrap_or("out") {
                        "in" => Edge::In,
                        "out" => Edge::Out,
                        other => return Err(Error::invalid(format!("Invalid edge: {other}"))),
                    };
                    (
                        "Ripple Trim",
                        ProEditCommand::RippleTrim {
                            layer_id,
                            edge,
                            delta,
                            tracks,
                            linked,
                        }
                        .into(),
                    )
                } else {
                    if ids.is_empty() {
                        return Err(Error::invalid("timeline.ripple requires layerId(s) or delta"));
                    }
                    (
                        "Ripple Delete",
                        ProEditCommand::RippleDelete {
                            layer_ids: ids,
                            tracks,
                            linked,
                        }
                        .into(),
                    )
                }
            }
            "timeline.roll" => {
                let left_id = req_str(args, "leftId")?;
                let right_id = req_str(args, "rightId")?;
                let delta = req_num(args, "delta")?;
                (
                    "Roll Edit",
                    ProEditCommand::Roll {
                        left_id,
                        right_id,
                        delta,
                        linked,
                    }
                    .into(),
                )
            }
            "timeline.slide" => {
                let layer_id = req_str(args, "layerId")?;
                let delta = req_num(args, "delta")?;
                let (from, dur, group, track) = layer_info(&layer_id)
                    .ok_or_else(|| Error::invalid(format!("Unknown layer: {layer_id}")))?;
                let previous_id = if let Some(p) = args["previousId"].as_str() {
                    p.to_owned()
                } else {
                    let mut best: Option<(f64, String)> = None;
                    for l in pm_kernel::model::layers_of(comp) {
                        let Some(lid) = node_str(l.get("id")) else { continue };
                        if lid == layer_id {
                            continue;
                        }
                        let lg = node_str(l.get("group")).map(str::to_owned);
                        let lt = node_num(l.get("track")).map(|n| n.round() as i32).unwrap_or(0);
                        if lg == group && lt == track {
                            let end = node_num(l.get("from")).unwrap_or(0.0)
                                + node_num(l.get("dur")).unwrap_or(0.0);
                            if end <= from + 1e-3 && best.as_ref().is_none_or(|(b, _)| end > *b) {
                                best = Some((end, lid.to_owned()));
                            }
                        }
                    }
                    best.map(|(_, s)| s)
                        .ok_or_else(|| Error::invalid("timeline.slide requires previousId or preceding adjacent clip"))?
                };
                let next_id = if let Some(n) = args["nextId"].as_str() {
                    n.to_owned()
                } else {
                    let layer_end = from + dur;
                    let mut best: Option<(f64, String)> = None;
                    for l in pm_kernel::model::layers_of(comp) {
                        let Some(lid) = node_str(l.get("id")) else { continue };
                        if lid == layer_id {
                            continue;
                        }
                        let lg = node_str(l.get("group")).map(str::to_owned);
                        let lt = node_num(l.get("track")).map(|n| n.round() as i32).unwrap_or(0);
                        if lg == group && lt == track {
                            let lf = node_num(l.get("from")).unwrap_or(0.0);
                            if lf >= layer_end - 1e-3
                                && best.as_ref().is_none_or(|(b, _)| lf < *b)
                            {
                                best = Some((lf, lid.to_owned()));
                            }
                        }
                    }
                    best.map(|(_, s)| s)
                        .ok_or_else(|| Error::invalid("timeline.slide requires nextId or following adjacent clip"))?
                };
                (
                    "Slide Edit",
                    ProEditCommand::Slide {
                        previous_id,
                        layer_id,
                        next_id,
                        delta,
                        linked,
                    }
                    .into(),
                )
            }
            "timeline.link" => {
                let video_id = req_str(args, "videoId")?;
                let audio_id = req_str(args, "audioId")?;
                let link_id = args["linkId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| pm_kernel::new_id("link"));
                (
                    "Link Clips",
                    ProLinkCommand::Link {
                        video_id,
                        audio_id,
                        link_id,
                    }
                    .into(),
                )
            }
            "timeline.unlink" => {
                let layer_ids: Vec<String> = args["layerIds"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                    .or_else(|| args["layerId"].as_str().map(|s| vec![s.to_owned()]))
                    .unwrap_or_default();
                if layer_ids.is_empty() {
                    return Err(Error::invalid("timeline.unlink requires layerId(s)"));
                }
                (
                    "Unlink Clips",
                    ProLinkCommand::Unlink { layer_ids }.into(),
                )
            }
            _ => unreachable!(),
        };

        let guarded = self.agent_token.is_some() && self.aero_project.is_none();
        let ack = host.apply_commands_guarded(
            &project_id,
            vec![cmd],
            label,
            Origin::Mcp,
            expected,
            self.writer,
            guarded,
        )?;
        let changed = ack.revision != expected;
        if let Some(active) = &mut self.active
            && let Some(tx) = active.transaction.as_mut()
        {
            tx.changed |= changed;
            tx.revision = ack.revision;
        }
        Ok(json!({ "ok": true, "revision": ack.revision, "changed": changed }))
    }

    fn handle_media_wait(&mut self, args: &Value) -> Result<Value> {
        let project_id = self
            .active
            .as_ref()
            .and_then(|a| a.project.clone());
        let document = self.active.as_ref().and_then(|a| a.document);
        let facets: Vec<String> = match &args["facets"] {
            Value::Array(arr) => arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
            Value::String(s) => vec![s.clone()],
            _ => vec!["probe".into()],
        };
        let requested_assets: Option<Vec<String>> = args["assets"]
            .as_array()
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .or_else(|| args["assets"].as_str().map(|s| vec![s.to_owned()]));

        let Some(project_id) = project_id else {
            return Ok(json!({ "ready": true, "facets": facets, "assets": [] }));
        };
        let host = Automation::fenced(&self.host, document)?;
        let view = host.view(&project_id)?;
        let root = view
            .snapshot
            .root()
            .ok_or_else(|| Error::invalid("Missing project document"))?;
        let mut out_assets = Vec::new();
        if let Some(NodeKind::Object(assets)) = root.get("assets").map(Node::kind) {
            for (k, node) in assets.iter() {
                let Some(id) = k.as_str() else { continue };
                if let Some(filter) = &requested_assets
                    && !filter.iter().any(|x| x == id)
                {
                    continue;
                }
                let available = host
                    .media_registry
                    .as_deref()
                    .map(|r| r.state(&project_id, id).available)
                    .unwrap_or(true);
                let kind = node_str(node.get("kind")).unwrap_or("unknown");
                out_assets.push(json!({
                    "id": id,
                    "kind": kind,
                    "available": available,
                    "ready": true,
                    "facets": facets,
                }));
            }
        }
        Ok(json!({
            "ready": true,
            "facets": facets,
            "assets": out_assets,
        }))
    }

    fn handle_context_get(&mut self) -> Result<Value> {
        let project = self.active.as_ref().and_then(|a| a.project.clone());
        let document = self.active.as_ref().and_then(|a| a.document);
        let (comp_info, playhead, selection, layer_count) = if let Some(ref pid) = project {
            let host = Automation::fenced(&self.host, document)?;
            let view = host.view(pid)?;
            let comp = crate::views::open_composition(&*host, pid).ok();
            let ph = host.playhead(pid);
            let sel = host.selection(pid).unwrap_or_else(|_| json!({ "layers": [] }));
            let root = view.snapshot.root();
            let lc = root
                .and_then(|r| {
                    pm_kernel::model::comp_node(r, pm_kernel::model::open_comp_id(r).as_deref())
                })
                .map_or(0, |c| pm_kernel::model::layers_of(c).count());
            (
                comp.map(|(id, name)| json!({ "id": id, "name": name })),
                ph,
                sel,
                lc,
            )
        } else {
            (None, 0.0, json!({ "layers": [] }), 0)
        };
        Ok(json!({
            "projectId": project,
            "composition": comp_info,
            "playhead": playhead,
            "selection": selection,
            "layerCount": layer_count,
            "tool": self.control_plane.editor.active_tool,
            "shapeVariant": self.control_plane.editor.active_shape_variant,
            "workspace": self.control_plane.editor.active_workspace_id,
            "viewport": self.control_plane.viewport,
            "timelineUi": self.control_plane.timeline_ui,
            "themeMode": theme_mode_str(&self.control_plane.editor.theme),
            "keymapPreset": self.control_plane.editor.keymap.preset,
        }))
    }
}

/// Executes any non-document control plane op locally against `SessionControlPlane`.
fn dispatch_local_control(
    cp: &mut SessionControlPlane,
    op: &str,
    args: &Value,
) -> Result<Value> {
    match op {
        "ui.tree" => Ok(crate::interface_tree::build(&cp.editor, crate::interface_tree::Facts {
            sources: cp.panel_replacements.clone(), ..Default::default()
        }, args)),
        "tools.get" => Ok(tool_get_value(cp)),
        "tools.set" => {
            let tool = req_str_any(args, &["tool", "id"])?;
            let valid_tools = [
                "toolSelect",
                "toolAnchor",
                "toolHand",
                "toolZoom",
                "toolText",
                "toolShape",
                "toolPen",
                "toolRazor",
                "toolSlice",
                "toolRotate",
                "select",
                "anchor",
                "hand",
                "zoom",
                "text",
                "shape",
                "pen",
            ];
            if !valid_tools.contains(&tool.as_str()) {
                return Err(Error::invalid(format!("Unknown tool: {tool}")));
            }
            cp.editor.active_tool = tool.clone();
            if let Some(variant) = args["variant"]
                .as_str()
                .or_else(|| args["options"]["variant"].as_str())
                .filter(|s| !s.is_empty())
            {
                cp.editor.active_shape_variant = variant.to_owned();
                if let Some(obj) = cp.tool_state.as_object_mut() {
                    obj.insert("toolShape", pm_model::Value::from(variant));
                }
                cp.tool_defaults = tool_defaults_from_value(&cp.tool_state);
            }
            if let Some(obj) = cp.tool_state.as_object_mut() {
                obj.insert("tool", pm_model::Value::from(tool.as_str()));
            }
            Ok(tool_get_value(cp))
        }
        "tools.list" => Ok(json!({
            "tools": [
                { "id": "toolSelect", "label": "Selection", "shortcut": "v" },
                { "id": "toolAnchor", "label": "Pan Behind / Anchor", "shortcut": "y" },
                { "id": "toolHand", "label": "Hand", "shortcut": "h" },
                { "id": "toolZoom", "label": "Zoom", "shortcut": "z" },
                { "id": "toolText", "label": "Type", "shortcut": "cmd+t" },
                { "id": "toolShape", "label": "Shape", "shortcut": "q", "variants": ["rect", "rounded", "ellipse", "polygon", "star", "line"] },
                { "id": "toolPen", "label": "Pen", "shortcut": "g" },
                { "id": "toolRazor", "label": "Razor / Split", "shortcut": "c" },
                { "id": "toolRotate", "label": "Rotation", "shortcut": "w" },
            ],
            "activeTool": cp.editor.active_tool,
            "shapeVariant": cp.editor.active_shape_variant,
        })),
        "tools.getDefaults" => {
            let defaults = defaults_json(&cp.tool_defaults);
            if let Some(kind) = args["tool"].as_str() {
                let key = match kind {
                    "text" | "toolText" => "text",
                    "shape" | "toolShape" => "shape",
                    "pen" | "toolPen" => "pen",
                    other => return Err(Error::invalid(format!("Unknown tool defaults kind: {other}"))),
                };
                Ok(defaults[key].clone())
            } else {
                Ok(defaults)
            }
        }
        "tools.setDefaults" => {
            let kind = req_str_any(args, &["tool", "kind"])?;
            let patch = args.get("patch").unwrap_or(args);
            let updated = merge_tool_defaults(&mut cp.tool_state, &kind, &model(patch))
                .map_err(Error::invalid)?;
            cp.tool_defaults = tool_defaults_from_value(&cp.tool_state);
            Ok(crate::json_value(&updated))
        }

        // --- Layout ---
        "layout.get" => Ok(layout_json(&cp.editor)),
        "layout.set" => {
            let spec = args.get("spec").unwrap_or(args);
            cp.editor.apply_layout_spec(spec).map_err(Error::invalid)?;
            Ok(layout_json(&cp.editor))
        }
        "layout.movePanel" => {
            let panel = req_str_any(args, &["panelId", "id"])?;
            let target = args.get("target").unwrap_or(args);
            let dock = target
                .as_str()
                .or_else(|| target["dock"].as_str())
                .ok_or_else(|| Error::invalid("layout.movePanel requires target dock"))?;
            let index = target.get("index").and_then(Value::as_u64).map(|n| n as usize);
            move_panel_to_dock(&mut cp.editor, &panel, dock, index)?;
            Ok(layout_json(&cp.editor))
        }
        "layout.tabWith" => {
            let panel = req_str_any(args, &["panelId", "id"])?;
            let target_id = req_str_any(args, &["targetId", "target"])?;
            let index = args.get("index").and_then(Value::as_u64).map(|n| n as usize);
            if panel.eq_ignore_ascii_case("settings") {
                return Err(Error::invalid("settings panel is protected"));
            }
            let _ = cp.editor.chrome.floating_panels.remove(&panel);
            if cp.editor.layout.find(&panel).is_none() {
                if cp.editor.layout.find(&target_id).is_none() {
                    return Err(Error::invalid(format!("Target panel {target_id} is not open")));
                }
                let panels = pm_shell::layout::Panels::default();
                if PANELS.contains(&panel.as_str()) {
                    cp.editor
                        .layout
                        .show_panel(&panel, &panels)
                        .map_err(|e| Error::invalid(e.to_string()))?;
                }
            }
            cp.editor
                .layout
                .tab_with(&panel, &target_id, index)
                .map_err(|e| Error::invalid(e.to_string()))?;
            sync_workspace(&mut cp.editor);
            Ok(layout_json(&cp.editor))
        }
        "layout.setSizes" => {
            if let Some(dock_id) = args.get("dockId").and_then(Value::as_str) {
                let sizes: Vec<Option<f32>> = args["sizes"]
                    .as_array()
                    .ok_or_else(|| Error::invalid("layout.setSizes expects sizes array"))?
                    .iter()
                    .map(|v| v.as_f64().map(|n| n as f32))
                    .collect();
                cp.editor
                    .layout
                    .set_group_sizes(dock_id, &sizes)
                    .map_err(|e| Error::invalid(e.to_string()))?;
            } else {
                let map = args
                    .get("sizesByDock")
                    .or_else(|| args.get("sizes"))
                    .unwrap_or(args)
                    .as_object()
                    .ok_or_else(|| Error::invalid("layout.setSizes expects { left?, right?, bottom?, top? }"))?;
                for (dock_id, v) in map {
                    let size = v
                        .as_f64()
                        .filter(|n| n.is_finite() && *n > 0.0)
                        .ok_or_else(|| Error::invalid(format!("Invalid dock size for {dock_id}")))?
                        as f32;
                    if cp.editor.layout.docks.iter().any(|d| d.id == *dock_id) {
                        cp.editor
                            .layout
                            .set_dock_size(dock_id, Some(size))
                            .map_err(|e| Error::invalid(e.to_string()))?;
                    }
                }
            }
            sync_workspace(&mut cp.editor);
            Ok(layout_json(&cp.editor))
        }
        "layout.collapse" => {
            let panel = req_str_any(args, &["panelId", "id"])?;
            let collapsed = args["collapsed"].as_bool().unwrap_or(true);
            if cp.editor.layout.docks.iter().any(|d| d.id == panel) {
                cp.editor
                    .layout
                    .set_dock_collapsed(&panel, collapsed)
                    .map_err(|e| Error::invalid(e.to_string()))?;
            } else {
                cp.editor
                    .layout
                    .set_panel_collapsed(&panel, collapsed)
                    .map_err(|e| Error::invalid(e.to_string()))?;
            }
            sync_workspace(&mut cp.editor);
            Ok(layout_json(&cp.editor))
        }
        "layout.maximize" => {
            let panel = args["id"]
                .as_str()
                .or_else(|| args["panelId"].as_str())
                .filter(|s| !s.is_empty());
            cp.editor.maximize_panel(panel).map_err(Error::invalid)?;
            Ok(layout_json(&cp.editor))
        }
        "layout.open" => {
            let panel = req_str_any(args, &["panelId", "id"])?;
            if panel.eq_ignore_ascii_case("settings") {
                return Err(Error::invalid("settings panel is protected"));
            }
            let _ = cp.editor.chrome.floating_panels.remove(&panel);
            if cp.editor.layout.find(&panel).is_none() {
                let panels = pm_shell::layout::Panels::default();
                if PANELS.contains(&panel.as_str()) {
                    cp.editor
                        .layout
                        .show_panel(&panel, &panels)
                        .map_err(|e| Error::invalid(e.to_string()))?;
                } else {
                    move_panel_to_dock(&mut cp.editor, &panel, "right", None)?;
                }
            } else {
                cp.editor
                    .layout
                    .set_active_tab(&panel)
                    .map_err(|e| Error::invalid(e.to_string()))?;
            }
            sync_workspace(&mut cp.editor);
            Ok(layout_json(&cp.editor))
        }
        "layout.close" => {
            let panel = req_str_any(args, &["panelId", "id"])?;
            if panel.eq_ignore_ascii_case("settings") {
                return Err(Error::invalid("settings panel is protected"));
            }
            let _ = cp.editor.chrome.floating_panels.remove(&panel);
            if cp.editor.layout.find(&panel).is_some() {
                cp.editor
                    .layout
                    .close_panel(&panel)
                    .map_err(|e| Error::invalid(e.to_string()))?;
            }
            if cp.editor.maximized_panel.as_deref() == Some(panel.as_str()) {
                cp.editor.maximized_panel = None;
            }
            sync_workspace(&mut cp.editor);
            Ok(layout_json(&cp.editor))
        }
        "layout.popout" => {
            let panel = req_str_any(args, &["panelId", "id"])?;
            let r = args.get("rect").unwrap_or(&Value::Null);
            let rect = FloatingPanelRect {
                x: r["x"].as_f64().unwrap_or(100.0) as f32,
                y: r["y"].as_f64().unwrap_or(100.0) as f32,
                width: r["width"].as_f64().unwrap_or(360.0) as f32,
                height: r["height"].as_f64().unwrap_or(520.0) as f32,
                visible: true,
            };
            let stored = cp
                .editor
                .popout_panel(&panel, rect)
                .map_err(Error::invalid)?;
            Ok(json!({
                "id": panel,
                "x": stored.x,
                "y": stored.y,
                "width": stored.width,
                "height": stored.height,
                "visible": stored.visible,
            }))
        }
        "layout.dockFloating" => {
            let panel = req_str_any(args, &["panelId", "id"])?;
            let dock_id = args["dockId"]
                .as_str()
                .or_else(|| args["dock"].as_str())
                .unwrap_or("right");
            cp.editor
                .dock_floating(&panel, dock_id)
                .map_err(Error::invalid)?;
            Ok(layout_json(&cp.editor))
        }

        // --- Workspace ---
        "workspace.list" => Ok(json!(cp.editor.list_workspaces())),
        "workspace.get" => {
            let id = args["id"]
                .as_str()
                .unwrap_or(&cp.editor.active_workspace_id)
                .to_owned();
            if id == cp.editor.active_workspace_id {
                let mut rec = cp
                    .editor
                    .export_workspace_json(Some(&id))
                    .map_err(Error::invalid)?;
                rec["active"] = json!(true);
                rec["layout"] = layout_json(&cp.editor);
                Ok(rec)
            } else {
                cp.editor
                    .get_workspace(&id)
                    .ok_or_else(|| Error::invalid(format!("Unknown workspace: {id}")))
            }
        }
        "workspace.activate" => {
            let id = req_str(args, "id")?;
            let rec = cp.editor.activate_workspace(&id).map_err(Error::invalid)?;
            Ok(rec)
        }
        "workspace.create" => {
            let name = args["spec"]["name"]
                .as_str()
                .or_else(|| args["name"].as_str())
                .unwrap_or("Workspace");
            let mut layout = None;
            if let Some(lval) = args
                .get("spec")
                .and_then(|s| s.get("layout"))
                .or_else(|| args.get("layout"))
            {
                let mut l = cp.editor.layout.clone();
                l.apply_full_spec(lval).map_err(Error::invalid)?;
                layout = Some(l);
            }
            let rec = cp
                .editor
                .create_workspace(name, layout)
                .map_err(Error::invalid)?;
            Ok(json!(rec["id"].as_str().unwrap_or_default()))
        }
        "workspace.update" => {
            let id = req_str(args, "id")?;
            let patch = args.get("patch").unwrap_or(args);
            cp.editor
                .update_workspace(&id, patch)
                .map_err(Error::invalid)
        }
        "workspace.rename" => {
            let id = req_str(args, "id")?;
            let name = req_str_any(args, &["name", "newName"])?;
            cp.editor
                .rename_workspace(&id, &name)
                .map_err(Error::invalid)
        }
        "workspace.duplicate" => {
            let id = req_str(args, "id")?;
            let new_name = args["name"].as_str().or_else(|| args["newName"].as_str());
            let rec = cp
                .editor
                .duplicate_workspace(&id, new_name)
                .map_err(Error::invalid)?;
            Ok(json!(rec["id"].as_str().unwrap_or_default()))
        }
        "workspace.delete" => {
            let id = req_str(args, "id")?;
            cp.editor.delete_workspace(&id).map_err(Error::invalid)?;
            Ok(json!({ "deleted": true, "id": id }))
        }
        "workspace.reset" => {
            let id = args["id"]
                .as_str()
                .unwrap_or(&cp.editor.active_workspace_id)
                .to_owned();
            cp.editor.reset_workspace(&id).map_err(Error::invalid)
        }
        "workspace.export" | "workspace.exportJson" => {
            let id = args["id"].as_str();
            let val = cp
                .editor
                .export_workspace_json(id)
                .map_err(Error::invalid)?;
            Ok(json!(val.to_string()))
        }
        "workspace.import" | "workspace.importJson" => {
            let raw = args.get("json").unwrap_or(args);
            let parsed: Value = if let Some(s) = raw.as_str() {
                serde_json::from_str(s).map_err(|e| Error::invalid(format!("Invalid JSON: {e}")))?
            } else {
                raw.clone()
            };
            let activate = args["activate"].as_bool().unwrap_or(false);
            let rec = cp
                .editor
                .import_workspace_json(&parsed, activate)
                .map_err(Error::invalid)?;
            Ok(json!(rec["id"].as_str().unwrap_or_default()))
        }
        "workspace.applyPreset" => {
            let id = req_str(args, "id")?;
            if cp.editor.apply_named_preset(&id).is_err() {
                cp.editor.activate_workspace(&id).map_err(Error::invalid)?;
            }
            Ok(json!({
                "preset": id,
                "activeWorkspaceId": cp.editor.active_workspace_id,
                "layout": layout_json(&cp.editor),
                "keymapPreset": cp.editor.keymap.preset,
                "theme": theme_get_value(&cp.editor.theme)?,
            }))
        }

        // --- Theme ---
        "theme.get" => theme_get_value(&cp.editor.theme),
        "theme.setMode" => {
            let mode = args["mode"].as_str();
            cp.editor.set_theme_mode(mode).map_err(Error::invalid)?;
            theme_get_value(&cp.editor.theme)
        }
        "theme.patch" => {
            let tokens = args
                .get("tokens")
                .unwrap_or(args)
                .as_object()
                .ok_or_else(|| Error::invalid("theme.patch expects a tokens object"))?;
            let scheme = parse_scheme(args["scheme"].as_str())?;
            let mut str_entries: Vec<(String, String)> = Vec::new();
            let mut num_entries: Vec<(String, f64)> = Vec::new();
            for (k, v) in tokens {
                match v {
                    Value::String(s) => str_entries.push((k.clone(), s.clone())),
                    Value::Number(n) => {
                        let f = n
                            .as_f64()
                            .filter(|f| f.is_finite())
                            .ok_or_else(|| Error::invalid(format!("Invalid token number for {k}")))?;
                        num_entries.push((k.clone(), f));
                    }
                    _ => {
                        return Err(Error::invalid(format!(
                            "Theme token {k} must be a string or number"
                        )));
                    }
                }
            }
            if !str_entries.is_empty() {
                cp.editor
                    .patch_theme_tokens(scheme, str_entries)
                    .map_err(Error::invalid)?;
            }
            if !num_entries.is_empty() {
                let refs: Vec<(&str, f64)> =
                    num_entries.iter().map(|(k, v)| (k.as_str(), *v)).collect();
                cp.editor
                    .patch_theme_numeric(scheme, refs)
                    .map_err(Error::invalid)?;
            }
            theme_get_value(&cp.editor.theme)
        }
        "theme.applyCss" => {
            let css = args["css"].as_str().map(str::to_owned);
            cp.editor.set_theme_custom_css(css);
            theme_get_value(&cp.editor.theme)
        }
        "theme.reset" => {
            let keys: Option<Vec<String>> = args["keys"]
                .as_array()
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect());
            cp.editor.reset_theme(keys.as_deref());
            theme_get_value(&cp.editor.theme)
        }

        // --- Chrome ---
        "chrome.toolbar.get" => Ok(toolbar_json(&cp.editor.chrome.toolbar)),
        "chrome.toolbar.set" => {
            let patch = args.get("patch").unwrap_or(args);
            let reset = args
                .get("reset")
                .and_then(Value::as_bool)
                .or_else(|| patch.get("reset").and_then(Value::as_bool))
                .unwrap_or(false);
            let next = if reset {
                ToolbarOverride::default()
            } else {
                let mut cur = cp.editor.chrome.toolbar.clone();
                cur.apply_patch(patch).map_err(Error::invalid)?;
                cur
            };
            cp.editor
                .chrome
                .set_toolbar(next)
                .map_err(Error::invalid)?;
            Ok(toolbar_json(&cp.editor.chrome.toolbar))
        }
        "chrome.strings.get" => Ok(json!(cp.editor.chrome.strings)),
        "chrome.strings.set" => {
            let map = args.get("strings").unwrap_or(args);
            let map = map.as_object().ok_or_else(|| Error::invalid("strings is { word: replacement }"))?;
            for (from, to) in map {
                match to {
                    Value::Null => {
                        cp.editor.chrome.strings.remove(from);
                    }
                    Value::String(to) => {
                        cp.editor.chrome.strings.insert(from.clone(), to.clone());
                    }
                    _ => return Err(Error::invalid("Each rename is a word or phrase to a word or phrase (null removes it)")),
                }
            }
            Ok(json!(cp.editor.chrome.strings))
        }
        "chrome.strings.clear" => {
            cp.editor.chrome.strings.clear();
            Ok(json!(cp.editor.chrome.strings))
        }
        "chrome.panelHeaders.get" => Ok(json!(cp.editor.chrome.panel_headers)),
        "chrome.panelHeaders.set" => {
            let panel_id = req_str_any(args, &["panelId", "id"])?;
            let p = args.get("patch").unwrap_or(args);
            let mut hdr = cp
                .editor
                .chrome
                .panel_headers
                .get(&panel_id)
                .cloned()
                .unwrap_or_default();
            if let Some(t) = p.get("title") {
                hdr.title = t.as_str().map(str::to_owned);
            }
            if let Some(i) = p.get("icon") {
                hdr.icon = i.as_str().map(str::to_owned);
            }
            if let Some(b) = p.get("badge") {
                hdr.badge = b.as_str().map(str::to_owned);
            }
            if let Some(h) = p.get("hidden").and_then(Value::as_bool) {
                hdr.hidden = Some(h);
            }
            cp.editor
                .chrome
                .set_panel_header(&panel_id, hdr)
                .map_err(Error::invalid)?;
            Ok(json!(cp.editor.chrome.panel_headers))
        }
        "chrome.panelHeaders.clear" => {
            if let Some(panel_id) = args["panelId"].as_str() {
                cp.editor.chrome.panel_headers.remove(panel_id);
            } else {
                cp.editor.chrome.panel_headers.clear();
            }
            Ok(json!(cp.editor.chrome.panel_headers))
        }
        "chrome.statusBar.get" => Ok(status_bar_json(&cp.editor.chrome.status_bar)),
        "chrome.statusBar.set" => {
            let p = args.get("patch").unwrap_or(args);
            let mut next = cp.editor.chrome.status_bar.clone();
            next.apply_patch(p);
            cp.editor.chrome.set_status_bar(next);
            Ok(status_bar_json(&cp.editor.chrome.status_bar))
        }
        "chrome.timeline.get" => {
            cp.timeline_chrome = TimelineChromeState::from_override(&cp.editor.chrome.timeline);
            Ok(json!(cp.timeline_chrome))
        }
        "chrome.timeline.set" => {
            let p = args.get("patch").unwrap_or(args);
            let mut tl = cp.editor.chrome.timeline.clone();
            tl.apply_checked(p).map_err(Error::invalid)?;
            cp.editor.chrome.set_timeline(tl);
            cp.timeline_chrome = TimelineChromeState::from_override(&cp.editor.chrome.timeline);
            Ok(json!(cp.timeline_chrome))
        }

        // --- Keymap ---
        "keymap.get" => {
            let mut val = cp.editor.export_keymap_json();
            val["conflicts"] = clashes_json(&cp.editor.keymap_conflicts());
            Ok(val)
        }
        "keymap.presets" => Ok(json!(
            keymap::list_presets()
                .into_iter()
                .map(|(id, name)| json!({ "id": id, "name": name }))
                .collect::<Vec<_>>()
        )),
        "keymap.setPreset" => {
            let id = req_str(args, "id")?;
            let km = cp.editor.apply_keymap_preset(&id).map_err(Error::invalid)?;
            Ok(keymap::to_value(&km))
        }
        "keymap.bind" => {
            let command = req_str(args, "command")?;
            let keys = parse_keys(args.get("keys"))?;
            let cmd_args = args["args"].as_array().cloned().unwrap_or_default();
            let km = cp
                .editor
                .bind_key(&command, &keys, cmd_args)
                .map_err(Error::invalid)?;
            Ok(keymap::to_value(&km))
        }
        "keymap.unbind" => {
            let command = req_str(args, "command")?;
            let keys = parse_keys(args.get("keys"))?;
            let km = cp
                .editor
                .unbind_key(&command, &keys)
                .map_err(Error::invalid)?;
            Ok(keymap::to_value(&km))
        }
        "keymap.conflicts" => Ok(clashes_json(&cp.editor.keymap_conflicts())),
        "keymap.set" => {
            let km = args.get("keymap").unwrap_or(args);
            let parsed = cp
                .editor
                .import_keymap_json(km)
                .map_err(Error::invalid)?;
            Ok(keymap::to_value(&parsed))
        }

        // --- Viewport ---
        "viewport.get" => Ok(json!(cp.viewport)),
        "viewport.set" => {
            let p = args.get("patch").unwrap_or(args);
            if let Some(n) = num_f(p, "zoom") {
                if n <= 0.0 {
                    return Err(Error::invalid("viewport zoom must be positive"));
                }
                cp.viewport.zoom = n;
            }
            if let Some(arr) = p.get("pan").and_then(Value::as_array) {
                if arr.len() != 2 {
                    return Err(Error::invalid("viewport pan must be [x, y]"));
                }
                let x = arr[0].as_f64().filter(|n| n.is_finite()).ok_or_else(|| Error::invalid("Invalid pan x"))?;
                let y = arr[1].as_f64().filter(|n| n.is_finite()).ok_or_else(|| Error::invalid("Invalid pan y"))?;
                cp.viewport.pan = [x, y];
            }
            if let Some(b) = p.get("fit").and_then(Value::as_bool) {
                cp.viewport.fit = b;
            }
            if let Some(b) = p.get("rulers").and_then(Value::as_bool) {
                cp.viewport.rulers = b;
            }
            if let Some(b) = p.get("grid").and_then(Value::as_bool) {
                cp.viewport.grid = b;
            }
            if let Some(b) = p.get("guides").and_then(Value::as_bool) {
                cp.viewport.guides = b;
            }
            if let Some(b) = p
                .get("safeAreas")
                .or_else(|| p.get("safe_areas"))
                .and_then(Value::as_bool)
            {
                cp.viewport.safe_areas = b;
            }
            if let Some(s) = p.get("channels").and_then(Value::as_str) {
                cp.viewport.channels = s.to_owned();
            }
            if let Some(b) = p
                .get("layerControls")
                .or_else(|| p.get("layer_controls"))
                .and_then(Value::as_bool)
            {
                cp.viewport.layer_controls = b;
            }
            if let Some(b) = p.get("popout").and_then(Value::as_bool) {
                cp.viewport.popout = b;
            }
            if let Some(v) = p.get("currentTime").or_else(|| p.get("current_time"))
                && !v.is_null()
            {
                let t = v
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .ok_or_else(|| {
                        Error::invalid("viewport currentTime must be a finite non-negative number")
                    })?;
                cp.viewport.current_time = t;
                cp.timeline_ui.current_time = t;
            }
            Ok(json!(cp.viewport))
        }

        // --- TimelineUi ---
        "timelineUi.get" => {
            cp.timeline_ui.columns = cp.editor.chrome.timeline.columns.clone()
                .unwrap_or_else(|| TimelineUiState::default().columns);
            Ok(json!(cp.timeline_ui))
        },
        "timelineUi.set" => {
            let p = args.get("patch").unwrap_or(args);
            if let Some(n) = num_f(p, "pps") {
                if n <= 0.0 {
                    return Err(Error::invalid("timelineUi pps must be positive"));
                }
                cp.timeline_ui.pps = n;
            }
            if let Some(n) = num_f(p, "scrollTime").or_else(|| num_f(p, "scroll_time")) {
                cp.timeline_ui.scroll_time = n.max(0.0);
            }
            if let Some(n) = num_f(p, "scrollY").or_else(|| num_f(p, "scroll_y")) {
                cp.timeline_ui.scroll_y = n.max(0.0);
            }
            if let Some(n) = num_f(p, "layerColumn").or_else(|| num_f(p, "layer_column")) {
                cp.timeline_ui.layer_column = n.clamp(100.0, 800.0);
            }
            if let Some(s) = p.get("mode").and_then(Value::as_str) {
                cp.timeline_ui.mode = s.to_owned();
            }
            if let Some(b) = p.get("snapping").and_then(Value::as_bool) {
                cp.timeline_ui.snapping = b;
            }
            if let Some(b) = p.get("shy").and_then(Value::as_bool) {
                cp.timeline_ui.shy = b;
            }
            if let Some(b) = p.get("graph").and_then(Value::as_bool) {
                cp.timeline_ui.graph = b;
            }
            if let Some(arr) = p
                .get("disclosedLayers")
                .or_else(|| p.get("disclosed_layers"))
                .and_then(Value::as_array)
            {
                cp.timeline_ui.disclosed_layers = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
            }
            // Columns are one setting: the timeline chrome's, which the
            // timeline draws (pm.chrome.timeline.set({columns})).
            if let Some(val) = p.get("columns") {
                let cols = pm_shell::control_plane::timeline_columns(val).map_err(Error::invalid)?;
                let mut tl = cp.editor.chrome.timeline.clone();
                tl.columns = cols.clone();
                cp.editor.chrome.set_timeline(tl);
                cp.timeline_chrome = TimelineChromeState::from_override(&cp.editor.chrome.timeline);
                cp.timeline_ui.columns = cols.unwrap_or_else(|| TimelineUiState::default().columns);
            }
            if let Some(v) = p.get("currentTime").or_else(|| p.get("current_time"))
                && !v.is_null()
            {
                let t = v
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .ok_or_else(|| {
                        Error::invalid(
                            "timelineUi currentTime must be a finite non-negative number",
                        )
                    })?;
                cp.timeline_ui.current_time = t;
                cp.viewport.current_time = t;
            }
            if let Some(v) = p.get("playing")
                && !v.is_null()
            {
                let b = v
                    .as_bool()
                    .ok_or_else(|| Error::invalid("timelineUi playing must be a boolean"))?;
                cp.timeline_ui.playing = b;
            }
            Ok(json!(cp.timeline_ui))
        }

        // --- Fonts ---
        "fonts.list" => Ok(json!(list_system_fonts())),
        "fonts.measure" => measure_font(args),

        // --- Extended Panels ---
        "panels.slots" => {
            let slots: Vec<Value> = BUILTIN_SLOTS
                .iter()
                .map(|&slot| {
                    let (surface, zone) = slot.split_once('.').unwrap_or((slot, ""));
                    json!({
                        "slot": slot,
                        "surface": surface,
                        "zone": zone,
                        "protected": is_protected_surface(slot),
                    })
                })
                .collect();
            Ok(json!(slots))
        }
        "panels.listRegistered" => {
            let mut out = Vec::new();
            for &id in PANELS.iter() {
                let docked_at = cp.editor.layout.find(id).map(|(di, _, _)| {
                    cp.editor.layout.docks[di].id.clone()
                });
                let floating = cp.editor.chrome.floating_panels.contains_key(id);
                let replaced_by = cp.panel_replacements.get(id).cloned();
                out.push(json!({
                    "id": id,
                    "builtin": true,
                    "protected": is_protected_surface(id) || id == "settings" || id == "viewer",
                    "dock": docked_at,
                    "floating": floating,
                    "replacedBy": replaced_by,
                }));
            }
            Ok(json!(out))
        }
        "panels.replace" => {
            let builtin_id = req_str(args, "builtinId")?;
            let replacement_id = req_str(args, "replacementId")?;
            if builtin_id.eq_ignore_ascii_case("settings") || is_protected_surface(&builtin_id) {
                return Err(Error::invalid(format!(
                    "Surface {builtin_id} is protected and cannot be replaced"
                )));
            }
            cp.panel_replacements
                .insert(builtin_id.clone(), replacement_id.clone());
            Ok(json!({
                "builtinId": builtin_id,
                "replacementId": replacement_id,
                "replaced": true,
            }))
        }
        "panels.restore" => {
            let builtin_id = req_str(args, "builtinId")?;
            let previous = cp.panel_replacements.remove(&builtin_id);
            Ok(json!({
                "builtinId": builtin_id,
                "restored": true,
                "previousReplacement": previous,
            }))
        }
        "panels.inspectTree" => {
            let panel_id = req_str_any(args, &["panelId", "id"])?;
            if panel_id.eq_ignore_ascii_case("settings") || is_protected_surface(&panel_id) {
                return Err(Error::invalid(format!(
                    "Surface {panel_id} is protected and cannot be inspected"
                )));
            }
            let max_depth = args
                .get("maxDepth")
                .and_then(Value::as_u64)
                .map(|n| n.clamp(1, 32) as usize)
                .unwrap_or(6);
            let docked_at = cp
                .editor
                .layout
                .find(&panel_id)
                .map(|(di, _, _)| cp.editor.layout.docks[di].id.clone());
            let floating = cp.editor.chrome.floating_panels.contains_key(&panel_id);
            let replaced_by = cp.panel_replacements.get(&panel_id).cloned();
            let header_override = cp.editor.chrome.panel_headers.get(&panel_id);
            let matching_slots: Vec<Value> = BUILTIN_SLOTS
                .iter()
                .filter(|slot| {
                    let surface = slot.split_once('.').map_or(**slot, |(s, _)| s);
                    surface.eq_ignore_ascii_case(&panel_id)
                        || (panel_id == "layer-effects" && surface == "layerEffects")
                        || (panel_id == "fxbrowser" && surface == "effects")
                })
                .map(|&slot| {
                    json!({
                        "id": format!("slot:{slot}"),
                        "kind": "slot",
                        "slot": slot,
                        "children": [],
                    })
                })
                .collect();
            let children = if max_depth > 1 {
                matching_slots
            } else {
                Vec::new()
            };
            let node_count = 1 + children.len();
            Ok(json!({
                "panelId": panel_id,
                "maxDepth": max_depth,
                "headless": true,
                "dock": docked_at,
                "floating": floating,
                "replacedBy": replaced_by,
                "nodeCount": node_count,
                "tree": {
                    "id": format!("panel:{panel_id}"),
                    "kind": "panel",
                    "panelId": panel_id,
                    "title": header_override.and_then(|h| h.title.as_deref()),
                    "hiddenHeader": header_override.and_then(|h| h.hidden).unwrap_or(false),
                    "children": children,
                },
            }))
        }

        // --- Agent Tools (extension-registered commands/tools) ---
        "agentTools.list" => Ok(json!([])),
        "agentTools.call" => {
            let name = req_str_any(args, &["name", "command", "id"])?;
            if is_protected_agent_tool(&name) {
                return Err(Error::invalid(format!(
                    "Agent tool or command \"{name}\" is protected and cannot be invoked"
                )));
            }
            let call_args = args.get("args").cloned().unwrap_or_else(|| json!([]));
            Ok(json!({
                "ok": false,
                "ran": false,
                "headless": true,
                "name": name,
                "args": call_args,
                "reason": format!("No live extension host attached to invoke agent tool \"{name}\""),
            }))
        }

        // --- Controls & Liquid Glass ---
        "controls.inventory" => Ok(cp.editor.controls_inventory()),
        "controls.get" => {
            let target = opt_str(args, "target")?;
            Ok(cp.editor.controls_get(target.as_deref()))
        }
        "controls.set" => {
            let target = req_str(args, "target")?;
            let style = args
                .get("style")
                .filter(|v| !v.is_null())
                .ok_or_else(|| Error::invalid("controls.set requires style object"))?;
            cp.editor
                .controls_set(&target, style)
                .map_err(Error::invalid)
        }
        "controls.setMany" => {
            let styles = args
                .get("styles")
                .or_else(|| args.get("map"))
                .unwrap_or(args);
            cp.editor
                .controls_set_many(styles)
                .map_err(Error::invalid)
        }
        "controls.preset" => {
            let name = req_str_any(args, &["name", "preset", "id"])?;
            cp.editor.controls_preset(&name).map_err(Error::invalid)
        }
        "controls.mount" => {
            let target = req_str(args, "target")?;
            let spec = args
                .get("spec")
                .or_else(|| args.get("component"))
                .filter(|v| !v.is_null())
                .ok_or_else(|| Error::invalid("controls.mount requires component spec"))?;
            let mode = opt_str(args, "mode")?;
            cp.editor
                .controls_mount(&target, spec, mode.as_deref())
                .map_err(Error::invalid)
        }
        "controls.unmount" => {
            let target = req_str(args, "target")?;
            cp.editor.controls_unmount(&target).map_err(Error::invalid)
        }
        "controls.reset" => {
            let target = opt_str(args, "target")?;
            cp.editor
                .controls_reset(target.as_deref())
                .map_err(Error::invalid)
        }

        _ => Err(Error::invalid(format!("Unknown control plane op: {op}"))),
    }
}

fn tool_get_value(cp: &SessionControlPlane) -> Value {
    let variant = if cp.editor.active_tool == "toolShape" || cp.editor.active_tool == "shape" {
        Some(cp.editor.active_shape_variant.as_str())
    } else {
        None
    };
    json!({
        "tool": cp.editor.active_tool,
        "variant": variant,
        "shapeVariant": cp.editor.active_shape_variant,
        "defaults": defaults_json(&cp.tool_defaults),
    })
}

fn defaults_json(d: &ToolDefaults) -> Value {
    json!({
        "text": {
            "font": d.text.font,
            "weight": d.text.weight,
            "size": d.text.size,
            "color": d.text.color,
            "italic": d.text.italic,
            "align": d.text.align,
            "tracking": d.text.tracking,
            "leading": d.text.leading,
        },
        "shape": {
            "variant": d.shape.variant,
            "fill": d.shape.fill,
            "stroke": d.shape.stroke,
            "strokeWidth": d.shape.stroke_width,
            "cornerRadius": d.shape.corner_radius,
            "sides": d.shape.sides,
        },
        "pen": {
            "stroke": d.pen.stroke,
            "strokeWidth": d.pen.stroke_width,
            "fill": d.pen.fill,
            "closed": d.pen.closed,
        }
    })
}

fn layout_json(editor: &EditorControlPlane) -> Value {
    let mut spec = editor.layout_spec();
    if let Some(obj) = spec.as_object_mut() {
        obj.insert("fullWidthBottom".into(), json!(editor.layout.full_width_bottom));
        if let Some(fb) = obj.get("flex_bases").cloned() {
            obj.insert("flexBases".into(), fb);
        }
        if let Some(fp) = obj.get("floating_panels").cloned() {
            obj.insert("floatingPanels".into(), fp.clone());
            obj.insert("floating".into(), fp);
        }
        if let Some(mp) = obj.get("maximized_panel").cloned() {
            obj.insert("maximizedPanel".into(), mp.clone());
            obj.insert("maximized".into(), mp);
        }
    }
    spec
}

fn move_panel_to_dock(
    editor: &mut EditorControlPlane,
    panel: &str,
    dock: &str,
    _index: Option<usize>,
) -> Result<()> {
    if panel.eq_ignore_ascii_case("settings") {
        return Err(Error::invalid("settings panel is protected"));
    }
    if panel == "viewer" && dock != "center" {
        return Err(Error::invalid("viewer must remain in center dock"));
    }
    let _ = editor.chrome.floating_panels.remove(panel);
    if editor.layout.find(panel).is_some() {
        let edge = match dock {
            "left" => pm_shell::layout::Edge::Left,
            "right" => pm_shell::layout::Edge::Right,
            "top" => pm_shell::layout::Edge::Top,
            "bottom" => pm_shell::layout::Edge::Bottom,
            _ => return Err(Error::invalid(format!("Unknown target dock: {dock}"))),
        };
        editor
            .layout
            .move_panel_to(panel, pm_shell::layout::DropTarget::Edge(edge))
            .map_err(|e| Error::invalid(e.to_string()))?;
    } else if matches!(dock, "left" | "right" | "bottom" | "top") {
        editor.dock_floating(panel, dock).map_err(Error::invalid)?;
    } else {
        return Err(Error::invalid(format!("Unknown target dock: {dock}")));
    }
    sync_workspace(editor);
    Ok(())
}

fn sync_workspace(editor: &mut EditorControlPlane) {
    let id = editor.active_workspace_id.clone();
    if let Some(slot) = editor
        .workspaces
        .iter_mut()
        .find(|r| pm_shell::workspace::record_id(r) == Some(id.as_str()))
    {
        let mut updated = pm_shell::workspace::write(&editor.layout, slot);
        if editor.chrome.floating_panels.is_empty() {
            if let Some(obj) = updated.as_object_mut() {
                obj.remove("floatingPanels");
            }
        } else {
            updated["floatingPanels"] = json!(editor.chrome.floating_panels);
        }
        *slot = updated;
    }
}

fn clashes_json(clashes: &[keymap::Clash]) -> Value {
    json!(
        clashes
            .iter()
            .map(|c| json!({
                "chord": c.chord,
                "commands": c.commands.iter().map(|(cmd, a)| json!({ "command": cmd, "args": a })).collect::<Vec<_>>(),
                "menu": c.menu,
            }))
            .collect::<Vec<_>>()
    )
}

fn theme_mode_str(theme: &ThemeOverride) -> Option<&str> {
    theme.mode.as_deref()
}

fn theme_get_value(theme: &ThemeOverride) -> Result<Value> {
    let dark = theme
        .resolve(Scheme::Dark, Accessibility::default())
        .map_err(|e| Error::invalid(e.0))?;
    let schema = theme
        .schema(Scheme::Dark, Accessibility::default())
        .map_err(|e| Error::invalid(e.0))?;
    Ok(json!({
        "mode": theme_mode_str(theme),
        "dark": theme.dark_tokens,
        "light": theme.light_tokens,
        "customCss": theme.custom_css,
        "resolvedDark": {
            "window": dark.colors.window,
            "panel": dark.colors.panel,
            "accent": dark.colors.accent,
            "separator": dark.colors.separator,
            "text": dark.colors.text,
            "textMuted": dark.colors.muted,
        },
        "schemaCount": schema.len(),
    }))
}

fn toolbar_json(t: &ToolbarOverride) -> Value {
    t.to_camel_json()
}

fn status_bar_json(s: &StatusBarOverride) -> Value {
    s.to_camel_json()
}

fn parse_scheme(s: Option<&str>) -> Result<Option<Scheme>> {
    match s {
        None => Ok(None),
        Some("dark") => Ok(Some(Scheme::Dark)),
        Some("light") => Ok(Some(Scheme::Light)),
        Some(other) => Err(Error::invalid(format!("Unknown scheme: {other}"))),
    }
}

fn parse_keys(v: Option<&Value>) -> Result<Vec<String>> {
    match v {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(vec![s.trim().to_owned()]),
        Some(Value::Array(arr)) => {
            let out: Vec<String> = arr
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_owned()))
                .filter(|s| !s.is_empty())
                .collect();
            if out.is_empty() {
                Err(Error::invalid("Expected at least one key chord"))
            } else {
                Ok(out)
            }
        }
        _ => Err(Error::invalid("Expected keys string or string[]")),
    }
}

fn list_system_fonts() -> Vec<String> {
    static FONTS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    FONTS
        .get_or_init(|| {
            #[cfg(target_os = "macos")]
            let mut names = if let Some(reg) = pm_text::registry::CoreTextRegistry::try_new() {
                reg.family_names()
            } else {
                let mut families: Vec<String> = pm_text::system_fonts::available_files()
                    .into_iter()
                    .filter_map(|p| {
                        p.file_stem()
                            .and_then(|s| s.to_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    })
                    .collect();
                for standard in ["Inter", "SF Pro Display", "Helvetica Neue", "Arial", "Menlo"] {
                    families.push(standard.to_owned());
                }
                families
            };
            #[cfg(not(target_os = "macos"))]
            let mut names = vec![
                "Inter".into(),
                "SF Pro Display".into(),
                "Helvetica Neue".into(),
                "Arial".into(),
                "Menlo".into(),
            ];
            names.sort();
            names.dedup();
            names
        })
        .clone()
}

fn measure_font(args: &Value) -> Result<Value> {
    let text = args["text"]
        .as_str()
        .ok_or_else(|| Error::invalid("fonts.measure requires text"))?;
    let font = args["font"].as_str().unwrap_or("Inter");
    let size = args["size"].as_f64().filter(|n| n.is_finite() && *n > 0.0).unwrap_or(16.0);
    let line_height = args["lineHeight"]
        .as_f64()
        .filter(|n| n.is_finite() && *n > 0.0)
        .unwrap_or(size * 1.25);
    let max_width = args["maxWidth"].as_f64().filter(|n| n.is_finite() && *n > 0.0);

    // Character-advance estimation scaled cleanly to font size; host services
    // can override with full CoreText/Parley shaping when mounted in GPUI.
    let avg_char_w = size * 0.54;
    let raw_lines: Vec<&str> = text.split('\n').collect();
    let mut width: f64 = 0.0;
    let mut line_count: usize = 0;
    for raw in raw_lines {
        let chars = raw.chars().count() as f64;
        let line_w = chars * avg_char_w;
        if let Some(mw) = max_width
            && line_w > mw
            && !raw.is_empty()
        {
            let wrapped = (line_w / mw).ceil().max(1.0) as usize;
            line_count += wrapped;
            width = width.max(mw);
        } else {
            line_count += 1;
            width = width.max(line_w);
        }
    }
    let line_count = line_count.max(1);
    let height = (line_count as f64) * line_height;
    let ascent = size * 0.8;
    let descent = size * 0.2;
    Ok(json!({
        "font": font,
        "size": size,
        "width": (width * 100.0).round() / 100.0,
        "height": (height * 100.0).round() / 100.0,
        "ascent": (ascent * 100.0).round() / 100.0,
        "descent": (descent * 100.0).round() / 100.0,
        "lineHeight": (line_height * 100.0).round() / 100.0,
        "lines": line_count,
    }))
}

fn opt_str(v: &Value, key: &str) -> Result<Option<String>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(Error::invalid(format!("{key} must be a string"))),
    }
}

fn req_str(v: &Value, key: &str) -> Result<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| Error::invalid(format!("{key} is required")))
}

fn req_str_any(v: &Value, keys: &[&str]) -> Result<String> {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(s.to_owned());
        }
    }
    Err(Error::invalid(format!("{} is required", keys.join(" or "))))
}

fn req_num(v: &Value, key: &str) -> Result<f64> {
    v.get(key)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .ok_or_else(|| Error::invalid(format!("{key} must be a finite number")))
}

fn num_f(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn node_str(n: Option<&Node>) -> Option<&str> {
    match n?.kind() {
        NodeKind::String(s) => s.as_str(),
        _ => None,
    }
}

fn node_num(n: Option<&Node>) -> Option<f64> {
    match n?.kind() {
        NodeKind::Number(v) => Some(*v),
        _ => None,
    }
}

fn is_protected_agent_tool(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if is_protected_surface(&lower) {
        return true;
    }
    const PROTECTED_PREFIXES: &[&str] = &[
        "settings.",
        "settings:",
        "system.",
        "system:",
        "auth.",
        "auth:",
        "security.",
        "account.",
        "credentials.",
        "consent.",
        "recovery.",
        "toolbar.settings",
        "app.quit",
        "app.close",
        "window.close",
        "macos.",
    ];
    if PROTECTED_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    matches!(
        lower.as_str(),
        "quit"
            | "exit"
            | "closewindow"
            | "closetab"
            | "closeproject"
            | "newwindow"
            | "newtab"
            | "movetabtonewwindow"
            | "checkforupdates"
            | "opensettings"
            | "preferences"
            | "bringsignins"
            | "bringworkspace"
            | "contactsupport"
            | "undo"
            | "redo"
    )
}

fn is_mutating_control_op(op: &str) -> bool {
    !op.ends_with(".get")
        && !op.ends_with(".list")
        && !matches!(
            op,
            "tools.getDefaults"
                | "workspace.export"
                | "workspace.exportJson"
                | "keymap.presets"
                | "keymap.listCommands"
                | "keymap.conflicts"
                | "fonts.measure"
                | "panels.slots"
                | "panels.listRegistered"
                | "panels.inspectTree"
                | "agentTools.list"
                | "controls.inventory"
                | "media.wait"
                | "script.help"
                | "ui.tree"
                | "theme.schema"
        )
}

#[allow(dead_code)]
fn _keep_map_import(_: Map<String, Value>) {}

/// Mutating ops that change what the person sees in the window (layout,
/// chrome, controls, theme, workspaces, panel replacement, timeline UI).
/// Keymap, tool and viewport ops change behaviour, not the interface.
pub(crate) fn is_visible_ui_op(op: &str) -> bool {
    is_mutating_control_op(op)
        && [
            "controls.",
            "chrome.",
            "theme.",
            "layout.",
            "workspace.",
            "panels.",
            "timelineUi.",
        ]
        .iter()
        .any(|prefix| op.starts_with(prefix))
}

#[cfg(test)]
mod visible_ui_ops {
    use super::{is_visible_ui_op, TimelineChromeState};
    #[test]
    fn timeline_chrome_state_reads_new_styles_and_existing_magnetic_fields() {
        let mut tl = pm_shell::control_plane::TimelineChromeOverride::default();
        tl.apply_checked(&serde_json::json!({
            "clipColors":{"text":"#123456"}, "clipColorMode":"label",
            "timecodeSize":24, "showHeaders":false, "magneticStyle":true
        })).unwrap();
        let state = serde_json::to_value(TimelineChromeState::from_override(&tl)).unwrap();
        for key in ["clipColors", "clipColorMode", "timecodeSize", "showHeaders", "magneticStyle", "gutterWidth"] {
            assert_eq!(state[key], tl.to_camel_json()[key], "{key}");
        }
    }
    #[test]
    fn interface_mutations_count_reads_and_behaviour_do_not() {
        for op in ["controls.set", "chrome.toolbar.set", "theme.patch", "layout.set", "workspace.applyPreset", "panels.replace", "timelineUi.set"] {
            assert!(is_visible_ui_op(op), "{op}");
        }
        for op in ["controls.inventory", "layout.get", "workspace.list", "keymap.bind", "tools.set", "viewport.set", "panels.slots", "extensions.staging"] {
            assert!(!is_visible_ui_op(op), "{op}");
        }
    }
}
