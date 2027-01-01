//! Headless timeline model and native paint plans. No platform dependencies or JS.
//! Document writes are requests to the kernel; see docs/native/panels/timeline.md.
#![forbid(unsafe_code)]

pub mod agent_ink;
pub mod changes;
mod behaviour;
mod client;
pub mod footer;
pub mod graph_render;
mod interaction;
mod marquee;
pub mod render;
mod reveal;
mod row_selection;
mod session;
pub mod snap;
pub mod level;
pub mod waveform;
mod snapshot;
pub mod stagger;
pub mod tracks;
pub mod v4;
pub mod vector;
mod v4_actions;

pub use behaviour::*;
pub use client::{
    ClientError, KeyMovePreview, LayerPreviewFrame, PublicationView, TimelineClient,
    snapping_setting,
};
/// The person's timeline snapping (the magnet), one setting for every
/// project and both modes: absent or `true` snaps.
pub const SNAPPING_SETTING: &str = "timelineSnapping";
pub use interaction::*;
pub use marquee::*;
pub use reveal::{Disclosure, PropertyFacts, RevealState, RevealTarget};
pub use row_selection::RowSelection;
pub use snapshot::{Channel, Key, Layer, Row, RowId, TimelineIndex, Transition, Window};

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pm_kernel::{Call, Caller, Command, Published, Request, Selection, SelectionCall, WriteBody};

/// Presentation facts only. DESIGN-TODO(opus): render these through the frozen v4 API.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TimelineMode {
    #[default]
    Layers,
    Tracks,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GraphMode {
    #[default]
    Value,
    Speed,
}
/// What a drag on a clip does (Premiere's B N Y U, Final Cut's T): a trim
/// or move with Selection; the pro edits otherwise, in both timeline modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditTool {
    #[default]
    Selection,
    /// Click to split at the pointer; Shift splits all overlapping layers.
    Split,
    /// An edge drag ripples: what follows on the track moves with it.
    Ripple,
    /// An edge drag rolls the edit between two clips.
    Roll,
    /// A drag changes which source frames the clip shows.
    Slip,
    /// A drag moves the clip between its neighbours.
    Slide,
}
impl EditTool {
    pub const ALL: [(Self, &'static str); 6] = [
        (Self::Selection, "selection"),
        (Self::Split, "split"),
        (Self::Ripple, "ripple"),
        (Self::Roll, "roll"),
        (Self::Slip, "slip"),
        (Self::Slide, "slide"),
    ];
    /// The tool's name in its command (`ripple`).
    pub fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(t, _)| *t == self)
            .map_or("", |(_, n)| n)
    }
    /// The tool a command name stands for (`split`).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().find(|(_, n)| *n == name).map(|(t, _)| *t)
    }
    /// The tool's command (`timeline.tool:ripple`).
    pub fn command(self) -> String {
        format!("timeline.tool:{}", self.name())
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GraphDisplay {
    #[default]
    DopeSheet,
    Combined,
    Graph,
}

#[derive(Debug)]
struct CachedTrackLayout {
    index: Arc<TimelineIndex>,
    rows: Arc<Vec<Row>>,
    held: HashMap<String, reveal::Held>,
    focused_group: Option<String>,
    layout: Arc<tracks::Layout>,
}

/// The focused group id stored in the timeline's persisted UI state, if any.
pub fn focused_group_from_ui(ui: &pm_kernel::state::UiState) -> Option<&str> {
    ui.timeline
        .get("nativeModel")
        .and_then(|v| v.get("focusedGroup"))
        .and_then(pm_model::Value::as_str)
        .filter(|s| !s.is_empty())
}

/// Validates the focused group stored in `published.ui_state` against the active
/// composition in `published.snapshot`.
pub fn focused_group_for_published(published: &Published) -> Option<String> {
    let id = focused_group_from_ui(&published.ui_state)?;
    let root = published.snapshot.root()?;
    let layers = pm_kernel::model::list_layers(root, None);
    layers
        .iter()
        .any(|l| l.id == id && l.kind == "group")
        .then(|| id.to_owned())
}

/// Puts layers a person just made in the group they have open: outside it,
/// the timeline and the viewer would both leave them out.
pub fn into_open_group(published: &Published, layers: &[String], time: f64) -> Option<pm_kernel::Command> {
    let group = focused_group_for_published(published).filter(|_| !layers.is_empty())?;
    Some(pm_kernel::GroupCommand::MoveToGroup { layer_ids: layers.to_vec(), group: Some(group), time }.into())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimelineChrome {
    pub hide_type_badges: bool,
    pub toolbar_density: ToolbarDensity,
    pub columns: Option<Vec<String>>,
    pub show_column_headers: bool,
    /// `trackHeaders: "detailed"`: track headers as a pro editor draws them.
    pub detailed_track_headers: bool,
    /// `linkedAudio: true`: a video clip's own sound shows as a linked clip
    /// on an audio track under it, as track-based editors show it.
    pub linked_audio: bool,
    /// `magneticStyle: true`: V1 is a magnetic storyline (Final Cut):
    /// deleting its clips closes their gaps.
    pub magnetic: bool,
    /// `rulerTimecode: true`: the ruler labels in timecode (00:00:05:00).
    pub ruler_timecode: bool,
    /// The beat grid's beats and downbeats, in whole milliseconds
    /// (`chrome.timeline.beatGrid`).
    pub beats: Vec<u64>,
    pub downbeats: Vec<u64>,
    pub label_color_mode: bool,
    /// Per-kind overrides are independent even when two kinds share a default hue.
    pub clip_colors: HashMap<String, u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolbarDensity {
    #[default]
    Normal,
    Compact,
    Comfortable,
}

impl TimelineChrome {
    pub fn from_workspace(workspace: &pm_model::Value) -> Self {
        let chrome = workspace.get("chrome").and_then(|c| c.get("timeline"));
        let field = |name| chrome.and_then(|c| c.get(name));
        let toolbar_density = match field("toolbarDensity") {
            Some(pm_model::Value::String(value)) if value == "compact" => ToolbarDensity::Compact,
            Some(pm_model::Value::String(value)) if value == "comfortable" => ToolbarDensity::Comfortable,
            _ => ToolbarDensity::Normal,
        };
        let columns = match field("columns") {
            Some(pm_model::Value::Array(items)) => Some(
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
            ),
            _ => None,
        };
        let grid = field("beatGrid");
        let times = |key: &str| -> Vec<u64> {
            match grid.and_then(|g| g.get(key)) {
                Some(pm_model::Value::Array(items)) => items
                    .iter()
                    .filter_map(|v| v.as_f64())
                    .filter(|t| t.is_finite() && *t >= 0.)
                    .take(4000)
                    .map(|t| (t * 1000.).round() as u64)
                    .collect(),
                _ => vec![],
            }
        };
        Self {
            detailed_track_headers: matches!(field("trackHeaders"), Some(pm_model::Value::String(v)) if v == "detailed"),
            linked_audio: matches!(field("linkedAudio"), Some(pm_model::Value::Bool(true))),
            magnetic: matches!(field("magneticStyle"), Some(pm_model::Value::Bool(true))),
            ruler_timecode: matches!(field("rulerTimecode"), Some(pm_model::Value::Bool(true))),
            beats: times("beats"),
            downbeats: times("downbeats"),
            hide_type_badges: matches!(field("showTypeBadges"), Some(pm_model::Value::Bool(false))),
            toolbar_density,
            columns,
            show_column_headers: matches!(field("showColumnHeaders"), Some(pm_model::Value::Bool(true))),
            clip_colors: field("clipColors")
                .and_then(|v| v.as_object())
                .into_iter()
                .flatten()
                .filter_map(|(kind, value)| {
                    let hex = value.as_str()?.trim().trim_start_matches('#');
                    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return None;
                    }
                    Some((kind.to_string_lossy(), u32::from_str_radix(hex, 16).ok()?))
                })
                .collect(),
            label_color_mode: field("clipColorMode").and_then(|v| v.as_str()) == Some("label"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TimelineModel {
    pub chrome: TimelineChrome,
    pub index: Arc<TimelineIndex>,
    pub selection: Selection,
    /// Focused group layer id (double-clicked to edit like a composition).
    pub focused_group: Option<String>,
    /// Transient value field; never persisted as a reveal request.
    pub editing_property: Option<(String, String)>,
    pub mode: TimelineMode,
    pub graph_mode: GraphMode,
    pub graph_display: GraphDisplay,
    /// Curve focus survives layer/strip clicks (timeline.ts:3110,3704).
    pub graph_focus: Option<(String, String)>,
    /// Merge Selected Curves: the graph's curves drawn as the one motion
    /// they describe together. A view of the same keys, not saved.
    pub graph_merge: bool,
    /// The curves the graph showed for the last key selection (v1's
    /// `graphShown`): deselecting every key keeps them on screen.
    pub graph_shown: Vec<(String, String)>,
    pub reveal: RevealState,
    pub key_selection_active: bool,
    pub track_snap_disabled: bool,
    /// The timeline's edit tool; a session choice, not saved.
    pub edit_tool: EditTool,
    /// Hide Shy Layers: shy layers (and what a shy group holds) have no row.
    /// They still draw, play and export.
    pub hide_shy: bool,
    /// The timeline panel does not hold the keyboard: selected rows take
    /// the neutral selection fill, not the accent (PM-367).
    pub panel_blurred: bool,
    pub search: String,
    /// Optional per-session outline columns. None follows the workspace.
    pub visible_columns: Option<Vec<String>>,
    /// The transition selected on a clip's edge (its layer is selected
    /// too): Delete removes it. A view choice, not saved.
    pub transition: Option<(String, crate::render::Edge)>,
    /// The masks, effects, animators and properties selected by their rows.
    row_selection: RowSelection,
    pub property_labels: HashMap<(String, String), String>,
    pub(crate) anchor: Option<String>,
    rows: Arc<Vec<Row>>,
    // One real child track per visible control, with its group and display label.
    control_rows: Arc<HashMap<RowId, (String, String)>>,
    row_positions: Arc<HashMap<RowId, usize>>,
    layer_positions: Arc<Vec<Option<usize>>>,
    track_layout: Arc<std::sync::Mutex<Option<CachedTrackLayout>>>,
    track_outline: Arc<std::sync::Mutex<Option<Arc<v4::TrackOutline>>>>,
    pub rebuilds: u64,
    /// Monotonic request, consumed once by the native scroll host.
    pub reveal_serial: u64,
    pub reveal_target: Option<RevealTarget>,
    /// The published timeline UI last restored. The native tracks and the
    /// outline each hold a model; a disclosure one publishes reaches the other.
    ui_seen: Option<Arc<pm_model::json::Value>>,
    history_applied: usize,
    history_entries: usize,
}

impl TimelineModel {
    /// Lane packing depends on the immutable index and the held lane assignments.
    /// Model clones used by the canvas and outline share the packed result.
    pub fn track_layout(&self) -> Arc<tracks::Layout> {
        let focus = self.active_focused_group().map(str::to_owned);
        let mut cached = self.track_layout.lock().unwrap();
        if let Some(entry) = &*cached
            && Arc::ptr_eq(&entry.index, &self.index)
            && Arc::ptr_eq(&entry.rows, &self.rows)
            && entry.held == self.reveal.held
            && entry.focused_group == focus
        {
            return entry.layout.clone();
        }
        let layout = Arc::new(tracks::layout_focused(
            &self.index,
            &self.reveal,
            focus.as_deref(),
        ));
        *cached = Some(CachedTrackLayout {
            index: self.index.clone(),
            rows: self.rows.clone(),
            held: self.reveal.held.clone(),
            focused_group: focus,
            layout: layout.clone(),
        });
        layout
    }

    /// The currently focused group layer id, if it still exists as a group in
    /// the active composition.
    pub fn active_focused_group(&self) -> Option<&str> {
        let id = self.focused_group.as_deref()?;
        self.index
            .layer(id)
            .is_some_and(|l| l.kind == "group")
            .then_some(id)
    }

    /// Outermost-to-innermost chain of focused groups (empty when viewing the
    /// whole composition).
    pub fn focused_group_chain(&self) -> Vec<&Layer> {
        let Some(mut cur) = self.active_focused_group() else {
            return Vec::new();
        };
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        while seen.insert(cur) {
            let Some(layer) = self.index.layer(cur) else {
                break;
            };
            if layer.kind != "group" {
                break;
            }
            chain.push(layer);
            match layer.group.as_deref() {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        chain.reverse();
        chain
    }

    /// Focus a group layer like a composition (`None` returns to the active
    /// composition root).
    pub fn set_focused_group(&mut self, group: Option<String>) -> Result<(), ModelError> {
        if let Some(id) = group.as_deref()
            && !self.index.layer(id).is_some_and(|l| l.kind == "group")
        {
            return Err(ModelError::UnknownId(id.into()));
        }
        self.focused_group = group;
        self.rebuild_rows();
        Ok(())
    }

    pub fn follows_publication(&self, published: &Published) -> bool {
        self.follows_snapshot(&published.snapshot)
            && self.ui_seen.as_ref().is_some_and(|seen| {
                Arc::ptr_eq(seen, &published.ui_state.timeline)
                    || crate::session::same_model_ui(seen, &published.ui_state.timeline)
            })
            && self.selection == published.selection
            && self.chrome == TimelineChrome::from_workspace(&published.workspace)
    }

    fn follows_snapshot(&self, snapshot: &pm_kernel::Snapshot) -> bool {
        self.index.source.as_ref().is_some_and(|s| {
            s.doc_id == snapshot.doc_id
                && s.revision == snapshot.revision
                && s.document.edition() == snapshot.document.edition()
        })
    }

    /// Consume immutable publication; selection/transport-only changes never scan rows.
    pub fn sync(&mut self, published: &Published) {
        let new_document = self.index.doc_id != published.snapshot.doc_id;
        let changed = !self.follows_snapshot(&published.snapshot);
        let same_composition =
            !new_document && (!changed || self.index.comp_id == published.snapshot.open_comp());
        if new_document {
            *self = Self::default();
        }
        self.chrome = TimelineChrome::from_workspace(&published.workspace);
        let selection_changed = self.selection.layers() != published.selection.layers();
        let keys_changed = self.selection.keys() != published.selection.keys()
            || self.selection.key_layers() != published.selection.key_layers();
        let selection_step = !changed
            && self.history_applied != published.history.applied
            && self.history_entries == published.history.entries;
        self.history_applied = published.history.applied;
        self.history_entries = published.history.entries;
        if self.selection != published.selection {
            self.selection = published.selection.clone();
        }
        if selection_changed || keys_changed {
            self.follow_row_selection();
        }
        let previous = (changed && same_composition).then(|| self.index.clone());
        let agent_edit = changed
            && published.changes.last().is_some_and(|change| {
                if change.revision != published.revision() {
                    return false;
                }
                use pm_kernel::{ChangeCause, commands::Origin};
                matches!(
                    change.cause,
                    ChangeCause::Write {
                        origin: Origin::Agent | Origin::Mcp,
                        ..
                    } | ChangeCause::Edit {
                        origin: Origin::Agent | Origin::Mcp,
                        ..
                    }
                )
            });
        let entry = published.entry.as_ref().map(|e| e.id);
        if entry != self.reveal.entry || entry.is_none() {
            self.reveal.entry = entry;
            self.reveal.revealed_in_entry.clear();
        }
        let mut rows_changed = false;
        if changed {
            // Tracks mode: the lanes shown now hold through whatever changed
            // the document (the timeline, a menu, Properties, an agent).
            if self.mode == TimelineMode::Tracks && same_composition {
                self.reveal.held = crate::tracks::shown(&self.index, &self.reveal);
            } else {
                self.reveal.held.clear();
            }
            if !same_composition {
                self.focused_group = None;
            }
            self.index = TimelineIndex::shared(&published.snapshot, &self.index);
            if self.focused_group.is_some() && self.active_focused_group().is_none() {
                self.focused_group = None;
            }
            rows_changed = previous
                .as_ref()
                .is_none_or(|old| !self.index.shares_hierarchy(old));
            // An animator can be added from either the timeline or Properties.
            // Only reveal it on a layer that the user already has open.
            if let Some(old) = &previous {
                for after in self.index.layers.iter().filter(|l| l.kind == "text") {
                    let id = &after.id;
                    let Some(before) = old.layer(id) else { continue };
                    if after.kind != before.kind || std::ptr::eq(before.text_animators(), after.text_animators()) { continue; }
                    rows_changed = true;
                    let exists = |l: &Layer, key: &str| l.text_animators().iter().any(|a|
                        snapshot::string(a.get("id")).as_deref() == Some(key));
                    self.reveal.open_animators.retain(|(layer, key)| layer != id || exists(after, key));
                    if let Some(key) = after.text_animators().iter().rev()
                        .filter_map(|a| snapshot::string(a.get("id"))).find(|key| !exists(before, key)) {
                        self.reveal.open_text.insert(id.clone());
                        self.reveal.active_animator = Some((id.clone(), key));
                    }
                }
            }
        }
        // A transition stays selected until a selection leaves out its layer,
        // or the layer no longer has it.
        if let Some((layer, edge)) = &self.transition
            && (selection_changed && !self.selection.contains(layer)
                || self
                    .index
                    .layer(layer)
                    .is_none_or(|l| l.transitions[*edge as usize].is_none()))
        {
            self.transition = None;
        }
        let rebuilds = self.rebuilds;
        if self
            .ui_seen
            .as_ref()
            .is_none_or(|seen| {
                !Arc::ptr_eq(seen, &published.ui_state.timeline)
                    && !crate::session::same_model_ui(seen, &published.ui_state.timeline)
            })
        {
            self.ui_seen = Some(published.ui_state.timeline.clone());
            self.restore_ui(&published.ui_state);
        }
        // Deleting the last selected key keeps key mode: a second Delete
        // must not remove its layer. Explicit selection changes and history
        // navigation still restore the mode from their selected keys.
        if selection_step || (keys_changed && (!changed || !self.selection.keys().is_empty())) {
            self.key_selection_active = !self.selection.keys().is_empty();
        }
        if let Some(previous) = previous {
            let mut added = Vec::new();
            let mut removed = Vec::new();
            let mut closed_empty_strip = false;
            for (i, layer) in self.index.layers.iter().enumerate() {
                if previous
                    .layers
                    .get(i)
                    .is_some_and(|old| Arc::ptr_eq(old, layer))
                {
                    continue;
                }
                let Some(old_layer) = previous.layer(&layer.id) else {
                    continue;
                };
                if std::ptr::eq(old_layer, layer.as_ref()) {
                    continue;
                }
                if layer.smart_group && !old_layer.smart_group {
                    // Conversion also closes a group previously opened in this session.
                    self.reveal.layers.remove(&layer.id);
                    rows_changed = true;
                }
                if self.rebuilds == rebuilds && !rows_changed {
                    rows_changed = self.layer_rows_changed(old_layer, layer);
                }
                // An older document can have an empty, open disclosure.
                // Adding a ready-animated effect or enabling a saved 3D
                // channel must not turn that into a visible strip.
                if !old_layer.has_keyframed_channels() && layer.has_keyframed_channels() {
                    let d = self.reveal.layers.entry(layer.id.clone()).or_insert_with(|| Disclosure {
                        collapsed: layer.collapsed,
                        group_collapsed: layer.group_collapsed,
                        paths: None,
                    });
                    if d.paths.is_none() && !d.collapsed {
                        d.collapsed = true;
                        closed_empty_strip = true;
                    }
                }
                // Reparenting and timing edits can generate keys to preserve
                // the layer's pose or the clip's boundary values.
                let structural_edit = old_layer.parent != layer.parent
                    || old_layer.group != layer.group
                    || old_layer.from != layer.from
                    || old_layer.duration != layer.duration;
                for channel in layer.channels() {
                    // New effect and mask channels may arrive with saved keys.
                    // Reveal only keys added to a channel already on this layer.
                    let Some(old) = old_layer.channel(&channel.path) else {
                        continue;
                    };
                    if channel.keys.is_empty() {
                        if !old.keys.is_empty() {
                            removed.push((layer.id.clone(), channel.path.clone()));
                        }
                        continue;
                    }
                    // A switch can insert a key on an already animated flag.
                    if structural_edit
                        || channel.path.starts_with("l.")
                        || channel.path.ends_with(".$enabled")
                        || channel.path == "c.audioMuted"
                        || !layer.channel_available(&channel.path)
                    {
                        continue;
                    }
                    if channel
                        .keys
                        .iter()
                        .zip(&old.keys)
                        .all(|(a, b)| a.id == b.id)
                        && channel.keys.len() == old.keys.len()
                    {
                        continue;
                    }
                    let old_keys: HashSet<_> = old.keys.iter().map(|key| key.id.as_str()).collect();
                    if channel.keys.iter().any(|key| !old_keys.contains(key.id.as_str())) {
                        added.push((layer.id.clone(), channel.path.clone()));
                    }
                }
            }
            let disclosure_changed = closed_empty_strip || !added.is_empty() || !removed.is_empty();
            // Keep the final diamond's row under the pointer without opening
            // anything on deletion. A later animated-only refresh replaces it.
            for (layer, path) in removed {
                let l = self.index.layer(&layer).unwrap();
                let d = self
                    .reveal
                    .layers
                    .entry(layer.clone())
                    .or_insert_with(|| Disclosure {
                        collapsed: l.collapsed,
                        group_collapsed: l.group_collapsed,
                        paths: None,
                    });
                let paths = d.paths.get_or_insert_with(|| {
                    l.channels()
                        .iter()
                        .filter(|c| !c.keys.is_empty())
                        .map(|c| c.path.clone())
                        .collect()
                });
                if !paths.contains(&path) {
                    self.reveal.retained_empty.insert((layer, path.clone()));
                    paths.push(path);
                }
            }
            for (layer, path) in added {
                self.reveal.retained_empty.remove(&(layer.clone(), path.clone()));
                // An agent can animate layers without taking over the user's
                // outline or changing which descendants are visible.
                if self.has_closed_group(&layer, agent_edit) {
                    continue;
                }
                if entry.is_some() && !self.reveal.revealed_in_entry.insert((layer.clone(), path.clone())) {
                    continue;
                }
                if self
                    .reveal
                    .layers
                    .get(&layer)
                    .is_some_and(|d| d.paths.is_some())
                {
                    let _ = self.include_paths(&layer, std::slice::from_ref(&path));
                } else {
                    let _ = self.open_property_rows(&layer, None);
                }
                self.reveal_serial += 1;
                self.reveal_target = Some(RevealTarget::Property { layer, path });
            }
            if disclosure_changed {
                self.rebuild_rows();
            }
        }
        if rows_changed && self.rebuilds == rebuilds {
            self.rebuild_rows();
        }
        if selection_changed && !agent_edit {
            let selected = self.selection.layers().to_vec();
            self.expand_ancestors(&selected);
        }
    }

    fn expand_ancestors(&mut self, layers: &[String]) {
        let mut seen = HashSet::new();
        let mut opened = false;
        for layer in layers {
            let mut at = self.index.layer(layer).and_then(|l| l.group.as_deref());
            while let Some(id) = at {
                let Some(group) = self.index.layer(id).filter(|_| seen.insert(id)) else {
                    break;
                };
                if let Some(disclosure) = self.reveal.layers.get_mut(id) {
                    opened |= disclosure.group_collapsed;
                    disclosure.group_collapsed = false;
                } else if group.group_collapsed {
                    self.reveal.layers.insert(
                        id.to_owned(),
                        Disclosure {
                            collapsed: group.collapsed,
                            group_collapsed: false,
                            paths: None,
                        },
                    );
                    opened = true;
                }
                at = group.group.as_deref();
            }
        }
        if opened {
            self.rebuild_rows();
        }
    }

    /// A layer picked in the viewer: its row comes into view (its groups
    /// open) in whichever mode the timeline shows. A row already in view keeps
    /// the scroll (`Scene::reveal_scroll`).
    pub fn scroll_to_layer(&mut self, layer: String) {
        if self.index.layer(&layer).is_none() {
            return;
        }
        self.expand_ancestors(std::slice::from_ref(&layer));
        self.reveal_serial += 1;
        self.reveal_target = Some(RevealTarget::Layer(layer));
    }
    /// Open the group chain even if the palette chose an already-selected layer.
    pub fn reveal_layer(&mut self, layer: String) {
        // Tracks show lanes and clips. The named layer has its own row in Layers.
        self.mode = TimelineMode::Layers;
        self.expand_ancestors(std::slice::from_ref(&layer));
        self.reveal_serial += 1;
        self.reveal_target = Some(RevealTarget::Layer(layer));
    }

    fn has_closed_group(&self, layer: &str, include_ordinary: bool) -> bool {
        let mut ancestor = self.index.layer(layer).and_then(|l| l.group.as_deref());
        let mut seen = HashSet::new();
        while let Some(id) = ancestor {
            if !seen.insert(id) {
                break;
            }
            let parent = self.index.layer(id);
            // Keying a published control keeps a closed Agent Group compact.
            if (include_ordinary || parent.is_some_and(|group| group.smart_group)) && self
                .reveal
                .layers
                .get(id)
                .map(|d| d.group_collapsed)
                .unwrap_or_else(|| parent.is_some_and(|group| group.group_collapsed))
            {
                return true;
            }
            ancestor = parent.and_then(|group| group.group.as_deref());
        }
        false
    }

    /// Changes to values and key times do not affect the visible outline.
    fn layer_rows_changed(&self, old: &Layer, new: &Layer) -> bool {
        if self.hide_shy && old.shy != new.shy {
            return true;
        }
        if (old.smart_group || new.smart_group) && !old.controls().eq(new.controls()) {
            return true;
        }
        let disclosure = self.reveal.layers.get(&new.id);
        if disclosure.is_none()
            && (old.collapsed != new.collapsed || old.group_collapsed != new.group_collapsed)
        {
            return true;
        }
        if !self.search.is_empty() {
            return true;
        }
        if disclosure.map_or(new.collapsed, |d| d.collapsed) {
            return false;
        }
        old.three_d != new.three_d
            || old.separate_dimensions != new.separate_dimensions
            || old.effects != new.effects
            || old.masks != new.masks
            || old.channels().len() != new.channels().len()
            || old.channels().iter().zip(new.channels()).any(|(a, b)| {
                a.path != b.path
                    || a.path_group() != b.path_group()
                    || a.keys.is_empty() != b.keys.is_empty()
            })
    }

    pub fn rebuild_rows(&mut self) {
        self.reveal.retained_empty.retain(|(layer, path)| {
            let collapsed = self.reveal.layers.get(layer).map(|d| d.collapsed)
                .unwrap_or_else(|| self.index.layer(layer).is_none_or(|l| l.collapsed));
            if collapsed {
                if let Some(paths) = self.reveal.layers.get_mut(layer).and_then(|d| d.paths.as_mut()) {
                    paths.retain(|p| p != path);
                }
            }
            !collapsed
        });
        let mut rows = Vec::with_capacity(self.rows.len());
        let mut layer_positions = vec![None; self.index.layers.len()];
        let mut row_positions = HashMap::new();
        let mut control_rows = HashMap::new();
        let roots = self
            .active_focused_group()
            .and_then(|id| self.index.layer_ordinal(id))
            .map_or_else(
                || self.index.root_ordinals(),
                |i| self.index.child_ordinals(i),
            );
        let mut stack: Vec<_> = roots.iter().rev().map(|i| (*i, 0)).collect();
        let mut seen = vec![false; self.index.layers.len()];
        let query = self.search.trim().to_lowercase();
        while let Some((i, depth)) = stack.pop() {
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            let layer = &self.index.layers[i];
            if self.hide_shy && layer.shy {
                continue;
            }
            let disclosure = self.reveal.layers.get(&layer.id);
            // A group stored open shows its own rows too, as opening it does.
            let collapsed = disclosure.map(|d| d.collapsed).unwrap_or(if layer.kind == "group" {
                layer.group_collapsed
            } else {
                layer.collapsed
            });
            let group_closed = disclosure
                .map(|d| d.group_collapsed)
                .unwrap_or(layer.group_collapsed);
            let kids =
                (!group_closed || !self.search.is_empty()).then(|| self.index.child_ordinals(i));
            // A closed layer with no search, or one that holds nothing, shows
            // its row alone.
            if query.is_empty()
                && (collapsed
                    || layer.kind != "text"
                        && layer.channels().is_empty()
                        && layer.masks.is_empty()
                        && layer.effects.is_empty()
                        && layer.audio_paths().is_empty()
                        && self.group_controls(layer).next().is_none())
            {
                layer_positions[i] = Some(rows.len());
                rows.push(Row {
                    id: RowId::Layer(layer.id.clone()),
                    depth,
                });
                if let Some(kids) = kids {
                    stack.extend(kids.iter().rev().map(|i| (*i, depth + 1)));
                }
                continue;
            }
            let sectioned = query.is_empty() && self.sectioned(layer);
            let name_matches =
                query.is_empty() || layer.name.to_string_lossy().to_lowercase().contains(&query);
            let controls = self
                .group_controls(layer)
                .filter(|(_, _, label)| name_matches || label.to_lowercase().contains(&query))
                .collect::<Vec<_>>();
            let show_controls = !controls.is_empty()
                && (!query.is_empty() || disclosure.is_none_or(|d| d.paths.is_none()));
            let mut properties = Vec::new();
            let scale = self.track_channels(&layer.id, "scale");
            let joined_scale = scale.len() >= 2;
            let first_scale = scale.first().map(|c| c.path.as_str());
            let position = self.track_channels(&layer.id, "position");
            let joined_position = !layer.separate_dimensions && position.len() >= 2;
            let anchor = self.track_channels(&layer.id, "anchor");
            let joined_anchor = anchor.len() >= 2;
            let first_anchor = anchor.first().map(|c| c.path.as_str());
            let first_position = position.first().map(|c| c.path.as_str());
            for channel in layer.channels() {
                if (show_controls && !sectioned) || !layer.channel_available(&channel.path) {
                    continue;
                }
                if joined_scale
                    && channel.path.starts_with("scale.")
                    && Some(channel.path.as_str()) != first_scale
                {
                    continue;
                }
                if joined_position
                    && channel.path.starts_with("position.")
                    && Some(channel.path.as_str()) != first_position
                {
                    continue;
                }
                if joined_anchor && channel.path.starts_with("anchor.")
                    && Some(channel.path.as_str()) != first_anchor
                {
                    continue;
                }
                let visible = (joined_anchor
                    && Some(channel.path.as_str()) == first_anchor
                    && anchor.iter().any(|c| self.property_visible(&layer.id, c)))
                    || (joined_position
                    && Some(channel.path.as_str()) == first_position
                    && position.iter().any(|c| self.property_visible(&layer.id, c)))
                    || self.property_visible(&layer.id, channel)
                    || (sectioned && Self::basic_transform(&channel.path))
                    || (joined_scale
                        && Some(channel.path.as_str()) == first_scale
                        && scale.iter().any(|c| self.property_visible(&layer.id, c)));
                if visible {
                    properties.push(
                        if joined_anchor && Some(channel.path.as_str()) == first_anchor {
                            "anchor".to_owned()
                        } else if joined_position && Some(channel.path.as_str()) == first_position {
                            "position".to_owned()
                        } else if joined_scale && Some(channel.path.as_str()) == first_scale {
                            "scale".to_owned()
                        } else {
                            channel.path.clone()
                        },
                    );
                }
            }
            // Keep the transform block together without disturbing the order
            // within an effect, mask, or custom property group.
            let transform_rank = |path: &str| match path {
                "anchor" | "anchor.x" | "anchor.y" | "anchor.z" => 0,
                "position" | "position.x" | "position.y" | "position.z" => 1,
                "scale" | "scale.x" | "scale.y" | "scale.z" => 2,
                "orientation" | "orientation.x" | "orientation.y" | "orientation.z" => 3,
                "rotation.x" | "rotation.y" | "rotation" => 4,
                "opacity" => 5,
                _ => 6,
            };
            let spatial = (joined_anchor || joined_position || joined_scale)
                && self.mode == TimelineMode::Layers;
            if spatial {
                properties.sort_by_key(|path| transform_rank(path));
            }
            let matching: Vec<_> = properties
                .iter()
                .filter(|_| !query.is_empty())
                .filter(|path| {
                    self.property_labels
                        .get(&(layer.id.clone(), (*path).clone()))
                        .map(String::as_str)
                        .or_else(|| {
                            self.index.channel(&layer.id, path)?.vertex_label()
                        })
                        .unwrap_or(path)
                        .to_lowercase()
                        .contains(&query)
                })
                .cloned()
                .collect();
            let include = name_matches || !matching.is_empty() || !controls.is_empty();
            if include {
                layer_positions[i] = Some(rows.len());
                rows.push(Row {
                    id: RowId::Layer(layer.id.clone()),
                    depth,
                });
                if !collapsed || !query.is_empty() {
                    let mut add = |id: RowId, depth: usize| {
                        // A control's row stands under its group only.
                        if !row_positions.contains_key(&id) {
                            row_positions.insert(id.clone(), rows.len());
                            rows.push(Row { id, depth });
                        }
                    };
                    let section = |section: &str| RowId::Section {
                        layer_id: layer.id.clone(),
                        section: section.into(),
                    };
                    if show_controls && sectioned {
                        add(section("controls"), depth + 1);
                        if self.section_open(&layer.id, "controls") {
                            for (child, path, label) in controls {
                                let id = RowId::Property {
                                    layer_id: child.into(),
                                    channel: path.into(),
                                };
                                control_rows
                                    .entry(id.clone())
                                    .or_insert_with(|| (layer.id.clone(), label.into()));
                                add(id, depth + 2);
                            }
                        }
                    } else if show_controls {
                        for (child, path, label) in controls {
                            let id = RowId::Property {
                                layer_id: child.into(),
                                channel: path.into(),
                            };
                            if row_positions.contains_key(&id) {
                                continue;
                            }
                            control_rows.insert(id.clone(), (layer.id.clone(), label.into()));
                            row_positions.insert(id.clone(), rows.len());
                            rows.push(Row {
                                id,
                                depth: depth + 1,
                            });
                        }
                    }
                    let group_transforms = spatial && query.is_empty()
                        && properties.iter().filter(|path| transform_rank(path) < 6).take(2).count() == 2;
                    // A text layer has its own disclosure above Transform. Property
                    // shortcuts and search keep their focused, flat results.
                    let text_open = query.is_empty() && self.reveal.open_text.contains(&layer.id);
                    if (group_transforms || sectioned || text_open) && layer.kind == "text" {
                        let id = RowId::Text(layer.id.clone());
                        row_positions.insert(id.clone(), rows.len());
                        rows.push(Row { id, depth: depth + 1 });
                        let content = ["c.text", "c.size", "c.tracking", "c.leading"];
                        let in_text = |p: &str| content.contains(&p) || p.starts_with("ta.");
                        properties.retain(|p| !in_text(p));
                        if self.reveal.open_text.contains(&layer.id) {
                            if self.index.channel(&layer.id, "c.text").is_some() {
                                let id = RowId::Property { layer_id: layer.id.clone(), channel: "c.text".into() };
                                row_positions.insert(id.clone(), rows.len());
                                rows.push(Row { id, depth: depth + 2 });
                            }
                            for node in layer.text_animators() {
                                let Some(animator) = snapshot::string(node.get("id")) else { continue };
                                let id = RowId::Animator { layer_id: layer.id.clone(), animator: animator.clone() };
                                row_positions.insert(id.clone(), rows.len());
                                rows.push(Row { id, depth: depth + 2 });
                                if self.reveal.open_animators.contains(&(layer.id.clone(), animator.clone())) {
                                    let prefix = format!("ta.{animator}.");
                                    for c in layer.channels().iter().filter(|c| c.path.starts_with(&prefix)) {
                                        let id = RowId::Property { layer_id: layer.id.clone(), channel: c.path.clone() };
                                        row_positions.insert(id.clone(), rows.len());
                                        rows.push(Row { id, depth: depth + 3 });
                                    }
                                }
                            }
                        }
                    }
                    // Masks, Effects, Transform and Audio, in that order,
                    // under whatever else of the layer has keys.
                    let mut transforms = Vec::new();
                    if sectioned {
                        properties.retain(|path| {
                            let transform = transform_rank(path) < 6;
                            if transform && layer.kind != "audio" {
                                transforms.push(path.clone());
                            }
                            !transform && layer.sections_of(path).is_empty()
                        });
                    }
                    let mut current_section = None;
                    for path in if !query.is_empty() && !matching.is_empty() {
                        matching
                    } else {
                        properties
                    } {
                        if !control_rows.is_empty()
                            && control_rows.contains_key(&RowId::Property {
                                layer_id: layer.id.clone(),
                                channel: path.clone(),
                            })
                        {
                            continue;
                        }
                        let transform = group_transforms && transform_rank(&path) < 6;
                        let section = if transform {
                            Some(RowId::Transform(layer.id.clone()))
                        } else { self.index.channel(&layer.id, &path)
                            .and_then(|channel| channel.path_group())
                            .map(|group| RowId::Path {
                                layer_id: layer.id.clone(),
                                path: group.to_owned(),
                            })
                            .or_else(|| {
                                layer
                                    .effects
                                    .iter()
                                    .find(|(id, _)| path.starts_with(&format!("{id}.")))
                                    .map(|(id, _)| RowId::Effect {
                                        layer_id: layer.id.clone(),
                                        effect: id.clone(),
                                    })
                            }) };
                        if section != current_section
                            && let Some(id) = &section
                        {
                            row_positions.insert(id.clone(), rows.len());
                            rows.push(Row {
                                id: id.clone(),
                                depth: depth + 1,
                            });
                        }
                        let property_depth = depth + if section.is_some() { 2 } else { 1 };
                        current_section = section;
                        if transform && self.reveal.folded_transforms.contains(&layer.id) {
                            continue;
                        }
                        let id = RowId::Property {
                            layer_id: layer.id.clone(),
                            channel: path,
                        };
                        row_positions.insert(id.clone(), rows.len());
                        rows.push(Row {
                            id,
                            depth: property_depth,
                        });
                    }
                    if sectioned {
                        let mut add = |id: RowId, depth: usize| {
                            if !row_positions.contains_key(&id) {
                                row_positions.insert(id.clone(), rows.len());
                                rows.push(Row { id, depth });
                            }
                        };
                        let section = |section: &str| RowId::Section {
                            layer_id: layer.id.clone(),
                            section: section.into(),
                        };
                        let property = |channel: &str| RowId::Property {
                            layer_id: layer.id.clone(),
                            channel: channel.into(),
                        };
                        for (name, items) in [
                            ("masks", layer.masks.iter().map(|id| format!("mask:{id}")).collect::<Vec<_>>()),
                            ("effects", layer.effects.iter().map(|(id, _)| format!("fx:{id}")).collect()),
                        ] {
                            if items.is_empty() {
                                continue;
                            }
                            add(section(name), depth + 1);
                            if !self.section_open(&layer.id, name) {
                                continue;
                            }
                            for item in items {
                                add(section(&item), depth + 2);
                                if self.section_open(&layer.id, &item) {
                                    for c in layer.channels().iter().filter(|c| {
                                        // A point of a mask's path shows once it moves.
                                        (!c.vector_path() || !c.keys.is_empty())
                                            && !c.path.ends_with(".$enabled")
                                            && layer.sections_of(&c.path).last() == Some(&item)
                                    }) {
                                        add(property(&c.path), depth + 3);
                                    }
                                }
                            }
                        }
                        if !transforms.is_empty() {
                            add(RowId::Transform(layer.id.clone()), depth + 1);
                            if !self.reveal.folded_transforms.contains(&layer.id) {
                                for path in &transforms {
                                    add(property(path), depth + 2);
                                }
                            }
                        }
                        if !layer.audio_paths().is_empty() {
                            add(section("audio"), depth + 1);
                            if self.section_open(&layer.id, "audio") {
                                for path in layer.audio_paths() {
                                    add(property(path), depth + 2);
                                }
                            }
                        }
                    }
                }
            }
            if let Some(kids) = kids {
                stack.extend(kids.iter().rev().map(|i| (*i, depth + 1)));
            }
        }
        self.control_rows = Arc::new(control_rows);
        self.row_positions = Arc::new(row_positions);
        self.layer_positions = Arc::new(layer_positions);
        self.rows = Arc::new(rows);
        self.rebuilds += 1;
        self.keep_shown_rows();
    }

    /// Ordinal virtualisation: O(window), no pixel/row-height choices. Empty/out-of-range safe.
    pub fn window(&self, start: usize, count: usize, overscan: usize) -> Window<'_> {
        let start = start.min(self.rows.len());
        let first = start.saturating_sub(overscan);
        let end = start
            .saturating_add(count)
            .saturating_add(overscan)
            .min(self.rows.len());
        Window {
            total: self.rows.len(),
            first,
            rows: &self.rows[first..end],
        }
    }
    pub fn set_search(&mut self, query: impl Into<String>) {
        self.search = query.into();
        self.rebuild_rows();
    }
    pub fn track_channels(&self, layer: &str, path: &str) -> Vec<&Channel> {
        let three_d = self.index.layer(layer).is_some_and(|l| l.three_d);
        if path == "position" {
            ["position.x", "position.y", "position.z"]
                .iter()
                .filter(|p| **p != "position.z" || three_d)
                .filter_map(|p| self.index.channel(layer, p))
                .collect()
        } else if path == "scale" {
            ["scale.x", "scale.y", "scale.z"]
                .iter()
                .filter(|p| **p != "scale.z" || three_d)
                .filter_map(|c| self.index.channel(layer, c))
                .collect()
        } else if path == "anchor" {
            ["anchor.x", "anchor.y", "anchor.z"]
                .iter()
                .filter(|p| **p != "anchor.z" || three_d)
                .filter_map(|c| self.index.channel(layer, c))
                .collect()
        } else if path == "orientation" && three_d {
            ["orientation.x", "orientation.y", "orientation.z"]
                .iter()
                .filter_map(|c| self.index.channel(layer, c))
                .collect()
        } else {
            self.index.channel(layer, path).into_iter().collect()
        }
    }
    fn group_controls<'a>(
        &'a self,
        group: &'a Layer,
    ) -> impl Iterator<Item = (&'a str, &'a str, &'a str)> {
        group.controls().filter(move |&(id, path, _)| {
            self.index.layer(id).is_some_and(|child| {
                child.channel_available(path)
                    && self
                        .index
                        .ancestors(child)
                        .any(|parent| parent.id == group.id)
                    && self.index.channel(id, path).is_some()
            })
        })
    }

    /// The row is one of an open group's own controls, under its own name.
    pub fn is_control(&self, layer: &str, path: &str) -> bool {
        self.control_row(layer, path).is_some()
    }

    fn control_row(&self, layer: &str, path: &str) -> Option<&(String, String)> {
        if self.control_rows.is_empty() {
            return None;
        }
        self.control_rows.get(&RowId::Property {
            layer_id: layer.into(),
            channel: path.into(),
        })
    }

    fn selected_control(&self) -> Option<(&str, &str, &str)> {
        let [id] = self.selection.layers() else {
            return None;
        };
        let group = self.index.layer(id)?;
        if !group.smart_group {
            return None;
        }
        // An explicitly focused group transform still belongs to the group.
        if let Some((layer, path)) = &self.graph_focus
            && layer == id
            && group.channel(path).is_some()
        {
            return None;
        }
        // Prefer the control just keyed, then the first plottable curve. A
        // static group must not inherit another track's last plotted curve.
        self.group_controls(group).min_by_key(|&(child, path, _)| {
            if self
                .graph_focus
                .as_ref()
                .is_some_and(|(l, p)| l == child && p == path)
            {
                0
            } else if self
                .index
                .channel(child, path)
                .is_some_and(|c| !c.keys.is_empty() && c.value_f64().is_some())
            {
                1
            } else {
                2
            }
        })
    }

    /// The property the graph plots: the focused curve, else the selected
    /// layer's selected property, else the first revealed one. A revealed
    /// row counts while it is animated or is the selected property (v1's
    /// `drawGraph` rows): a static row first in the list must not leave the
    /// graph empty.
    pub fn graph_property(&self) -> Option<(String, String)> {
        if let Some((child, path, _)) = self.selected_control() {
            return Some((child.into(), path.into()));
        }
        let mut candidates: Vec<(String, String)> = vec![];
        for row in self.rows() {
            if let RowId::Property { layer_id, channel } = &row.id
                && (self.selection.channel() == Some(channel.as_str())
                    || self
                        .track_channels(layer_id, channel)
                        .iter()
                        .any(|c| !c.keys.is_empty()))
            {
                candidates.push((layer_id.clone(), channel.clone()));
            }
        }
        // A focused or selected curve plots even while its row is collapsed.
        candidates.extend(self.graph_focus.clone());
        for id in self.selection.layers() {
            if let Some(layer) = self.index.layer(id) {
                candidates.extend(
                    layer
                        .channels()
                        .iter()
                        .filter(|c| !c.keys.is_empty())
                        .map(|c| (id.clone(), c.path.clone())),
                );
            }
        }
        let focus = self
            .graph_focus
            .as_ref()
            .map(|(l, c)| (l.as_str(), c.as_str()));
        graph_target(
            &candidates,
            focus,
            self.selection.layers(),
            self.selection.channel(),
        )
        .cloned()
    }
    /// Composition times of the first and last keyframe on the graph's curves.
    pub fn graph_span(&self) -> Option<(f64, f64)> {
        let (series, _) = self.graph_series();
        series
            .iter()
            .filter_map(|(layer, path)| {
                Some((self.index.layer(layer)?, self.index.channel(layer, path)?))
            })
            .flat_map(|(layer, channel)| channel.keys.iter().map(|k| layer.from + k.time))
            .fold(None, |span: Option<(f64, f64)>, t| {
                Some(span.map_or((t, t), |(a, b)| (a.min(t), b.max(t))))
            })
    }
    /// The channels the graph plots, as `(layer, channel)`, in layer and
    /// channel order, and whether the key selection chose them (v1's
    /// `drawGraph`): every numeric channel holding a selected key, with the
    /// other animated axes of a position, scale, anchor or rotation one of
    /// them belongs to; with no key selected, the curves shown for the last
    /// selection while they still exist; else the target property's axes.
    pub fn graph_series(&self) -> (Vec<(String, String)>, bool) {
        let numeric = |c: &Channel| c.value_f64().is_some() && !c.keys.is_empty();
        let family = |path: &str| {
            ["x", "y", "z"]
                .iter()
                .find_map(|axis| path.strip_suffix(&format!(".{axis}")))
                .map(str::to_owned)
        };
        let mut picked: HashSet<(String, String)> = HashSet::new();
        let mut families: HashSet<(String, String)> = HashSet::new();
        for layer in &self.index.layers {
            for channel in layer.channels().iter().filter(|c| numeric(c)) {
                if channel
                    .keys
                    .iter()
                    .any(|k| self.selection.key_selected(&layer.id, &k.id))
                {
                    picked.insert((layer.id.clone(), channel.path.clone()));
                    if let Some(f) = family(&channel.path) {
                        families.insert((layer.id.clone(), f));
                    }
                }
            }
        }
        let in_order = |keep: &dyn Fn(&Layer, &Channel) -> bool| -> Vec<(String, String)> {
            self.index
                .layers
                .iter()
                .flat_map(|layer| {
                    layer
                        .channels()
                        .iter()
                        .filter(|c| numeric(c) && keep(layer, c))
                        .map(|c| (layer.id.clone(), c.path.clone()))
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        if !picked.is_empty() {
            let series = in_order(&|layer, c| {
                picked.contains(&(layer.id.clone(), c.path.clone()))
                    || family(&c.path).is_some_and(|f| families.contains(&(layer.id.clone(), f)))
            });
            return (series, true);
        }
        if let Some((child, path, _)) = self.selected_control() {
            let series = self
                .index
                .channel(child, path)
                .filter(|c| numeric(c))
                .map(|_| (child.into(), path.into()))
                .into_iter()
                .collect();
            return (series, false);
        }
        let shown: HashSet<_> = self.graph_shown.iter().cloned().collect();
        let series = in_order(&|layer, c| shown.contains(&(layer.id.clone(), c.path.clone())));
        if !series.is_empty() {
            return (series, false);
        }
        let Some((layer, path)) = self.graph_property() else {
            return (vec![], false);
        };
        // The property's whole track plots, every axis of it (v1: Position
        // shows X and Y, Scale both of its axes).
        let track = ["position", "scale"]
            .into_iter()
            .find(|t| {
                path.strip_prefix(t)
                    .is_some_and(|rest| rest.starts_with('.'))
            })
            .unwrap_or(path.as_str());
        let series = self
            .track_channels(&layer, track)
            .into_iter()
            .filter(|c| numeric(c))
            .map(|c| (layer.clone(), c.path.clone()))
            .collect();
        (series, false)
    }
    pub fn row_position(&self, id: &RowId) -> Option<usize> {
        match id {
            RowId::Layer(id) => self.layer_row_position(id),
            _ => self.row_positions.get(id).copied(),
        }
    }
    fn layer_row_position(&self, id: &str) -> Option<usize> {
        self.layer_positions
            .get(self.index.layer_ordinal(id)?)
            .copied()
            .flatten()
    }
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Select sibling layers in the focused group, or the composition's roots.
    pub fn select_all(&mut self, focused_layer: Option<&str>) -> Call {
        let children = self.index.children();
        let group = focused_layer
            .filter(|id| self.row_position(&RowId::Layer((*id).into())).is_some())
            .and_then(|id| self.index.layer(id)?.group.clone())
            .filter(|id| {
                self.index.layer(id).is_some_and(|group| {
                    !self
                        .reveal
                        .layers
                        .get(id)
                        .map_or(group.group_collapsed, |state| state.group_collapsed)
                })
            });
        let siblings = if group.is_some() {
            children.get(&group).cloned().unwrap_or_default()
        } else if let Some(gid) = self.active_focused_group() {
            children
                .get(&Some(gid.to_owned()))
                .cloned()
                .unwrap_or_default()
        } else {
            self.index.roots(&children)
        };
        let ids = siblings
            .into_iter()
            .map(|i| &self.index.layers[i])
            .filter(|layer| !layer.effectively_locked)
            .map(|layer| layer.id.clone())
            .collect();
        self.key_selection_active = false;
        self.clear_row_selection();
        SelectionCall::Layers { ids, add: false }.user().into()
    }

    /// timeline.ts:3110–3135. Shift ranges only visible layer rows and keeps its anchor.
    pub fn select_layer(&mut self, id: &str, mods: Modifiers) -> Result<Vec<Call>, ModelError> {
        self.index
            .layer(id)
            .ok_or_else(|| ModelError::UnknownId(id.into()))?;
        let current = self.selection.layers();
        let next = if mods.shift {
            if self
                .anchor
                .as_ref()
                .is_none_or(|id| !current.contains(id) || self.layer_row_position(id).is_none())
            {
                self.anchor = current
                    .iter()
                    .find(|id| self.layer_row_position(id).is_some())
                    .cloned()
                    .or_else(|| Some(id.into()));
            }
            let a = self
                .anchor
                .as_deref()
                .and_then(|id| self.layer_row_position(id))
                .ok_or(ModelError::HiddenRow)?;
            let b = self.layer_row_position(id).ok_or(ModelError::HiddenRow)?;
            let range = self.rows[a.min(b)..=a.max(b)]
                .iter()
                .filter_map(|row| match &row.id {
                    RowId::Layer(id) => Some(id),
                    _ => None,
                });
            if mods.command() {
                let selected: HashSet<_> = current.iter().collect();
                current
                    .iter()
                    .cloned()
                    .chain(range.filter(|id| !selected.contains(id)).cloned())
                    .collect()
            } else {
                range.cloned().collect()
            }
        } else {
            self.anchor = Some(id.into());
            let selected = self.selection.contains(id);
            match (mods.command(), selected) {
                (true, true) => current
                    .iter()
                    .filter(|layer| *layer != id)
                    .cloned()
                    .collect(),
                (true, false) => current
                    .iter()
                    .cloned()
                    .chain(std::iter::once(id.into()))
                    .collect(),
                (false, true) => current.to_vec(),
                (false, false) => vec![id.into()],
            }
        };
        self.key_selection_active = false;
        self.clear_row_selection();
        Ok(vec![
            SelectionCall::Layers {
                ids: next,
                add: false,
            }
            .user()
            .into(),
        ])
    }

    /// A key click stages an additive drag selection; pointer-up may toggle the hit off.
    /// timeline.ts:3704 and graph-selection.ts:selectionAfterKeyGesture.
    pub fn select_keys(
        &mut self,
        layer: &str,
        channel: &str,
        hit: &[String],
        additive: bool,
        dragging: bool,
    ) -> Result<Vec<Call>, ModelError> {
        let rows = self.track_channels(layer, channel);
        if rows.is_empty() {
            return Err(ModelError::UnknownId(channel.into()));
        }
        if hit
            .iter()
            .any(|id| !rows.iter().any(|row| row.keys.iter().any(|k| &k.id == id)))
        {
            return Err(ModelError::UnknownId("key".into()));
        }
        self.clear_row_selection();
        // Keys by (layer, key): key ids may repeat across layers.
        let hit: Vec<(String, String)> = self
            .expand_scale_keys_on(layer, hit)
            .into_iter()
            .map(|id| (layer.to_owned(), id))
            .collect();
        let before = self.selected_key_pairs();
        let all = hit.iter().any(|pair| before.contains(pair));
        let mut next = if additive || all { before } else { Vec::new() };
        if additive && !dragging && all {
            next.retain(|pair| !hit.contains(pair));
        } else {
            for pair in hit {
                if !next.contains(&pair) {
                    next.push(pair);
                }
            }
        }
        self.graph_focus = Some((layer.into(), channel.into()));
        self.key_selection_active = true;
        let mut calls = Vec::new();
        if additive || !self.selection.contains(layer) {
            calls.push(SelectionCall::Layers {
                ids: vec![layer.into()],
                add: additive,
            });
        }
        calls.push(SelectionCall::Channel(Some(channel.into())));
        calls.push(SelectionCall::LayerKeys(next));
        Ok(vec![SelectionCall::Batch(calls).user().into()])
    }

    /// The selected keys as `(layer, key)`.
    pub fn selected_key_pairs(&self) -> Vec<(String, String)> {
        self.index
            .selected_keys(&self.selection)
            .into_iter()
            .map(|(l, _, k)| (l.id.clone(), k.id.clone()))
            .collect()
    }

    pub fn property_visible(&self, layer: &str, channel: &Channel) -> bool {
        if channel.vector_path() && channel.keys.is_empty() {
            return false;
        }
        (self.reveal.layers.get(layer).is_none_or(|reveal| reveal.paths.is_none())
            && channel.vector_live())
            || self.reveal.visible(layer, channel)
            || self
                .editing_property
                .as_ref()
                .is_some_and(|(l, p)| l == layer && p == &channel.path)
    }
    fn group_has_children(&self, id: &str) -> bool {
        self.index
            .layer(id)
            .is_some_and(|layer| layer.kind == "group")
            && self.index.group_has_children(id)
    }

    // Manual disclosure exposes the spatial stack before the first key.
    // Keyboard reveals can still narrow the list to individual channels.
    fn basic_transform(path: &str) -> bool {
        matches!(path, "position.x" | "position.y" | "position.z"
            | "scale.x" | "scale.y" | "scale.z" | "rotation" | "rotation.x"
            | "rotation.y" | "opacity" | "anchor.x" | "anchor.y" | "anchor.z")
    }

    /// The layer is open by its groups: every group of its rows is
    /// listed, each with its own chevron. A property shortcut (P, S, U) shows
    /// just the rows it names instead.
    pub(crate) fn sectioned(&self, layer: &Layer) -> bool {
        if self.mode != TimelineMode::Layers {
            return false;
        }
        let paths = self.reveal.layers.get(&layer.id).and_then(|d| d.paths.as_ref());
        let Some(paths) = paths else {
            return layer.kind == "group";
        };
        let shown = |path: &str| paths.iter().any(|p| p == path);
        if layer.kind == "audio" {
            return shown("c.gain");
        }
        // Opened whole, a layer shows its full transform. U and the property
        // keys show only what they name, without headings.
        let mut transforms = 0;
        layer.channels().iter()
            .filter(|c| Self::basic_transform(&c.path) && layer.channel_available(&c.path))
            .all(|c| { transforms += 1; shown(&c.path) }) && transforms > 1
    }

    pub(crate) fn section_open(&self, layer: &str, section: &str) -> bool {
        (section == "controls")
            != self.reveal.toggled_sections.contains(&(layer.to_owned(), section.to_owned()))
    }

    pub fn set_section_open(&mut self, layer: &str, section: &str, open: bool) -> Result<(), ModelError> {
        let row = RowId::Section { layer_id: layer.into(), section: section.into() };
        if self.row_position(&row).is_none() {
            return Err(ModelError::HiddenRow);
        }
        if open != self.section_open(layer, section) {
            let key = (layer.to_owned(), section.to_owned());
            if !self.reveal.toggled_sections.remove(&key) {
                self.reveal.toggled_sections.insert(key);
            }
        }
        // Only a layer with an entry of its own is saved with the view.
        let l = self.index.layer(layer).ok_or_else(|| ModelError::UnknownId(layer.into()))?;
        let group_collapsed = l.group_collapsed;
        self.reveal.layers.entry(layer.into()).or_insert(Disclosure {
            collapsed: false, group_collapsed, paths: None,
        });
        self.rebuild_rows();
        Ok(())
    }

    pub fn layer_disclosable(&self, id: &str) -> bool {
        self.group_has_children(id)
            || self.index.layer(id).is_some_and(|l| l.kind == "audio")
            || self.index.layer(id).is_some_and(|layer| {
                let explicitly_open = self
                    .reveal
                    .layers
                    .get(id)
                    .is_some_and(|d| !d.collapsed && d.paths.is_some());
                layer.channels().iter().any(|channel| {
                    layer.channel_available(&channel.path)
                        && (Self::basic_transform(&channel.path)
                            || !channel.keys.is_empty()
                            || (explicitly_open
                                && !channel.vector_live()
                                && self.property_visible(id, channel)
                                && !self.reveal.retained_empty.contains(&(id.into(), channel.path.clone()))))
                })
            })
    }

    pub fn layer_expanded(&self, id: &str) -> bool {
        let Some(layer) = self.index.layer(id) else {
            return false;
        };
        let disclosure = self.reveal.layers.get(id);
        if self.group_has_children(id) {
            !disclosure.map_or(layer.group_collapsed, |d| d.group_collapsed)
        } else {
            !disclosure.map_or(layer.collapsed, |d| d.collapsed)
                && (disclosure.is_some() && self.sectioned(layer)
                    || layer.channels().iter().any(|channel| {
                        layer.channel_available(&channel.path) && self.property_visible(id, channel)
                    }))
        }
    }

    pub(crate) fn set_disclosure(&mut self, id: &str, open: bool) -> Result<(), ModelError> {
        let layer = self
            .index
            .layer(id)
            .ok_or_else(|| ModelError::UnknownId(id.into()))?;
        let group = self.group_has_children(id);
        // Opening a layer reveals its sections. Revealing a particular
        // property by shortcut still opens the section that contains it.
        self.reveal.open_text.remove(id);
        self.reveal.open_animators.retain(|(layer, _)| layer != id);
        self.reveal.toggled_sections.retain(|(layer, _)| layer != id);
        if open {
            self.reveal.folded_transforms.insert(id.to_owned());
        } else {
            self.reveal.folded_transforms.remove(id);
        }
        let spatial = layer.channel("anchor.x").is_some() && layer.channel("position.x").is_some();
        let show_transforms = open && !group && (spatial || !layer.channels().iter().any(|channel| {
            layer.channel_available(&channel.path) && !channel.keys.is_empty()
        }));
        let paths = if open && layer.kind == "audio" {
            Some(layer.audio_paths().iter().map(|p| (*p).to_owned()).collect())
        } else { show_transforms.then(|| layer.channels().iter()
            .filter(|c| (Self::basic_transform(&c.path) || !c.keys.is_empty()) && layer.channel_available(&c.path))
            .map(|c| c.path.clone()).collect::<Vec<_>>())
            .filter(|paths| !paths.is_empty()) };
        let d = self
            .reveal
            .layers
            .entry(id.into())
            .or_insert_with(|| Disclosure {
                collapsed: layer.collapsed,
                group_collapsed: layer.group_collapsed,
                paths: None,
            });
        d.collapsed = !open;
        if group {
            d.group_collapsed = !open;
        }
        d.paths = paths;
        Ok(())
    }

    pub fn select_animator(&mut self, layer: String, animator: String) {
        self.reveal.active_animator = Some((layer, animator));
    }

    pub fn set_animator_open(&mut self, layer: &str, animator: &str, open: bool) -> Result<(), ModelError> {
        let key = (layer.to_owned(), animator.to_owned());
        if self.row_position(&RowId::Animator { layer_id: key.0.clone(), animator: key.1.clone() }).is_none() {
            return Err(ModelError::HiddenRow);
        }
        if open { self.reveal.open_animators.insert(key.clone()); }
        else { self.reveal.open_animators.remove(&key); }
        self.reveal.active_animator = Some(key);
        self.rebuild_rows();
        Ok(())
    }

    pub fn set_text_open(&mut self, layer: &str, open: bool) -> Result<(), ModelError> {
        if self.row_position(&RowId::Text(layer.into())).is_none() {
            return Err(ModelError::HiddenRow);
        }
        let group_collapsed = self.index.layer(layer).is_some_and(|l| l.group_collapsed);
        self.reveal.layers.entry(layer.into()).or_insert(Disclosure {
            collapsed: false, group_collapsed, paths: None,
        });
        if open {
            self.reveal.open_text.insert(layer.into());
        } else {
            self.reveal.open_text.remove(layer);
        }
        self.rebuild_rows();
        Ok(())
    }

    pub fn set_transform_open(&mut self, layer: &str, open: bool) -> Result<(), ModelError> {
        if self.row_position(&RowId::Transform(layer.into())).is_none() {
            return Err(ModelError::HiddenRow);
        }
        let group_collapsed = self.index.layer(layer).is_some_and(|l| l.group_collapsed);
        self.reveal.layers.entry(layer.into()).or_insert(Disclosure {
            collapsed: false, group_collapsed, paths: None,
        });
        if open {
            self.reveal.folded_transforms.remove(layer);
        } else {
            self.reveal.folded_transforms.insert(layer.into());
        }
        self.rebuild_rows();
        Ok(())
    }

    /// Resolve a click against the current outline, including any earlier queued clicks.
    pub fn toggle_row_disclosure(&mut self, row: &RowId) -> Result<(), ModelError> {
        match row {
            RowId::Layer(id) => self.toggle_disclosure(id),
            RowId::Text(id) => self.set_text_open(id, !self.reveal.open_text.contains(id)),
            RowId::Transform(id) => {
                self.set_transform_open(id, self.reveal.folded_transforms.contains(id))
            }
            RowId::Section { layer_id, section } => {
                self.set_section_open(layer_id, section, !self.section_open(layer_id, section))
            }
            RowId::Animator { layer_id, animator } => {
                let key = (layer_id.clone(), animator.clone());
                self.set_animator_open(layer_id, animator, !self.reveal.open_animators.contains(&key))
            }
            _ => Err(ModelError::InvalidGesture),
        }
    }

    pub fn toggle_disclosure(&mut self, id: &str) -> Result<(), ModelError> {
        self.set_disclosure(id, !self.layer_expanded(id))?;
        self.rebuild_rows();
        Ok(())
    }

    /// A Tracks header's disclosure: absent means expanded, as every track
    /// showed its rows before headers could close.
    pub fn track_collapsed(&self, area: tracks::Area, lane: usize) -> bool {
        self.reveal
            .tracks
            .get(self.index.comp_id.as_deref().unwrap_or_default())
            .and_then(|tracks| tracks.get(&(area, lane)))
            .copied()
            .unwrap_or(false)
    }
    /// A Tracks header's chevron press: `open` is the state asked for, the
    /// same idempotent write the layer rows' disclosure makes.
    pub fn disclose_track(&mut self, area: tracks::Area, lane: usize, open: bool) {
        self.reveal
            .tracks
            .entry(self.index.comp_id.clone().unwrap_or_default())
            .or_default()
            .insert((area, lane), !open);
    }
    /// Option-click on a track header opens or closes every track at once,
    /// as the layer rows' `all` disclosure does for every layer.
    pub fn disclose_all_tracks(&mut self, open: bool) {
        let layout = self.track_layout();
        let tracks = self
            .reveal
            .tracks
            .entry(self.index.comp_id.clone().unwrap_or_default())
            .or_default();
        for (area, lane) in layout.display_order() {
            tracks.insert((area, lane), !open);
        }
    }

    pub fn adjacent_key(&self, direction: i8, time: f64, row: Option<(&str, &str)>) -> Option<f64> {
        let mut times = Vec::new();
        for layer in &self.index.layers {
            if row.is_none()
                && !self.selection.layers().is_empty()
                && !self.selection.contains(&layer.id)
            {
                continue;
            }
            for channel in layer.channels() {
                if let Some((l, c)) = row {
                    if layer.id != l
                        || (channel.path != c
                            && !self
                                .track_channels(l, c)
                                .iter()
                                .any(|a| a.path == channel.path))
                    {
                        continue;
                    }
                } else if let Some(c) = self.selection.channel()
                    && channel.path != c
                    && !self
                        .track_channels(&layer.id, c)
                        .iter()
                        .any(|a| a.path == channel.path)
                {
                    continue;
                }
                times.extend(
                    channel
                        .keys
                        .iter()
                        .map(|key| layer.from + key.time)
                        .filter(|t| t.is_finite() && *t >= 0. && *t <= self.index.duration),
                );
            }
        }
        times.sort_by(f64::total_cmp);
        if direction > 0 {
            times.into_iter().find(|t| *t > time + 1e-5)
        } else {
            times.into_iter().rev().find(|t| *t < time - 1e-5)
        }
    }

    pub fn transact(&self, caller: Caller, commands: Vec<Command>, txid: u64) -> Request {
        Request::new(
            caller,
            Call::Transact {
                label: None,
                body: WriteBody::Commands(commands),
                expected_revision: Some(self.index.revision),
            },
        )
        .with_txid(txid)
        .with_document(self.index.doc_id)
    }
    fn channel_label(&self, layer: &str, path: &str) -> String {
        if let Some((_, label)) = self.control_row(layer, path) {
            return label.clone();
        }
        if let Some((child, channel, label)) = self.selected_control()
            && child == layer
            && channel == path
        {
            return label.into();
        }
        self.index
            .channel(layer, path)
            .and_then(|channel| channel.vertex_label().map(str::to_owned))
            .unwrap_or_else(|| property_label(path))
    }
}

/// A property row's name, shared by the outline and the graph: the transform
/// names Properties uses, else the stored id in words (`blendMode` → `Blend Mode`).
pub fn property_label(path: &str) -> String {
    match path {
        "c.text" => "Source Text",
        "c.size" => "Font Size",
        "c.tracking" => "Tracking",
        "c.leading" => "Leading",
        "c.gain" | "c.audioGain" => "Gain",
        "c.fadeIn" => "Fade In",
        "c.fadeOut" => "Fade Out",
        "position" => "Position",
        "position.x" => "Position X",
        "position.y" => "Position Y",
        "position.z" => "Position Z",
        "scale" => "Scale",
        "scale.x" => "Scale X",
        "scale.y" => "Scale Y",
        "scale.z" => "Scale Z",
        "rotation" => "Rotation",
        "rotation.x" => "X Rotation",
        "rotation.y" => "Y Rotation",
        "orientation" => "Orientation",
        "orientation.x" => "Orientation X",
        "orientation.y" => "Orientation Y",
        "orientation.z" => "Orientation Z",
        "opacity" => "Opacity",
        "anchor" => "Anchor Point",
        "anchor.x" => "Anchor Point X",
        "anchor.y" => "Anchor Point Y",
        "anchor.z" => "Anchor Point Z",
        "skew" => "Skew",
        "camera.targetX" | "light.targetX" => "Point of Interest X",
        "camera.targetY" | "light.targetY" => "Point of Interest Y",
        "camera.targetZ" | "light.targetZ" => "Point of Interest Z",
        "camera.fov" => "Field of View",
        "camera.zoom" => "Zoom",
        "camera.focusDistance" => "Focus Distance",
        "camera.fStop" => "F-Stop",
        "camera.blurLevel" => "Blur Level",
        "light.intensity" => "Intensity",
        "light.color" => "Light Color",
        "environment.ambient" => "Ambient",
        _ => return pm_surface::humanize(path),
    }
    .to_owned()
}
