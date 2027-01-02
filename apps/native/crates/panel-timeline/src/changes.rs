//! What an agent's run changed, drawn on the timeline itself.
//!
//! - A cut not yet kept is a gap: the clip's two halves keep their own
//!   rounded ends and the strips' even gap between them. Above the gap, in
//!   the ruler band, a small glass teardrop marker stands with its point on
//!   the cut (its glyph in the cut kind's colour, warning-tinted when the
//!   agent asked a person to check it). Markers that would overlap merge into
//!   one with a count; a press steps through its cuts. Opened, the timeline
//!   makes room and the removed clip stands in place, at its own length.
//!   (A pin through the clip was tried and left: ten of them read as
//!   scratches, not cuts.)
//! - Layers the run added or whose properties it changed carry a quiet mark,
//!   and say what changed under the pointer.
//! - In Tracks, the pieces a cut left read as one clip; a kept cut's join is
//!   a quiet seam.
//!
//! Everything here works on a prepared [`Frame`]: the clips' boxes are where
//! the timeline drew them. The host owns the pointer and the actions.
use pm_environment::words::HERE;
use crate::render::{Frame, Op, Rect};
use pm_design::{StripState, Tokens, stack};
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
    /// "Filler · 0.4 s · “um,”": what the cut took, in plain words.
    pub fn title(&self) -> String {
        let head = format!("{} · {}", self.kind_name(), seconds(self.length));
        match self.words.trim() {
            "" => head,
            // The words last and whole: where room is short they fade out.
            words => format!("{head} · “{words}”"),
        }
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
    /// Whose it is, where a pull brought in several people's.
    pub by: Option<By>,
}
impl Mark {
    fn done(&self) -> &'static str {
        match self.treatment {
            Treatment::Added => "Added",
            Treatment::Changed => "Changed",
        }
    }
    /// "Changed by ana: Scale 100% → 110%".
    pub fn tooltip(&self, review: &Review) -> String {
        let by = self.by.as_ref().or(review.by.as_ref()).map(|by| by.name.as_str());
        let head = match by.or(review.came.is_none().then_some("the agent")) {
            Some(by) => format!("{} by {by}", self.done()),
            None => self.done().into(),
        };
        if self.lines.is_empty() {
            head
        } else {
            format!("{head}: {}", self.lines.join(", "))
        }
    }
}

/// Whose changes a pull brought in.
#[derive(Clone, Debug, PartialEq)]
pub struct By {
    /// "ana", or "ana and kit".
    pub name: String,
    /// Everybody's picture, as the painter knows it, whoever did last first.
    pub faces: Vec<serde_json::Value>,
}
/// How what is shown came into the project.
#[derive(Clone, Debug, PartialEq)]
pub enum Came {
    Pulled,
    /// One branch into another, by their names.
    Merged { from: String, into: String },
    /// An earlier version, as it is called.
    Restored(String),
}
/// One change of a pull, wherever in the project it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stop {
    /// Empty for what is on no timeline: a file, an extension. The bar says
    /// it, and nothing else moves.
    pub composition: String,
    /// `None` for what is gone, or no layer.
    pub layer: Option<String>,
    /// Where it shows best, in seconds.
    pub at: f64,
    /// "Title · Larger text".
    pub said: String,
    pub by: Option<By>,
}

impl Stop {
    /// Whether there is a timeline to go to.
    pub fn placed(&self) -> bool {
        !self.composition.is_empty()
    }
}

/// Everything a run left to review, or a pull brought in, and the joins a
/// cut made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Review {
    pub ghosts: Vec<Ghost>,
    pub marks: Vec<Mark>,
    /// Pieces a cut joined: (left, right) layer ids, left ending where right
    /// starts.
    pub seams: Vec<(String, String)>,
    /// `None`: an agent's run.
    pub came: Option<Came>,
    /// Whose it is, where that is said.
    pub by: Option<By>,
    /// Everybody's pictures, for the bar. The layers carry theirs only where
    /// that says who of several it was.
    pub faces: Vec<serde_json::Value>,
    /// What a pull brought, in the order ‹ › goes through it.
    pub stops: Vec<Stop>,
    /// The revision that has it, where that is known: before it nothing is
    /// marked.
    pub since: Option<u64>,
    /// It was pushed as well: undoing it takes it back here alone.
    pub sent: bool,
}
/// One change the bar steps to.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Ghost(String),
    Mark(String),
    /// One of the pull's, by its place among them.
    Stop(usize),
}
impl Review {
    /// Whose pictures `mark`'s layer carries.
    fn faces_of<'a>(&'a self, mark: &'a Mark) -> Option<&'a By> {
        mark.by.as_ref().filter(|_| self.faces.len() > 1)
    }
    pub fn count(&self) -> usize {
        if self.came.is_some() { self.stops.len() } else { self.ghosts.len() + self.marks.len() }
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
        match &self.came {
            Some(Came::Pulled) => return format!("{} changed {n} {things}", self.by.as_ref().map_or("Somebody", |by| &by.name)),
            Some(Came::Merged { from, into }) if self.sent => return format!("Merged {from} into {into}"),
            Some(Came::Merged { from, into }) => return format!("Merged {from} into {into} on {HERE}"),
            Some(Came::Restored(version)) => return format!("Restored {version}"),
            None => {}
        }
        let removed = self.removed();
        if removed > 0. {
            format!("Agent changed {n} {things} · {} removed", seconds(removed))
        } else {
            format!("Agent changed {n} {things}")
        }
    }
    /// "4 changes": said after the summary where that doesn't say how many.
    pub fn counted(&self) -> String {
        match (&self.came, self.count()) {
            (Some(Came::Restored(_)), 1) => "1 change".into(),
            (Some(Came::Restored(_)), n) => format!("{n} changes"),
            _ => String::new(),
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
        if self.came.is_some() {
            return self.stops.iter().enumerate().map(|(i, stop)| (stop.at, Step::Stop(i))).collect();
        }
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
    /// What the bar says at `step`, and whose it is. `name`: a layer's.
    pub fn says<'a>(&'a self, step: &Step, name: impl Fn(&str) -> Option<String>) -> (String, Option<&'a By>) {
        match step {
            Step::Ghost(id) => (self.ghost(id).map(Ghost::title).unwrap_or_default(), None),
            Step::Mark(layer) => {
                let Some(mark) = self.mark(layer) else { return Default::default() };
                let what = if mark.treatment == Treatment::Added || mark.lines.is_empty() {
                    mark.done().to_owned()
                } else {
                    mark.lines.join(", ")
                };
                (name(layer).map_or(what.clone(), |name| format!("{name} · {what}")), mark.by.as_ref())
            }
            Step::Stop(at) => {
                let Some(stop) = self.stops.get(*at) else { return Default::default() };
                // One person's face says it; several are named.
                let several = stop.by.as_ref().filter(|by| by.faces.len() > 1);
                (several.map_or(stop.said.clone(), |by| format!("{} · {}", by.name, stop.said)), stop.by.as_ref())
            }
        }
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
/// The room a name keeps from a cut or an open ghost, in points.
const NAME_GAP: f64 = 6.;
/// A cut marker's round head and its whole height (head and point), in
/// points: it stands in the ruler band with its point on the ruler's foot.
pub const MARKER: f64 = 15.;
pub const MARKER_TALL: f64 = 20.;
/// Markers whose heads would come closer than this merge into one.
const MARKER_ROOM: f64 = MARKER + 3.;
const MARK_DOT: f64 = 6.;
/// The pictures of who changed a layer, on its strip.
const BADGE: f64 = 14.;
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

/// Makes the pieces each seam joins read as one clip: only the first piece
/// of a run is named (across the whole run), and a kept cut's facing ends
/// meet square at the join. A cut still waiting for review stays a gap (the
/// pieces keep their rounded ends). Tracks only; a pair not drawn side by
/// side is left alone.
pub fn join(frame: &mut Frame, review: &Review) {
    let seams = &review.seams;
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
        rights.insert(right.clone());
        next.insert(left.clone(), right.clone());
        let waiting = review.ghosts.iter().any(|g| {
            (g.layer == *left || g.layer == *right) && (frame.viewport.x(g.time) - at).abs() <= gap
        });
        if waiting {
            continue;
        }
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

/// Where ghost `g`'s cut stands: its join, later by the room an open ghost
/// before it made.
fn cut_x(frame: &Frame, review: &Review, looking: &Looking, g: &Ghost) -> f64 {
    let x = frame.viewport.x(g.time);
    match looking.open.as_deref().and_then(|id| review.ghost(id)) {
        Some(o) if o.id != g.id && g.time > o.time + 1e-6 => x + fold_width(o, frame),
        _ => x,
    }
}

/// Where the pictures of who changed a layer stand on its strip, and whose:
/// where there is no room beside the name for the stack, whoever did last.
/// It is as far from the end as from the top, in the middle of a low strip and
/// in the corner of a tall one.
fn faces<'a>(strip: &Op, by: &'a By) -> Option<(Rect, &'a [serde_json::Value])> {
    let b = strip.bounds;
    let edges = strip.detail["stripEdges"].as_array();
    let end = edges.and_then(|e| e.get(1)).and_then(|e| e.as_f64()).unwrap_or(b.x + b.width).min(b.x + b.width);
    let side = BADGE.min(b.height - 4.);
    let gap = ((b.height - side) / 2.).min(6.);
    [by.faces.len(), 1].into_iter().filter(|people| (1..=by.faces.len()).contains(people)).find_map(|people| {
        let wide = stack::width(people, side);
        (end - b.x > wide + 2. * side).then(|| (Rect::new(end - wide - gap, b.y + gap, wide, side), &by.faces[..people]))
    })
}
/// Ends the names of changed layers before the faces on their strip.
fn clear_faces(frame: &mut Frame, review: &Review) {
    let ends: HashMap<String, f64> = {
        let clips = clips(frame);
        let stand = |mark: &Mark| Some(faces(clips.get(mark.layer.as_str())?, review.faces_of(mark)?)?.0.x);
        review.marks.iter().filter_map(|mark| Some((format!("clip-content:{}", mark.layer), stand(mark)? - NAME_GAP))).collect()
    };
    for op in frame.ops.iter_mut().filter(|op| op.shape == "text") {
        if let Some(end) = ends.get(&op.id) {
            op.bounds.width = op.bounds.width.min(end - op.bounds.x).max(0.);
        }
    }
}

/// Keeps every clip name clear of the cuts on its strip: a name a cut's gap
/// (with its rounded ends) crosses moves to the first stretch between cuts
/// it fits in whole (or else the widest, where it fades out). Run on the
/// joined frame before any fold (`looking` as at rest), so a name stays put
/// when a ghost opens.
pub fn clear_names(frame: &mut Frame, review: &Review, looking: &Looking) {
    clear_faces(frame, review);
    if review.ghosts.is_empty() {
        return;
    }
    // Each cut's x, the strip it stands on (its vertical extent) and how far
    // a name keeps from it: the gap's half, the ends' curve and a gap.
    let cuts: Vec<(f64, f64, f64, f64)> = {
        let clips = clips(frame);
        let half = frame.strip_gap / 2.;
        review
            .ghosts
            .iter()
            .filter(|g| looking.open.as_deref() != Some(g.id.as_str()))
            .filter_map(|g| {
                let op = clips.get(g.layer.as_str())?;
                let b = op.bounds;
                let reach = half + op.radius + NAME_GAP;
                Some((cut_x(frame, review, looking, g), b.y, b.y + b.height, reach))
            })
            .collect()
    };
    for op in &mut frame.ops {
        if op.shape != "text" || !op.id.starts_with("clip-content:") {
            continue;
        }
        let b = op.bounds;
        let (left, right) = (b.x, b.x + b.width);
        let mut on: Vec<(f64, f64)> = cuts
            .iter()
            .filter(|(x, top, bottom, reach)| {
                *top < b.y + b.height && *bottom > b.y && *x + reach > left && *x - reach < right
            })
            .map(|c| (c.0, c.3))
            .collect();
        if on.is_empty() {
            continue;
        }
        on.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut spans = vec![];
        let mut from = left;
        for (x, reach) in on {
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

/// One marker in the ruler band: the cuts it stands for, in time order, and
/// the x its point touches.
#[derive(Clone, Debug, PartialEq)]
pub struct Marker<'a> {
    pub cuts: Vec<&'a Ghost>,
    pub x: f64,
}
impl Marker<'_> {
    /// The cut a press opens: the one after the open one among its cuts,
    /// or else its first. Its last (or only) cut open, the press closes it:
    /// the open cut itself is answered.
    pub fn next(&self, open: Option<&str>) -> &str {
        let at = self.cuts.iter().position(|g| Some(g.id.as_str()) == open);
        let i = at.map_or(0, |i| (i + 1).min(self.cuts.len() - 1));
        &self.cuts[i].id
    }
}

/// The review's cut markers over `frame`, left to right. Cuts whose markers
/// would overlap at this zoom share one (merged as at rest, so opening one
/// of its cuts never splits it). A marker whose cut is open stands over the
/// middle of the room it made; the others at their cut's (or their cuts'
/// middle).
pub fn markers<'a>(frame: &Frame, review: &'a Review, looking: &Looking) -> Vec<Marker<'a>> {
    let mut ghosts: Vec<&Ghost> = review.ghosts.iter().collect();
    ghosts.sort_by(|a, b| a.time.total_cmp(&b.time).then(a.id.cmp(&b.id)));
    let v = frame.viewport;
    // Merged at rest, by each marker's middle so far: two markers' middles
    // never come closer than a head and its room.
    let mut groups: Vec<(Vec<&Ghost>, f64)> = vec![];
    for g in ghosts {
        let x = v.x(g.time);
        match groups.last_mut() {
            Some((cuts, mid)) if x - *mid < MARKER_ROOM => {
                cuts.push(g);
                *mid = cuts.iter().map(|c| v.x(c.time)).sum::<f64>() / cuts.len() as f64;
            }
            _ => groups.push((vec![g], x)),
        }
    }
    let open = looking.open.as_deref().and_then(|id| review.ghost(id));
    groups
        .into_iter()
        .map(|(cuts, _)| {
            let x = match open.filter(|o| cuts.iter().any(|c| c.id == o.id)) {
                Some(o) => v.x(o.time) + fold_width(o, frame) / 2.,
                None => {
                    cuts.iter()
                        .map(|g| cut_x(frame, review, looking, g))
                        .sum::<f64>()
                        / cuts.len() as f64
                }
            };
            Marker { cuts, x }
        })
        .filter(|m| m.x + MARKER / 2. > v.layer_column && m.x - MARKER / 2. < v.width)
        .collect()
}

/// What the pointer has open: the ghost under it and the one a press opened
/// (the frame is [`fold_at`] it), and the layer a Changes card row points
/// at from the Agent panel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Looking {
    pub hover: Option<String>,
    pub open: Option<String>,
    pub focus: Option<String>,
}

/// How far a review has come in, as it arrives and as it goes. It goes back the
/// way it came, faster, and turns round from wherever it is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Arrival {
    /// Seconds of the way in.
    at: f32,
}
/// One mark's own time, and how much later the last one across starts.
const ARRIVE: f32 = 0.2;
const ACROSS: f32 = 0.12;
const GOING: f32 = 2.5;
/// A face's size as it starts.
const FACE_FROM: f64 = 0.85;
impl Arrival {
    /// `dt` seconds further in, or out: whether it is still on its way.
    pub fn step(&mut self, here: bool, dt: f32) -> bool {
        let end = if here { ARRIVE + ACROSS } else { 0. };
        self.at = if here { (self.at + dt).min(end) } else { (self.at - dt * GOING).max(end) };
        self.at != end
    }
    pub fn gone(self) -> bool {
        self.at <= 0.
    }
    /// How much of what stands `across` (0 to 1) is there.
    pub fn of(self, across: f32) -> f32 {
        let left = 1. - ((self.at - ACROSS * across.clamp(0., 1.)) / ARRIVE).clamp(0., 1.);
        1. - left * left * left
    }
}
/// The marks among `ops` as far as they have arrived, from the first to the
/// last across; `still`, all at once and at their size.
pub fn arrive(ops: &mut [Op], arrival: Arrival, frame: &Frame, still: bool) {
    let v = &frame.viewport;
    for op in ops.iter_mut().filter(|op| op.id.starts_with("change")) {
        let across = (op.bounds.x - v.layer_column) / (v.width - v.layer_column).max(1.);
        let there = arrival.of(if still { 0. } else { across as f32 }) as f64;
        op.opacity *= there;
        if op.shape == "avatar" && !still {
            let b = op.bounds;
            let [x, y] = [b.width, b.height].map(|side| side * (1. - FACE_FROM) * (1. - there) / 2.);
            op.bounds = Rect::new(b.x + x, b.y + y, b.width - 2. * x, b.height - 2. * y);
        }
    }
}

/// What stays between the bar and a clip beside it.
const BESIDE_BAR: f64 = 8.;
/// Where a bar `width` wide stands clear of the clips between `top` and
/// `bottom`, of all of them or of the `only` ones: its left edge, as near to
/// the middle of `room` as there is such a place.
pub fn clear_place(frame: &Frame, room: [f64; 2], [top, bottom]: [f64; 2], width: f64, only: Option<&Review>) -> Option<f64> {
    let taken: Vec<[f64; 2]> = clips(frame)
        .into_iter()
        .filter(|(id, op)| op.bounds.y < bottom && op.bounds.y + op.bounds.height > top && only.is_none_or(|review| review.mark(id).is_some()))
        .map(|(_, op)| [op.bounds.x - BESIDE_BAR, op.bounds.x + op.bounds.width + BESIDE_BAR])
        .collect();
    let middle = (room[0] + room[1] - width) / 2.;
    let beside = taken.iter().flat_map(|[from, to]| [from - width, *to]);
    std::iter::once(middle)
        .chain(beside)
        .filter(|x| *x >= room[0] && x + width <= room[1])
        .filter(|x| taken.iter().all(|[from, to]| x + width <= *from || x >= to))
        .min_by(|a, b| (a - middle).abs().total_cmp(&(b - middle).abs()))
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
        let by = mark.by.as_ref().or(review.by.as_ref());
        let brought = by.is_some() || review.came.is_some();
        let color = match mark.treatment {
            // The faces say who.
            _ if brought => t.colors.text,
            Treatment::Added => t.colors.success,
            Treatment::Changed => t.strip(t.colors.labels.blue, StripState::Rest).bottom,
        };
        let (b, strip) = (op.bounds, op.clip);
        let mut rim = Op::new(format!("change:{}", mark.layer), "ring", b, color);
        rim.stroke = 1.;
        rim.radius = op.radius;
        rim.opacity = 0.7;
        rim.clip = op.clip;
        rim.detail = json!({"tooltip": mark.tooltip(review), "treatment": match mark.treatment {
            Treatment::Added => "added", Treatment::Changed => "changed" }});
        out.push(rim);
        if brought {
            if let Some((at, whose)) = review.faces_of(mark).and_then(|by| faces(op, by)) {
                let mut faces = Op::new(format!("change-who:{}", mark.layer), "avatar", at, color);
                faces.detail = json!(whose);
                faces.clip = strip;
                faces.decorative = true;
                out.push(faces);
            }
            continue;
        }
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
    // The layer a Changes card row points at: an accent ring on its strip.
    if let Some(op) = looking.focus.as_deref().and_then(|id| clips.get(id)) {
        let mut ring = Op::new(
            format!("focus:{}", looking.focus.as_deref().unwrap_or_default()),
            "ring",
            op.bounds,
            t.colors.accent,
        );
        ring.stroke = 2.;
        ring.radius = op.radius;
        ring.clip = op.clip;
        ring.decorative = true;
        out.push(ring);
    }
    // An open ghost: the room the frame was folded open by, with the removed
    // clip standing in it.
    if let Some(g) = looking.open.as_deref().and_then(|id| review.ghost(id))
        && let Some(op) = clips.get(g.layer.as_str())
    {
        let b = op.bounds;
        let x = frame.viewport.x(g.time);
        // Its own even gaps either side, as between any two clips.
        let half = frame.strip_gap / 2.;
        let r = Rect::new(
            x + half,
            b.y,
            (fold_width(g, frame) - 2. * half).max(1.),
            b.height,
        );
        out.extend(slab(g, op, r, kind_color(&g.kind, t), t));
    }
    // Everything stays inside the tracks, as the clips do.
    if let Some(area) = clips.values().find_map(|o| o.clip) {
        for op in &mut out {
            if op.clip.is_none() {
                op.clip = Some(area);
            }
        }
    }
    // The markers stand in the ruler band, over the tracks' clip.
    out.extend(marker_ops(frame, review, looking, t));
    out
}

/// The cut markers' ops: `ghost:<cut>` (the teardrop, `cut-pin`, what takes
/// the pointer; its cut is the one a press opens, or the open one, which a
/// press closes) and `ghost-count:<cut>`
/// on a marker that stands for more than one cut.
pub fn marker_ops(frame: &Frame, review: &Review, looking: &Looking, t: &Tokens) -> Vec<Op> {
    let mut out = vec![];
    let foot = t.metrics.ruler as f64;
    for m in markers(frame, review, looking) {
        let target = m.next(looking.open.as_deref()).to_owned();
        let has = |id: Option<&str>| id.is_some_and(|id| m.cuts.iter().any(|g| g.id == id));
        let (hovered, open) = (has(looking.hover.as_deref()), has(looking.open.as_deref()));
        let check = m.cuts.iter().any(|g| g.check);
        // One kind's colour, or the pale grey of a pause for a mix.
        let kind = m.cuts[0].kind.as_str();
        let same = m.cuts.iter().all(|g| g.kind == kind);
        let tint = if check {
            t.colors.warning
        } else {
            kind_color(if same { kind } else { "pause" }, t)
        };
        let tooltip = match m.cuts.as_slice() {
            [g] => g.title(),
            cuts => {
                let mut kinds: Vec<&str> = vec![];
                for g in cuts {
                    if !kinds.contains(&g.kind_name()) {
                        kinds.push(g.kind_name());
                    }
                }
                format!("{} cuts here: {}", cuts.len(), kinds.join(", "))
            }
        };
        let r = Rect::new(m.x - MARKER / 2., foot - MARKER_TALL, MARKER, MARKER_TALL);
        let mut pin = Op::new(format!("ghost:{target}"), "cut-pin", r, t.colors.floating);
        pin.opacity = 0.86;
        // The rim of light brightens under the pointer and on the open cut.
        let rim = match (open, hovered) {
            (true, _) => 0.8,
            (false, true) => 0.6,
            _ => 0.3,
        };
        pin.detail = json!({
            // The open cut's card says it already: no tooltip over its room.
            "tooltip": if open && m.cuts.len() == 1 { String::new() } else { tooltip.clone() },
            "label": tooltip,
            "tint": tint,
            "rim": rim,
            "count": m.cuts.len(),
            "cuts": m.cuts.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
            "cursor": "arrow",
        });
        out.push(pin);
        if m.cuts.len() > 1 {
            let mut count = Op::new(
                format!("ghost-count:{target}"),
                "text",
                Rect::new(r.x, r.y, MARKER, MARKER),
                tint,
            );
            count.text = Some(if m.cuts.len() > 9 {
                "9+".into()
            } else {
                m.cuts.len().to_string()
            });
            count.font_size = (t.typography.minimum as f64 - 1.).max(9.);
            count.detail = json!({"align": "center", "weight": 650.});
            count.decorative = true;
            out.push(count);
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
    body.id = format!("ghost-body:{}", g.id);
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
/// `Step::Ghost(cut)` (a marker: the cut its press opens; an open ghost's
/// body: its own) or `Step::Mark(layer)`, with its tooltip.
pub fn hit(ops: &[Op], x: f64, y: f64) -> Option<(Step, String)> {
    let within = |o: &Op, slop: f64| {
        let b = o.bounds;
        x >= b.x - slop && x <= b.x + b.width + slop && y >= b.y - slop && y <= b.y + b.height
    };
    ops.iter().rev().find_map(|o| {
        let tip = o.detail["tooltip"].as_str().unwrap_or_default().to_owned();
        if let Some(id) = o.id.strip_prefix("ghost:") {
            return within(o, 2.).then(|| (Step::Ghost(id.to_owned()), tip));
        }
        if let Some(id) = o.id.strip_prefix("ghost-body:") {
            return within(o, 0.).then(|| (Step::Ghost(id.to_owned()), tip));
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
            kind_color: None,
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
            filmstrip: None,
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
                by: None,
            }],
            seams: vec![("A".into(), "B".into())],
            ..Default::default()
        }
    }

    #[test]
    fn the_bar_stands_where_no_clip_is_as_near_the_middle_as_there_is_room() {
        let clip = |id: &str, x: f64, y: f64, width: f64| Op::new(format!("clip:{id}"), "clip", Rect::new(x, y, width, 26.), 0);
        let of = |ops: Vec<Op>| {
            let (mut f, _) = frame();
            f.ops = ops;
            f
        };
        let (room, down) = ([100., 900.], [160., 200.]);
        let place = |frame: &Frame, only: Option<&Review>| clear_place(frame, room, down, 300., only);
        assert_eq!(place(&of(vec![clip("above", 100., 100., 800.)]), None), Some(350.));
        // One at the right pushes it left, up to its gap.
        let right = of(vec![clip("a", 600., 170., 300.)]);
        assert_eq!(place(&right, None), Some(600. - BESIDE_BAR - 300.));
        let long = of(vec![clip("a", 600., 170., 300.), clip("b", 100., 190., 700.)]);
        assert_eq!(place(&long, None), None);
        let a = Review { marks: vec![Mark { layer: "a".into(), treatment: Treatment::Changed, lines: vec![], by: None }], ..Default::default() };
        assert_eq!(place(&long, Some(&a)), Some(600. - BESIDE_BAR - 300.));
    }
    #[test]
    fn marks_arrive_from_the_first_to_the_last_and_turn_round_on_the_way() {
        let mut arrival = Arrival::default();
        assert!(arrival.gone() && arrival.of(0.) == 0.);
        assert!(arrival.step(true, 0.1));
        let on_the_way = arrival;
        assert!(arrival.of(0.) > arrival.of(0.5) && arrival.of(0.5) > arrival.of(1.));
        // Out again from where it is, without a jump, and sooner than it came.
        assert!(arrival.step(false, 0.01));
        assert!(arrival.of(0.) > 0.7 * on_the_way.of(0.));
        assert!(!arrival.step(false, 0.05));
        assert!(arrival.gone());
        while arrival.step(true, 1. / 60.) {}
        assert_eq!((arrival.of(0.), arrival.of(1.)), (1., 1.));
    }
    #[test]
    fn a_kept_cut_is_a_seam_and_a_waiting_cut_a_gap() {
        // Kept: the pieces meet square at the join.
        let (mut f, _) = frame();
        let (a, b) = (bounds(&f, "A"), bounds(&f, "B"));
        assert!(b.x - (a.x + a.width) > 0., "drawn apart before");
        let kept = Review {
            ghosts: vec![],
            ..review()
        };
        join(&mut f, &kept);
        let (a, b) = (bounds(&f, "A"), bounds(&f, "B"));
        assert!((a.x + a.width - b.x).abs() < 1e-9, "they meet: {a:?} {b:?}");
        assert!((b.x - 400.).abs() < 1e-9, "at the join's time");
        let joined = |f: &Frame, id: &str| {
            f.ops
                .iter()
                .find(|o| o.id == format!("clip:{id}"))
                .unwrap()
                .detail["joined"]
                .clone()
        };
        assert_eq!(joined(&f, "A"), json!([false, true]));
        assert_eq!(joined(&f, "B"), json!([true, false]));
        // C is not joined: its gap stays.
        assert!(joined(&f, "C").is_null());
        let name = |f: &Frame, id: &str| {
            f.ops
                .iter()
                .find(|o| o.id == format!("clip-content:{id}"))
                .and_then(|o| o.text.clone())
        };
        assert_eq!(name(&f, "B").as_deref(), Some(""), "a later piece is quiet");
        assert_eq!(name(&f, "A").as_deref(), Some("Clip A"));
        let a_name = f.ops.iter().find(|o| o.id == "clip-content:A").unwrap().bounds;
        assert!(a_name.x + a_name.width > 400., "the run's name runs on past its first piece");
        let t = Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default());
        assert!(
            ops(&f, &kept, &Looking::default(), true, &t)
                .iter()
                .any(|o| o.id == "seam:A"),
            "a quiet seam"
        );
        // Waiting for review: a gap, the pieces' own rounded ends, one name.
        let (mut f, t) = frame();
        let drawn = (bounds(&f, "A"), bounds(&f, "B"));
        join(&mut f, &review());
        assert_eq!((bounds(&f, "A"), bounds(&f, "B")), drawn, "the gap stays");
        assert!(joined(&f, "A").is_null() && joined(&f, "B").is_null());
        assert_eq!(name(&f, "B").as_deref(), Some(""), "still one clip in name");
        let ops = ops(&f, &review(), &Looking::default(), true, &t);
        assert!(!ops.iter().any(|o| o.id == "seam:A"), "no seam over a gap");
        // Nothing of a cut is drawn on the clip itself.
        let strip = bounds(&f, "A");
        assert!(
            ops.iter()
                .filter(|o| o.id.starts_with("ghost"))
                .all(|o| o.bounds.y + o.bounds.height <= strip.y)
        );
    }

    #[test]
    fn a_changes_row_points_at_its_layer_with_an_accent_ring_and_nothing_else_moves() {
        let (f, t) = frame();
        let at_rest = ops(&f, &Review::default(), &Looking::default(), true, &t);
        assert!(!at_rest.iter().any(|o| o.id.starts_with("focus:")));
        let looking = Looking {
            focus: Some("B".into()),
            ..Default::default()
        };
        let ops = ops(&f, &Review::default(), &looking, true, &t);
        let ring = ops.iter().find(|o| o.id == "focus:B").expect("ringed");
        assert_eq!(ring.shape, "ring");
        assert_eq!(ring.color, t.colors.accent);
        assert_eq!(ring.bounds, bounds(&f, "B"), "on its strip, which stays where it was");
        let gone = Looking {
            focus: Some("gone".into()),
            ..Default::default()
        };
        assert!(!super::ops(&f, &Review::default(), &gone, true, &t)
            .iter()
            .any(|o| o.id.starts_with("focus:")));
    }

    #[test]
    fn a_marker_stands_over_the_cut_and_opening_it_makes_room_for_the_removed_clip() {
        let (mut f, t) = frame();
        let mut r = review();
        r.ghosts.push(Ghost { id: "cut2".into(), layer: "C".into(), time: 5., length: 0.5, kind: "filler".into(), ..Default::default() });
        join(&mut f, &r);
        let ops = ops(&f, &r, &Looking::default(), true, &t);
        let pin = ops.iter().find(|o| o.id == "ghost:cut1").unwrap();
        let ruler = t.metrics.ruler as f64;
        assert_eq!(pin.shape, "cut-pin");
        assert!(
            (pin.bounds.x + pin.bounds.width / 2. - 400.).abs() < 1e-9,
            "centred on the cut"
        );
        assert!(
            (pin.bounds.y + pin.bounds.height - ruler).abs() < 1e-9,
            "its point on the ruler's foot"
        );
        assert!(pin.bounds.y >= 0., "inside the ruler band");
        assert_eq!(
            pin.detail["tint"],
            json!(t.colors.warning),
            "asked to check: warning tint"
        );
        let later = ops.iter().find(|o| o.id == "ghost:cut2").unwrap();
        assert_eq!(
            later.detail["tint"],
            json!(kind_color("filler", &t)),
            "by kind"
        );
        assert_eq!(later.detail["count"], json!(1));
        assert!(
            !ops.iter().any(|o| o.id.starts_with("ghost-count:")),
            "one cut each: no count"
        );
        assert_eq!(
            hit(&ops, 402., ruler - 8.).map(|h| h.0),
            Some(Step::Ghost("cut1".into()))
        );
        assert_eq!(
            hit(&ops, 402., bounds(&f, "B").y + 4.).map(|h| h.0),
            None,
            "the clip itself opens nothing"
        );
        // Opened: the frame folds open at the join and the clip stands in it.
        let before_c = bounds(&f, "C");
        fold_at(&mut f, &r.ghosts[0]);
        assert!(
            (bounds(&f, "C").x - before_c.x - 80.).abs() < 1e-9,
            "after the join moves right"
        );
        let open = Looking {
            hover: None,
            open: Some("cut1".into()),
            ..Default::default()
        };
        let ops = super::ops(&f, &r, &open, true, &t);
        let half = f.strip_gap / 2.;
        let slab = ops.iter().find(|o| o.id == "ghost-body:cut1").unwrap();
        assert_eq!(
            (slab.shape, slab.bounds.x, slab.bounds.width),
            ("clip", 400. + half, 80. - 2. * half),
            "0.8 s at 100 pt/s, gapped"
        );
        let pin = ops.iter().find(|o| o.id == "ghost:cut1").unwrap();
        assert!(
            (pin.bounds.x + pin.bounds.width / 2. - 440.).abs() < 1e-9,
            "over the room's middle"
        );
        assert_eq!(
            pin.detail["rim"],
            json!(0.8),
            "the open cut's rim is bright"
        );
        assert_eq!(
            pin.detail["tooltip"],
            json!(""),
            "its card says it: no tooltip over the room"
        );
        assert_eq!(pin.detail["label"], json!(r.ghosts[0].title()));
        let later = ops.iter().find(|o| o.id == "ghost:cut2").unwrap();
        assert!(
            (later.bounds.x + later.bounds.width / 2. - 780.).abs() < 1e-9,
            "a later marker moves with the room"
        );
        assert_eq!(
            hit(&ops, 450., slab.bounds.y + 4.).map(|h| h.0),
            Some(Step::Ghost("cut1".into()))
        );
    }

    #[test]
    fn markers_that_would_overlap_merge_and_a_press_steps_through_them() {
        let (f, t) = frame();
        let g = |id: &str, time: f64, kind: &str| Ghost {
            id: id.into(),
            layer: "B".into(),
            time,
            length: 0.2,
            kind: kind.into(),
            ..Default::default()
        };
        let r = Review {
            ghosts: vec![
                g("a", 3., "pause"),
                g("b", 3.05, "filler"),
                g("c", 3.1, "pause"),
                g("d", 4., "pause"),
            ],
            ..Default::default()
        };
        let ms = markers(&f, &r, &Looking::default());
        assert_eq!(
            ms.iter().map(|m| m.cuts.len()).collect::<Vec<_>>(),
            vec![3, 1]
        );
        assert!((ms[0].x - 505.).abs() < 1e-9, "at its cuts' middle");
        let ops = ops(&f, &r, &Looking::default(), false, &t);
        let pins: Vec<&Op> = ops.iter().filter(|o| o.shape == "cut-pin").collect();
        assert_eq!(pins.len(), 2, "merged, not stacked");
        for w in pins.windows(2) {
            assert!(
                w[1].bounds.x - (w[0].bounds.x + w[0].bounds.width) >= 0.,
                "no overlap"
            );
        }
        assert_eq!(pins[0].id, "ghost:a", "a press opens its first");
        assert_eq!(pins[0].detail["count"], json!(3));
        assert_eq!(
            pins[0].detail["tint"],
            json!(kind_color("pause", &t)),
            "a mix: the quiet grey"
        );
        assert_eq!(
            pins[0].detail["tooltip"],
            json!("3 cuts here: Pause, Filler")
        );
        let count = ops.iter().find(|o| o.id == "ghost-count:a").unwrap();
        assert_eq!(count.text.as_deref(), Some("3"));
        // Open, it stays one marker and the next press steps on; past its
        // last cut a press closes it (the open cut is answered).
        for (open, next) in [("a", "b"), ("b", "c"), ("c", "c")] {
            let looking = Looking {
                hover: None,
                open: Some(open.into()),
                ..Default::default()
            };
            let ms = markers(&f, &r, &looking);
            assert_eq!(ms.len(), 2, "never splits when one of its cuts opens");
            assert_eq!(ms[0].next(Some(open)), next);
            let ops = marker_ops(&f, &r, &looking, &t);
            assert_eq!(ops[0].id, format!("ghost:{next}"));
        }
        // Zoomed in, the same cuts stand apart.
        let mut v = f.viewport;
        v.pps = 1000.;
        let mut wide = f.clone();
        wide.viewport = v;
        let mut far = r.clone();
        far.ghosts.truncate(3);
        far.ghosts.iter_mut().for_each(|g| g.time -= 2.9);
        assert_eq!(markers(&wide, &far, &Looking::default()).len(), 3);
    }

    fn name(f: &Frame, id: &str) -> Rect {
        f.ops.iter().find(|o| o.id == format!("clip-content:{id}")).unwrap().bounds
    }

    #[test]
    fn a_cut_never_crosses_a_name() {
        let (mut f, _) = frame();
        let mut r = review();
        join(&mut f, &r);
        let before = name(&f, "A");
        assert!(
            before.x < 400. && before.x + before.width > 400.,
            "the run's name crosses the cut"
        );
        let reach = f.strip_gap / 2. + f.ops.iter().find(|o| o.id == "clip:B").unwrap().radius;
        // Room before the cut: the name ends before its gap.
        clear_names(&mut f, &r, &Looking::default());
        let a = name(&f, "A");
        assert_eq!(a.x, before.x);
        assert!(a.x + a.width <= 400. - reach, "{a:?}");
        // A cut just inside the name's start: it moves past the cut.
        let (mut f, _) = frame();
        join(&mut f, &r);
        r.ghosts.push(Ghost { id: "cut0".into(), layer: "A".into(), time: 0.3, length: 0.2, ..Default::default() });
        clear_names(&mut f, &r, &Looking::default());
        let a = name(&f, "A");
        assert!(a.x >= 230. + reach, "after the cut: {a:?}");
        assert!(a.x + a.width <= 400. - reach, "and before the next: {a:?}");
        // A name no cut crosses is left as drawn.
        let c = name(&f, "C");
        let (g, _) = frame();
        assert_eq!(c, name(&g, "C"));
    }

    #[test]
    fn a_short_ghost_opens_readable_and_never_splits_a_name() {
        let (mut f, t) = frame();
        let mut r = review();
        r.ghosts = vec![Ghost { id: "short".into(), layer: "A".into(), time: 0.4, length: 0.05, kind: "pause".into(), ..Default::default() }];
        join(&mut f, &r);
        let piece = f.ops.iter().find(|o| o.id == "clip:A").unwrap().clone();
        clear_names(&mut f, &r, &Looking::default());
        fold_at(&mut f, &r.ghosts[0]);
        let open = Looking { hover: None, open: Some("short".into()), ..Default::default() };
        let ops = ops(&f, &r, &open, true, &t);
        let half = f.strip_gap / 2.;
        let slab = ops.iter().find(|o| o.id == "ghost-body:short").unwrap();
        assert_eq!(
            (slab.bounds.x, slab.bounds.width),
            (240. + half, FOLD_LEAST - 2. * half),
            "a 5 pt cut opens readable"
        );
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
        assert_eq!(
            slab.detail["stripEdges"],
            json!([240. + half, 240. + FOLD_LEAST - half])
        );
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
        let name = |layer: &str| (layer == "C").then(|| "Close-up".to_owned());
        assert_eq!(r.says(&Step::Mark("C".into()), name).0, "Close-up · Scale 100% → 110%");
        assert_eq!(r.says(&steps[0].1, name).0, "Pause · 0.8 s");
    }
    #[test]
    fn a_pull_is_marked_with_whose_it_is_and_steps_through_every_change() {
        let (f, t) = frame();
        let ana = By { name: "ana".into(), faces: vec![json!({"face": "pip"})] };
        let stop = |layer: Option<&str>, at| Stop {
            composition: "main".into(), layer: layer.map(Into::into), at, said: "Title · Larger text".into(), by: Some(ana.clone()),
        };
        let mut r = Review {
            came: Some(Came::Pulled),
            by: Some(ana.clone()),
            faces: ana.faces.clone(),
            stops: vec![stop(None, 9.), stop(Some("C"), 5.)],
            ghosts: vec![],
            ..review()
        };
        assert_eq!(r.summary(), "ana changed 2 things");
        // Where one is gone there is no strip to mark, and still a step to it.
        assert_eq!(r.steps(|_| None), [(9., Step::Stop(0)), (5., Step::Stop(1))]);
        assert_eq!(r.says(&Step::Stop(1), |_| None), ("Title · Larger text".into(), Some(&ana)));
        assert_eq!(r.counted(), "", "it is in the summary");
        let restored = Review { came: Some(Came::Restored("First Cut".into())), ..r.clone() };
        assert_eq!((restored.summary().as_str(), restored.counted().as_str()), ("Restored First Cut", "2 changes"));
        let merged = Came::Merged { from: "Warm Evening".into(), into: "Main".into() };
        let merged = Review { came: Some(merged), ..r.clone() };
        assert_eq!((merged.summary().as_str(), merged.counted().as_str()), (pm_environment::here!("Merged Warm Evening into Main on this Mac"), ""));
        assert_eq!(Review { sent: true, ..merged }.summary(), "Merged Warm Evening into Main");
        r.marks[0].by = Some(ana.clone());
        let all = ops(&f, &r, &Looking::default(), false, &t);
        assert!(!all.iter().any(|op| op.shape == "avatar"), "one person's face is in the bar");
        r.faces.push(json!({"face": "hoot"}));
        let ops = ops(&f, &r, &Looking::default(), false, &t);
        let find = |id: &str| ops.iter().find(|op| op.id == id).unwrap();
        assert_eq!(find("change:C").color, t.colors.text);
        assert_eq!(find("change:C").detail["tooltip"], "Changed by ana: Scale 100% → 110%");
        assert_eq!(find("change-who:C").detail, json!([{"face": "pip"}]));
        let mut f = f.clone();
        let who = find("change-who:C").bounds;
        let name = |f: &Frame| f.ops.iter().find(|op| op.id == "clip-content:C").unwrap().bounds;
        f.ops.iter_mut().find(|op| op.id == "clip-content:C").unwrap().bounds.width = 500.;
        clear_names(&mut f, &r, &Looking::default());
        assert!(name(&f).x + name(&f).width < who.x, "a long name ends before the face");
    }
    #[test]
    fn what_several_changed_carries_all_their_faces_where_there_is_room() {
        let (f, t) = frame();
        let face = |name: &str| json!({"face": name});
        let all = ["pip", "nova", "dawn", "curl"].map(face);
        let marked = |people: usize, f: &Frame| {
            let by = By { name: "ana and kit".into(), faces: all[..people].to_vec() };
            let mut r = Review { came: Some(Came::Pulled), faces: all.to_vec(), ghosts: vec![], ..review() };
            r.marks[0].by = Some(by.clone());
            r.stops = vec![Stop { said: "Title · Larger text".into(), by: Some(by), ..Default::default() }];
            let ops = ops(f, &r, &Looking::default(), false, &t);
            let op = ops.iter().find(|op| op.id == "change-who:C").map(|op| (op.bounds, op.detail.as_array().unwrap().len()));
            (op, r.says(&Step::Stop(0), |_| None).0)
        };
        let clip = f.ops.iter().find(|op| op.id == "clip:C").unwrap().bounds;
        let mut low = f.clone();
        let strip = low.ops.iter_mut().find(|op| op.id == "clip:C").unwrap();
        strip.bounds.width = 5. * BADGE;
        strip.detail["stripEdges"] = json!(null);
        for (people, wide) in [(1, 1.), (2, 1.85), (4, 2.7)] {
            let ((at, drawn), said) = (marked(people, &f).0.unwrap(), marked(people, &f).1);
            assert_eq!(((at.width / at.height * 100.).round() / 100., drawn), (wide, people));
            assert!(at.x > clip.x && at.x + at.width < clip.x + clip.width);
            // One person's face says who it was.
            assert_eq!(said, if people > 1 { "ana and kit · Title · Larger text" } else { "Title · Larger text" });
        }
        // No room for all of them: whoever did last, as if they were alone.
        assert_eq!(marked(4, &low).0.unwrap().1, 4);
        low.ops.iter_mut().find(|op| op.id == "clip:C").unwrap().bounds.width = 3.5 * BADGE;
        assert_eq!(marked(2, &low), (marked(1, &low).0, marked(2, &f).1));
        low.ops.iter_mut().find(|op| op.id == "clip:C").unwrap().bounds.width = 2. * BADGE;
        assert_eq!(marked(2, &low).0, None);
    }
}
