//! What an agent's run changed, drawn on the timeline itself.
//!
//! - A cut's removed media stays where it was, ghosted at its join: a slim
//!   pin ([`Variant::Pin`]) that opens into the removed clip under the
//!   pointer, or a fold ([`Variant::Fold`]) that opens the timeline to show
//!   it in place. Its colour follows the cut's kind; one an agent asked a
//!   person to check carries a ring.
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
    pub fn title(&self) -> String {
        let kind = match self.kind.as_str() {
            "pause" => "Pause",
            "filler" => "Filler",
            "retake" => "Retake",
            "aside" => "Aside",
            _ => "Cut",
        };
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

/// How a ghost stands at its join until it is opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Variant {
    /// A slim pin; under the pointer it opens into the removed clip, over its
    /// neighbours.
    #[default]
    Pin,
    /// A fold; opened, the timeline makes room and the removed clip stands
    /// in place.
    Fold,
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

/// The least width an open ghost takes, in points.
const OPEN_LEAST: f64 = 56.;
/// An open fold's least room, in points.
const FOLD_LEAST: f64 = 12.;
const PIN_STEM: f64 = 2.;
const PIN_HEAD: f64 = 7.;
const FOLD_WIDTH: f64 = 7.;
const MARK_DOT: f64 = 6.;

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
    (ghost.length * frame.viewport.pps).max(FOLD_LEAST)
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

/// What the pointer has open: the ghost under it (a pin opens while hovered)
/// and the one a press opened.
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
    variant: Variant,
    looking: &Looking,
    tracks: bool,
    t: &Tokens,
) -> Vec<Op> {
    let clips = clips(frame);
    let v = frame.viewport;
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
            Treatment::Changed => t.colors.labels.blue,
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
    // Ghosts; the one under the pointer or opened last, over the others.
    let lifted = |g: &&Ghost| {
        looking.open.as_deref() == Some(g.id.as_str()) || looking.hover.as_deref() == Some(g.id.as_str())
    };
    let ghosts = review.ghosts.iter().filter(|g| !lifted(g)).chain(review.ghosts.iter().filter(lifted));
    for g in ghosts {
        let Some(op) = clips.get(g.layer.as_str()) else { continue };
        let b = op.bounds;
        let x = v.x(g.time);
        let tint = kind_color(&g.kind, t);
        let open = looking.open.as_deref() == Some(&g.id);
        let hovered = looking.hover.as_deref() == Some(&g.id);
        let check = |op: &mut Op| {
            if g.check {
                op.detail["keyline"] = json!(t.colors.warning);
                op.detail["keylineWidth"] = json!(1.5);
            }
        };
        match variant {
            Variant::Fold if open => {
                let w = fold_width(g, frame);
                out.extend(slab(g, op, Rect::new(x, b.y, w, b.height), false, tint, t));
            }
            Variant::Pin if open || hovered => {
                let w = (g.length * v.pps).max(OPEN_LEAST);
                out.extend(slab(g, op, Rect::new(x - w / 2., b.y, w, b.height), true, tint, t));
            }
            Variant::Pin => {
                let mut stem = Op::new(
                    format!("ghost:{}", g.id),
                    "rounded-rect",
                    Rect::new(x - PIN_STEM / 2., b.y - 1., PIN_STEM, b.height + 2.),
                    tint,
                );
                stem.radius = PIN_STEM / 2.;
                stem.opacity = 0.95;
                stem.detail = json!({"tooltip": g.title()});
                out.push(stem);
                let mut head = Op::new(
                    format!("ghost-head:{}", g.id),
                    "circle",
                    Rect::new(x - PIN_HEAD / 2., b.y + 2., PIN_HEAD, PIN_HEAD),
                    tint,
                );
                check(&mut head);
                head.decorative = true;
                out.push(head);
            }
            Variant::Fold => {
                let mut fold = Op::new(
                    format!("ghost:{}", g.id),
                    "rounded-rect",
                    Rect::new(x - FOLD_WIDTH / 2., b.y - 1., FOLD_WIDTH, b.height + 2.),
                    tint,
                );
                fold.radius = FOLD_WIDTH / 2.;
                fold.opacity = 0.9;
                fold.detail = json!({"tooltip": g.title()});
                out.push(fold);
                // Its crease: two short lines of the panel's ground.
                for (i, dx) in [-1.25, 1.25].into_iter().enumerate() {
                    let mut crease = Op::new(
                        format!("ghost-crease{i}:{}", g.id),
                        "rect",
                        Rect::new(x + dx - 0.5, b.y + b.height * 0.32, 1., b.height * 0.36),
                        t.colors.panel,
                    );
                    crease.opacity = 0.75;
                    crease.decorative = true;
                    out.push(crease);
                }
                if g.check {
                    let mut ring = Op::new(
                        format!("ghost-check:{}", g.id),
                        "outside-ring",
                        Rect::new(x - FOLD_WIDTH / 2., b.y - 1., FOLD_WIDTH, b.height + 2.),
                        t.colors.warning,
                    );
                    ring.stroke = 1.5;
                    ring.radius = FOLD_WIDTH / 2. + 1.5;
                    ring.decorative = true;
                    out.push(ring);
                }
            }
        }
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

/// The removed clip, ghosted in `r`: the strip's own glass gone pale and
/// thin, a rim in the kind's colour and what it said. `over` stands it over
/// its neighbours (on the panel's ground).
fn slab(g: &Ghost, clip: &Op, r: Rect, over: bool, tint: u32, t: &Tokens) -> Vec<Op> {
    let mut out = vec![];
    let radius = clip.radius.min(r.height / 2.);
    if over {
        let mut ground = Op::new(format!("ghost-ground:{}", g.id), "rounded-rect", r, t.colors.panel);
        ground.radius = radius;
        ground.decorative = true;
        out.push(ground);
    }
    // The clip's own glass, thinned: the footage that was there.
    let material = t.strip(clip.color, StripState::Rest);
    let mut body = Op::new(format!("ghost:{}", g.id), "clip", r, clip.color);
    body.radius = radius;
    body.opacity = 0.36;
    body.detail = json!({
        "top": material.top, "bottom": material.bottom,
        "ring": tint, "ringAlpha": 0.0, "ringWidth": 1.0,
        "light": material.light.0, "lightAlpha": material.light.1 * 0.5,
        "tooltip": g.title(),
    });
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
    let inset = 6.;
    if r.width > 3. * inset {
        let mut text = Op::new(
            format!("ghost-text:{}", g.id),
            "text",
            Rect::new(r.x + inset, r.y, r.width - 2. * inset, r.height),
            t.colors.text,
        );
        let words = g.words.trim();
        text.text = Some(if words.is_empty() {
            g.title()
        } else {
            format!("“{words}”")
        });
        text.font_size = t.typography.minimum as f64;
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
    fn a_pin_marks_the_join_and_opens_into_the_removed_clip() {
        let (mut f, t) = frame();
        let r = review();
        join(&mut f, &r.seams);
        let ops = ops(&f, &r, Variant::Pin, &Looking::default(), true, &t);
        let pin = ops.iter().find(|o| o.id == "ghost:cut1").unwrap();
        assert!(pin.bounds.width <= 3. && (pin.bounds.x + pin.bounds.width / 2. - 400.).abs() < 1e-9);
        let head = ops.iter().find(|o| o.id == "ghost-head:cut1").unwrap();
        assert_eq!(head.detail["keyline"], json!(t.colors.warning), "asked to check: ringed");
        assert!(ops.iter().any(|o| o.id == "seam:A"));
        assert_eq!(hit(&ops, 402., pin.bounds.y + 4.).map(|h| h.0), Some(Step::Ghost("cut1".into())));
        let open = Looking { hover: Some("cut1".into()), open: None };
        let ops = super::ops(&f, &r, Variant::Pin, &open, true, &t);
        let slab = ops.iter().find(|o| o.id == "ghost:cut1").unwrap();
        assert_eq!(slab.shape, "clip");
        assert!((slab.bounds.width - 80.).abs() < 1e-9, "0.8 s at 100 pt/s");
        assert!(ops.iter().any(|o| o.id == "ghost-ground:cut1"), "over its neighbours");
    }

    #[test]
    fn an_open_fold_makes_room_for_the_removed_clip() {
        let (mut f, t) = frame();
        let r = review();
        join(&mut f, &r.seams);
        let before_c = bounds(&f, "C");
        let w = fold_width(&r.ghosts[0], &f);
        fold(&mut f, 400., w);
        assert!((bounds(&f, "C").x - before_c.x - 80.).abs() < 1e-9, "after the join moves right");
        assert!((bounds(&f, "B").x - 480.).abs() < 1e-9);
        assert!((bounds(&f, "A").x + bounds(&f, "A").width - 400.).abs() < 1e-9, "before it stays");
        let open = Looking { hover: None, open: Some("cut1".into()) };
        let ops = ops(&f, &r, Variant::Fold, &open, true, &t);
        let slab = ops.iter().find(|o| o.id == "ghost:cut1").unwrap();
        assert_eq!((slab.bounds.x, slab.bounds.width), (400., 80.));
        assert!(!ops.iter().any(|o| o.id == "ghost-ground:cut1"), "in its own room");
    }

    #[test]
    fn marks_say_what_changed_and_the_bar_counts_and_steps() {
        let (f, t) = frame();
        let r = review();
        let ops = ops(&f, &r, Variant::Pin, &Looking::default(), false, &t);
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
