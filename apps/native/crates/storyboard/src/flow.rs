//! The story a storyboard tells: [`flow`], the order a reader follows (along
//! the arrows, then top to bottom and left to right), and [`describe`], the
//! concise outline an agent reads before anything else.
//!
//! Frames are the units of the flow: an arrow touching an element in a frame
//! leads from or to that frame, and arrows between elements of one frame
//! order its contents. Arrows define the order where they exist (a cycle is
//! broken at its first element in reading order); a reader follows one branch
//! to its end before the next. Everything no arrow reaches comes after, in
//! reading order: rows of boxes that overlap vertically, left to right.
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use kurbo::Rect;
use serde::Serialize;

use crate::Id;
use crate::model::{Anchor, Document, Element, End, Kind};

/// The order a reader follows through a storyboard.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Flow {
    /// Every element but arrows, in the story's order; a frame's elements
    /// follow it.
    pub order: Vec<Id>,
    /// The frames and the elements in no frame, in the story's order.
    pub steps: Vec<Step>,
}

/// A frame or an element in no frame, as the flow passes it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Step {
    pub id: Id,
    /// A frame's elements (but arrows), in order.
    pub contents: Vec<Id>,
    /// Arrows leading from the step (or its contents) to other steps.
    pub next: Vec<Link>,
    /// Whether arrows lead to or from the step.
    pub connected: bool,
}

/// An arrow from one step to another.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Link {
    pub to: Id,
    pub arrow: Id,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// The flow of a storyboard.
pub fn flow(document: &Document) -> Flow {
    let elements = document.elements();
    let frame_of = |e: &Element| {
        e.frame
            .filter(|f| document.element(*f).is_some_and(Element::is_frame))
    };
    let units: Vec<&Element> = elements
        .iter()
        .filter(|e| !e.is_arrow() && frame_of(e).is_none())
        .collect();
    let unit_of = |id: Id| document.element(id).map(|e| frame_of(e).unwrap_or(e.id));
    let mut links: Vec<(Id, Link)> = Vec::new();
    let mut inner: HashMap<Id, Vec<(Id, Id)>> = HashMap::new();
    for element in elements {
        let Kind::Arrow(arrow) = &element.kind else {
            continue;
        };
        let (Some(from), Some(to)) = (arrow.from.attached(), arrow.to.attached()) else {
            continue;
        };
        let (Some(a), Some(b)) = (unit_of(from), unit_of(to)) else {
            continue;
        };
        if a != b {
            links.push((
                a,
                Link {
                    to: b,
                    arrow: element.id,
                    label: arrow.label.clone(),
                },
            ));
        } else if from != to && from != a && to != a {
            inner.entry(a).or_default().push((from, to));
        }
    }
    let unit_edges: Vec<(Id, Id)> = links.iter().map(|(a, link)| (*a, link.to)).collect();
    let ordered = order(
        &units.iter().map(|e| (e.id, e.rect())).collect::<Vec<_>>(),
        &unit_edges,
    );
    let connected: HashSet<Id> = unit_edges.iter().flat_map(|(a, b)| [*a, *b]).collect();
    let mut steps = Vec::with_capacity(ordered.len());
    let mut all = Vec::with_capacity(elements.len());
    for id in ordered {
        let contents = if document.element(id).is_some_and(Element::is_frame) {
            let children: Vec<(Id, Rect)> = elements
                .iter()
                .filter(|e| !e.is_arrow() && frame_of(e) == Some(id))
                .map(|e| (e.id, e.rect()))
                .collect();
            order(&children, inner.get(&id).map_or(&[][..], Vec::as_slice))
        } else {
            Vec::new()
        };
        all.push(id);
        all.extend(&contents);
        let next = links
            .iter()
            .filter(|(a, _)| *a == id)
            .map(|(_, link)| link.clone())
            .collect();
        steps.push(Step {
            id,
            contents,
            next,
            connected: connected.contains(&id),
        });
    }
    Flow { order: all, steps }
}

/// `nodes` in flow order: those `edges` connect first (topologically, one
/// branch to its end before the next, cycles broken at the first node in
/// reading order), then the rest in reading order.
fn order(nodes: &[(Id, Rect)], edges: &[(Id, Id)]) -> Vec<Id> {
    let rank = reading_ranks(nodes);
    let known: HashSet<Id> = nodes.iter().map(|(id, _)| *id).collect();
    let edges: Vec<(Id, Id)> = edges
        .iter()
        .copied()
        .filter(|(a, b)| a != b && known.contains(a) && known.contains(b))
        .collect();
    let connected: HashSet<Id> = edges.iter().flat_map(|(a, b)| [*a, *b]).collect();
    let mut incoming: HashMap<Id, usize> = connected.iter().map(|id| (*id, 0)).collect();
    for (_, b) in &edges {
        *incoming.entry(*b).or_default() += 1;
    }
    let by_rank = |ids: &mut Vec<Id>| ids.sort_by_key(|id| rank[id]);
    let mut ready: Vec<Id> = incoming
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(id, _)| *id)
        .collect();
    by_rank(&mut ready);
    let mut fresh: Vec<Id> = Vec::new();
    let mut done: HashSet<Id> = HashSet::new();
    let mut out = Vec::with_capacity(nodes.len());
    while done.len() < connected.len() {
        let next = if let Some(id) = fresh.first().copied() {
            id
        } else if let Some(id) = ready.first().copied() {
            id
        } else {
            // A cycle: enter it at its first node in reading order.
            let mut rest: Vec<Id> = connected
                .iter()
                .filter(|id| !done.contains(id))
                .copied()
                .collect();
            by_rank(&mut rest);
            rest[0]
        };
        ready.retain(|id| *id != next);
        done.insert(next);
        out.push(next);
        fresh.clear();
        for (a, b) in &edges {
            if *a == next && !done.contains(b) {
                let count = incoming.entry(*b).or_default();
                *count = count.saturating_sub(1);
                if *count == 0 && !ready.contains(b) {
                    ready.push(*b);
                    fresh.push(*b);
                }
            }
        }
        by_rank(&mut ready);
        by_rank(&mut fresh);
    }
    let mut rest: Vec<Id> = nodes
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| !connected.contains(id))
        .collect();
    by_rank(&mut rest);
    out.extend(rest);
    out
}

/// Each node's place in reading order: rows top to bottom (a box whose middle
/// is above the bottom of a row's first box joins that row), left to right in a row.
fn reading_ranks(nodes: &[(Id, Rect)]) -> HashMap<Id, usize> {
    let mut sorted: Vec<&(Id, Rect)> = nodes.iter().collect();
    sorted.sort_by(|a, b| a.1.y0.total_cmp(&b.1.y0).then(a.1.x0.total_cmp(&b.1.x0)));
    let mut rows: Vec<Vec<&(Id, Rect)>> = Vec::new();
    for node in sorted {
        match rows.last_mut() {
            Some(row) if node.1.center().y < row[0].1.y1 => row.push(node),
            _ => rows.push(vec![node]),
        }
    }
    let mut ranks = HashMap::with_capacity(nodes.len());
    for mut row in rows {
        row.sort_by(|a, b| a.1.x0.total_cmp(&b.1.x0).then(a.1.y0.total_cmp(&b.1.y0)));
        for (id, _) in row {
            let next = ranks.len();
            ranks.insert(*id, next);
        }
    }
    ranks
}

/// A concise outline of the storyboard for an agent: its name and AI, what
/// it holds, the flow with arrow labels, each frame with its contents, the
/// elements in no frame, and the open comment threads. Ids are given so the
/// agent can name elements in edits.
pub fn describe(document: &Document) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Powermove Storyboard “{}” ({})",
        document.name, document.id
    );
    match &document.model {
        Some(model) if model.model.trim().is_empty() => {
            let _ = writeln!(out, "AI: not chosen; images: {}", model.image_model());
        }
        Some(model) => {
            let name = model.label.clone().unwrap_or_else(|| model.model.clone());
            let effort = model
                .effort
                .as_deref()
                .map(|e| format!(", effort {e}"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "AI: {name} ({} {}{effort}); images: {}",
                model.provider.name(),
                model.model,
                model.image_model()
            );
        }
        None => out.push_str("AI: not chosen\n"),
    }
    let _ = writeln!(out, "{}", counts(document));
    let flow = flow(document);
    let chains = chains(&flow);
    if !chains.is_empty() {
        out.push_str("\nFlow:\n");
        for chain in chains {
            let _ = write!(out, "- {}", title(document, chain.start));
            for link in chain.links {
                match link.label.as_deref().filter(|l| !l.trim().is_empty()) {
                    Some(label) => {
                        let _ = write!(out, " —{}→ {}", quote(label), title(document, link.to));
                    }
                    None => {
                        let _ = write!(out, " → {}", title(document, link.to));
                    }
                }
            }
            out.push('\n');
        }
    }
    let frames: Vec<&Step> = flow
        .steps
        .iter()
        .filter(|s| is_frame(document, s.id))
        .collect();
    if !frames.is_empty() {
        out.push_str("\nFrames:\n");
        for (i, step) in frames.iter().enumerate() {
            let Some(frame) = document.element(step.id) else {
                continue;
            };
            let _ = writeln!(out, "{}. {}", i + 1, line(document, frame));
            for id in &step.contents {
                if let Some(element) = document.element(*id) {
                    let _ = writeln!(out, "   - {}", line(document, element));
                }
            }
            if step.contents.is_empty() {
                out.push_str("   (empty)\n");
            }
        }
    }
    let loose: Vec<&Step> = flow
        .steps
        .iter()
        .filter(|s| !is_frame(document, s.id))
        .collect();
    if !loose.is_empty() {
        out.push_str("\nNot in a frame:\n");
        for step in loose {
            if let Some(element) = document.element(step.id) {
                let _ = writeln!(out, "- {}", line(document, element));
            }
        }
    }
    let arrows: Vec<&Element> = document
        .elements()
        .iter()
        .filter(|e| matches!(&e.kind, Kind::Arrow(a) if a.from.attached().is_none() || a.to.attached().is_none()))
        .collect();
    if !arrows.is_empty() {
        out.push_str("\nArrows with a free end:\n");
        for arrow in arrows {
            let _ = writeln!(out, "- {}", line(document, arrow));
        }
    }
    let open: Vec<_> = document.comments().iter().filter(|c| !c.resolved).collect();
    if !open.is_empty() {
        out.push_str("\nOpen comments:\n");
        for comment in open {
            let on = match &comment.on {
                Anchor::Element { element, .. } => match document.element(*element) {
                    Some(e) => format!("on {} {}{}", e.type_name(), e.id, named(e)),
                    None => format!("on {element}"),
                },
                Anchor::Canvas { x, y, .. } => {
                    format!("on the canvas at {}, {}", number(*x), number(*y))
                }
            };
            let messages: Vec<String> = comment
                .messages
                .iter()
                .map(|m| format!("{}: {}", m.author.name, quote(&m.text)))
                .collect();
            let _ = writeln!(out, "- {} {on}: {}", comment.id, messages.join(" / "));
        }
    }
    out
}

/// A path through the flow: a step and the links followed from it.
struct Chain<'a> {
    start: Id,
    links: Vec<&'a Link>,
}

/// The flow as chains a reader follows: from each step no chain has reached
/// yet, along the first link to a step not yet reached; links left over
/// (branches, loops back) are chains of their own.
fn chains(flow: &Flow) -> Vec<Chain<'_>> {
    let steps: HashMap<Id, &Step> = flow.steps.iter().map(|s| (s.id, s)).collect();
    let mut reached: HashSet<Id> = HashSet::new();
    let mut used: HashSet<Id> = HashSet::new();
    let mut chains = Vec::new();
    for step in flow.steps.iter().filter(|s| s.connected) {
        if reached.contains(&step.id) {
            continue;
        }
        reached.insert(step.id);
        let mut chain = Chain {
            start: step.id,
            links: Vec::new(),
        };
        let mut at = step;
        while let Some(link) = at.next.iter().find(|l| !reached.contains(&l.to)) {
            reached.insert(link.to);
            used.insert(link.arrow);
            chain.links.push(link);
            match steps.get(&link.to) {
                Some(next) => at = next,
                None => break,
            }
        }
        chains.push(chain);
    }
    for step in &flow.steps {
        for link in &step.next {
            if used.insert(link.arrow) {
                chains.push(Chain {
                    start: step.id,
                    links: vec![link],
                });
            }
        }
    }
    chains
}

fn is_frame(document: &Document, id: Id) -> bool {
    document.element(id).is_some_and(Element::is_frame)
}

fn counts(document: &Document) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for element in document.elements() {
        let noun = match &element.kind {
            Kind::Footage(_) => "footage",
            Kind::Image(_) => "image",
            Kind::Youtube(_) => "YouTube video",
            Kind::Html(_) => "HTML page",
            Kind::File(_) => "file",
            Kind::Text(_) => "text",
            Kind::Note(_) => "note",
            Kind::Shape(_) => "shape",
            Kind::Frame(_) => "frame",
            Kind::Sketch(_) => "sketch",
            Kind::Arrow(_) => "arrow",
        };
        match counts.iter_mut().find(|(n, _)| *n == noun) {
            Some((_, count)) => *count += 1,
            None => counts.push((noun, 1)),
        }
    }
    let total = document.elements().len();
    let mut text = format!("{total} element{}", if total == 1 { "" } else { "s" });
    if total > 0 {
        let parts: Vec<String> = counts
            .iter()
            .map(|(noun, n)| match (*noun, *n) {
                (noun, 1) | (noun @ ("footage" | "text"), _) => format!("{n} {noun}"),
                ("sketch", n) => format!("{n} sketches"),
                (noun, n) => format!("{n} {noun}s"),
            })
            .collect();
        let _ = write!(text, ": {}", parts.join(", "));
    }
    let open = document.comments().iter().filter(|c| !c.resolved).count();
    let resolved = document.comments().len() - open;
    let _ = write!(
        text,
        ". {open} open comment thread{}, {resolved} resolved.",
        if open == 1 { "" } else { "s" }
    );
    text
}

/// How the flow names a step: a frame by its title, anything else by type and label.
fn title(document: &Document, id: Id) -> String {
    match document.element(id) {
        Some(e) if e.is_frame() && !e.label().trim().is_empty() => quote(&e.label()),
        Some(e) => format!("{} {}{}", e.type_name(), e.id, named(e)),
        None => id.to_string(),
    }
}

/// ` “label”` when the element has one.
fn named(element: &Element) -> String {
    let label = element.label();
    if label.trim().is_empty() || matches!(element.kind, Kind::Text(_) | Kind::Note(_)) {
        String::new()
    } else {
        format!(" {}", quote(&label))
    }
}

/// One element, as a line of the outline.
fn line(document: &Document, element: &Element) -> String {
    let id = element.id;
    let name = element
        .name
        .as_deref()
        .filter(|n| !n.trim().is_empty())
        .map(|n| format!(" {}", quote(n)));
    let name = name.unwrap_or_default();
    let mut text = match &element.kind {
        Kind::Frame(frame) => format!(
            "frame {id} {} at {}, {}, {} × {}",
            quote(&frame.title),
            number(element.x),
            number(element.y),
            number(element.w),
            number(element.h)
        ),
        Kind::Footage(k) => {
            let mut facts = vec![k.media.file_name().to_string()];
            facts.extend(k.media.duration.map(|d| format!("{} s", number(d))));
            if let (Some(w), Some(h)) = (k.media.width, k.media.height) {
                facts.push(format!("{w} × {h}"));
            }
            facts.extend(k.media.fps.map(|f| format!("{} fps", number(f))));
            match k.media.audio {
                Some(true) => facts.push("audio".into()),
                Some(false) => facts.push("no audio".into()),
                None => {}
            }
            let mut trim = Vec::new();
            trim.extend(k.in_point.map(|t| format!("in {} s", number(t))));
            trim.extend(k.out_point.map(|t| format!("out {} s", number(t))));
            if k.muted {
                trim.push("muted".into());
            }
            let trim = if trim.is_empty() {
                String::new()
            } else {
                format!("; {}", trim.join(", "))
            };
            format!(
                "footage {id}{name}: {}{trim} ({})",
                facts.join(", "),
                k.media.path
            )
        }
        Kind::Image(k) => {
            let size = match (k.media.width, k.media.height) {
                (Some(w), Some(h)) => format!(", {w} × {h}"),
                _ => String::new(),
            };
            let generated = k
                .generated
                .as_ref()
                .map(|g| format!(", generated by {} from {}", g.model, quote(&g.prompt)))
                .unwrap_or_default();
            format!(
                "image {id}{name}: {}{size}{generated} ({})",
                k.media.file_name(),
                k.media.path
            )
        }
        Kind::Youtube(k) => {
            let mut facts = Vec::new();
            facts.extend(k.title.as_deref().map(quote));
            facts.extend(k.channel.as_deref().map(|c| format!("by {c}")));
            facts.extend(k.duration.map(|d| format!("{} s", number(d))));
            facts.push(k.url.clone());
            facts.push(match (k.download, &k.media) {
                (crate::Download::Ready, Some(media)) => format!("downloaded to {}", media.path),
                (crate::Download::None, _) => "not downloaded".into(),
                (download, _) => format!("download {}", download.name()),
            });
            format!("youtube {id}{name}: {}", facts.join(", "))
        }
        Kind::Html(k) => format!(
            "html {id}{name}: {} at {} × {} ({})",
            k.media.file_name(),
            number(k.viewport.w),
            number(k.viewport.h),
            k.media.path
        ),
        Kind::File(k) => {
            let kind = k
                .media
                .kind
                .as_deref()
                .map(|k| format!(", {k}"))
                .unwrap_or_default();
            format!(
                "file {id}{name}: {}{kind} ({})",
                k.media.file_name(),
                k.media.path
            )
        }
        Kind::Text(k) => format!("text {id}{name}: {}", quote(&k.text)),
        Kind::Note(k) => format!("note {id}{name} ({}): {}", k.color.name(), quote(&k.text)),
        Kind::Shape(k) => {
            let text = k
                .text
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .map(|t| format!(": {}", quote(t)));
            format!(
                "shape {id}{name} ({}){}",
                k.shape.name(),
                text.unwrap_or_default()
            )
        }
        Kind::Sketch(k) => {
            let n = k.strokes.len();
            format!(
                "sketch {id}{name}: {n} stroke{}",
                if n == 1 { "" } else { "s" }
            )
        }
        Kind::Arrow(k) => {
            let end = |end: &End| match end {
                End::Element { element, .. } => title(document, *element),
                End::Point { x, y, .. } => format!("{}, {}", number(*x), number(*y)),
            };
            let label = k
                .label
                .as_deref()
                .filter(|l| !l.trim().is_empty())
                .map(|l| format!(" {}", quote(l)));
            format!(
                "arrow {id}{}: {} → {}",
                label.unwrap_or_default(),
                end(&k.from),
                end(&k.to)
            )
        }
    };
    if element.locked {
        text.push_str(" (locked)");
    }
    text
}

/// Text in quotes, on one line, cut at 160 characters.
fn quote(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = flat.chars().take(160).collect();
    if cut.len() < flat.len() {
        format!("“{cut}…”")
    } else {
        format!("“{flat}”")
    }
}

/// A number with at most three decimals and no trailing zeros.
fn number(value: f64) -> String {
    let text = format!("{:.3}", value);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".into()
    } else {
        text.into()
    }
}
