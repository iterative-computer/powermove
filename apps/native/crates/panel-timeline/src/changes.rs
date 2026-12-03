//! What an agent's run changed, drawn on the timeline itself.
//!
//! - A cut's removed media stays where it was, ghosted at its join: a slim
//!   pin in the cut kind's colour (ringed when the agent asked a person to
//!   check it); opened, the timeline makes room and the removed clip stands
//!   in place, at its own length. (A pin that opened over its neighbours and
//!   a fold glyph at rest were tried and left: the overlay hid the footage
//!   either side, the glyph read as a trim grip.)
//! - Layers the run added or whose properties it changed carry a quiet mark,
//!   and say what changed under the pointer.
//! - In Tracks, the pieces a cut left read as one clip with seams.
//!
//! Everything here works on a prepared [`Frame`]: the clips' boxes are where
//! the timeline drew them. The host owns the pointer and the actions.
use crate::render::{Frame, Op, Rect};
use pm_design::{StripState, Tokens};
use serde_json::json;
use std::collections::{HashMap, HashSet};

/// One cut's removed media, at its join.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ghost {
    pub id: String,
    /// The piece the cut's record sits on (its join's side).
    pub layer: String,
    /// The join, in composition seconds.
    pub time: f64,
    /// Composition seconds removed.
    pub length: f64,
    /// pause, filler, retake, aside or other.
    pub kind: String,
    /// The agent asked a person to look.
    pub check: bool,
    pub words: String,
    pub reason: String,
}
impl Ghost {
    /// "Filler “um,” · 0.4 s": what the cut took, in plain words.
    /// "Pause", "Filler", "Retake", "Aside" or "Cut".
    pub fn kind_name(&self) -> &'static str {
        match self.kind.as_str() {
            "pause" => "Pause",
            "filler" => "Filler",
            "retake" => "Retake",
            "aside" => "Aside",
            _ => "Cut",
        }
    }
    pub fn title(&self) -> String {
        let kind = self.kind_name();
        let words = self.words.trim();
        let said = if words.is_empty() {
            String::new()
        } else {
            let short: String = words.chars().take(48).collect();
            let more = if short.len() < words.len() { "…" } else { "" };
            format!(" “{short}{more}”")
        };
        format!("{kind}{said} · {}", seconds(self.length))
    }
}
/// "0.4 s", "12 s".
pub fn seconds(s: f64) -> String {
    if s >= 10. {
        format!("{s:.0} s")
    } else {
        format!("{s:.1} s")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Treatment {
    Added,
    Changed,
}
/// A layer the run added or changed, and what changed in plain words.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub layer: String,
    pub treatment: Treatment,
    pub lines: Vec<String>,
}
impl Mark {
    pub fn tooltip(&self) -> String {
        let head = match self.treatment {
            Treatment::Added => "Added by the agent",
            Treatment::Changed => "Changed by the agent",
        };
        if self.lines.is_empty() {
            head.into()
        } else {
            format!("{head}: {}", self.lines.join(", "))
        }
    }
}

/// Everything a run left to review, and the joins a cut made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Review {
    pub ghosts: Vec<Ghost>,
    pub marks: Vec<Mark>,
    /// Pieces a cut joined: (left, right) layer ids, left ending where right
    /// starts.
    pub seams: Vec<(String, String)>,
}
/// One change the bar steps to.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Ghost(String),
    Mark(String),
}
impl Review {
    pub fn count(&self) -> usize {
        self.ghosts.len() + self.marks.len()
    }
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }
    /// Seconds the ghosts took out.
    pub fn removed(&self) -> f64 {
        self.ghosts.iter().map(|g| g.length).sum()
    }
    /// "Agent changed 17 things · 42 s removed".
    pub fn summary(&self) -> String {
        let n = self.count();
        let things = if n == 1 { "thing" } else { "things" };
        let removed = self.removed();
        if removed > 0. {
            format!("Agent changed {n} {things} · {} removed", seconds(removed))
        } else {
            format!("Agent changed {n} {things}")
        }
    }
    pub fn ghost(&self, id: &str) -> Option<&Ghost> {
        self.ghosts.iter().find(|g| g.id == id)
    }
    pub fn mark(&self, layer: &str) -> Option<&Mark> {
        self.marks.iter().find(|m| m.layer == layer)
    }
    /// The changes in time order (a mark at its layer's start): what ‹ ›
    /// step through.
    pub fn steps(&self, start: impl Fn(&str) -> Option<f64>) -> Vec<(f64, Step)> {
        let mut out: Vec<(f64, Step)> = self
            .ghosts
            .iter()
            .map(|g| (g.time, Step::Ghost(g.id.clone())))
            .chain(
                self.marks
                    .iter()
                    .filter_map(|m| Some((start(&m.layer)?, Step::Mark(m.layer.clone())))),
            )
            .collect();
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out
    }
}

/// The kind's colour: a pause the pale grey of a rim's light, the others
/// their label hue's luminous foot (filler yellow, retake orange, aside
/// violet).
pub fn kind_color(kind: &str, t: &Tokens) -> u32 {
    let l = t.colors.labels;
    let hue = match kind {
        "filler" => l.yellow,
        "retake" => l.orange,
        "aside" => l.violet,
        // Pauses are most of a cleanup: the quietest, a pale grey.
        _ => return t.strip(l.gray, StripState::Hover).ring.0,
    };
    t.strip(hue, StripState::Rest).bottom
}

/// An open ghost's least room, in points: enough to read its kind ("Pause")
/// on it, so a short cut never opens as a sliver that looks like a glitch.
pub const FOLD_LEAST: f64 = 56.;
/// The room a name keeps from a pin or an open ghost, in points.
const NAME_GAP: f64 = 6.;
const PIN_STEM: f64 = 2.;
const PIN_HEAD: f64 = 7.;
const MARK_DOT: f64 = 6.;
/// An open ghost's glass, against the clip's: footage taken out.
const GHOST_ALPHA: f64 = 0.55;

fn clips(frame: &Frame) -> HashMap<&str, &Op> {
    frame
        .ops
        .iter()
        .filter(|o| o.shape == "clip")
        .filter_map(|o| Some((o.id.strip_prefix("clip:")?, o)))
        .collect()
}

/// The width an open fold makes room for.
pub fn fold_width(ghost: &Ghost, frame: &Frame) -> f64 {
    room(ghost.length, frame.viewport.pps)
}
/// The room `length` seconds of removed media opens to at `pps`.
pub fn room(length: f64, pps: f64) -> f64 {
    (length * pps).max(FOLD_LEAST)
}
/// A line of text's width at `size` points, estimated (no text system here):
/// generous, so what is said to fit does.
pub fn text_width(text: &str, size: f64) -> f64 {
    text.chars().count() as f64 * size * 0.62
}

/// Opens the timeline at ghost `g`'s join by the width it takes.
pub fn fold_at(frame: &mut Frame, g: &Ghost) {
    let x = frame.viewport.x(g.time);
    let width = fold_width(g, frame);
    fold(frame, x, width);
}

/// Opens the timeline at `x` by `width` points: what stands after it moves
/// right, what spans it stretches. The frame stays hit-testable as drawn.
pub fn fold(frame: &mut Frame, x: f64, width: f64) {
    let shift = |r: &mut Rect, stretch: bool| {
        if r.x >= x - 0.5 {
            r.x += width;
        } else if stretch && r.x + r.width > x + 0.5 {
            r.width += width;
        }
    };
    let right = frame.viewport.width;
    for op in &mut frame.ops {
        // A clip's name the join crosses is never split by the room: it ends
        // before the join when it fits there, or else starts after the room.
        if op.shape == "text"
            && op.id.starts_with("clip-content:")
            && op.bounds.x < x - 0.5
            && op.bounds.x + op.bounds.width > x + 0.5
        {
            let need = text_width(op.text.as_deref().unwrap_or_default(), op.font_size);
            let (left, right) = (op.bounds.x, op.bounds.x + op.bounds.width);
            let before = x - NAME_GAP - left;
            let after = right + width - (x + width + NAME_GAP);
            if before >= need || before >= after {
                op.bounds.width = before.max(0.);
            } else {
                op.bounds.x = x + width + NAME_GAP;
                op.bounds.width = after.max(0.);
            }
            continue;
        }
        // A label moves with what it names (its middle), never stretched.
        if op.shape == "text" {
            if op.bounds.x + op.bounds.width / 2. >= x {
                op.bounds.x += width;
                if let Some(c) = &mut op.clip
                    && c.x >= x - 0.5
                {
                    c.x += width;
                }
            }
            continue;
        }
        // The grounds and the panel-wide masks stay put.
        let whole = op.bounds.x <= frame.viewport.layer_column + 0.5 && op.bounds.x + op.bounds.width >= right - 0.5;
        if !whole {
            shift(&mut op.bounds, true);
        }
        if let Some(c) = &mut op.clip
            && !(c.x <= frame.viewport.layer_column + 0.5 && c.x + c.width >= right - 0.5)
        {
            shift(c, true);
        }
        for key in ["stripEdges", "sourceEdges", "ends"] {
            if let Some(edges) = op.detail.get_mut(key).and_then(|v| v.as_array_mut()) {
                for e in edges {
                    if let Some(v) = e.as_f64().filter(|v| *v >= x - 0.5) {
                        *e = json!(v + width);
                    }
                }
            }
        }
        if let Some(g) = op.detail.get("gridFrom").and_then(|v| v.as_f64())
            && g >= x - 0.5
        {
            op.detail["gridFrom"] = json!(g + width);
        }
    }
}

/// Makes the pieces each seam joins read as one clip: their facing ends meet
/// square at the join, and only the first piece of a run is named (across
/// the whole run). Tracks only; a pair not drawn side by side is left alone.
pub fn join(frame: &mut Frame, seams: &[(String, String)]) {
    let index: HashMap<String, usize> = frame
        .ops
        .iter()
        .enumerate()
        .filter(|(_, o)| o.shape == "clip")
        .filter_map(|(i, o)| Some((o.id.strip_prefix("clip:")?.to_owned(), i)))
        .collect();
    let gap = frame.strip_gap.max(1.) + 1.;
    let mut rights = HashSet::new();
    let mut next: HashMap<String, String> = HashMap::new();
    for (left, right) in seams {
        let (Some(&a), Some(&b)) = (index.get(left), index.get(right)) else {
            continue;
        };
        let (l, r) = (frame.ops[a].bounds, frame.ops[b].bounds);
        if (l.y - r.y).abs() > 0.5 || (r.x - (l.x + l.width)).abs() > gap {
            continue;
        }
        let at = (l.x + l.width + r.x) / 2.;
        frame.ops[a].bounds.width = at - l.x;
        frame.ops[b].bounds.width = r.x + r.width - at;
        frame.ops[b].bounds.x = at;
        for (i, side) in [(a, 1), (b, 0)] {
            let detail = &mut frame.ops[i].detail;
            if !detail["joined"].is_array() {
                detail["joined"] = json!([false, false]);
            }
            detail["joined"][side] = json!(true);
        }
        rights.insert(right.clone());
        next.insert(left.clone(), right.clone());
    }
    // A run's name: its first piece's, across the run; the others are quiet.
    let names: HashMap<String, usize> = frame
        .ops
        .iter()
        .enumerate()
        .filter(|(_, o)| o.shape == "text")
        .filter_map(|(i, o)| Some((o.id.strip_prefix("clip-content:")?.to_owned(), i)))
        .collect();
    for (piece, &i) in &names {
        if rights.contains(piece) {
            frame.ops[i].text = Some(String::new());
            continue;
        }
        if !next.contains_key(piece) {
            continue;
        }
        let (mut last, mut seen) = (piece.clone(), HashSet::new());
        while let Some(n) = next.get(&last) {
            if !seen.insert(n.clone()) {
                break;
            }
            last = n.clone();
        }
        let (Some(&end), Some(&own)) = (index.get(&last), index.get(piece)) else {
            continue;
        };
        let (run_end, own_end) = (
            frame.ops[end].bounds.x + frame.ops[end].bounds.width,
            frame.ops[own].bounds.x + frame.ops[own].bounds.width,
        );
        let name = &mut frame.ops[i];
        let room = own_end - (name.bounds.x + name.bounds.width);
        name.bounds.width = (run_end - name.bounds.x - room).max(name.bounds.width);
    }
}

/// Where ghost `g`'s pin stands: its join, later by the room an open ghost
/// before it made.
fn pin_x(frame: &Frame, review: &Review, looking: &Looking, g: &Ghost) -> f64 {
    let x = frame.viewport.x(g.time);
    match looking.open.as_deref().and_then(|id| review.ghost(id)) {
        Some(o) if o.id != g.id && g.time > o.time + 1e-6 => x + fold_width(o, frame),
        _ => x,
    }
}

/// Keeps every clip name clear of the pins on its strip: a name a pin
/// crosses moves to the first stretch between pins it fits in whole (or
/// else the widest, where it fades out). Pins never cross text. Run on the
/// joined frame before any fold (`looking` as at rest), so a name stays put
/// when a ghost opens.
pub fn clear_names(frame: &mut Frame, review: &Review, looking: &Looking) {
    if review.ghosts.is_empty() {
        return;
    }
    let reach = PIN_HEAD / 2. + NAME_GAP;
    // Each pin's x and the strip it stands on (its vertical extent).
    let pins: Vec<(f64, f64, f64)> = {
        let clips = clips(frame);
        review
            .ghosts
            .iter()
            .filter(|g| looking.open.as_deref() != Some(g.id.as_str()))
            .filter_map(|g| {
                let b = clips.get(g.layer.as_str())?.bounds;
                Some((pin_x(frame, review, looking, g), b.y, b.y + b.height))
            })
            .collect()
    };
    for op in &mut frame.ops {
        if op.shape != "text" || !op.id.starts_with("clip-content:") {
            continue;
        }
        let b = op.bounds;
        let (left, right) = (b.x, b.x + b.width);
        let mut on: Vec<f64> = pins
            .iter()
            .filter(|(x, top, bottom)| {
                *top < b.y + b.height && *bottom > b.y && *x + reach > left && *x - reach < right
            })
            .map(|p| p.0)
            .collect();
        if on.is_empty() {
            continue;
        }
        on.sort_by(f64::total_cmp);
        let mut spans = vec![];
        let mut from = left;
        for x in on {
            spans.push((from, x - reach));
            from = from.max(x + reach);
        }
        spans.push((from, right));
        let need = text_width(op.text.as_deref().unwrap_or_default(), op.font_size);
        let fits = spans.iter().find(|(a, b)| b - a >= need);
        let widest = spans.iter().max_by(|x, y| (x.1 - x.0).total_cmp(&(y.1 - y.0)));
        let Some(&(a, z)) = fits.or(widest) else { continue };
        op.bounds.x = a;
        op.bounds.width = (z - a).max(0.);
    }
}

/// What the pointer has open: the ghost under it and the one a press opened
/// (the frame is [`fold_at`] it).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Looking {
    pub hover: Option<String>,
    pub open: Option<String>,
}

/// The review's ops over a prepared (joined, perhaps folded) frame: seams,
/// marks and ghosts, in paint order. Ids: `seam:<left>`, `change:<layer>`,
/// `ghost:<cut>` (what takes the pointer) and `ghost-*:<cut>` (its parts).
pub fn ops(
    frame: &Frame,
    review: &Review,
    looking: &Looking,
    tracks: bool,
    t: &Tokens,
) -> Vec<Op> {
    let clips = clips(frame);
    let mut out = vec![];
    // Seams: a hairline of the strip's own light at each join.
    if tracks {
        for (left, _) in &review.seams {
            let Some(op) = clips.get(left.as_str()) else { continue };
            if op.detail["joined"][1] != true {
                continue;
            }
            let b = op.bounds;
            let inset = (b.height * 0.22).round();
            let light = op.detail["light"].as_u64().unwrap_or(0xffffff) as u32;
            let mut s = Op::new(
                format!("seam:{left}"),
                "rect",
                Rect::new(b.x + b.width - 0.5, b.y + inset, 1., b.height - 2. * inset),
                light,
            );
            s.opacity = 0.42;
            s.clip = op.clip;
            s.decorative = true;
            out.push(s);
        }
    }
    // Marks: a quiet dot inside the strip's leading top corner and a rim in
    // the same colour; the whole strip says what changed.
    for mark in &review.marks {
        let Some(op) = clips.get(mark.layer.as_str()) else { continue };
        let color = match mark.treatment {
            Treatment::Added => t.colors.success,
            Treatment::Changed => t.strip(t.colors.labels.blue, StripState::Rest).bottom,
        };
        let b = op.bounds;
        let mut rim = Op::new(format!("change:{}", mark.layer), "ring", b, color);
        rim.stroke = 1.;
        rim.radius = op.radius;
        rim.opacity = 0.7;
        rim.clip = op.clip;
        rim.detail = json!({"tooltip": mark.tooltip(), "treatment": match mark.treatment {
            Treatment::Added => "added", Treatment::Changed => "changed" }});
        out.push(rim);
        let edges = op.detail["stripEdges"].as_array();
        let right = edges
            .and_then(|e| e.get(1))
            .and_then(|e| e.as_f64())
            .unwrap_or(b.x + b.width)
            .min(b.x + b.width);
        if right - b.x > 4. * MARK_DOT {
            let mut dot = Op::new(
                format!("change-dot:{}", mark.layer),
                "circle",
                Rect::new(right - MARK_DOT - 5., b.y + 4., MARK_DOT, MARK_DOT),
                color,
            );
            dot.clip = op.clip;
            dot.decorative = true;
            out.push(dot);
        }
    }
    // Ghosts. An open one has the room the frame was folded open by: those
    // after it stand that much later.
    let opened = looking.open.as_deref().and_then(|id| review.ghost(id));
    for g in &review.ghosts {
        let Some(op) = clips.get(g.layer.as_str()) else { continue };
        let b = op.bounds;
        let x = pin_x(frame, review, looking, g);
        let tint = kind_color(&g.kind, t);
        if opened.is_some_and(|o| o.id == g.id) {
            let w = fold_width(g, frame);
            out.extend(slab(g, op, Rect::new(x, b.y, w, b.height), tint, t));
            continue;
        }
        let hovered = looking.hover.as_deref() == Some(&g.id);
        let mut stem = Op::new(
            format!("ghost:{}", g.id),
            "rounded-rect",
            Rect::new(x - PIN_STEM / 2., b.y - 1., PIN_STEM, b.height + 2.),
            tint,
        );
        stem.radius = PIN_STEM / 2.;
        stem.opacity = if hovered { 1. } else { 0.9 };
        stem.detail = json!({"tooltip": g.title()});
        out.push(stem);
        // The head grows a little under the pointer: a press opens it.
        let d = if hovered { PIN_HEAD + 2. } else { PIN_HEAD };
        let mut head = Op::new(
            format!("ghost-head:{}", g.id),
            "circle",
            Rect::new(x - d / 2., b.y + 2. - (d - PIN_HEAD) / 2., d, d),
            tint,
        );
        if g.check {
            head.detail["keyline"] = json!(t.colors.warning);
            head.detail["keylineWidth"] = json!(1.5);
        }
        head.decorative = true;
        out.push(head);
    }
    // Everything stays inside the tracks, as the clips do.
    if let Some(area) = clips.values().find_map(|o| o.clip) {
        for op in &mut out {
            if op.clip.is_none() {
                op.clip = Some(area);
            }
        }
    }
    out
}

/// The removed clip, ghosted in the room `r` opened for it: the clip's own
/// glass (its material, its grid) faded, so it reads as footage taken out;
/// a rim in the kind's colour and what was said in the strip's pale light.
fn slab(g: &Ghost, clip: &Op, r: Rect, tint: u32, t: &Tokens) -> Vec<Op> {
    let mut out = vec![];
    let radius = clip.radius.min(r.height / 2.);
    let mut body = clip.clone();
    body.id = format!("ghost:{}", g.id);
    body.bounds = r;
    body.radius = radius;
    body.opacity = clip.opacity * GHOST_ALPHA;
    body.clip = None;
    let d = &mut body.detail;
    if let Some(o) = d.as_object_mut() {
        o.remove("joined");
        o.remove("selected");
    }
    d["stripEdges"] = json!([r.x, r.x + r.width]);
    d["sourceEdges"] = json!([r.x, r.x + r.width]);
    // Its own rim of light stays; the kind's ring is drawn over it.
    d["ringAlpha"] = json!(0.0);
    d["shadowAlpha"] = json!(0.0);
    d["glowAlpha"] = json!(0.0);
    // The ruler's grid runs on through it, as through the clip.
    let step = d["gridStep"].as_f64().unwrap_or(0.);
    if step > 0. {
        let from = d["gridFrom"].as_f64().unwrap_or(r.x);
        d["gridFrom"] = json!(from + ((r.x - from) / step).ceil() * step);
    }
    d["tooltip"] = json!(g.title());
    d["cursor"] = json!("arrow");
    out.push(body);
    let mut rim = Op::new(format!("ghost-rim:{}", g.id), "ring", r, tint);
    rim.stroke = 1.;
    rim.radius = radius;
    rim.opacity = 0.9;
    rim.decorative = true;
    out.push(rim);
    if g.check {
        let mut ring = Op::new(format!("ghost-check:{}", g.id), "outside-ring", r, t.colors.warning);
        ring.stroke = 1.5;
        ring.radius = radius + 1.5;
        ring.decorative = true;
        out.push(ring);
    }
    // What was said, or else the kind; at least the kind ("Pause") when the
    // words would only show a letter or two.
    let inset = 8.;
    let size = t.typography.minimum as f64;
    let room = r.width - 2. * inset;
    let words = g.words.trim();
    let kind = g.kind_name();
    let said = if words.is_empty() { g.title() } else { format!("“{words}”") };
    let label = if room >= text_width(&said, size).min(96.) {
        said
    } else {
        kind.to_owned()
    };
    // Words fade out at the slab's end; the kind needs room to read.
    if room >= text_width(kind, size) * 0.6 {
        let light = clip.detail["light"].as_u64().map_or(t.colors.text, |c| c as u32);
        let mut text = Op::new(
            format!("ghost-text:{}", g.id),
            "text",
            Rect::new(r.x + inset, r.y, room, r.height),
            light,
        );
        text.text = Some(label);
        text.font_size = size;
        text.opacity = 0.9;
        text.detail = json!({"truncate": "tail"});
        text.decorative = true;
        out.push(text);
    }
    out
}

/// The ghost or mark under `(x, y)` in `ops` (from [`ops`]), topmost first:
/// `Step::Ghost(cut)` or `Step::Mark(layer)`, with its tooltip.
pub fn hit(ops: &[Op], x: f64, y: f64) -> Option<(Step, String)> {
    let within = |o: &Op, slop: f64| {
        let b = o.bounds;
        x >= b.x - slop && x <= b.x + b.width + slop && y >= b.y && y <= b.y + b.height
    };
    ops.iter().rev().find_map(|o| {
        let tip = o.detail["tooltip"].as_str().unwrap_or_default().to_owned();
        if let Some(id) = o.id.strip_prefix("ghost:") {
            // A pin is slim: it takes the pointer a few points either side.
            let slop = if o.bounds.width < 10. { 4. } else { 0. };
            return within(o, slop).then(|| (Step::Ghost(id.to_owned()), tip));
        }
        let layer = o.id.strip_prefix("change:")?;
        within(o, 0.).then(|| (Step::Mark(layer.to_owned()), tip))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{Clip, Label, Media, PaintRow, RowContent, Scene, Viewport};

    fn clip(id: &str, from: f64, duration: f64) -> Clip {
        Clip {
            id: id.into(),
            name: format!("Clip {id}"),
            from,
            duration,
            label: Label::Teal,
            selected: false,
            locked: false,
            hidden: false,
            media: Media::Ready,
            audio: None,
            muted: false,
            level: None,
            trim: None,
            missing_effect: None,
            cues: vec![],
            transitions: [None, None],
            transition_selected: None,
        }
    }
    fn frame() -> (Frame, Tokens) {
        let t = Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default());
        let row = PaintRow {
            id: "lane:V1".into(),
            accessibility_label: "V1".into(),
            depth: 0,
            selected: false,
            hovered: false,
            focused: false,
            content: RowContent::Track {
                clips: vec![clip("A", 0., 2.), clip("B", 2., 3.), clip("C", 5., 1.)],
            },
        };
        let scene = Scene::new(vec![row], 10., 30., &t).unwrap();
        let v = Viewport {
            width: 1200.,
            height: 300.,
            scroll_y: 0.,
            scroll_time: 0.,
            pps: 100.,
            layer_column: 200.,
        };
        (scene.prepare(v, &t).unwrap(), t)
    }
    fn bounds(f: &Frame, id: &str) -> Rect {
        f.ops.iter().find(|o| o.id == format!("clip:{id}")).unwrap().bounds
    }
    fn review() -> Review {
        Review {
            ghosts: vec![Ghost {
                id: "cut1".into(),
                layer: "B".into(),
                time: 2.,
                length: 0.8,
                kind: "pause".into(),
                check: true,
                ..Default::default()
            }],
            marks: vec![Mark {
                layer: "C".into(),
                treatment: Treatment::Changed,
                lines: vec!["Scale 100% → 110%".into()],
            }],
            seams: vec![("A".into(), "B".into())],
        }
    }

    #[test]
    fn a_seam_joins_two_pieces_square_at_their_join() {
        let (mut f, _) = frame();
        let (a, b) = (bounds(&f, "A"), bounds(&f, "B"));
        assert!(b.x - (a.x + a.width) > 0., "drawn apart before");
        join(&mut f, &review().seams);
        let (a, b) = (bounds(&f, "A"), bounds(&f, "B"));
        assert!((a.x + a.width - b.x).abs() < 1e-9, "they meet: {a:?} {b:?}");
        assert!((b.x - 400.).abs() < 1e-9, "at the join's time");
        let joined = |id: &str| f.ops.iter().find(|o| o.id == format!("clip:{id}")).unwrap().detail["joined"].clone();
        assert_eq!(joined("A"), json!([false, true]));
        assert_eq!(joined("B"), json!([true, false]));
        // C is not joined: its gap stays.
        assert!(joined("C").is_null());
        let name = |id: &str| f.ops.iter().find(|o| o.id == format!("clip-content:{id}")).and_then(|o| o.text.clone());
        assert_eq!(name("B").as_deref(), Some(""), "a later piece is quiet");
        assert_eq!(name("A").as_deref(), Some("Clip A"));
        let a_name = f.ops.iter().find(|o| o.id == "clip-content:A").unwrap().bounds;
        assert!(a_name.x + a_name.width > 400., "the run's name runs on past its first piece");
    }

    #[test]
    fn a_pin_marks_the_join_and_opening_it_makes_room_for_the_removed_clip() {
        let (mut f, t) = frame();
        let mut r = review();
        r.ghosts.push(Ghost { id: "cut2".into(), layer: "C".into(), time: 5., length: 0.5, kind: "filler".into(), ..Default::default() });
        join(&mut f, &r.seams);
        let ops = ops(&f, &r, &Looking::default(), true, &t);
        let pin = ops.iter().find(|o| o.id == "ghost:cut1").unwrap();
        assert!(pin.bounds.width <= 3. && (pin.bounds.x + pin.bounds.width / 2. - 400.).abs() < 1e-9);
        let head = ops.iter().find(|o| o.id == "ghost-head:cut1").unwrap();
        assert_eq!(head.detail["keyline"], json!(t.colors.warning), "asked to check: ringed");
        assert_ne!(head.color, ops.iter().find(|o| o.id == "ghost-head:cut2").unwrap().color, "by kind");
        assert!(ops.iter().any(|o| o.id == "seam:A"));
        assert_eq!(hit(&ops, 402., pin.bounds.y + 4.).map(|h| h.0), Some(Step::Ghost("cut1".into())));
        // Opened: the frame folds open at the join and the clip stands in it.
        let before_c = bounds(&f, "C");
        fold_at(&mut f, &r.ghosts[0]);
        assert!((bounds(&f, "C").x - before_c.x - 80.).abs() < 1e-9, "after the join moves right");
        assert!((bounds(&f, "B").x - 480.).abs() < 1e-9);
        assert!((bounds(&f, "A").x + bounds(&f, "A").width - 400.).abs() < 1e-9, "before it stays");
        let open = Looking { hover: None, open: Some("cut1".into()) };
        let ops = super::ops(&f, &r, &open, true, &t);
        let slab = ops.iter().find(|o| o.id == "ghost:cut1").unwrap();
        assert_eq!((slab.shape, slab.bounds.x, slab.bounds.width), ("clip", 400., 80.), "0.8 s at 100 pt/s");
        let later = ops.iter().find(|o| o.id == "ghost:cut2").unwrap();
        assert!((later.bounds.x + later.bounds.width / 2. - 780.).abs() < 1e-9, "a later pin moves with the room");
        assert_eq!(hit(&ops, 450., slab.bounds.y + 4.).map(|h| h.0), Some(Step::Ghost("cut1".into())));
    }

    fn name(f: &Frame, id: &str) -> Rect {
        f.ops.iter().find(|o| o.id == format!("clip-content:{id}")).unwrap().bounds
    }

    #[test]
    fn a_pin_never_crosses_a_name() {
        let (mut f, _) = frame();
        let mut r = review();
        join(&mut f, &r.seams);
        let before = name(&f, "A");
        assert!(before.x < 400. && before.x + before.width > 400., "the run's name crosses the join's pin");
        // Room before the pin: the name ends before it.
        clear_names(&mut f, &r, &Looking::default());
        let a = name(&f, "A");
        assert_eq!(a.x, before.x);
        assert!(a.x + a.width <= 400. - PIN_HEAD / 2., "{a:?}");
        // A pin just inside the name's start: it moves past the pin.
        let (mut f, _) = frame();
        join(&mut f, &r.seams);
        r.ghosts.push(Ghost { id: "cut0".into(), layer: "A".into(), time: 0.3, length: 0.2, ..Default::default() });
        clear_names(&mut f, &r, &Looking::default());
        let a = name(&f, "A");
        assert!(a.x >= 230. + PIN_HEAD / 2., "after the pin: {a:?}");
        assert!(a.x + a.width <= 400. - PIN_HEAD / 2., "and before the next: {a:?}");
        // A name no pin crosses is left as drawn.
        let c = name(&f, "C");
        let (g, _) = frame();
        assert_eq!(c, name(&g, "C"));
    }

    #[test]
    fn a_short_ghost_opens_readable_and_never_splits_a_name() {
        let (mut f, t) = frame();
        let mut r = review();
        r.ghosts = vec![Ghost { id: "short".into(), layer: "A".into(), time: 0.4, length: 0.05, kind: "pause".into(), ..Default::default() }];
        join(&mut f, &r.seams);
        let piece = f.ops.iter().find(|o| o.id == "clip:A").unwrap().clone();
        clear_names(&mut f, &r, &Looking::default());
        fold_at(&mut f, &r.ghosts[0]);
        let open = Looking { hover: None, open: Some("short".into()) };
        let ops = ops(&f, &r, &open, true, &t);
        let slab = ops.iter().find(|o| o.id == "ghost:short").unwrap();
        assert_eq!((slab.bounds.x, slab.bounds.width), (240., FOLD_LEAST), "a 5 pt cut opens readable");
        let text = ops.iter().find(|o| o.id == "ghost-text:short").unwrap();
        assert_eq!(text.text.as_deref(), Some("Pause"));
        // The name the room crossed starts after it, whole.
        let a = name(&f, "A");
        assert!(a.x >= 240. + FOLD_LEAST, "{a:?}");
        // The removed clip is the clip's own glass, faded.
        assert_eq!(slab.shape, "clip");
        assert_eq!(slab.detail["top"], piece.detail["top"]);
        assert_eq!(slab.detail["bottom"], piece.detail["bottom"]);
        assert!((slab.opacity - piece.opacity * GHOST_ALPHA).abs() < 1e-9);
        assert_eq!(slab.detail["stripEdges"], json!([240., 240. + FOLD_LEAST]));
        assert!(slab.detail["joined"].is_null(), "its own rounded ends");
    }

    #[test]
    fn marks_say_what_changed_and_the_bar_counts_and_steps() {
        let (f, t) = frame();
        let r = review();
        let ops = ops(&f, &r, &Looking::default(), false, &t);
        let c = bounds(&f, "C");
        let (step, tip) = hit(&ops, c.x + c.width / 2., c.y + c.height / 2.).unwrap();
        assert_eq!(step, Step::Mark("C".into()));
        assert_eq!(tip, "Changed by the agent: Scale 100% → 110%");
        assert!(!ops.iter().any(|o| o.id.starts_with("seam:")), "seams are Tracks only");
        assert_eq!(r.summary(), "Agent changed 2 things · 0.8 s removed");
        let steps = r.steps(|l| (l == "C").then_some(5.));
        assert_eq!(steps.iter().map(|s| s.1.clone()).collect::<Vec<_>>(), vec![Step::Ghost("cut1".into()), Step::Mark("C".into())]);
        assert_eq!(r.ghosts[0].title(), "Pause · 0.8 s");
    }
}
