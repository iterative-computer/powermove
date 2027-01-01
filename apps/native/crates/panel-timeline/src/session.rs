//! Semantic UI session patches preserve opaque legacy/extension fields (N4).
use crate::{Disclosure, GraphDisplay, GraphMode, TimelineMode, TimelineModel};
use pm_kernel::state::UiState;
use pm_model::Value;
/// The viewport and extension fields do not affect the model's rows.
pub(crate) fn same_model_ui(a: &Value, b: &Value) -> bool {
    [
        "mode",
        "graph",
        "graphCombined",
        "graphMode",
        "graphMerge",
        "keySelectionActive",
        "trackSnap",
        "hideShy",
        "visibleColumns",
    ]
    .into_iter()
    .all(|key| a.get(key) == b.get(key))
        && ["focusedGroup", "disclosure", "trackDisclosure"]
            .into_iter()
            .all(|key| {
                a.get("nativeModel").and_then(|model| model.get(key))
                    == b.get("nativeModel").and_then(|model| model.get(key))
            })
}

impl TimelineModel {
    pub fn restore_ui(&mut self, ui: &UiState) {
        let value = &ui.timeline;
        let mode = self.mode;
        let hide_shy = self.hide_shy;
        let focused_group = self.focused_group.clone();
        let mut disclosure_changed = false;
        self.visible_columns = value.get("visibleColumns").and_then(Value::as_array)
            .map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect());
        self.graph_display = if value.get("graph").and_then(Value::as_bool) == Some(true) {
            if value.get("graphCombined").and_then(Value::as_bool) == Some(true) {
                GraphDisplay::Combined
            } else {
                GraphDisplay::Graph
            }
        } else {
            GraphDisplay::DopeSheet
        };
        self.graph_mode = if value.get("graphMode").and_then(Value::as_str) == Some("speed") {
            GraphMode::Speed
        } else {
            GraphMode::Value
        };
        self.graph_merge = value.get("graphMerge").and_then(Value::as_bool) == Some(true);
        self.key_selection_active = value
            .get("keySelectionActive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // Snapping is the person's setting (`crate::SNAPPING_SETTING`), not
        // the project's: `trackSnap` is written as a mirror and never read.
        self.hide_shy = value.get("hideShy").and_then(Value::as_bool) == Some(true);
        self.focused_group = crate::focused_group_from_ui(ui).map(str::to_owned);
        self.mode = if value.get("mode").and_then(Value::as_str) == Some("tracks") {
            TimelineMode::Tracks
        } else {
            TimelineMode::Layers
        };
        let mut open_animators = std::collections::HashSet::new();
        let mut sections = std::collections::HashSet::new();
        if let Some(layers) = value
            .get("nativeModel")
            .and_then(|v| v.get("disclosure"))
            .and_then(Value::as_object)
        {
            for (id, d) in layers.iter() {
                if let Some(id) = id.as_str() {
                    let paths = d.get("paths").and_then(Value::as_array).map(|p| {
                        p.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    });
                    if d.get("textOpen").and_then(Value::as_bool) == Some(true) {
                        disclosure_changed |= self.reveal.open_text.insert(id.to_owned());
                    } else {
                        disclosure_changed |= self.reveal.open_text.remove(id);
                    }
                    if d.get("transformCollapsed").and_then(Value::as_bool).unwrap_or(false) {
                        disclosure_changed |= self.reveal.folded_transforms.insert(id.to_owned());
                    } else {
                        disclosure_changed |= self.reveal.folded_transforms.remove(id);
                    }
                    if let Some(keys) = d.get("openAnimators").and_then(Value::as_array) {
                        open_animators.extend(keys.iter().filter_map(Value::as_str)
                            .map(|key| (id.to_owned(), key.to_owned())));
                    }
                    if let Some(keys) = d.get("toggledSections").and_then(Value::as_array) {
                        sections.extend(keys.iter().filter_map(Value::as_str)
                            .map(|key| (id.to_owned(), key.to_owned())));
                    }
                    let next = Disclosure {
                        collapsed: d.get("collapsed").and_then(Value::as_bool).unwrap_or(true),
                        group_collapsed: d
                            .get("groupCollapsed")
                            .and_then(Value::as_bool)
                            .unwrap_or(true),
                        paths,
                    };
                    if self.reveal.layers.get(id) != Some(&next) {
                        self.reveal.layers.insert(id.into(), next);
                        disclosure_changed = true;
                    }
                }
            }
        }
        if sections != self.reveal.toggled_sections {
            self.reveal.toggled_sections = sections;
            disclosure_changed = true;
        }
        if open_animators != self.reveal.open_animators {
            self.reveal.open_animators = open_animators;
            disclosure_changed = true;
        }
        let previous_tracks = std::mem::take(&mut self.reveal.tracks);
        if let Some(comps) = value
            .get("nativeModel")
            .and_then(|v| v.get("trackDisclosure"))
            .and_then(Value::as_object)
        {
            for (comp, tracks) in comps.iter() {
                let (Some(comp), Some(tracks)) = (comp.as_str(), tracks.as_object()) else {
                    continue;
                };
                let restored = self.reveal.tracks.entry(comp.into()).or_default();
                for (key, collapsed) in tracks.iter() {
                    let (Some(key), Some(collapsed)) = (key.as_str(), collapsed.as_bool()) else {
                        continue;
                    };
                    let Some((area, lane)) = key.split_once(':') else {
                        continue;
                    };
                    let area = match area {
                        "Video" => crate::tracks::Area::Video,
                        "Audio" => crate::tracks::Area::Audio,
                        "Captions" => crate::tracks::Area::Captions,
                        _ => continue,
                    };
                    let Ok(lane) = lane.parse::<usize>() else {
                        continue;
                    };
                    restored.insert((area, lane), collapsed);
                }
            }
        }
        if self.rebuilds == 0
            || disclosure_changed
            || mode != self.mode
            || hide_shy != self.hide_shy
            || focused_group != self.focused_group
            || previous_tracks != self.reveal.tracks
        {
            self.rebuild_rows();
        }
    }
    /// The timeline entry this model last read, with what it takes an absent
    /// member to be: `patch_ui` on it differs only where the model changed.
    pub(crate) fn ui_read(&self) -> UiState {
        let empty = || std::sync::Arc::new(Value::Object(Default::default()));
        let mut read = TimelineModel::default().patch_ui(&UiState {
            timeline: empty(),
            ..Default::default()
        });
        let mut timeline = read.timeline.as_object().cloned().unwrap_or_default();
        if let Some(seen) = self.ui_seen.as_ref().and_then(|v| v.as_object()) {
            let mut native = timeline
                .get("nativeModel")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for (key, value) in seen.iter() {
                if key.as_str() != Some("nativeModel") {
                    timeline.insert(key.clone(), value.clone());
                } else if let Some(model) = value.as_object() {
                    for (key, value) in model.iter() {
                        native.insert(key.clone(), value.clone());
                    }
                }
            }
            timeline.insert("nativeModel", Value::Object(native));
        }
        // The two graph flags are one choice: a new one is written whole.
        let shown = |flag: &str| timeline.get(flag).and_then(Value::as_bool) == Some(true);
        if shown("graph") != (self.graph_display != GraphDisplay::DopeSheet)
            || shown("graphCombined") != (self.graph_display == GraphDisplay::Combined)
        {
            timeline.remove("graph");
            timeline.remove("graphCombined");
        }
        // Tracks fold one by one, also the first ones of a composition.
        if let Some(Value::Object(native)) = timeline.get_mut("nativeModel") {
            let mut comps = native
                .get("trackDisclosure")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for comp in self.reveal.tracks.keys() {
                if comps.get(comp.as_str()).is_none() {
                    comps.insert(comp.as_str(), Value::Object(Default::default()));
                }
            }
            if !comps.is_empty() {
                native.insert("trackDisclosure", Value::Object(comps));
            }
        }
        read.timeline = std::sync::Arc::new(Value::Object(timeline));
        read
    }
    /// The next sync reads the published view whatever this model last read.
    pub(crate) fn reread_ui(&mut self) {
        self.ui_seen = None;
    }
    /// Patch only owned semantic members. pps, scroll, extension state, unknown
    /// disclosure fields, transport, viewer and session values remain intact.
    pub fn patch_ui(&self, old: &UiState) -> UiState {
        let mut ui = old.clone();
        let mut timeline = ui.timeline.as_object().cloned().unwrap_or_default();
        timeline.insert(
            "graph",
            Value::Bool(self.graph_display != GraphDisplay::DopeSheet),
        );
        timeline.insert(
            "graphCombined",
            Value::Bool(self.graph_display == GraphDisplay::Combined),
        );
        timeline.insert("graphMerge", Value::Bool(self.graph_merge));
        timeline.insert(
            "graphMode",
            Value::from(if self.graph_mode == GraphMode::Speed {
                "speed"
            } else {
                "value"
            }),
        );
        timeline.insert("keySelectionActive", Value::Bool(self.key_selection_active));
        timeline.insert(
            "mode",
            Value::from(if self.mode == TimelineMode::Tracks {
                "tracks"
            } else {
                "layers"
            }),
        );
        timeline.insert("trackSnap", Value::Bool(!self.track_snap_disabled));
        timeline.insert("hideShy", Value::Bool(self.hide_shy));
        // Older preview sessions could leave a hidden layer filter behind.
        timeline.remove("layerSearch");
        timeline.insert("visibleColumns", self.visible_columns.as_ref().map_or(Value::Null, |columns| {
            Value::Array(columns.iter().map(|id| Value::from(id.as_str())).collect())
        }));
        let mut native = timeline
            .get("nativeModel")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut layers = native
            .get("disclosure")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        // Use stable order so publishing another control never rewrites an unchanged group.
        let mut animators = std::collections::BTreeMap::<_, Vec<_>>::new();
        for (layer, key) in &self.reveal.open_animators {
            animators.entry(layer).or_default().push(key.as_str());
        }
        let mut sections = std::collections::BTreeMap::<_, Vec<_>>::new();
        for (layer, key) in &self.reveal.toggled_sections {
            sections.entry(layer).or_default().push(key.as_str());
        }
        for (id, d) in &self.reveal.layers {
            let mut value = layers
                .get(id.as_str())
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let text_open = self.reveal.open_text.contains(id);
            if text_open || value.get("textOpen").is_some() {
                value.insert("textOpen", Value::Bool(text_open));
            }
            if let Some(mut keys) = animators.remove(id) {
                keys.sort_unstable();
                value.insert("openAnimators", Value::Array(keys.into_iter().map(Value::from).collect()));
            } else if value.get("openAnimators").is_some() {
                value.insert("openAnimators", Value::Array(Vec::new()));
            }
            let mut keys = sections.remove(id).unwrap_or_default();
            if !keys.is_empty() || value.get("toggledSections").is_some() {
                keys.sort_unstable();
                value.insert("toggledSections", Value::Array(keys.into_iter().map(Value::from).collect()));
            }
            let folded = self.reveal.folded_transforms.contains(id);
            if folded || value.get("transformCollapsed").is_some() {
                value.insert("transformCollapsed", Value::Bool(folded));
            }
            value.insert("collapsed", Value::Bool(d.collapsed));
            value.insert("groupCollapsed", Value::Bool(d.group_collapsed));
            value.insert(
                "paths",
                d.paths
                    .as_ref()
                    .map(|p| Value::Array(p.iter().cloned().map(Value::from).collect()))
                    .unwrap_or(Value::Null),
            );
            layers.insert(id.as_str(), Value::Object(value));
        }
        native.insert("disclosure", Value::Object(layers));
        native.insert(
            "focusedGroup",
            self.active_focused_group()
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        let mut comps = native
            .get("trackDisclosure")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (comp, disclosure) in &self.reveal.tracks {
            let mut tracks = comps
                .get(comp.as_str())
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for ((area, lane), collapsed) in disclosure {
                tracks.insert(format!("{area:?}:{lane}"), Value::Bool(*collapsed));
            }
            comps.insert(comp.as_str(), Value::Object(tracks));
        }
        if !comps.is_empty() {
            native.insert("trackDisclosure", Value::Object(comps));
        }
        timeline.insert("nativeModel", Value::Object(native));
        ui.timeline = std::sync::Arc::new(Value::Object(timeline));
        ui
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::{KernelActor, KernelConfig, OpenSource};

    #[test]
    fn disclosure_of_300_children_rebuilds_once_and_viewport_persistence_shares_rows() {
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let mut layers = vec![serde_json::json!({"id":"group","type":"group"})];
        layers.extend((0..300).map(|i| {
            serde_json::json!({
                "id": format!("layer-{i}"),
                "type": "shape",
                "name": "Layer",
                "group": "group",
                "from": i,
                "dur": 2,
            })
        }));
        let project = serde_json::json!({"id":"p","name":"Test","dur":5,"layers":layers});
        let project = pm_model::json::parse(&project.to_string()).unwrap();
        kernel
            .open("test", OpenSource::Untitled(project))
            .wait()
            .unwrap()
            .unwrap();
        let mut published = (*kernel.published("test").unwrap()).clone();
        let mut model = TimelineModel::default();
        model.sync(&published);
        assert_eq!(model.rows().len(), 1);
        let group = model.index.layer("group").unwrap();
        assert_eq!(model.index.strip_span(group), (0., 301.));
        assert_eq!(model.index.maximum_time(), 301.);

        for expected in [301, 1, 301, 1] {
            let rebuilds = model.rebuilds;
            model.toggle_disclosure("group").unwrap();
            assert_eq!(model.rows().len(), expected);
            assert_eq!(model.rebuilds, rebuilds + 1);
            let before_ack = model.clone();
            published.ui_state = model.patch_ui(&published.ui_state);
            model.sync(&published);
            assert!(std::ptr::eq(model.rows(), before_ack.rows()));
            assert_eq!(model.rebuilds, rebuilds + 1);

            let mut timeline = published.ui_state.timeline.as_object().unwrap().clone();
            timeline.insert("nativePps", Value::from(expected as f64));
            timeline.insert("nativeScrollY", Value::from(400.));
            published.ui_state.timeline = std::sync::Arc::new(Value::Object(timeline));
            model.sync(&published);
            assert!(model.follows_publication(&published));
            assert!(std::ptr::eq(model.rows(), before_ack.rows()));
        }
    }

    /// Two clients that each fold a first track both keep it folded.
    #[test]
    fn tracks_folded_by_two_clients_both_stay_folded() {
        use crate::{TimelineClient, tracks::Area};
        use std::future::Future;
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let project = pm_model::json::parse(
            r#"{"id":"P","name":"Test","dur":5,"layers":[{"id":"a","type":"shape","from":0,"dur":2}]}"#,
        )
        .unwrap();
        kernel.open("P", OpenSource::Untitled(project)).wait().unwrap().unwrap();
        let client = || {
            TimelineClient::new(kernel.clone(), "P", pm_kernel::Caller::native()).unwrap()
        };
        let (mut canvas, mut header) = (client(), client());
        for (lane, client) in [&mut canvas, &mut header].into_iter().enumerate() {
            let tracks = client.model.reveal.tracks.entry("comp".into()).or_default();
            tracks.insert((Area::Video, lane), true);
            let mut write = std::pin::pin!(client.publish_view());
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            loop {
                match write.as_mut().poll(&mut cx) {
                    std::task::Poll::Ready(done) => break done.unwrap(),
                    std::task::Poll::Pending => std::thread::yield_now(),
                }
            }
        }
        let folded = &header.model.reveal.tracks["comp"];
        assert_eq!(folded.get(&(Area::Video, 0)), Some(&true));
        assert_eq!(folded.get(&(Area::Video, 1)), Some(&true));
    }
}
