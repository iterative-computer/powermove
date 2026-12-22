//! A single contextual easing control on the selected property lane.
//! It shares the Easing panel's curve, pointer mapping and undo semantics.
use super::*;
use pm_design::Elevation;
use pm_kernel::{KeyframeCommand, commands::keyframes::EaseSpec};
use pm_shell::{ease, kit};

#[path = "quick_ease_modes.rs"]
mod modes;
use modes::{Control, Mode, Track};

#[derive(Default)]
pub(super) struct QuickEase {
    button: Option<Hitbox>,
    pending_open: Option<Task<()>>,
    popup: Option<Hitbox>,
    // Reuse the painted layout for picking and display-link playback.
    layout: Option<modes::Layout>,
    editor: Option<Editor>,
}

struct Editor {
    selection: pm_kernel::Selection,
    document: u64,
    revision: u64,
    spans: Vec<Span>,
    tracks: Vec<Track>,
    mode: Mode,
    active: usize,
    pressed: Option<Control>,
    // A popup fits once. Keep its projection and screen anchor through edits
    // and history changes, even when the button follows a moving key.
    scales: BTreeMap<(String, String), Scale>,
    // Composition seconds at x=0 and the duration across the shared grid.
    time_axis: (f64, f64),
    // Unlike the fixed grid, the playback bounds follow retimed keys.
    key_range: [f64; 2],
    playing: bool,
    hover_x: Option<Pixels>,
    transport_pressed: bool,
    range: (f64, f64),
    pinned: Option<Bounds<Pixels>>,
    drag: Option<Drag>,
    dismiss: Option<Task<()>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Key,
    Handle,
}

struct Drag {
    span: usize,
    side: usize,
    graph: ease::Graph,
    start: Point<Pixels>,
    action: Action,
}

enum Action {
    Handle {
        motion: crate::infinite_drag::HandleMotion,
        original: ease::Curve,
        group: Vec<(usize, ease::Curve)>,
    },
    Key(KeyDrag),
}

struct KeyDrag {
    ids: Vec<String>,
    fps: f64,
    limits: (f64, f64),
    height: f64,
    origin_y: f64,
    duration: f64,
    delta: f64,
    value_delta: f64,
    affected: Vec<MovingTrack>,
}

/// Cache just the neighbourhood needed for the two adjacent curves and
/// their automatic tangents. Pointer moves never write to the document.
struct MovingTrack {
    keys: Vec<pm_model::Value>,
    index: usize,
    time: f64,
    value: Option<f64>,
    adjacent: Vec<(usize, usize, Span)>,
}

impl KeyDrag {
    fn new(model: &TimelineModel, spans: &[Span], index: usize, side: usize) -> Option<Self> {
        let span = &spans[index];
        let scale = span.source?;
        let ids = model.expand_graph_keys(&span.keys[side..=side]);
        let fps = model.index.fps.max(1.);
        let frame = 1. / fps;
        let x = span.ends[side].0;
        let mut limits = (
            (-x * scale.duration).min(0.),
            ((1. - x) * scale.duration).max(0.),
        );
        let mut affected = Vec::new();
        for id in &ids {
            let (layer, channel, key) = model.index.key(id)?;
            if layer.effectively_locked {
                return None;
            }
            let i = channel.keys.iter().position(|k| k.id == *id)?;
            let time = key.time;
            let at = layer.from + time;
            limits.0 = limits.0.max((-at).min(0.));
            limits.1 = limits.1.min((model.index.duration - at).max(0.));
            if i > 0 {
                limits.0 = limits
                    .0
                    .max((channel.keys[i - 1].time + frame - time).min(0.));
            }
            if let Some(next) = channel.keys.get(i + 1) {
                limits.1 = limits.1.min((next.time - frame - time).max(0.));
            }
            let first = i.saturating_sub(2);
            let last = (i + 3).min(channel.keys.len());
            let adjacent = spans
                .iter()
                .enumerate()
                .filter_map(|(n, s)| {
                    let end = s.keys.iter().position(|k| k == id)?;
                    Some((n, end, s.clone()))
                })
                .collect();
            affected.push(MovingTrack {
                keys: channel.keys[first..last]
                    .iter()
                    .map(|k| k.stored.to_value())
                    .collect(),
                index: i - first,
                time,
                value: key.value_f64(),
                adjacent,
            });
        }
        Some(Self {
            ids,
            fps,
            limits,
            origin_y: span.ends[side].1,
            height: if scale.numeric { scale.height } else { 0. },
            duration: scale.duration,
            delta: 0.,
            value_delta: 0.,
            affected,
        })
    }

    fn adjust(&mut self, spans: &mut [Span], dx: f64, dy: f64) {
        let frames = (dx * self.duration * self.fps).round().clamp(
            (self.limits.0 * self.fps - 1e-8).ceil(),
            (self.limits.1 * self.fps + 1e-8).floor(),
        );
        self.delta = frames / self.fps;
        self.value_delta = (dy * self.height * 1000.).round() / 1000.;
        for track in &mut self.affected {
            let time = track.time + self.delta;
            let value = track.value.map(|v| v + self.value_delta);
            let Some(key) = track.keys[track.index].as_object_mut() else {
                continue;
            };
            key.insert("t", pm_model::Value::Number(time));
            if let Some(v) = value {
                key.insert("v", pm_model::Value::Number(v));
            }
            let handles = pm_kernel::commands::keyframes::handle_points(&track.keys);
            for (n, end, original) in &track.adjacent {
                let span = &mut spans[*n];
                let Some(scale) = span.source else { continue };
                let moving = &mut span.ends[*end];
                moving.0 = original.ends[*end].0 + self.delta / scale.duration;
                if scale.numeric {
                    moving.1 = original.ends[*end].1 + self.value_delta / scale.height;
                }
                let [a, b] = span.ends;
                let [old_a, old_b] = original.ends;
                for k in 0..2 {
                    let j = track.index - *end + k;
                    let legacy = track.keys[j]
                        .get(if k == 0 { "eo" } else { "ei" })
                        .is_some();
                    let (x, y) = if !legacy
                        && scale.numeric
                        && let Some(h) = handles[j][1 - k]
                    {
                        scale.project(h)
                    } else {
                        let u = (original.curve[2 * k] - old_a.0) / (old_b.0 - old_a.0);
                        let v = if old_a.1 == old_b.1 {
                            u
                        } else {
                            (original.curve[2 * k + 1] - old_a.1) / (old_b.1 - old_a.1)
                        };
                        (a.0 + u * (b.0 - a.0), a.1 + v * (b.1 - a.1))
                    };
                    span.curve[2 * k] = x;
                    span.curve[2 * k + 1] = y;
                }
            }
        }
    }
}

/// Coordinates on one shared time axis. Each numeric property keeps its
/// own value scale so, for example, a return to the starting value is visible.
#[derive(Clone)]
struct Span {
    track: usize,
    keys: Vec<String>,
    ends: [(f64, f64); 2],
    selected: [bool; 2],
    hold: bool,
    curve: ease::Curve,
    // Maps graph coordinates back to layer-local seconds and property values.
    source: Option<Scale>,
}

#[derive(Clone, Copy)]
struct Scale {
    numeric: bool,
    time: f64,
    duration: f64,
    value: f64,
    height: f64,
}

impl Scale {
    fn project(self, (time, value): (f64, f64)) -> (f64, f64) {
        (
            (time - self.time) / self.duration,
            (value - self.value) / self.height,
        )
    }
}

fn selection_spans(
    model: &TimelineModel,
    p: &pm_kernel::Published,
    scales: &mut BTreeMap<(String, String), Scale>,
) -> (Vec<Span>, Vec<Track>, (f64, f64), [f64; 2]) {
    let selection = &model.selection;
    let mut tracks = std::collections::BTreeMap::new();
    let mut start = f64::INFINITY;
    let mut end = f64::NEG_INFINITY;
    for (layer, channel, key) in model.index.selected_keys(selection) {
        if layer.effectively_locked {
            continue;
        }
        start = start.min(layer.from + key.time);
        end = end.max(layer.from + key.time);
        tracks
            .entry((&layer.id, &channel.path))
            .or_insert_with(|| (layer, channel, std::collections::HashSet::new()))
            .2
            .insert(key.id.as_str());
    }
    let mut spans = Vec::new();
    let mut rows = Vec::new();
    // Leave room beyond both outer keys for direct retiming.
    let pad = ((end - start) * 0.1).max(1. / model.index.fps.max(1.));
    if end > start {
        for (_, (layer, channel, picked)) in tracks {
            let keys = &channel.keys;
            let selected = |k: &pm_panel_timeline::Key| picked.contains(k.id.as_str());
            let (Some(first), Some(last)) = (
                keys.iter().position(selected),
                keys.iter().rposition(selected),
            ) else {
                continue;
            };
            if first == last {
                continue;
            }
            let range = &keys[first..=last];
            let numeric = range.iter().all(|k| k.value_f64().is_some());
            let (lo, hi) = range
                .iter()
                .filter_map(|k| k.value_f64())
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                    (lo.min(v), hi.max(v))
                });
            let scale = *scales
                .entry((layer.id.clone(), channel.path.clone()))
                .or_insert(Scale {
                    numeric,
                    time: start - layer.from - pad,
                    duration: end - start + 2. * pad,
                    value: if !numeric {
                        0.
                    } else if hi > lo {
                        lo
                    } else {
                        lo - 0.5
                    },
                    height: if hi > lo { hi - lo } else { 1. },
                });
            // Include neighbours in automatic tangent calculation, but only
            // draw the part between the first and last selection on this track.
            let stored: Vec<_> = keys.iter().map(|k| k.stored.to_value()).collect();
            let points = numeric.then(|| pm_kernel::commands::keyframes::handle_points(&stored));
            let from = spans.len();
            for i in first..last {
                let (a, b) = (&keys[i], &keys[i + 1]);
                if b.time <= a.time {
                    continue;
                }
                let at = |index: usize| {
                    let k = &keys[index];
                    if numeric {
                        scale.project((k.time, k.value_f64().unwrap()))
                    } else {
                        (
                            (k.time - scale.time) / scale.duration,
                            (index - first) as f64 / (last - first) as f64,
                        )
                    }
                };
                let (left, right) = (at(i), at(i + 1));
                let handle = |index: usize, side: usize, field: &str, linear: f64| {
                    if let Some(h) = stored[index].get(field).and_then(pm_model::Value::as_array)
                        && let (Some(x), Some(y)) = (
                            h.first().and_then(pm_model::Value::as_f64),
                            h.get(1).and_then(pm_model::Value::as_f64),
                        )
                    {
                        return (
                            left.0 + x * (right.0 - left.0),
                            left.1 + y * (right.1 - left.1),
                        );
                    }
                    if let Some(pt) = points.as_ref().and_then(|p| p[index][side]) {
                        return scale.project(pt);
                    }
                    (
                        left.0 + linear * (right.0 - left.0),
                        left.1 + linear * (right.1 - left.1),
                    )
                };
                let out = handle(i, 1, "eo", 1. / 3.);
                let incoming = handle(i + 1, 0, "ei", 2. / 3.);
                spans.push(Span {
                    track: rows.len(),
                    keys: vec![a.id.clone(), b.id.clone()],
                    selected: [selected(a), selected(b)],
                    hold: a.held() || b.stored_string("inInterp") == Some("hold"),
                    ends: [left, right],
                    curve: [out.0, out.1, incoming.0, incoming.1],
                    source: Some(scale),
                });
            }
            if spans.len() > from {
                rows.push(Track {
                    name: pm_panel_timeline::property_label(&channel.path),
                    layer: layer.name.to_string_lossy().to_string(),
                    first: from,
                    count: spans.len() - from,
                });
            }
        }
    }
    let time_axis = if spans.is_empty() {
        // Isolated keys with no shared channel have no common time/value graph.
        spans.push(Span {
            track: 0,
            keys: selection.keys().to_vec(),
            selected: [true; 2],
            hold: false,
            ends: [(0., 0.), (1., 1.)],
            curve: pm_builtins::selected_easing_curve(p).unwrap_or([0., 0., 1., 1.]),
            source: None,
        });
        (start, end - start)
    } else {
        (start - pad, end - start + 2. * pad)
    };
    (spans, rows, time_axis, [start, end])
}

impl Span {
    fn edit(&self, model: &TimelineModel, knob: usize, isolate: bool) -> Option<KeyframeCommand> {
        let [a, b] = self.ends;
        // A named row in Focus targets just that channel. Keep
        // existing axis linking for the single combined control.
        let ids = if isolate {
            self.keys.clone()
        } else {
            model.expand_graph_keys(&self.keys)
        };
        let linked = ids.len() > self.keys.len();
        if let Some(scale) = self.source
            && scale.numeric
            && (!linked || b.1 == a.1 || self.selected != [true; 2])
        {
            use pm_kernel::commands::keyframes::{EaseSide, HandleValue};
            return Some(KeyframeCommand::SetHandle {
                key_id: self.keys[knob].clone(),
                side: if knob == 0 {
                    EaseSide::Out
                } else {
                    EaseSide::In
                },
                value: HandleValue::Point {
                    t: scale.time + self.curve[knob * 2] * scale.duration,
                    v: scale.value + self.curve[knob * 2 + 1] * scale.height,
                },
                split: true,
            });
        }
        let key_ids: Vec<_> = ids
            .into_iter()
            .filter(|id| {
                model
                    .index
                    .key(id)
                    .is_some_and(|(l, _, _)| !l.effectively_locked)
            })
            .collect();
        if key_ids.is_empty() || a.1 == b.1 {
            return None;
        }
        let [x1, y1, x2, y2] = self.curve;
        Some(KeyframeCommand::SetEasing {
            key_ids,
            curve: EaseSpec::Curve([
                (x1 - a.0) / (b.0 - a.0),
                (y1 - a.1) / (b.1 - a.1),
                (x2 - a.0) / (b.0 - a.0),
                (y2 - a.1) / (b.1 - a.1),
            ]),
        })
    }
}

impl QuickEase {
    fn overlay_bounds(&self) -> Option<(Bounds<Pixels>, Option<Bounds<Pixels>>)> {
        Some((
            self.popup.as_ref()?.bounds,
            self.button.as_ref().map(|b| b.bounds),
        ))
    }

    pub(super) fn occlude_controls(&self, window: &Window) {
        if let Some(popup) = &self.popup {
            pm_shell::native_control::occlude_native_overlay(popup.bounds, window);
        }
    }

    pub(super) fn visible(&self) -> bool {
        self.button.is_some() || self.popup.is_some()
    }

    pub(super) fn dragging(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.drag.is_some())
    }

    pub(super) fn open(&self) -> bool {
        self.editor.is_some()
    }

    pub(super) fn popup_hovered(&self, window: &Window) -> bool {
        self.popup.as_ref().is_some_and(|h| h.is_hovered(window))
    }

    fn hovered(&self, window: &Window) -> bool {
        self.popup_hovered(window) || self.button.as_ref().is_some_and(|h| h.is_hovered(window))
    }
}

// Only use the interior of a property lane. Its outline, ruler, scrollbars
// and adjacent rows are off limits, even when the row is partially scrolled.
// Find the closest free interval to the rightmost visible selected key.
fn button_bounds(frame: &Frame, t: &Tokens) -> Option<Bounds<Pixels>> {
    let v = frame.viewport;
    let m = &t.metrics;
    let side = f64::from(m.hit.min(m.property_row));
    let keys = frame.ops.iter().filter(|o| o.id.starts_with("key:"));
    let center = |b: Rect| (b.x + b.width / 2., b.y + b.height / 2.);
    let mut selected: Vec<_> = keys
        .filter(|o| !o.decorative && !o.detail["keyline"].is_null())
        .map(|o| center(o.bounds))
        .filter(|&(x, y)| {
            x >= v.layer_column
                && x <= v.width
                && y - side / 2. >= f64::from(m.ruler)
                && y + side / 2. <= v.height
        })
        .collect();
    // A group can span several properties. If the last key's lane is full,
    // try the other selected lanes without ever covering a neighbouring key.
    selected.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let mut tried = std::collections::HashSet::new();
    selected
        .into_iter()
        .filter(|(_, y)| tried.insert(y.to_bits()))
        .find_map(|(x, y)| lane_button(frame, t, x, y, side))
}

fn lane_button(frame: &Frame, t: &Tokens, x: f64, y: f64, side: f64) -> Option<Bounds<Pixels>> {
    let v = frame.viewport;
    let m = &t.metrics;
    let gap = f64::from(m.gap);
    let left = v.layer_column + f64::from(m.hit / 2.);
    let right = v.width - f64::from(m.hit);
    let top = y - side / 2.;
    let mut blocked = Vec::new();
    for op in &frame.ops[frame.fixed..] {
        let b = op.bounds;
        // Property lanes contain only the line and the keys. Reserve any
        // other controls drawn there too, including decorative key marks.
        if b.y >= top + side
            || b.y + b.height <= top
            || b.x + b.width <= left
            || op.id.starts_with("lane:")
            || op.id.starts_with("focus:")
            || op.id.starts_with("separator:")
            || op.id.starts_with("work-area-veil:")
        {
            continue;
        }
        let padding = if op.id.starts_with("key:") {
            gap + (KEY_REACH - b.width / 2.).max(0.)
        } else {
            gap
        };
        blocked.push((b.x - padding, b.x + b.width + padding));
    }
    blocked.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut start = left;
    let mut best = None;
    for (end, next) in blocked.into_iter().chain([(right, right)]) {
        let end = end.min(right);
        if end - start >= side {
            let candidate = (x - side / 2.).clamp(start, end - side);
            let distance = (candidate + side / 2. - x).abs();
            if best.is_none_or(|(_, d)| distance <= d) {
                best = Some((candidate, distance));
            }
        }
        start = start.max(next);
    }
    Some(Bounds::new(
        point(px(best?.0 as f32), px(top as f32)),
        size(px(side as f32), px(side as f32)),
    ))
}

fn popup_bounds(
    button: Bounds<Pixels>,
    window: Size<Pixels>,
    timeline: Bounds<Pixels>,
    mode_switch: Option<Bounds<Pixels>>,
    count: usize,
    t: &Tokens,
) -> Option<Bounds<Pixels>> {
    let margin = px(t.metrics.inset);
    let above = button.top() - margin;
    let below = window.height - button.bottom() - margin;
    let base = px(t.metrics.curve_editor);
    let extra = count.saturating_sub(1).min(4) as f32;
    let side = (base * (1. + extra * 0.55))
        .max(if count > 1 { base * 2.4 } else { base })
        .min(timeline.size.width.max(base))
        .min(window.width - margin * 2.);
    let preferred = if count > 1 {
        base + px(extra * t.metrics.row + (extra - 2.).max(0.) * t.metrics.hit)
    } else {
        base * 0.82
    };
    let height = preferred.min(above.max(below));
    if height < px(t.metrics.hit * 4.) {
        return None;
    }
    // Stay inside the timeline horizontally, even at its last keyframe.
    let left = timeline.left().max(margin);
    let right = timeline.right().min(window.width - margin);
    let (min_x, max_x) = if right - left >= side {
        (left, right - side)
    } else {
        (margin, window.width - margin - side)
    };
    let x = (button.center().x - side / 2.).clamp(min_x, max_x);
    let top = Bounds::new(point(x, button.top() - height), size(side, height));
    let bottom = Bounds::new(point(x, button.bottom()), top.size);
    let covers_switch = mode_switch.is_some_and(|b| top.intersects(&b.dilate(px(t.metrics.gap))));
    Some(if above < height || (covers_switch && below >= height) {
        bottom
    } else {
        top
    })
}

impl Editor {
    fn hit(
        &self,
        layout: &modes::Layout,
        position: Point<Pixels>,
        reach: f32,
    ) -> Option<(usize, usize, Target)> {
        // The two curves meeting at a key share the same hit target. Closest
        // wins so a short tangent can still be picked next to the marker.
        let mut nearest = None;
        let mut best = reach as f64;
        for (index, span) in self.spans.iter().enumerate() {
            if !self.editable(index) {
                continue;
            }
            let ends = span.ends;
            let curve = span.curve;
            for side in 0..2 {
                if !span.selected[side] {
                    continue;
                }
                let handle = (curve[side * 2], curve[side * 2 + 1]);
                for (target, at) in [(Target::Key, ends[side]), (Target::Handle, handle)] {
                    if (target == Target::Key
                        && (span.source.is_none() || self.mode == Mode::Together))
                        || (target == Target::Handle && span.hold)
                    {
                        continue;
                    }
                    let distance = (layout.graph.to_point(at) - position).magnitude();
                    // Prefer the chosen reference when linked tracks overlap.
                    if distance < best
                        || (self.mode == Mode::Together
                            && distance == best
                            && index == self.active
                            && nearest.is_some())
                    {
                        best = distance;
                        nearest = Some((index, side, target));
                    }
                }
            }
        }
        nearest
    }

    fn adjust(&mut self, position: Point<Pixels>, modifiers: Modifiers) {
        let Some(drag) = &mut self.drag else { return };
        let g = drag.graph;
        let (sx, sy) = g.to_value(drag.start);
        let fine = if modifiers.alt { 0.1 } else { 1. };
        let span = &mut self.spans[drag.span];
        match &mut drag.action {
            Action::Key(key) => {
                let (x, y) = g.to_value(position);
                let mut dx = (x - sx) * fine;
                let mut dy = (y - sy) * fine;
                if modifiers.shift {
                    let d = position - drag.start;
                    if d.x.abs() >= d.y.abs() {
                        dy = 0.;
                    } else {
                        dx = 0.;
                    }
                }
                dy = dy.clamp(g.min - key.origin_y, g.max - key.origin_y);
                key.adjust(&mut self.spans, dx, dy);
            }
            Action::Handle {
                motion,
                original,
                group,
            } => {
                let position = motion.sample(position);
                if position == drag.start {
                    if group.is_empty() {
                        span.curve = *original;
                    } else {
                        modes::move_group(&mut self.spans, group, drag.side, 0., 0.);
                    }
                    return;
                }
                let i = drag.side * 2;
                let (x, y) = g.to_value(position);
                let dx = (x - sx) * fine;
                let dy = (y - sy) * fine;
                if !group.is_empty() {
                    // Snap in the grabbed segment's own coordinates. On a
                    // falling segment the signed height reverses the drag.
                    let [a, b] = span.ends;
                    let width = b.0 - a.0;
                    let height = b.1 - a.1;
                    let u = (original[i] - a.0) / width;
                    let v = (original[i + 1] - a.1) / height;
                    let dy = dy.clamp(g.min - original[i + 1], g.max - original[i + 1]);
                    let (x, y) = ease::place(
                        (u + dx / width, v + dy / height),
                        (-ease::OVERSHOOT, ease::OVERSHOOT),
                        modifiers.shift,
                    );
                    modes::move_group(&mut self.spans, group, drag.side, x - u, y - v);
                    return;
                }
                let (x, y) = ease::place(
                    (original[i] + dx, original[i + 1] + dy),
                    (g.min, g.max),
                    modifiers.shift,
                );
                span.curve[i] = x.clamp(span.ends[0].0, span.ends[1].0);
                span.curve[i + 1] = y;
            }
        }
    }
}

impl TimelineSurface {
    pub(crate) fn easing_range(&self) -> Option<[f64; 2]> {
        let editor = self.quick_ease.editor.as_ref()?;
        (editor.document == self.model.index.doc_id && editor.selection == self.model.selection)
            .then_some(editor.key_range)
    }

    pub(crate) fn easing_hover_time(&self) -> Option<f64> {
        let editor = self.quick_ease.editor.as_ref()?;
        let x = editor.hover_x?;
        let graph = self.quick_ease.layout.as_ref()?.graph;
        let fraction = graph.to_value(point(x, graph.area.center().y)).0;
        let (start, duration) = editor.time_axis;
        // The grid has some space beyond the outer keys for retiming.
        let [first, last] = self.easing_range()?;
        Some((start + fraction * duration).clamp(first, last))
    }

    /// The native display link positions the line. Only a play/pause change
    /// needs a panel repaint, to change the button below the graph.
    pub(crate) fn easing_playback(
        &mut self,
        seconds: f64,
        playing: bool,
        cx: &mut Context<Self>,
    ) -> Option<crate::playhead::EasingOverlay> {
        let hover = self.easing_hover_time();
        let q = &mut self.quick_ease;
        let editor = q.editor.as_mut()?;
        if editor.playing != playing {
            editor.playing = playing;
            editor.hover_x = None;
            cx.notify();
        }
        let popup = q.popup.as_ref()?.bounds;
        let graph = q.layout.as_ref()?.graph;
        let (start, duration) = editor.time_axis;
        let shown = if playing { Some(seconds) } else { hover };
        let line = shown
            .map(|time| (time - start) / duration)
            .filter(|x| (0. ..=1.).contains(x))
            .map(|x| {
                let center = point(graph.to_point((x, 0.)).x, graph.area.center().y);
                Bounds::centered_at(center, size(px(1.5), graph.area.size.height))
            });
        Some(crate::playhead::EasingOverlay {
            popup,
            button: q.button.as_ref().map(|h| h.bounds),
            line,
        })
    }

    pub(super) fn close_easing(&mut self, cx: &mut Context<Self>) -> bool {
        let pending = self.quick_ease.pending_open.take().is_some();
        if self.quick_ease.editor.take().is_none() && !pending {
            return false;
        }
        self.quick_ease.layout = None;
        if self.quick_ease.popup.take().is_some() {
            self.refresh_playhead(cx);
        }
        cx.notify();
        true
    }

    fn open_easing(&mut self, cx: &mut Context<Self>) {
        self.quick_ease.pending_open = None;
        if let Some(editor) = &mut self.quick_ease.editor {
            editor.dismiss = None;
            return;
        }
        let Some(p) = self.kernel.published(&self.project) else {
            return;
        };
        if p.selection != self.model.selection || p.snapshot.doc_id != self.model.index.doc_id {
            return;
        }
        let mut scales = BTreeMap::new();
        let (spans, tracks, time_axis, key_range) = selection_spans(&self.model, &p, &mut scales);
        let range = spans
            .iter()
            .map(|s| ease::range(&s.curve))
            .fold((0_f64, 1_f64), |(lo, hi), (a, b)| (lo.min(a), hi.max(b)));
        self.quick_ease.editor = Some(Editor {
            selection: p.selection.clone(),
            document: p.snapshot.doc_id,
            revision: p.revision(),
            spans,
            tracks,
            active: 0,
            mode: Mode::Focus,
            pressed: None,
            scales,
            time_axis,
            key_range,
            playing: false,
            hover_x: None,
            transport_pressed: false,
            range,
            pinned: None,
            drag: None,
            dismiss: None,
        });
        self.set_skimmer(None, cx);
        self.tip = None;
        cx.notify();
    }

    pub(super) fn easing_move(
        &mut self,
        e: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(editor) = self.quick_ease.editor.as_mut()
            && editor.drag.is_some()
        {
            if e.pressed_button == Some(MouseButton::Left) {
                editor.adjust(e.position, e.modifiers);
                cx.notify();
            } else {
                self.close_easing(cx);
            }
            return true;
        }
        // A drag edits a key or handle without scrubbing at the same time.
        if e.pressed_button.is_none() && self.quick_ease.open() {
            let over_graph = self.quick_ease.popup_hovered(window);
            if let Some(editor) = &mut self.quick_ease.editor {
                let x = (over_graph
                    && !editor.playing
                    && self.quick_ease.layout.as_ref().is_some_and(|layout| {
                        layout
                            .graph
                            .area
                            .dilate(px(self.tokens.metrics.gap))
                            .contains(&e.position)
                    }))
                .then_some(e.position.x);
                if editor.hover_x != x {
                    editor.hover_x = x;
                    self.refresh_playhead(cx);
                }
            }
        }
        // A press on empty graph space may move a few pixels. Keep it in
        // the popup without letting a drag from the timeline open one.
        if (e.pressed_button.is_none() || self.quick_ease.editor.is_some())
            && matches!(self.gesture, Gesture::Idle)
            && self.quick_ease.hovered(window)
        {
            if let Some(editor) = &mut self.quick_ease.editor {
                editor.dismiss = None;
            } else if self.quick_ease.pending_open.is_none() {
                self.set_skimmer(None, cx);
                self.tip = None;
                self.quick_ease.pending_open = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(300))
                        .await;
                    let _ = this.update(cx, |s, cx| s.open_easing(cx));
                }));
                cx.notify();
            }
            return true;
        }
        // A diagonal path to a far handle can briefly leave the button
        // before entering the popup. Keep that path open without making
        // any neighbouring key part of the button's click target.
        if let (Some(editor), Some(popup)) = (&mut self.quick_ease.editor, &self.quick_ease.popup)
            && e.pressed_button.is_none()
            && popup
                .bounds
                .dilate(px(self.tokens.metrics.hit / 2.))
                .contains(&e.position)
        {
            editor.dismiss.get_or_insert_with(|| {
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(130))
                        .await;
                    let _ = this.update(cx, |s, cx| s.close_easing(cx));
                })
            });
        } else {
            self.close_easing(cx);
        }
        false
    }

    pub(super) fn easing_down(
        &mut self,
        e: &MouseDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.quick_ease.hovered(window) {
            self.close_easing(cx);
            return false;
        }
        self.open_easing(cx);
        if let (Some(popup), Some(editor)) = (&self.quick_ease.popup, &mut self.quick_ease.editor) {
            if self
                .quick_ease
                .button
                .as_ref()
                .is_some_and(|b| b.is_hovered(window))
            {
                editor.transport_pressed = true;
                cx.notify();
                return true;
            }
            let Some(layout) = &self.quick_ease.layout else {
                return true;
            };
            if let Some(control) = layout.control(e.position) {
                editor.pressed = Some(control);
                return true;
            }
            if let Some((span, side, target)) =
                editor.hit(layout, e.position, self.tokens.metrics.hit / 2.)
            {
                editor.active = span;
                let action = match target {
                    Target::Handle => Action::Handle {
                        motion: crate::infinite_drag::HandleMotion::begin(e.position),
                        original: editor.spans[span].curve,
                        group: if editor.mode == Mode::Together {
                            editor.group()
                        } else {
                            vec![]
                        },
                    },
                    Target::Key => {
                        let Some(drag) = KeyDrag::new(&self.model, &editor.spans, span, side)
                        else {
                            return true;
                        };
                        Action::Key(drag)
                    }
                };
                editor.pinned = Some(popup.bounds);
                editor.drag = Some(Drag {
                    span,
                    side,
                    graph: layout.graph,
                    start: e.position,
                    action,
                });
                cx.notify();
            } else if let Some(index) = editor.curve_at(layout, e.position) {
                editor.active = index;
                cx.notify();
                self.refresh_playhead(cx);
            }
        }
        true
    }

    pub(super) fn easing_up(&mut self, e: &MouseUpEvent, cx: &mut Context<Self>) -> bool {
        let Some(editor) = &mut self.quick_ease.editor else {
            return false;
        };
        if std::mem::take(&mut editor.transport_pressed) {
            if self
                .quick_ease
                .button
                .as_ref()
                .is_some_and(|b| b.bounds.contains(&e.position))
            {
                self.delegate.command("play", cx);
            }
            cx.notify();
            return true;
        }
        let commands = if let Some(control) = editor.pressed.take() {
            if self
                .quick_ease
                .layout
                .as_ref()
                .and_then(|l| l.control(e.position))
                != Some(control)
            {
                return true;
            }
            editor.activate(control)
        } else {
            editor.adjust(e.position, e.modifiers);
            let Some(drag) = editor.drag.take() else {
                return true;
            };
            let span = &editor.spans[drag.span];
            match drag.action {
                Action::Handle { group, .. } if !group.is_empty() => editor.group_edits(&group),
                Action::Handle { original, .. } if span.curve != original => span
                    .edit(&self.model, drag.side, editor.tracks.len() > 1)
                    .into_iter()
                    .collect(),
                Action::Key(key) if key.delta != 0. || key.value_delta != 0. => {
                    vec![KeyframeCommand::GraphMove {
                        key_ids: key.ids,
                        delta: key.delta,
                        value_delta: key.value_delta,
                    }]
                }
                _ => Vec::new(),
            }
        };
        cx.notify();
        if !commands.is_empty()
            && self.kernel.published(&self.project).is_some_and(|p| {
                p.snapshot.doc_id == editor.document
                    && p.revision() == editor.revision
                    && p.selection == editor.selection
            })
        {
            let mut plan = Plan::edit(
                commands.into_iter().map(Into::into).collect(),
                editor.revision,
            );
            plan.expected_document = Some(editor.document);
            self.queue.push_back(Job::Apply(plan));
            self.pump(cx);
        }
        self.refresh_playhead(cx);
        // A release at the edge is still an edit. The next pointer move
        // decides whether the user actually left the popup.
        true
    }

    pub(super) fn easing_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.model.selection.keys().len() < 2
            || self.idle_persist.is_some()
            || self.model.graph_display != GraphDisplay::DopeSheet
            || !matches!(self.gesture, Gesture::Idle)
            || self.tool.get() != EditTool::Selection
            || self.change_card_open()
            || self.media_over.is_some()
            || self.effect_over.is_some()
        {
            self.reset_easing(cx);
            return None;
        }
        // Linked X and Y dimensions at the same time are one visible keyframe.
        let mut times = self.model.selection.keys().iter().filter_map(|id| {
            let (layer, _, key) = self.model.index.key(id)?;
            (!layer.effectively_locked).then_some(layer.from + key.time)
        });
        if !times
            .next()
            .is_some_and(|first| times.any(|time| (time - first).abs() > 1e-9))
        {
            self.reset_easing(cx);
            return None;
        }
        let weak = cx.entity().downgrade();
        let paint = weak.clone();
        Some(
            deferred(
                canvas(
                    move |_, window, cx| {
                        let _ = weak.update(cx, |s, cx| {
                            let previous = s.quick_ease.overlay_bounds();
                            s.layout_easing(window, cx);
                            if previous != s.quick_ease.overlay_bounds() {
                                s.refresh_playhead(cx);
                            }
                        });
                    },
                    move |_, _, window, cx| {
                        let _ = paint.update(cx, |s, cx| s.paint_easing(window, cx));
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .into_any_element(),
        )
    }

    /// An agent's change is opened on the timeline: its card stands over the
    /// property lanes (and a cut folds them open). Changes merely waiting for
    /// Keep All or Undo All leave the lanes free.
    fn change_card_open(&self) -> bool {
        self.looking.open.is_some()
            || self.review_mark.as_ref().is_some_and(|l| self.review.mark(l).is_some())
    }

    fn refresh_playhead(&self, cx: &mut Context<Self>) {
        // Escape can close this editor from inside the controller's update.
        let delegate = self.delegate.clone();
        cx.defer(move |cx| delegate.view_moved(cx));
    }

    fn reset_easing(&mut self, cx: &mut Context<Self>) {
        if self.quick_ease.popup.is_some() {
            self.refresh_playhead(cx);
        }
        self.quick_ease = QuickEase::default();
    }

    fn layout_easing(&mut self, window: &mut Window, cx: &Context<Self>) {
        let button = self
            .frame
            .as_ref()
            .and_then(|f| button_bounds(f, &self.tokens))
            .map(|b| b + self.bounds.origin);
        let q = &mut self.quick_ease;
        if q.button.as_ref().map(|h| h.bounds) != button {
            q.pending_open = None;
        }
        q.button = button.map(|b| window.insert_hitbox(b, HitboxBehavior::BlockMouse));
        q.popup = None;
        q.layout = None;
        let Some(editor) = &mut q.editor else { return };
        if editor.selection != self.model.selection || editor.document != self.model.index.doc_id {
            q.editor = None;
            return;
        }
        if editor.revision != self.model.index.revision {
            let Some(p) = self.kernel.published(&self.project) else {
                return;
            };
            editor.revision = p.revision();
            (editor.spans, editor.tracks, _, editor.key_range) =
                selection_spans(&self.model, &p, &mut editor.scales);
            editor.drag = None;
            editor.pressed = None;
            editor.validate_mode();
            // Relative group edits may put another property's handle outside
            // the original value range. Keep all handles reachable on return.
            if editor.mode == Mode::Together {
                for span in &editor.spans {
                    let (lo, hi) = ease::range(&span.curve);
                    editor.range.0 = editor.range.0.min(lo);
                    editor.range.1 = editor.range.1.max(hi);
                }
            }
        }
        let viewport = window.viewport_size();
        if let Some(rect) = editor.pinned
            && rect.right() <= viewport.width
            && rect.bottom() <= viewport.height
        {
            q.layout = Some(editor.layout(rect, &self.tokens));
            q.popup = Some(window.insert_hitbox(rect, HitboxBehavior::BlockMouse));
            return;
        }
        let Some(button) = button else {
            q.editor = None;
            return;
        };
        if let Some(bounds) = popup_bounds(
            button,
            window.viewport_size(),
            self.bounds,
            self.outline.mode_switch_bounds(cx),
            editor.spans.len(),
            &self.tokens,
        ) {
            q.layout = Some(editor.layout(bounds, &self.tokens));
            q.popup = Some(window.insert_hitbox(bounds, HitboxBehavior::BlockMouse));
        }
    }

    fn paint_easing(&self, window: &mut Window, cx: &mut App) {
        let t = &self.tokens;
        let m = &t.metrics;
        let q = &self.quick_ease;
        if let Some(button) = &q.button {
            window.set_cursor_style(CursorStyle::PointingHand, button);
            let b = button.bounds.inset(px(t.space.hair));
            let corners = Corners::all(px(m.control_radius));
            window.paint_drop_shadows(b, corners, 0., &kit::shadows(t, Elevation::Raised));
            window.paint_quad(PaintQuad::new(b).corner_radii(corners).background(rgb(
                if q.editor.is_some() || q.pending_open.is_some() {
                    t.colors.hover
                } else {
                    t.colors.raised
                },
            )));
            if let Some(editor) = &q.editor {
                let ink = rgb(if editor.transport_pressed {
                    t.colors.accent
                } else if button.is_hovered(window) {
                    t.colors.text
                } else {
                    t.colors.secondary
                });
                let c = b.center();
                let r = b.size.height * 0.26;
                if editor.playing {
                    for x in [-0.5, 0.5] {
                        let bar =
                            Bounds::centered_at(c + point(r * x, px(0.)), size(r * 0.6, r * 2.));
                        window
                            .paint_quad(PaintQuad::new(bar).corner_radii(px(0.6)).background(ink));
                    }
                } else {
                    let mut path = PathBuilder::fill();
                    path.move_to(c + point(-r * 0.7, -r));
                    path.line_to(c + point(r, px(0.)));
                    path.line_to(c + point(-r * 0.7, r));
                    path.close();
                    if let Ok(path) = path.build() {
                        window.paint_path(path, ink);
                    }
                }
            } else {
                ease::paint_thumbnail(b.inset(px(t.space.hair)), &[0.65, 0., 0.35, 1.], t, window);
            }
        }
        let (Some(popup), Some(editor)) = (&q.popup, &q.editor) else {
            return;
        };
        q.occlude_controls(window);
        let bounds = popup.bounds;
        let radius = Corners::all(px(t.radius.around(m.control_radius, m.gap)));
        window.paint_drop_shadows(bounds, radius, 0., &kit::shadows(t, Elevation::Menu));
        window.paint_quad(
            PaintQuad::new(bounds)
                .corner_radii(radius)
                .background(rgb(t.colors.floating)),
        );
        let Some(layout) = &q.layout else { return };
        layout.paint(editor, t, window, cx);
        let mouse = window.mouse_position();
        let hovered = editor.hit(layout, mouse, m.hit / 2.);
        let cursor = if editor.drag.is_some() {
            CursorStyle::ClosedHand
        } else if layout.control(mouse).is_some() {
            CursorStyle::PointingHand
        } else if hovered.is_some() {
            CursorStyle::OpenHand
        } else if editor.curve_at(layout, mouse).is_some() {
            CursorStyle::PointingHand
        } else {
            CursorStyle::Arrow
        };
        window.set_cursor_style(cursor, popup);
        window.with_content_mask(
            Some(ContentMask {
                bounds: bounds.inset(px(m.gap)),
                ..Default::default()
            }),
            |window| {
                ease::paint_grid(layout.graph, t, window);
                // Always draw the focused curve above the dimmed context.
                for foreground in [false, true] {
                    for (index, span) in editor.spans.iter().enumerate() {
                        let highlighted = match editor.mode {
                            Mode::Focus => editor.editable(index),
                            Mode::Together => index == editor.active,
                        };
                        if highlighted != foreground {
                            continue;
                        }
                        let held = editor
                            .drag
                            .as_ref()
                            .filter(|d| {
                                d.span == index && matches!(d.action, Action::Handle { .. })
                            })
                            .map(|d| d.side);
                        ease::paint_segment(
                            layout.graph,
                            span.ends,
                            (!span.hold).then_some(span.curve),
                            if editor.editable(index) {
                                span.selected
                            } else {
                                [false; 2]
                            },
                            ease::Look {
                                held,
                                disabled: !highlighted,
                                ..Default::default()
                            },
                            t,
                            window,
                        );
                    }
                }
                if editor.mode == Mode::Together {
                    return;
                }
                let active_key = if let Some(drag) = &editor.drag {
                    matches!(drag.action, Action::Key(_)).then_some((drag.span, drag.side))
                } else {
                    hovered
                        .and_then(|(n, side, target)| (target == Target::Key).then_some((n, side)))
                }
                .map(|(n, i)| &editor.spans[n].keys[i]);
                for (index, span) in editor.spans.iter().enumerate() {
                    if !editor.editable(index) || span.source.is_none() {
                        continue;
                    }
                    for i in 0..2 {
                        if !span.selected[i] {
                            continue;
                        }
                        let active = active_key == Some(&span.keys[i]);
                        let side = px(if active { 10. } else { 8. });
                        let rect = Bounds::centered_at(
                            layout.graph.to_point(span.ends[i]),
                            size(side, side),
                        );
                        window.paint_quad(
                            PaintQuad::new(rect)
                                .corner_radii(px(2.))
                                .background(rgb(if active {
                                    t.colors.accent
                                } else {
                                    t.colors.text
                                }))
                                .border_widths(px(1.))
                                .border_color(rgb(t.colors.field)),
                        );
                    }
                }
            },
        );
    }
}

#[cfg(test)]
impl TimelineSurface {
    pub(crate) fn move_easing_handle(&self, dx: f64, dy: f64) {
        let drag = self
            .quick_ease
            .editor
            .as_ref()
            .unwrap()
            .drag
            .as_ref()
            .unwrap();
        let Action::Handle { motion, .. } = &drag.action else {
            panic!("expected a handle")
        };
        motion.push_delta(dx, dy);
    }

    pub(crate) fn easing_spans(&self) -> Vec<([(f64, f64); 2], ease::Curve)> {
        self.quick_ease
            .editor
            .as_ref()
            .unwrap()
            .spans
            .iter()
            .map(|s| (s.ends, s.curve))
            .collect()
    }

    pub(crate) fn easing_button(&self) -> Option<Bounds<Pixels>> {
        self.quick_ease.button.as_ref().map(|b| b.bounds)
    }

    /// The change bar's step to `layer`: its card stands over its lanes.
    pub(crate) fn show_change(&mut self, layer: Option<&str>, cx: &mut Context<Self>) {
        self.review_mark = layer.map(str::to_owned);
        cx.notify();
    }

    pub(crate) fn easing_graph(&self) -> Option<(ease::Graph, ease::Curve)> {
        let editor = self.quick_ease.editor.as_ref()?;
        Some((
            self.quick_ease.layout.as_ref()?.graph,
            editor.spans[0].curve,
        ))
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn quick_easing_keeps_the_mode_switch_clear_at_the_right_edge() {
    let t = Tokens::new(pm_design::Scheme::Dark, Default::default());
    let timeline = Bounds::new(point(px(10.), px(500.)), size(px(900.), px(320.)));
    let switch = Bounds::new(point(px(750.), px(468.)), size(px(150.), px(26.)));
    let button = Bounds::new(point(px(818.), px(550.)), size(px(24.), px(24.)));
    let popup = |h| {
        popup_bounds(
            button,
            size(px(1200.), px(h)),
            timeline,
            Some(switch),
            3,
            &t,
        )
        .unwrap()
    };
    let below = popup(850.);
    assert!(!below.intersects(&switch));
    assert_eq!(below.top(), button.bottom());
    assert!(below.right() <= timeline.right());
    let above = popup(655.);
    assert_eq!(above.bottom(), button.top());
    assert!(above.right() <= timeline.right());
}
