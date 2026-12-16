//! Edits: the one vocabulary the canvas, the app's store and agents change a
//! storyboard with. [`Document::apply`] applies a list of ops atomically (all
//! of them or none), validates the result, keeps arrows attached, and returns
//! a [`Change`] with the ops that undo it exactly.
use std::collections::HashSet;

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::model::{
    Anchor, Author, COMMON, Comment, Document, Element, End, Kind, Message, ModelChoice, View,
};
use crate::num;
use crate::{Error, Id};

/// One edit. In JSON an op is an object tagged by `op` (`{"op": "move", "ids": […], "dx": 10, "dy": 0}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Op {
    /// Adds an element in front of the others, or at `index` (0 is the back).
    /// A missing id is made up; unknown fields are refused.
    Add {
        element: Element,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// Sets fields of an element (its common fields or its type's), replacing
    /// each named field whole; or the `text` of a message. `null` clears an
    /// optional field. The id and type cannot change.
    Update { id: Id, set: Map<String, Value> },
    /// Removes an element (a frame with the elements in it), a comment thread,
    /// or a message (the first message removes its thread). Arrows attached to
    /// a removed element keep a free end where it was; threads pinned to it
    /// stay on the canvas where it was.
    Remove { id: Id },
    /// Moves elements (a frame with its elements, an arrow's free ends) and
    /// threads pinned to the canvas.
    Move {
        ids: Vec<Id>,
        #[serde(serialize_with = "num::f64")]
        dx: f64,
        #[serde(serialize_with = "num::f64")]
        dy: f64,
    },
    /// Sets an element's box. A frame's elements stay where they are; a
    /// sketch's strokes scale with it.
    Resize {
        id: Id,
        #[serde(serialize_with = "num::f64")]
        x: f64,
        #[serde(serialize_with = "num::f64")]
        y: f64,
        #[serde(serialize_with = "num::f64")]
        w: f64,
        #[serde(serialize_with = "num::f64")]
        h: f64,
    },
    /// Restacks an element. `front`, `back`, `forward` and `backward` move a
    /// frame with its elements and keep an element in front of its frame; a
    /// number moves just that element to that position (0 is the back).
    Order { id: Id, to: Order },
    /// Puts elements in a frame (in front of it, when they were behind), or
    /// takes them out with `null`. Frames cannot sit in frames.
    Frame { ids: Vec<Id>, frame: Option<Id> },
    /// Starts a comment thread. `id`, `message` and `at` are made up when missing.
    Comment {
        on: Anchor,
        text: String,
        author: Author,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Id>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<String>,
    },
    /// Adds a message to a thread. `id` and `at` are made up when missing.
    Reply {
        comment: Id,
        text: String,
        author: Author,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<String>,
    },
    /// Resolves a thread, or reopens it with `resolved: false`.
    Resolve {
        comment: Id,
        #[serde(default = "yes")]
        resolved: bool,
    },
    /// Pins a thread somewhere else.
    Anchor { comment: Id, on: Anchor },
    /// Renames the storyboard.
    Rename { name: String },
    /// Sets the storyboard's AI, or clears it with `null`.
    Model { model: Option<ModelChoice> },
    /// Sets the saved viewport. View changes are not undo steps.
    View { view: View },
    /// Puts an element exactly as given: it replaces the element with its id
    /// (moving it to `index` when given) or is inserted (in front, or at `index`).
    Put {
        element: Element,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// Puts a comment thread exactly as given, like `put` does an element.
    Thread {
        comment: Comment,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
}

fn yes() -> bool {
    true
}

impl Op {
    /// The op's name as JSON tags it.
    pub fn name(&self) -> &'static str {
        match self {
            Op::Add { .. } => "add",
            Op::Update { .. } => "update",
            Op::Remove { .. } => "remove",
            Op::Move { .. } => "move",
            Op::Resize { .. } => "resize",
            Op::Order { .. } => "order",
            Op::Frame { .. } => "frame",
            Op::Comment { .. } => "comment",
            Op::Reply { .. } => "reply",
            Op::Resolve { .. } => "resolve",
            Op::Anchor { .. } => "anchor",
            Op::Rename { .. } => "rename",
            Op::Model { .. } => "model",
            Op::View { .. } => "view",
            Op::Put { .. } => "put",
            Op::Thread { .. } => "thread",
        }
    }

    /// Every op name, as JSON tags them.
    pub const NAMES: [&str; 16] = [
        "add", "update", "remove", "move", "resize", "order", "frame", "comment", "reply",
        "resolve", "anchor", "rename", "model", "view", "put", "thread",
    ];

    /// Reads a list of ops from JSON: an array of op objects, or one op.
    pub fn list_from_json(text: &str) -> Result<Vec<Op>, Error> {
        let value: Value = serde_json::from_str(text).map_err(|e| Error::Syntax(e.to_string()))?;
        Op::list_from_value(value)
    }

    /// Reads a list of ops from a JSON value; each error names the op.
    pub fn list_from_value(value: Value) -> Result<Vec<Op>, Error> {
        let items = match value {
            Value::Array(items) => items,
            single => vec![single],
        };
        let count = items.len();
        let mut ops = Vec::with_capacity(count);
        let mut problems = Vec::new();
        for (i, item) in items.into_iter().enumerate() {
            let name = item
                .get("op")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_string();
            match serde_json::from_value::<Op>(item) {
                Ok(op) => ops.push(op),
                Err(e) => problems.push(format!("{}{e}.", where_in(i, count, &name))),
            }
        }
        if problems.is_empty() {
            Ok(ops)
        } else {
            Err(Error::Invalid(problems))
        }
    }
}

fn where_in(i: usize, count: usize, name: &str) -> String {
    if count > 1 {
        format!("Op {} of {count} ({name}): ", i + 1)
    } else {
        format!("Op {name}: ")
    }
}

/// Where `order` moves an element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Front,
    Back,
    Forward,
    Backward,
    /// That position in the stacking order (0 is the back).
    Index(usize),
}

impl Serialize for Order {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Order::Front => serializer.serialize_str("front"),
            Order::Back => serializer.serialize_str("back"),
            Order::Forward => serializer.serialize_str("forward"),
            Order::Backward => serializer.serialize_str("backward"),
            Order::Index(i) => serializer.serialize_u64(*i as u64),
        }
    }
}

impl<'de> Deserialize<'de> for Order {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Order, D::Error> {
        let expected =
            "\"front\", \"back\", \"forward\", \"backward\" or a position (0 is the back)";
        match Value::deserialize(deserializer)? {
            Value::String(s) => match s.as_str() {
                "front" => Ok(Order::Front),
                "back" => Ok(Order::Back),
                "forward" => Ok(Order::Forward),
                "backward" => Ok(Order::Backward),
                _ => Err(de::Error::custom(format!(
                    "“{s}” is not a stacking order: use {expected}"
                ))),
            },
            Value::Number(n) => n
                .as_u64()
                .map(|i| Order::Index(i as usize))
                .ok_or_else(|| de::Error::custom(format!("{n} is not a position: use {expected}"))),
            _ => Err(de::Error::custom(format!("to must be {expected}"))),
        }
    }
}

/// What an applied list of ops did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    /// The ops as applied, with the ids and times they made up filled in.
    pub ops: Vec<Op>,
    /// Ops that undo the change: applied to the document as it is now, they
    /// restore it exactly as it was.
    pub inverse: Vec<Op>,
    /// Elements and threads added, changed, moved or removed, including
    /// arrows that follow a moved element, in the order they were first touched.
    pub touched: Vec<Id>,
    /// Elements, threads and messages this change made.
    pub created: Vec<Id>,
    /// Elements, threads and messages that no longer exist.
    pub removed: Vec<Id>,
    /// The stacking order changed.
    pub reordered: bool,
    /// The storyboard's name, AI or saved view changed.
    pub document: bool,
}

impl Change {
    /// Whether the change belongs in the undo history: it changed anything
    /// besides the saved view.
    pub fn is_undoable(&self) -> bool {
        self.inverse.iter().any(|op| !matches!(op, Op::View { .. }))
    }

    fn touch(&mut self, id: Id) {
        self.touched.push(id);
    }
}

impl Document {
    /// Applies `ops` in order, all or none. Each op sees the document as the
    /// ops before it left it; the result must be valid as a whole. On error the
    /// document is exactly as it was and the error names the op and the problem.
    pub fn apply(&mut self, ops: &[Op]) -> Result<Change, Error> {
        let mut change = Change::default();
        let mut done: Vec<(Op, Vec<Op>)> = Vec::with_capacity(ops.len());
        for (i, op) in ops.iter().enumerate() {
            match self.apply_op(op, &mut change) {
                Ok(step) => done.push(step),
                Err(problem) => {
                    self.roll_back(&done);
                    return Err(Error::invalid(format!(
                        "{}{problem}.",
                        where_in(i, ops.len(), op.name())
                    )));
                }
            }
        }
        let geometric = ops
            .iter()
            .all(|op| matches!(op, Op::Move { .. } | Op::Resize { .. } | Op::View { .. }));
        let problems = if geometric {
            let mut problems = crate::validate::document_problems(self);
            for id in &change.touched {
                if let Some(position) = self.position(*id) {
                    crate::validate::element_problems(
                        self,
                        position,
                        &self.elements[position],
                        &mut problems,
                    );
                }
            }
            problems
        } else {
            crate::validate::problems(self)
        };
        if !problems.is_empty() {
            self.roll_back(&done);
            return Err(Error::Invalid(problems));
        }
        self.follow_arrows(&mut change);
        let mut seen = HashSet::new();
        change.touched.retain(|id| seen.insert(*id));
        let (applied, inverses): (Vec<Op>, Vec<Vec<Op>>) = done.into_iter().unzip();
        change.ops = applied;
        change.inverse = inverses.into_iter().rev().flatten().collect();
        Ok(change)
    }

    fn roll_back(&mut self, done: &[(Op, Vec<Op>)]) {
        let mut scratch = Change::default();
        for (_, inverse) in done.iter().rev() {
            for op in inverse {
                let result = self.apply_op(op, &mut scratch);
                debug_assert!(result.is_ok(), "rolling back {op:?}: {result:?}");
            }
        }
    }

    /// Rewrites the boxes of arrows that were touched or attach to something touched.
    fn follow_arrows(&mut self, change: &mut Change) {
        let touched: HashSet<Id> = change.touched.iter().copied().collect();
        let mut boxes = Vec::new();
        for (i, element) in self.elements.iter().enumerate() {
            let Kind::Arrow(arrow) = &element.kind else {
                continue;
            };
            let follows = touched.contains(&element.id)
                || arrow
                    .from
                    .attached()
                    .is_some_and(|id| touched.contains(&id))
                || arrow.to.attached().is_some_and(|id| touched.contains(&id));
            if follows && let Some(path) = crate::geometry::arrow_path(self, element) {
                boxes.push((
                    i,
                    crate::geometry::path_box(&path, crate::geometry::ARROW_WIDTH),
                ));
            }
        }
        for (i, rect) in boxes {
            crate::geometry::set_box(&mut self.elements[i], rect);
            change.touch(self.elements[i].id);
        }
    }

    /// Applies one op, returning it as applied and the ops that undo it. An op
    /// that fails leaves the document as it was.
    fn apply_op(&mut self, op: &Op, change: &mut Change) -> Result<(Op, Vec<Op>), String> {
        match op {
            Op::Add { element, index } => {
                if self.uses(element.id) {
                    return Err(format!("id {} is already in use", element.id));
                }
                if let Some(key) = element.extra.keys().next() {
                    return Err(format!(
                        "a {} has no field “{key}” ({})",
                        element.type_name(),
                        field_list(element)
                    ));
                }
                let at = index.unwrap_or(self.elements.len());
                if at > self.elements.len() {
                    return Err(format!(
                        "index {at} is past the front (there are {} elements)",
                        self.elements.len()
                    ));
                }
                self.elements.insert(at, element.clone());
                self.reindex();
                change.touch(element.id);
                change.created.push(element.id);
                change.reordered = true;
                Ok((op.clone(), vec![Op::Remove { id: element.id }]))
            }
            Op::Update { id, set } => {
                if let Some(position) = self.position(*id) {
                    let old = &self.elements[position];
                    let new = updated(old, set)?;
                    let old = std::mem::replace(&mut self.elements[position], new);
                    change.touch(*id);
                    Ok((
                        op.clone(),
                        vec![Op::Put {
                            element: old,
                            index: None,
                        }],
                    ))
                } else if let Some((thread, message)) = self.message_position(*id) {
                    let mut text = None;
                    for (key, value) in set {
                        match (key.as_str(), value) {
                            ("text", Value::String(s)) => text = Some(s.clone()),
                            ("text", _) => return Err("a message's text must be a string".into()),
                            ("id", Value::String(s)) if s == id.as_str() => {}
                            _ => {
                                return Err(format!(
                                    "a message has no field “{key}” that update sets (only text)"
                                ));
                            }
                        }
                    }
                    let old = self.comments[thread].clone();
                    if let Some(text) = text {
                        self.comments[thread].messages[message].text = text;
                    }
                    change.touch(old.id);
                    Ok((
                        op.clone(),
                        vec![Op::Thread {
                            comment: old,
                            index: None,
                        }],
                    ))
                } else if self.comment(*id).is_some() {
                    Err(format!(
                        "{id} is a comment thread: use resolve, anchor or reply to change it"
                    ))
                } else {
                    Err(format!("{id} does not exist"))
                }
            }
            Op::Remove { id } => self
                .remove(*id, change)
                .map(|inverse| (op.clone(), inverse)),
            Op::Move { ids, dx, dy } => {
                if !(dx.is_finite() && dy.is_finite()) {
                    return Err("dx and dy must be finite numbers".into());
                }
                let mut elements = Vec::new();
                let mut threads = Vec::new();
                let mut seen = HashSet::new();
                for id in ids {
                    if let Some(position) = self.position(*id) {
                        if seen.insert(*id) {
                            elements.push(position);
                        }
                        if self.elements[position].is_frame() {
                            for (i, child) in self.elements.iter().enumerate() {
                                if child.frame == Some(*id) && seen.insert(child.id) {
                                    elements.push(i);
                                }
                            }
                        }
                    } else if let Some(thread) = self.comments.iter().position(|c| c.id == *id) {
                        if let Anchor::Element { element, .. } = &self.comments[thread].on {
                            return Err(format!(
                                "comment {id} is pinned to element {element} and moves with it; move the element or use anchor"
                            ));
                        }
                        if seen.insert(*id) {
                            threads.push(thread);
                        }
                    } else {
                        return Err(format!("{id} does not exist"));
                    }
                }
                let mut inverse = Vec::new();
                for position in elements {
                    let element = &mut self.elements[position];
                    if let Kind::Arrow(arrow) = &mut element.kind {
                        let free = |end: &End| matches!(end, End::Point { .. });
                        if free(&arrow.from) || free(&arrow.to) {
                            let old = element.clone();
                            let Kind::Arrow(arrow) = &mut element.kind else {
                                unreachable!()
                            };
                            for end in [&mut arrow.from, &mut arrow.to] {
                                if let End::Point { x, y, .. } = end {
                                    *x += dx;
                                    *y += dy;
                                }
                            }
                            inverse.push(Op::Put {
                                element: old,
                                index: None,
                            });
                        }
                    } else {
                        inverse.push(Op::Resize {
                            id: element.id,
                            x: element.x,
                            y: element.y,
                            w: element.w,
                            h: element.h,
                        });
                        element.x += dx;
                        element.y += dy;
                    }
                    change.touch(element.id);
                }
                for thread in threads {
                    let comment = &mut self.comments[thread];
                    inverse.push(Op::Anchor {
                        comment: comment.id,
                        on: comment.on.clone(),
                    });
                    if let Anchor::Canvas { x, y, .. } = &mut comment.on {
                        *x += dx;
                        *y += dy;
                    }
                    change.touch(comment.id);
                }
                Ok((op.clone(), inverse))
            }
            Op::Resize { id, x, y, w, h } => {
                if ![x, y, w, h].iter().all(|v| v.is_finite()) {
                    return Err("x, y, w and h must be finite numbers".into());
                }
                if *w < 1. || *h < 1. {
                    return Err(format!("w and h must be at least 1 (they are {w} and {h})"));
                }
                let position = self
                    .position(*id)
                    .ok_or_else(|| format!("element {id} does not exist"))?;
                let element = &mut self.elements[position];
                if element.is_arrow() {
                    return Err(format!(
                        "{id} is an arrow: its box follows its ends; move or update its ends instead"
                    ));
                }
                let scaled =
                    matches!(element.kind, Kind::Sketch(_)) && (*w != element.w || *h != element.h);
                let inverse = if scaled {
                    Op::Put {
                        element: element.clone(),
                        index: None,
                    }
                } else {
                    Op::Resize {
                        id: *id,
                        x: element.x,
                        y: element.y,
                        w: element.w,
                        h: element.h,
                    }
                };
                if let Kind::Sketch(sketch) = &mut element.kind
                    && scaled
                {
                    let (sx, sy) = (w / element.w, h / element.h);
                    for stroke in &mut sketch.strokes {
                        for p in &mut stroke.points {
                            p[0] *= sx;
                            p[1] *= sy;
                        }
                    }
                }
                (element.x, element.y, element.w, element.h) = (*x, *y, *w, *h);
                change.touch(*id);
                Ok((op.clone(), vec![inverse]))
            }
            Op::Order { id, to } => {
                let position = self.position(*id).ok_or_else(|| {
                    if self.comment(*id).is_some() {
                        format!("{id} is a comment thread; threads have no stacking order")
                    } else {
                        format!("element {id} does not exist")
                    }
                })?;
                let before = self.ids();
                match to {
                    Order::Index(at) => {
                        if *at >= self.elements.len() {
                            return Err(format!(
                                "position {at} is past the front (the front is {})",
                                self.elements.len() - 1
                            ));
                        }
                        let element = self.elements.remove(position);
                        self.elements.insert(*at, element);
                    }
                    symbolic => self.restack(position, *symbolic),
                }
                self.reindex();
                let inverse = self.reordered(&before, change);
                Ok((op.clone(), inverse))
            }
            Op::Frame { ids, frame } => {
                if let Some(frame) = frame {
                    match self.element(*frame) {
                        None => return Err(format!("frame {frame} does not exist")),
                        Some(f) if !f.is_frame() => {
                            return Err(format!("{frame} is a {}, not a frame", f.type_name()));
                        }
                        Some(_) => {}
                    }
                }
                for id in ids {
                    let element = self
                        .element(*id)
                        .ok_or_else(|| format!("element {id} does not exist"))?;
                    if Some(*id) == *frame {
                        return Err(format!("{id} cannot sit in itself"));
                    }
                    if element.is_frame() && frame.is_some() {
                        return Err(format!("{id} is a frame; frames cannot sit in frames"));
                    }
                }
                let before = self.ids();
                let mut restore = Vec::new();
                for id in ids {
                    let Some(position) = self.position(*id) else {
                        continue;
                    };
                    let element = &self.elements[position];
                    if element.frame == *frame {
                        continue;
                    }
                    let mut set = Map::new();
                    set.insert(
                        "frame".into(),
                        element
                            .frame
                            .map_or(Value::Null, |f| Value::String(f.to_string())),
                    );
                    restore.push(Op::Update { id: *id, set });
                    self.elements[position].frame = *frame;
                    change.touch(*id);
                    if let Some(frame) = frame
                        && self.position(*frame).is_some_and(|f| f > position)
                    {
                        let element = self.elements.remove(position);
                        let front = self
                            .elements
                            .iter()
                            .rposition(|e| e.id == *frame || e.frame == Some(*frame))
                            .unwrap_or(0);
                        self.elements.insert(front + 1, element);
                        self.reindex();
                    }
                }
                let mut inverse = self.reordered(&before, change);
                inverse.extend(restore);
                Ok((op.clone(), inverse))
            }
            Op::Comment {
                on,
                text,
                author,
                id,
                message,
                at,
            } => {
                if text.trim().is_empty() {
                    return Err("a comment needs text".into());
                }
                let id = self.new_id(*id)?;
                let message = match message {
                    Some(m) if *m == id || self.uses(*m) => {
                        return Err(format!("id {m} is already in use"));
                    }
                    Some(m) => *m,
                    None => loop {
                        let m = self.fresh_id();
                        if m != id {
                            break m;
                        }
                    },
                };
                let at = at.clone().unwrap_or_else(crate::time::now);
                self.comments.push(Comment {
                    id,
                    on: on.clone(),
                    resolved: false,
                    messages: vec![Message {
                        id: message,
                        author: author.clone(),
                        text: text.clone(),
                        at: at.clone(),
                        extra: Map::new(),
                    }],
                    extra: Map::new(),
                });
                change.touch(id);
                change.created.extend([id, message]);
                let applied = Op::Comment {
                    on: on.clone(),
                    text: text.clone(),
                    author: author.clone(),
                    id: Some(id),
                    message: Some(message),
                    at: Some(at),
                };
                Ok((applied, vec![Op::Remove { id }]))
            }
            Op::Reply {
                comment,
                text,
                author,
                id,
                at,
            } => {
                if text.trim().is_empty() {
                    return Err("a reply needs text".into());
                }
                let thread = self.thread_position(*comment)?;
                let id = self.new_id(*id)?;
                let at = at.clone().unwrap_or_else(crate::time::now);
                self.comments[thread].messages.push(Message {
                    id,
                    author: author.clone(),
                    text: text.clone(),
                    at: at.clone(),
                    extra: Map::new(),
                });
                change.touch(*comment);
                change.created.push(id);
                let applied = Op::Reply {
                    comment: *comment,
                    text: text.clone(),
                    author: author.clone(),
                    id: Some(id),
                    at: Some(at),
                };
                Ok((applied, vec![Op::Remove { id }]))
            }
            Op::Resolve { comment, resolved } => {
                let thread = self.thread_position(*comment)?;
                let old = std::mem::replace(&mut self.comments[thread].resolved, *resolved);
                change.touch(*comment);
                Ok((
                    op.clone(),
                    vec![Op::Resolve {
                        comment: *comment,
                        resolved: old,
                    }],
                ))
            }
            Op::Anchor { comment, on } => {
                let thread = self.thread_position(*comment)?;
                let old = std::mem::replace(&mut self.comments[thread].on, on.clone());
                change.touch(*comment);
                Ok((
                    op.clone(),
                    vec![Op::Anchor {
                        comment: *comment,
                        on: old,
                    }],
                ))
            }
            Op::Rename { name } => {
                if name.trim().is_empty() {
                    return Err("a storyboard needs a name".into());
                }
                let old = std::mem::replace(&mut self.name, name.clone());
                change.document = true;
                Ok((op.clone(), vec![Op::Rename { name: old }]))
            }
            Op::Model { model } => {
                let old = std::mem::replace(&mut self.model, model.clone());
                change.document = true;
                Ok((op.clone(), vec![Op::Model { model: old }]))
            }
            Op::View { view } => {
                if !(view.x.is_finite()
                    && view.y.is_finite()
                    && view.zoom.is_finite()
                    && view.zoom > 0.)
                {
                    return Err("view needs finite x and y and a zoom above 0".into());
                }
                let old = std::mem::replace(&mut self.view, view.clone());
                change.document = true;
                Ok((op.clone(), vec![Op::View { view: old }]))
            }
            Op::Put { element, index } => {
                let inverse = if let Some(position) = self.position(element.id) {
                    let old = std::mem::replace(&mut self.elements[position], element.clone());
                    match index {
                        Some(at) if *at != position => {
                            if *at >= self.elements.len() {
                                self.elements[position] = old;
                                return Err(format!(
                                    "position {at} is past the front (the front is {})",
                                    self.elements.len() - 1
                                ));
                            }
                            let moved = self.elements.remove(position);
                            self.elements.insert(*at, moved);
                            self.reindex();
                            change.reordered = true;
                            Op::Put {
                                element: old,
                                index: Some(position),
                            }
                        }
                        _ => Op::Put {
                            element: old,
                            index: None,
                        },
                    }
                } else {
                    if self.uses(element.id) {
                        return Err(format!("id {} is already in use", element.id));
                    }
                    let at = index.unwrap_or(self.elements.len());
                    if at > self.elements.len() {
                        return Err(format!(
                            "index {at} is past the front (there are {} elements)",
                            self.elements.len()
                        ));
                    }
                    self.elements.insert(at, element.clone());
                    self.reindex();
                    change.created.push(element.id);
                    change.reordered = true;
                    Op::Remove { id: element.id }
                };
                change.touch(element.id);
                Ok((op.clone(), vec![inverse]))
            }
            Op::Thread { comment, index } => {
                let inverse =
                    if let Some(thread) = self.comments.iter().position(|c| c.id == comment.id) {
                        let old = std::mem::replace(&mut self.comments[thread], comment.clone());
                        match index {
                            Some(at) if *at != thread && *at < self.comments.len() => {
                                let moved = self.comments.remove(thread);
                                self.comments.insert(*at, moved);
                                Op::Thread {
                                    comment: old,
                                    index: Some(thread),
                                }
                            }
                            _ => Op::Thread {
                                comment: old,
                                index: None,
                            },
                        }
                    } else {
                        if self.uses(comment.id) {
                            return Err(format!("id {} is already in use", comment.id));
                        }
                        let at = index
                            .unwrap_or(self.comments.len())
                            .min(self.comments.len());
                        self.comments.insert(at, comment.clone());
                        change.created.push(comment.id);
                        Op::Remove { id: comment.id }
                    };
                change.touch(comment.id);
                Ok((op.clone(), vec![inverse]))
            }
        }
    }

    fn remove(&mut self, id: Id, change: &mut Change) -> Result<Vec<Op>, String> {
        if let Some(position) = self.position(id) {
            let mut victims: Vec<usize> = vec![position];
            if self.elements[position].is_frame() {
                victims.extend(
                    self.elements
                        .iter()
                        .enumerate()
                        .filter(|(_, e)| e.frame == Some(id))
                        .map(|(i, _)| i),
                );
            }
            victims.sort_unstable();
            let gone: HashSet<Id> = victims.iter().map(|&i| self.elements[i].id).collect();
            let mut detach = Vec::new();
            for (i, element) in self.elements.iter().enumerate() {
                let Kind::Arrow(arrow) = &element.kind else {
                    continue;
                };
                if gone.contains(&element.id) {
                    continue;
                }
                let hits = |end: &End| end.attached().is_some_and(|a| gone.contains(&a));
                if hits(&arrow.from) || hits(&arrow.to) {
                    let Some((from, to)) = crate::geometry::ports(self, arrow) else {
                        continue;
                    };
                    let mut freed = element.clone();
                    let Kind::Arrow(new) = &mut freed.kind else {
                        unreachable!()
                    };
                    if hits(&new.from) {
                        new.from = End::point(from.point.x, from.point.y);
                    }
                    if hits(&new.to) {
                        new.to = End::point(to.point.x, to.point.y);
                    }
                    detach.push((i, freed));
                }
            }
            let mut inverse = Vec::new();
            let mut restore_arrows = Vec::new();
            for (i, freed) in detach {
                change.touch(freed.id);
                restore_arrows.push(Op::Put {
                    element: std::mem::replace(&mut self.elements[i], freed),
                    index: None,
                });
            }
            let mut restore_pins = Vec::new();
            for comment in &mut self.comments {
                if let Anchor::Element {
                    element,
                    x,
                    y,
                    extra,
                } = &comment.on
                    && gone.contains(element)
                    && let Some(&p) = self.index.get(element)
                {
                    let e = &self.elements[p];
                    let on = Anchor::Canvas {
                        x: e.x + x * e.w,
                        y: e.y + y * e.h,
                        extra: extra.clone(),
                    };
                    restore_pins.push(Op::Anchor {
                        comment: comment.id,
                        on: std::mem::replace(&mut comment.on, on),
                    });
                    change.touch(comment.id);
                }
            }
            let mut removed = Vec::with_capacity(victims.len());
            for &i in victims.iter().rev() {
                removed.push((i, self.elements.remove(i)));
            }
            removed.reverse();
            self.reindex();
            for (i, element) in removed {
                change.touch(element.id);
                change.removed.push(element.id);
                inverse.push(Op::Put {
                    element,
                    index: Some(i),
                });
            }
            change.reordered = true;
            inverse.extend(restore_arrows);
            inverse.extend(restore_pins);
            Ok(inverse)
        } else if let Some(thread) = self.comments.iter().position(|c| c.id == id) {
            let old = self.comments.remove(thread);
            change.touch(id);
            change.removed.push(id);
            change.removed.extend(old.messages.iter().map(|m| m.id));
            Ok(vec![Op::Thread {
                comment: old,
                index: Some(thread),
            }])
        } else if let Some((thread, message)) = self.message_position(id) {
            let old = self.comments[thread].clone();
            change.touch(old.id);
            if message == 0 {
                self.comments.remove(thread);
                change.removed.push(old.id);
                change.removed.extend(old.messages.iter().map(|m| m.id));
                Ok(vec![Op::Thread {
                    comment: old,
                    index: Some(thread),
                }])
            } else {
                self.comments[thread].messages.remove(message);
                change.removed.push(id);
                Ok(vec![Op::Thread {
                    comment: old,
                    index: None,
                }])
            }
        } else {
            Err(format!("{id} does not exist"))
        }
    }

    /// Moves the element at `position` (a frame with its elements) to the front,
    /// the back, or one step forward or backward.
    fn restack(&mut self, position: usize, to: Order) {
        let id = self.elements[position].id;
        let own_frame = self.elements[position].frame;
        let is_frame = self.elements[position].is_frame();
        let in_unit = |e: &Element| e.id == id || (is_frame && e.frame == Some(id));
        let slot = self.elements[..position]
            .iter()
            .filter(|e| !in_unit(e))
            .count();
        let (unit, mut rest): (Vec<Element>, Vec<Element>) =
            self.elements.drain(..).partition(|e| in_unit(e));
        let frame_at = |rest: &[Element], frame: Id| rest.iter().position(|e| e.id == frame);
        let at = match to {
            Order::Front => rest.len(),
            Order::Back => own_frame
                .and_then(|f| frame_at(&rest, f))
                .map_or(0, |f| f + 1),
            Order::Forward => {
                if slot >= rest.len() {
                    rest.len()
                } else {
                    let next = &rest[slot];
                    let mut at = slot + 1;
                    if next.is_frame() && own_frame != Some(next.id) {
                        while at < rest.len() && rest[at].frame == Some(next.id) {
                            at += 1;
                        }
                    }
                    at
                }
            }
            Order::Backward => {
                let mut at = slot.saturating_sub(1);
                if let Some(prev) = rest.get(at)
                    && let Some(f) = prev.frame
                    && Some(f) != own_frame
                    && let Some(fp) = frame_at(&rest, f)
                {
                    at = at.min(fp);
                }
                if let Some(fp) = own_frame.and_then(|f| frame_at(&rest, f)) {
                    at = at.max(fp + 1);
                }
                at
            }
            Order::Index(at) => at.min(rest.len()),
        };
        rest.splice(at..at, unit);
        self.elements = rest;
    }

    fn ids(&self) -> Vec<Id> {
        self.elements.iter().map(|e| e.id).collect()
    }

    /// The ops that put the stacking order back to `before`, noting what moved.
    fn reordered(&self, before: &[Id], change: &mut Change) -> Vec<Op> {
        let after = self.ids();
        if after == before {
            return Vec::new();
        }
        change.reordered = true;
        for (a, b) in before.iter().zip(&after) {
            if a != b {
                change.touch(*a);
                change.touch(*b);
            }
        }
        restore_order(before, &after)
    }

    fn message_position(&self, id: Id) -> Option<(usize, usize)> {
        self.comments
            .iter()
            .enumerate()
            .find_map(|(t, c)| c.messages.iter().position(|m| m.id == id).map(|m| (t, m)))
    }

    fn thread_position(&self, id: Id) -> Result<usize, String> {
        self.comments
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| format!("comment {id} does not exist"))
    }

    fn new_id(&self, given: Option<Id>) -> Result<Id, String> {
        match given {
            Some(id) if self.uses(id) => Err(format!("id {id} is already in use")),
            Some(id) => Ok(id),
            None => Ok(self.fresh_id()),
        }
    }
}

/// Order ops that turn `after` back into `before` (the same ids): the
/// shorter of a pass from the back and a pass from the front.
fn restore_order(before: &[Id], after: &[Id]) -> Vec<Op> {
    let pass = |from_front: bool| {
        let mut current = after.to_vec();
        let mut ops = Vec::new();
        let positions: Box<dyn Iterator<Item = usize>> = if from_front {
            Box::new(0..before.len())
        } else {
            Box::new((0..before.len()).rev())
        };
        for p in positions {
            if current[p] != before[p] {
                let from = current.iter().position(|id| *id == before[p]).unwrap_or(p);
                let id = current.remove(from);
                current.insert(p, id);
                ops.push(Op::Order {
                    id,
                    to: Order::Index(p),
                });
            }
        }
        ops
    };
    let (front, back) = (pass(true), pass(false));
    if back.len() < front.len() {
        back
    } else {
        front
    }
}

/// The fields an element of this type takes, for errors.
fn field_list(element: &Element) -> String {
    let own = Kind::fields(element.type_name()).unwrap_or(&[]);
    let common = COMMON.iter().filter(|k| **k != "type");
    format!(
        "its fields are {}",
        common.chain(own).copied().collect::<Vec<_>>().join(", ")
    )
}

/// `old` with `set`'s fields replaced.
fn updated(old: &Element, set: &Map<String, Value>) -> Result<Element, String> {
    let own = Kind::fields(old.type_name()).unwrap_or(&[]);
    for (key, value) in set {
        match key.as_str() {
            "id" if value.as_str() == Some(old.id.as_str()) => {}
            "id" => return Err("an element's id cannot change".into()),
            "type" if value.as_str() == Some(old.type_name()) => {}
            "type" => {
                return Err(format!(
                    "an element's type cannot change ({} → {}); remove it and add a new one",
                    old.type_name(),
                    value
                ));
            }
            "x" | "y" | "w" | "h" if old.is_arrow() => {
                return Err("an arrow's box follows its ends; set from and to instead".into());
            }
            k if COMMON.contains(&k) || own.contains(&k) => {}
            k => {
                return Err(format!(
                    "a {} has no field “{k}” ({})",
                    old.type_name(),
                    field_list(old)
                ));
            }
        }
    }
    let Value::Object(mut map) = old.to_value() else {
        return Err("the element could not be read".into());
    };
    for (key, value) in set {
        map.insert(key.clone(), value.clone());
    }
    let mut new = Element::from_map(map)?;
    new.extra = old.extra.clone();
    Ok(new)
}
