//! Comment threads (`comments` on the project root): what the person marks
//! in the picture for someone, usually an agent, to act on and resolve.
//!
//! A thread is pinned to a composition, a moment and a point or an area of
//! the picture, and to the layer under it when there is one. `anchor` keeps
//! the pinned point in that layer's own space, so the pin follows the layer.
//!
//! ```json
//! { "id": "comment…", "comp": "C1" | null, "t": 1.5, "status": "open",
//!   "box": [x, y, w, h], "layer": "L1", "anchor": [x, y],
//!   "createdAt": ms, "updatedAt": ms, "resolvedAt": ms, "resolvedBy": "…",
//!   "messages": [{ "id", "author": "user" | "agent", "name", "text", "at" }],
//!   "ink": [[x, y, x, y, …], …],
//!   "files": [{ "name", "type", "path", "note", "messageId" }] }
//! ```
//! `box` is in composition pixels; its size is 0 × 0 for a point. `ink` is
//! what the person drew on the picture, in the same pixels. A comment on the
//! interface has no `box`, `layer` or `anchor` but
//! `"interface": { "panel", "name", "control", "label", "box", "size" }`: the
//! panel (or `toolbar`, `statusBar`, `window`), the control in it when one was
//! clicked, and the place in points from the panel's top left, which was
//! `size` large; its `ink` is in the same points. `files` are kept
//! beside the project in the profile. A reply's files carry its `messageId`.
//! Files without it belong to the opening message. For recordings, a recording's `note` says which moment
//! of the project each of its seconds shows.

use pm_model::{Map, PathPart, Value};

use super::{Cx, values};
use crate::error::CommandError;

/// The most characters one message keeps.
pub const MESSAGE_MAX: usize = 10_000;

/// Who wrote a message or resolved a thread.
#[derive(Clone, Debug, PartialEq)]
pub struct CommentAuthor {
    pub agent: bool,
    /// The agent's name (`Claude`); empty for the person.
    pub name: String,
}

impl CommentAuthor {
    /// The person at the editor.
    pub fn person() -> Self {
        Self { agent: false, name: String::new() }
    }
    pub fn agent(name: impl Into<String>) -> Self {
        Self { agent: true, name: name.into() }
    }
    fn kind(&self) -> &'static str {
        if self.agent { "agent" } else { "user" }
    }
}

/// The most numbers a comment's drawing keeps, every stroke together.
pub const INK_MAX: usize = 20_000;
/// The most files one message keeps.
pub const FILES_MAX: usize = 6;

/// A file kept with a comment: one the person attached, or what they
/// recorded over the viewer.
#[derive(Clone, Debug, PartialEq)]
pub struct CommentFile {
    pub name: String,
    /// `video/mp4`.
    pub mime: String,
    pub path: String,
    pub note: Option<String>,
}

/// A place in Powermove's own interface.
#[derive(Clone, Debug, PartialEq)]
pub struct CommentPlace {
    /// The panel's id, or `toolbar`, `statusBar`, `window`.
    pub panel: String,
    pub panel_name: String,
    /// The control's id in the panel, and what it is called.
    pub control: Option<String>,
    pub control_name: Option<String>,
    /// `[x, y, w, h]` in points from the panel's top left.
    pub area: [f64; 4],
    /// How large the panel was.
    pub size: [f64; 2],
}

/// A new thread's place and first message.
#[derive(Clone, Debug, PartialEq)]
pub struct NewComment {
    pub id: String,
    pub message_id: String,
    pub comp: Option<String>,
    /// Composition seconds.
    pub time: f64,
    /// `[x, y, w, h]` in composition pixels.
    pub area: [f64; 4],
    pub layer: Option<String>,
    /// `area`'s origin in `layer`'s own space.
    pub anchor: Option<[f64; 2]>,
    /// The comment is on the interface there, not on the picture: `area`,
    /// `layer` and `anchor` say nothing.
    pub place: Option<CommentPlace>,
    pub text: String,
    pub author: CommentAuthor,
    /// Milliseconds since the epoch.
    pub at: f64,
    /// Strokes drawn on the picture, in composition pixels.
    pub ink: Vec<Vec<[f64; 2]>>,
    pub files: Vec<CommentFile>,
}

/// Comment commands.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum CommentCommand {
    /// A new open thread. Label "Add Comment".
    Add(Box<NewComment>),
    /// A reply (`Comment not found`). Label "Reply to Comment".
    Reply {
        id: String,
        message_id: String,
        files: Vec<CommentFile>,
        text: String,
        author: CommentAuthor,
        at: f64,
    },
    /// Resolves or reopens a thread. Label "Resolve Comment" or "Reopen
    /// Comment".
    SetResolved {
        id: String,
        resolved: bool,
        author: CommentAuthor,
        at: f64,
    },
    /// Removes a thread with its replies. Label "Delete Comment".
    Remove { id: String },
}

fn message(id: &str, author: &CommentAuthor, text: &str, at: f64) -> Result<Value, CommandError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(CommandError::Invalid("A comment needs some text".into()));
    }
    if text.chars().count() > MESSAGE_MAX {
        return Err(CommandError::Invalid(format!(
            "A comment is at most {MESSAGE_MAX} characters"
        )));
    }
    let mut m = Map::new();
    m.insert("id", values::s(id));
    m.insert("author", values::s(author.kind()));
    if !author.name.is_empty() {
        m.insert("name", values::s(&author.name));
    }
    m.insert("text", values::s(text));
    m.insert("at", Value::Number(at));
    Ok(Value::Object(m))
}

fn append_files(thread: &mut Map, files: &[CommentFile], message_id: Option<&str>) -> Result<(), CommandError> {
    if files.is_empty() {
        return Ok(());
    }
    if files.len() > FILES_MAX {
        return Err(CommandError::Invalid(format!("A comment carries at most {FILES_MAX} files")));
    }
    let entries = files.iter().map(|f| {
        let mut file = Map::new();
        file.insert("name", values::s(&f.name));
        file.insert("type", values::s(&f.mime));
        file.insert("path", values::s(&f.path));
        if let Some(note) = &f.note {
            file.insert("note", values::s(note));
        }
        if let Some(id) = message_id {
            file.insert("messageId", values::s(id));
        }
        Value::Object(file)
    });
    match thread.get_mut("files").and_then(Value::as_array_mut) {
        Some(kept) => kept.extend(entries),
        None => { thread.insert("files", Value::Array(entries.collect())); }
    }
    Ok(())
}

impl CommentCommand {
    pub fn label(&self) -> String {
        match self {
            CommentCommand::Add(_) => "Add Comment",
            CommentCommand::Reply { .. } => "Reply to Comment",
            CommentCommand::SetResolved { resolved: true, .. } => "Resolve Comment",
            CommentCommand::SetResolved { .. } => "Reopen Comment",
            CommentCommand::Remove { .. } => "Delete Comment",
        }
        .to_owned()
    }

    pub(super) fn plan(&self, cx: &mut Cx<'_>) -> Result<(), CommandError> {
        let path: Vec<PathPart> = vec!["comments".into()];
        let mut threads: Vec<Value> = cx
            .value_at(&path)
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let find = |threads: &[Value], id: &str| {
            threads
                .iter()
                .position(|t| values::text(t, "id") == Some(id))
                .ok_or_else(|| CommandError::Invalid(format!("Comment not found: {id}")))
        };
        match self {
            CommentCommand::Add(new) => {
                if threads.iter().any(|t| values::text(t, "id") == Some(&new.id)) {
                    return Err(CommandError::Invalid("Comment id already exists".into()));
                }
                let comp = cx.comp_id(new.comp.as_deref());
                cx.comp_node(comp.as_deref())?;
                let time = values::finite(new.time, "comment time")?;
                let time = values::clamp(time, 0.0, cx.duration(comp.as_deref()));
                let mut area = new.area;
                for v in &mut area {
                    *v = values::finite(*v, "comment area")?;
                }
                area[2] = area[2].max(0.0);
                area[3] = area[3].max(0.0);
                let numbers = |v: &[f64]| Value::Array(v.iter().map(|n| Value::Number(*n)).collect());
                let first = message(&new.message_id, &new.author, &new.text, new.at)?;
                let mut m = Map::new();
                m.insert("id", values::s(&new.id));
                m.insert("comp", comp.as_deref().map_or(Value::Null, values::s));
                m.insert("t", Value::Number(time));
                m.insert("status", values::s("open"));
                if let Some(place) = &new.place {
                    let mut on = Map::new();
                    let named = [
                        ("panel", Some(&place.panel)),
                        ("name", Some(&place.panel_name)),
                        ("control", place.control.as_ref()),
                        ("label", place.control_name.as_ref()),
                    ];
                    for (key, value) in named {
                        if let Some(value) = value {
                            on.insert(key, values::s(value));
                        }
                    }
                    for v in place.area.iter().chain(&place.size) {
                        values::finite(*v, "comment area")?;
                    }
                    on.insert("box", numbers(&place.area));
                    on.insert("size", numbers(&place.size));
                    m.insert("interface", Value::Object(on));
                } else {
                    m.insert("box", numbers(&area));
                }
                if let Some(layer) = new.layer.as_ref().filter(|_| new.place.is_none()) {
                    cx.find(layer)?;
                    m.insert("layer", values::s(layer));
                    if let Some(anchor) = new.anchor.filter(|a| a.iter().all(|v| v.is_finite())) {
                        m.insert("anchor", numbers(&anchor));
                    }
                }
                m.insert("createdAt", Value::Number(new.at));
                m.insert("updatedAt", Value::Number(new.at));
                m.insert("messages", Value::Array(vec![first]));
                let strokes: Vec<Vec<f64>> = new
                    .ink
                    .iter()
                    .map(|s| s.iter().flatten().copied().collect())
                    .filter(|s: &Vec<f64>| !s.is_empty())
                    .collect();
                if strokes.iter().flatten().any(|v| !v.is_finite()) {
                    return Err(CommandError::Invalid("A drawing's points are numbers".into()));
                }
                if strokes.iter().map(Vec::len).sum::<usize>() > INK_MAX {
                    return Err(CommandError::Invalid("The drawing is too long to keep".into()));
                }
                if !strokes.is_empty() {
                    m.insert("ink", Value::Array(strokes.iter().map(|s| numbers(s)).collect()));
                }
                append_files(&mut m, &new.files, None)?;
                threads.push(Value::Object(m));
            }
            CommentCommand::Reply { id, message_id, text, author, at, files } => {
                let i = find(&threads, id)?;
                let reply = message(message_id, author, text, *at)?;
                let thread = values::obj(&mut threads[i]);
                append_files(thread, files, Some(message_id))?;
                match thread.get_mut("messages").and_then(Value::as_array_mut) {
                    Some(messages) => messages.push(reply),
                    None => {
                        thread.insert("messages", Value::Array(vec![reply]));
                    }
                }
                thread.insert("updatedAt", Value::Number(*at));
            }
            CommentCommand::SetResolved { id, resolved, author, at } => {
                let i = find(&threads, id)?;
                // Saying again what is so writes nothing (no empty Undo step).
                if (values::text(&threads[i], "status") == Some("resolved")) == *resolved {
                    return Ok(());
                }
                let thread = values::obj(&mut threads[i]);
                thread.insert("status", values::s(if *resolved { "resolved" } else { "open" }));
                thread.insert("updatedAt", Value::Number(*at));
                if *resolved {
                    thread.insert("resolvedAt", Value::Number(*at));
                    thread.insert(
                        "resolvedBy",
                        values::s(if author.name.is_empty() { author.kind() } else { &author.name }),
                    );
                } else {
                    thread.remove("resolvedAt");
                    thread.remove("resolvedBy");
                }
            }
            CommentCommand::Remove { id } => {
                let i = find(&threads, id)?;
                threads.remove(i);
            }
        }
        cx.replace(path, Value::Array(threads))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, DocumentStore, Origin};

    fn store() -> DocumentStore {
        DocumentStore::new_untitled(
            pm_model::json::parse(
                r##"{"id":"P","compId":"C","name":"T","assets":{},"comps":{"C":{"id":"C","name":"Main","w":640,"h":360,"fps":30,"dur":4,"bg":"#000000","layers":[{"id":"L","type":"shape","name":"Box","from":0,"dur":4,"on":true,"d":{},"p":{},"fx":[],"masks":[]}]}}}"##,
            )
            .unwrap(),
        )
    }
    fn add(id: &str, text: &str) -> Command {
        CommentCommand::Add(Box::new(NewComment {
            id: id.into(),
            message_id: format!("{id}-m"),
            comp: None,
            time: 9.0,
            area: [10., 20., 100., 50.],
            layer: Some("L".into()),
            anchor: Some([1., 2.]),
            place: None,
            text: text.into(),
            author: CommentAuthor::person(),
            at: 1000.,
            ink: vec![],
            files: vec![],
        }))
        .into()
    }
    fn threads(store: &DocumentStore) -> Vec<Value> {
        store
            .root()
            .unwrap()
            .get("comments")
            .map(|n| n.to_value().as_array().unwrap().clone())
            .unwrap_or_default()
    }

    #[test]
    fn a_thread_is_added_answered_resolved_reopened_and_removed() {
        let mut s = store();
        s.transact("Add", Origin::Interface, &[add("c1", "  Too dark  ")]).unwrap();
        let t = &threads(&s)[0];
        assert_eq!(values::text(t, "status"), Some("open"));
        assert_eq!(values::text(t, "comp"), Some("C"));
        assert_eq!(values::num(t, "t"), Some(4.), "clamped to the composition");
        let first = &t.get("messages").unwrap().as_array().unwrap()[0];
        assert_eq!(values::text(first, "text"), Some("Too dark"));
        assert_eq!(values::text(first, "author"), Some("user"));

        let agent = CommentAuthor::agent("Claude");
        s.transact(
            "Resolve",
            Origin::Agent,
            &[
                CommentCommand::Reply {
                    id: "c1".into(),
                    message_id: "m2".into(),
                    files: vec![CommentFile {
                        name: "Frame.png".into(), mime: "image/png".into(), path: "Frame.png".into(), note: None,
                    }],
                    text: "Lifted the shadows".into(),
                    author: agent.clone(),
                    at: 2000.,
                }
                .into(),
                CommentCommand::SetResolved { id: "c1".into(), resolved: true, author: agent.clone(), at: 2000. }.into(),
            ],
        )
        .unwrap();
        let t = &threads(&s)[0];
        assert_eq!(values::text(t, "status"), Some("resolved"));
        assert_eq!(values::text(t, "resolvedBy"), Some("Claude"));
        assert_eq!(t.get("messages").unwrap().as_array().unwrap().len(), 2);

        let files = t.get("files").unwrap().as_array().unwrap();
        assert_eq!(values::text(files.last().unwrap(), "messageId"), Some("m2"));
        // Undo takes the agent's whole step back: the thread is open again.
        s.undo().unwrap();
        assert_eq!(values::text(&threads(&s)[0], "status"), Some("open"));

        s.transact("Delete", Origin::Interface, &[CommentCommand::Remove { id: "c1".into() }.into()]).unwrap();
        assert!(threads(&s).is_empty());
    }

    #[test]
    fn a_comment_needs_text_and_a_thread_that_exists() {
        let mut s = store();
        assert!(s.transact("Add", Origin::Interface, &[add("c1", "   ")]).is_err());
        let missing = CommentCommand::SetResolved {
            id: "nope".into(),
            resolved: true,
            author: CommentAuthor::person(),
            at: 1.,
        };
        assert!(s.transact("Resolve", Origin::Mcp, &[missing.into()]).is_err());
        assert!(threads(&s).is_empty());
    }

    #[test]
    fn a_comment_on_the_interface_keeps_its_place_and_no_picture() {
        let mut s = store();
        let new = |x: f64| {
            let Command::Comment(CommentCommand::Add(mut new)) = add("c1", "Too small") else { unreachable!() };
            new.place = Some(CommentPlace {
                panel: "timeline".into(),
                panel_name: "Timeline".into(),
                control: Some("timeline.add".into()),
                control_name: None,
                area: [x, 4., 24., 24.],
                size: [900., 300.],
            });
            CommentCommand::Add(new).into()
        };
        assert!(s.transact("Add", Origin::Interface, &[new(f64::NAN)]).is_err());
        s.transact("Add", Origin::Interface, &[new(12.)]).unwrap();
        let t = &threads(&s)[0];
        assert!(["box", "layer", "anchor"].iter().all(|key| t.get(key).is_none()));
        let on = t.get("interface").unwrap();
        assert_eq!(values::text(on, "panel"), Some("timeline"));
        assert_eq!(values::text(on, "control"), Some("timeline.add"));
        assert!(on.get("label").is_none());
        assert_eq!(on.get("box").unwrap().as_array().unwrap().len(), 4);
    }

    #[test]
    fn a_comment_keeps_its_drawing_and_files() {
        let mut s = store();
        let new = |ink: Vec<Vec<[f64; 2]>>| {
            CommentCommand::Add(Box::new(NewComment {
                id: "c1".into(),
                message_id: "m".into(),
                comp: None,
                time: 0.,
                area: [0.; 4],
                layer: None,
                anchor: None,
                place: None,
                text: "Here".into(),
                author: CommentAuthor::person(),
                at: 1.,
                ink,
                files: vec![CommentFile {
                    name: "Recording.mp4".into(),
                    mime: "video/mp4".into(),
                    path: "/profile/r.mp4".into(),
                    note: Some("0.00→1.000".into()),
                }],
            }))
        };
        assert!(s.transact("Add", Origin::Interface, &[new(vec![vec![[f64::NAN, 1.]]]).into()]).is_err());
        assert!(s.transact("Add", Origin::Interface, &[new(vec![vec![[1., 1.]; INK_MAX]]).into()]).is_err());
        s.transact("Add", Origin::Interface, &[new(vec![vec![[1., 2.], [3., 4.]], vec![]]).into()]).unwrap();
        let t = &threads(&s)[0];
        let ink = t.get("ink").unwrap().as_array().unwrap();
        assert_eq!(ink.len(), 1, "an empty stroke is not kept");
        assert_eq!(ink[0].as_array().unwrap().len(), 4);
        let file = &t.get("files").unwrap().as_array().unwrap()[0];
        assert_eq!(values::text(file, "type"), Some("video/mp4"));
        assert_eq!(values::text(file, "note"), Some("0.00→1.000"));
    }
}
