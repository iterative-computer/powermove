//! Powermove Storyboard for agents: the boards a person lays out (footage,
//! references, frames, arrows and comments on a canvas), read, seen and
//! edited through the app's StoryboardStore. The app owns every open board
//! and implements [`StoryboardHost`]; MCP speaks JSON to it in the
//! storyboard document format; its flow, footage and outline are read from
//! the document with pm-storyboard unless the host answers them itself.
//! `pm.storyboard` in scripts and the `storyboard_*` host tools are this
//! one implementation.
use crate::{Error, Result, catalog};
use serde_json::{Value, json};
use std::path::PathBuf;

/// The host tools, in the order an agent meets them.
pub const TOOLS: &[&str] = &[
    "storyboard_read",
    "storyboard_view",
    "storyboard_edit",
    "storyboard_comment",
];

/// Whether a storyboard tool changes the board.
pub fn writes(name: &str) -> bool {
    matches!(name, "storyboard_edit" | "storyboard_comment")
}

/// Which board a call means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Board {
    /// The board the agent named: its id, or the absolute path of its file.
    Named(String),
    /// The board the session's project was made from (its link: the board's
    /// id, and its file and name when the project was made).
    Linked {
        id: String,
        path: PathBuf,
        name: String,
    },
    /// Nothing named and no link: the frontmost open board.
    Frontmost,
}

impl Board {
    /// The board a call means: the one it names, else the project's link,
    /// else the frontmost open board.
    pub fn resolve(args: &Value, linked: Option<Board>) -> Board {
        match args["board"]
            .as_str()
            .map(str::trim)
            .filter(|b| !b.is_empty())
        {
            Some(named) => Board::Named(named.to_owned()),
            None => linked.unwrap_or(Board::Frontmost),
        }
    }
    /// The project's link, as `pm_kernel::storyboard_link` reads it.
    pub fn linked(link: pm_kernel::storyboard_link::StoryboardLink) -> Board {
        Board::Linked {
            id: link.id,
            path: link.path,
            name: link.name,
        }
    }
}

/// What a view shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// The whole board, framed as Zoom to Fit frames it.
    Board,
    /// One frame and everything in it.
    Frame(String),
    /// One element.
    Element(String),
    /// A rectangle of the canvas, in canvas units (points at zoom 1, y down).
    Region { x: f64, y: f64, w: f64, h: f64 },
}

/// A rendered view: the same pixels the person sees on the canvas (posters,
/// playback frames, snapshots and arrows as drawn, without selection or
/// tool chrome).
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The canvas rectangle the picture covers: [x, y, w, h].
    pub bounds: [f64; 4],
}

/// Who an edit or comment is by: the agent's name ("Codex", "Claude",
/// "Aero"), shown on its comments and in the board's Undo menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    pub name: String,
}

impl Author {
    /// As the document keeps a comment's author.
    pub fn to_value(&self) -> Value {
        json!({"kind": "agent", "name": self.name})
    }
}

/// The app's open storyboards, for agents. The app implements it over its
/// StoryboardStore, the single writer of each board file: the person's
/// canvas and agents apply the same ops through it, its change
/// notifications redraw any open canvas, and it autosaves. Every method
/// runs on an MCP worker, never the main thread, and may wait for the store.
///
/// A [`Board::Named`] or [`Board::Linked`] board that isn't open is opened
/// by the store for the call (not in a window). Errors carry a sentence a
/// person can read: [`not_found`] when there is no such board (or none
/// open for [`Board::Frontmost`]), [`rejected`] when ops can't apply
/// (nothing applied).
pub trait StoryboardHost: Send + Sync {
    /// The open boards, frontmost first, then recent ones:
    /// `[{id, name, path, open, modified}]`.
    fn list(&self) -> Result<Value>;
    /// The whole document, as its file holds it (format v1).
    fn get(&self, board: &Board) -> Result<Value>;
    /// The board (or a frame, element or region of it) as the person sees
    /// it, at most `width` pixels wide (default 1600).
    fn view(&self, board: &Board, target: &Target, width: Option<u32>) -> Result<View>;
    /// Applies ops (the document's op vocabulary) together, as one Undo step
    /// on the board named for `author`, live in any canvas showing it:
    /// `{applied, touched: [element and comment ids], undo: "<step's name>"}`.
    /// A rename names the board's file too and is no part of the step, so an
    /// edit that only renames has `undo: null`. An op that can't apply
    /// refuses them all with [`rejected`].
    fn edit(&self, board: &Board, ops: &[Value], author: &Author) -> Result<Value>;
    /// A new comment thread `on` an element (`{element, x?, y?}`, x/y as
    /// fractions of its box) or the canvas (`{x, y}`).
    fn comment(&self, board: &Board, on: &Value, text: &str, author: &Author) -> Result<Value> {
        let op = json!({"op": "comment", "on": on, "text": text, "author": author.to_value()});
        self.edit(board, &[op], author)
    }
    /// A reply in an existing thread.
    fn reply(&self, board: &Board, thread: &str, text: &str, author: &Author) -> Result<Value> {
        let op =
            json!({"op": "reply", "comment": thread, "text": text, "author": author.to_value()});
        self.edit(board, &[op], author)
    }
    /// Resolves a thread, or opens it again.
    fn resolve(
        &self,
        board: &Board,
        thread: &str,
        resolved: bool,
        author: &Author,
    ) -> Result<Value> {
        let op = json!({"op": "resolve", "comment": thread, "resolved": resolved});
        self.edit(board, &[op], author)
    }
    /// Every footage element and downloaded YouTube video, in flow order,
    /// with its absolute file path and media facts: see [`footage`].
    fn footage(&self, board: &Board) -> Result<Value> {
        Ok(footage(&document(self.get(board)?)?))
    }
    /// The order a reader follows, as pm-storyboard's flow gives it:
    /// `{order: [ids], steps: [{id, contents: [ids], next: [{to, arrow,
    /// label?}], connected}]}`, frames as steps and ties in reading order.
    fn flow(&self, board: &Board) -> Result<Value> {
        let flow = pm_storyboard::flow::flow(&document(self.get(board)?)?);
        Ok(serde_json::to_value(flow).unwrap_or(Value::Null))
    }
    /// A concise outline for an agent: frames, footage, text and open
    /// comments in flow order.
    fn describe(&self, board: &Board) -> Result<String> {
        Ok(pm_storyboard::flow::describe(&document(self.get(board)?)?))
    }
}

/// A document a host answered, as pm-storyboard reads it.
fn document(value: Value) -> Result<pm_storyboard::Document> {
    pm_storyboard::Document::from_value(value)
        .map_err(|e| rejected(format!("This storyboard can't be read: {e}")))
}

/// Every footage element and YouTube video with its media downloaded, in
/// the order a reader follows the board: `[{element, type, path, duration?,
/// width?, height?, fps?, audio?, in?, out?, frame?, url?}]`.
pub fn footage(document: &pm_storyboard::Document) -> Value {
    use pm_storyboard::{Download, Kind};
    let order = pm_storyboard::flow::flow(document).order;
    let clips = order
        .into_iter()
        .filter_map(|id| document.element(id))
        .filter_map(|element| {
            let (kind, media, trim, url) = match &element.kind {
                Kind::Footage(clip) => (
                    "footage",
                    &clip.media,
                    (clip.in_point, clip.out_point),
                    None,
                ),
                Kind::Youtube(video) if video.download == Download::Ready => (
                    "youtube",
                    video.media.as_ref()?,
                    (None, None),
                    Some(&video.url),
                ),
                _ => return None,
            };
            let mut clip = json!({"element": element.id, "type": kind, "path": media.path});
            let facts = [
                ("duration", media.duration.map(Value::from)),
                ("width", media.width.map(Value::from)),
                ("height", media.height.map(Value::from)),
                ("fps", media.fps.map(Value::from)),
                ("audio", media.audio.map(Value::from)),
                ("in", trim.0.map(Value::from)),
                ("out", trim.1.map(Value::from)),
                ("frame", element.frame.map(|frame| json!(frame))),
                ("url", url.map(|url| json!(url))),
            ];
            for (name, value) in facts.into_iter().filter_map(|(n, v)| Some((n, v?))) {
                clip[name] = value;
            }
            Some(clip)
        })
        .collect();
    Value::Array(clips)
}

/// No such board, or none open: say how to get one.
pub fn not_found(message: impl Into<String>) -> Error {
    Error {
        code: "storyboard_not_found".into(),
        message: message.into(),
        backing: None,
    }
}

/// Ops that can't apply, and why, in a sentence for the person; nothing
/// was applied.
pub fn rejected(reason: impl Into<String>) -> Error {
    Error {
        code: "storyboard_rejected".into(),
        message: reason.into(),
        backing: None,
    }
}

/// The tools' listings, beside the pinned catalog.
pub fn tools() -> Vec<Value> {
    let board = json!({
        "type": "string", "minLength": 1,
        "description": "A storyboard's id or the absolute path of its .pmstoryboard file. Default: the storyboard this project was made from, else the frontmost open one."
    });
    vec![
        json!({
            "name": "storyboard_read",
            "description": "Read a Powermove Storyboard, the person's plan for an edit (footage, references, frames, arrows, comments). read: \"document\" (default) the whole JSON document; \"summary\" {summary}, a concise outline; \"flow\" {flow}, its elements in arrow order; \"footage\" {footage}, every clip and downloaded YouTube video in flow order with its absolute path and media facts; \"boards\" {boards}, the open and recent storyboards.",
            "inputSchema": {"type": "object", "additionalProperties": false, "properties": {
                "board": board,
                "read": {"type": "string", "enum": ["document", "summary", "flow", "footage", "boards"]}
            }}
        }),
        json!({
            "name": "storyboard_view",
            "description": "See a Powermove Storyboard as the person sees it: the whole board, one frame, one element, or a region [x, y, w, h] in canvas units. Returns a PNG and the canvas rectangle it covers.",
            "inputSchema": {"type": "object", "additionalProperties": false, "properties": {
                "board": board,
                "frame": {"type": "string", "minLength": 1, "description": "A frame element's id."},
                "element": {"type": "string", "minLength": 1, "description": "Any element's id."},
                "region": {"type": "array", "minItems": 4, "maxItems": 4, "items": {"type": "number"}, "description": "[x, y, w, h] in canvas units (points at zoom 1, y down)."},
                "width": {"type": "integer", "minimum": 64, "maximum": 4096, "description": "Most pixels wide. Default 1600."}
            }}
        }),
        json!({
            "name": "storyboard_edit",
            "description": "Edit a Powermove Storyboard with ops, applied together as one Undo step on the board and shown live in its open canvas: add {element, index?}, update {id, set}, remove {id}, move {ids, dx, dy}, resize {id, x, y, w, h}, order {id, to}, frame {ids, frame}, rename {name} (renames its file; not undoable), and comment {on, text}, reply {comment, text}, resolve {comment, resolved?}, anchor {comment, on}, signed with your name. The board is the person's brief: change it only when they ask. Returns {applied, touched, undo} (null undo for a rename alone); an op that can't apply refuses them all and says why.",
            "inputSchema": {"type": "object", "additionalProperties": false, "required": ["ops"], "properties": {
                "board": board,
                "ops": {"type": "array", "minItems": 1, "maxItems": 500, "items": {"type": "object"}}
            }}
        }),
        json!({
            "name": "storyboard_comment",
            "description": "Comment on a Powermove Storyboard, signed with your name: on + text starts a thread on an element ({element, x?, y?}, x/y fractions of its box; or its id) or the canvas ({x, y}); thread + text replies; thread + resolved resolves a thread (false opens it again).",
            "inputSchema": {"type": "object", "additionalProperties": false, "properties": {
                "board": board,
                "on": {"type": ["object", "string"]},
                "thread": {"type": "string", "minLength": 1},
                "text": {"type": "string", "minLength": 1, "maxLength": 4000},
                "resolved": {"type": "boolean"}
            }}
        }),
    ]
}

/// Ops the canvas and its Undo use that agents never send: they restore
/// elements and threads whole, or change the board's AI and viewport.
const HOST_ONLY: [&str; 4] = ["put", "thread", "model", "view"];

/// A comment or reply op as the agent wrote it: its author is always the
/// agent, whoever the op names.
fn signed(op: &Value, author: &Author) -> Value {
    let mut op = op.clone();
    if matches!(op["op"].as_str(), Some("comment" | "reply"))
        && let Some(fields) = op.as_object_mut()
    {
        fields.insert("author".into(), author.to_value());
    }
    op
}

/// Answers one storyboard tool for a session: `linked` is the board its
/// project was made from, `author` the agent's name. `storyboard_view`
/// answers MCP content parts (its facts, then the PNG); the others JSON.
pub fn call(
    host: &dyn StoryboardHost,
    name: &str,
    args: &Value,
    linked: Option<Board>,
    author: &Author,
) -> Result<Value> {
    catalog::validate(name, args)?;
    let board = Board::resolve(args, linked);
    match name {
        "storyboard_read" => match args["read"].as_str().unwrap_or("document") {
            "summary" => Ok(json!({"summary": host.describe(&board)?})),
            // Lists go out under a name: a script reads a bare list of
            // typed objects as MCP content parts.
            "flow" => Ok(json!({"flow": host.flow(&board)?})),
            "footage" => Ok(json!({"footage": host.footage(&board)?})),
            "boards" => Ok(json!({"boards": host.list()?})),
            _ => host.get(&board),
        },
        "storyboard_view" => {
            let target = target(args)?;
            let width = args["width"].as_u64().map(|w| w as u32);
            let view = host.view(&board, &target, width)?;
            use base64::Engine as _;
            let facts = json!({
                "target": match &target {
                    Target::Board => json!("board"),
                    Target::Frame(id) => json!({"frame": id}),
                    Target::Element(id) => json!({"element": id}),
                    Target::Region { x, y, w, h } => json!({"region": [x, y, w, h]}),
                },
                "bounds": view.bounds,
                "width": view.width,
                "height": view.height,
            });
            Ok(json!([
                {"type": "text", "text": facts.to_string()},
                {"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(&view.png), "mimeType": "image/png"}
            ]))
        }
        "storyboard_edit" => {
            if let Some(op) = args["ops"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|op| op["op"].as_str().filter(|name| HOST_ONLY.contains(name)))
            {
                return Err(rejected(format!(
                    "The {op} op is the canvas's own and agents can't use it: add, update, remove, move, resize, order, frame, comment, reply, resolve, anchor and rename are yours."
                )));
            }
            let ops: Vec<Value> = args["ops"]
                .as_array()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .map(|op| signed(op, author))
                .collect();
            host.edit(&board, &ops, author)
        }
        "storyboard_comment" => {
            let text = args["text"].as_str();
            match (args["thread"].as_str(), text, args["resolved"].as_bool()) {
                (None, Some(text), None) if !args["on"].is_null() => {
                    let on = match &args["on"] {
                        Value::String(id) => json!({"element": id}),
                        on => on.clone(),
                    };
                    host.comment(&board, &on, text, author)
                }
                (Some(thread), Some(text), None) if args["on"].is_null() => {
                    host.reply(&board, thread, text, author)
                }
                (Some(thread), None, Some(resolved)) if args["on"].is_null() => {
                    host.resolve(&board, thread, resolved, author)
                }
                (Some(_), Some(_), Some(_)) => Err(Error::invalid(
                    "Reply and resolve in two calls: thread + text, then thread + resolved.",
                )),
                _ => Err(Error::invalid(
                    "Give on + text for a new thread, thread + text for a reply, or thread + resolved.",
                )),
            }
        }
        _ => Err(Error::invalid(format!("Unknown storyboard tool: {name}"))),
    }
}

fn target(args: &Value) -> Result<Target> {
    let given = ["frame", "element", "region"]
        .into_iter()
        .filter(|key| !args[*key].is_null())
        .count();
    if given > 1 {
        return Err(Error::invalid(
            "Give one of frame, element or region (or none for the whole board).",
        ));
    }
    if let Some(id) = args["frame"].as_str() {
        return Ok(Target::Frame(id.into()));
    }
    if let Some(id) = args["element"].as_str() {
        return Ok(Target::Element(id.into()));
    }
    if let Some(region) = args["region"].as_array() {
        let n: Vec<f64> = region.iter().filter_map(Value::as_f64).collect();
        if n.len() != 4 || n[2] <= 0. || n[3] <= 0. || n.iter().any(|v| !v.is_finite()) {
            return Err(Error::invalid(
                "region is [x, y, w, h] in canvas units, with a width and height above 0.",
            ));
        }
        return Ok(Target::Region {
            x: n[0],
            y: n[1],
            w: n[2],
            h: n[3],
        });
    }
    Ok(Target::Board)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Records what each call asked for; edits that remove an unknown id are
    /// refused, as the store refuses them.
    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<Value>>,
    }
    fn board_json(board: &Board) -> Value {
        match board {
            Board::Named(named) => json!({"named": named}),
            Board::Linked { id, .. } => json!({"linked": id}),
            Board::Frontmost => json!("frontmost"),
        }
    }
    impl Fake {
        fn record(&self, call: Value) {
            self.calls.lock().unwrap().push(call);
        }
        fn last(&self) -> Value {
            self.calls
                .lock()
                .unwrap()
                .last()
                .cloned()
                .unwrap_or(Value::Null)
        }
    }
    impl StoryboardHost for Fake {
        fn list(&self) -> Result<Value> {
            self.record(json!({"list": true}));
            Ok(json!([{"id": "Sb4k9QzX", "name": "ENT", "open": true}]))
        }
        fn get(&self, board: &Board) -> Result<Value> {
            self.record(json!({"get": board_json(board)}));
            Ok(json!({"format": "powermove.storyboard", "version": 1, "name": "ENT"}))
        }
        fn view(&self, board: &Board, target: &Target, width: Option<u32>) -> Result<View> {
            self.record(
                json!({"view": board_json(board), "target": format!("{target:?}"), "width": width}),
            );
            Ok(View {
                png: vec![0x89, b'P', b'N', b'G'],
                width: 640,
                height: 360,
                bounds: [0., 0., 1600., 900.],
            })
        }
        fn edit(&self, board: &Board, ops: &[Value], author: &Author) -> Result<Value> {
            self.record(json!({"edit": board_json(board), "ops": ops, "author": author.name}));
            if ops
                .iter()
                .any(|op| op["op"] == "remove" && op["id"] == "missing")
            {
                return Err(rejected("There's no element “missing” on this storyboard."));
            }
            Ok(
                json!({"applied": ops.len(), "touched": ["a1B2c3D4"], "undo": format!("{} Edit", author.name)}),
            )
        }
        fn footage(&self, board: &Board) -> Result<Value> {
            self.record(json!({"footage": board_json(board)}));
            Ok(json!([{"element": "a1B2c3D4", "type": "footage", "path": "/Footage/arrival.mov"}]))
        }
        fn flow(&self, board: &Board) -> Result<Value> {
            self.record(json!({"flow": board_json(board)}));
            Ok(json!([{"element": "a1B2c3D4", "next": []}]))
        }
        fn describe(&self, board: &Board) -> Result<String> {
            self.record(json!({"describe": board_json(board)}));
            Ok("ENT · 1 clip".into())
        }
    }
    fn codex() -> Author {
        Author {
            name: "Codex".into(),
        }
    }
    fn linked() -> Option<Board> {
        Some(Board::Linked {
            id: "Sb4k9QzX".into(),
            path: "/Movies/ENT.pmstoryboard".into(),
            name: "ENT".into(),
        })
    }

    #[test]
    fn a_call_means_the_named_board_else_the_projects_else_the_frontmost() {
        let host = Fake::default();
        call(
            &host,
            "storyboard_read",
            &json!({"board": "/Boards/Other.pmstoryboard"}),
            linked(),
            &codex(),
        )
        .unwrap();
        assert_eq!(
            host.last(),
            json!({"get": {"named": "/Boards/Other.pmstoryboard"}})
        );
        call(&host, "storyboard_read", &json!({}), linked(), &codex()).unwrap();
        assert_eq!(host.last(), json!({"get": {"linked": "Sb4k9QzX"}}));
        call(&host, "storyboard_read", &json!({}), None, &codex()).unwrap();
        assert_eq!(host.last(), json!({"get": "frontmost"}));
        let link = pm_kernel::storyboard_link::StoryboardLink {
            id: "Sb4k9QzX".into(),
            path: "/Movies/ENT.pmstoryboard".into(),
            name: "ENT".into(),
        };
        assert_eq!(Some(Board::linked(link)), linked());
    }

    /// A host that answers only the document, as the app's store does.
    struct Store;
    impl StoryboardHost for Store {
        fn list(&self) -> Result<Value> {
            Ok(json!([]))
        }
        fn get(&self, _: &Board) -> Result<Value> {
            Ok(serde_json::from_str(include_str!(
                "../../storyboard/tests/fixtures/ent.pmstoryboard"
            ))
            .unwrap())
        }
        fn view(&self, _: &Board, _: &Target, _: Option<u32>) -> Result<View> {
            Err(not_found("No canvas."))
        }
        fn edit(&self, _: &Board, _: &[Value], _: &Author) -> Result<Value> {
            Err(rejected("Read only."))
        }
    }

    #[test]
    fn flow_footage_and_the_outline_come_from_the_document_by_default() {
        let read = |what: &str| {
            call(
                &Store,
                "storyboard_read",
                &json!({"read": what}),
                None,
                &codex(),
            )
            .unwrap()
        };
        assert_eq!(
            read("footage"),
            json!({"footage": [{
                "element": "a1B2c3D4", "type": "footage", "path": "/Volumes/Shoot/ENT/arrival.mov",
                "duration": 12.48, "width": 3840, "height": 2160, "fps": 23.976, "audio": true,
                "in": 2.0, "out": 8.5, "frame": "F0rm1d00"
            }]})
        );
        let flow = read("flow");
        assert_eq!(flow["flow"]["steps"][0]["id"], "F0rm1d00");
        assert_eq!(
            flow["flow"]["steps"][0]["next"],
            json!([{"to": "F0rm2d00", "arrow": "arr0w001", "label": "the knock"}])
        );
        assert_eq!(flow["flow"]["order"][0], "F0rm1d00");
        assert_eq!(
            read("summary")["summary"],
            include_str!("../../storyboard/tests/fixtures/ent.describe.txt")
        );
    }

    #[test]
    fn the_canvas_own_ops_are_refused_before_the_store_sees_them() {
        let host = Fake::default();
        for op in ["put", "thread", "model", "view"] {
            let refused = call(
                &host,
                "storyboard_edit",
                &json!({"ops": [{"op": "rename", "name": "ENT"}, {"op": op}]}),
                None,
                &codex(),
            )
            .unwrap_err();
            assert_eq!(refused.code, "storyboard_rejected");
            assert!(refused.message.starts_with(&format!("The {op} op")));
        }
        assert!(host.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn read_answers_the_document_its_outline_flow_footage_or_the_boards() {
        let host = Fake::default();
        let summary = call(
            &host,
            "storyboard_read",
            &json!({"read": "summary"}),
            None,
            &codex(),
        )
        .unwrap();
        assert_eq!(summary, json!({"summary": "ENT · 1 clip"}));
        let footage = call(
            &host,
            "storyboard_read",
            &json!({"read": "footage"}),
            None,
            &codex(),
        )
        .unwrap();
        assert_eq!(footage["footage"][0]["path"], "/Footage/arrival.mov");
        call(
            &host,
            "storyboard_read",
            &json!({"read": "flow"}),
            None,
            &codex(),
        )
        .unwrap();
        assert_eq!(host.last(), json!({"flow": "frontmost"}));
        call(
            &host,
            "storyboard_read",
            &json!({"read": "boards"}),
            None,
            &codex(),
        )
        .unwrap();
        assert_eq!(host.last(), json!({"list": true}));
        let bad = call(
            &host,
            "storyboard_read",
            &json!({"read": "everything"}),
            None,
            &codex(),
        )
        .unwrap_err();
        assert_eq!(bad.code, "invalid_arguments");
    }

    #[test]
    fn a_view_is_the_picture_and_the_canvas_rectangle_it_covers() {
        let host = Fake::default();
        let parts = call(
            &host,
            "storyboard_view",
            &json!({"frame": "F0rm1d00", "width": 800}),
            linked(),
            &codex(),
        )
        .unwrap();
        assert_eq!(host.last()["target"], "Frame(\"F0rm1d00\")");
        assert_eq!(host.last()["width"], 800);
        let facts: Value = serde_json::from_str(parts[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            facts,
            json!({"target": {"frame": "F0rm1d00"}, "bounds": [0.0, 0.0, 1600.0, 900.0], "width": 640, "height": 360})
        );
        assert_eq!(
            parts[1],
            json!({"type": "image", "data": "iVBORw==", "mimeType": "image/png"})
        );
        call(
            &host,
            "storyboard_view",
            &json!({"region": [10, 20, 300, 200]}),
            None,
            &codex(),
        )
        .unwrap();
        assert_eq!(
            host.last()["target"],
            "Region { x: 10.0, y: 20.0, w: 300.0, h: 200.0 }"
        );
        call(&host, "storyboard_view", &json!({}), None, &codex()).unwrap();
        assert_eq!(host.last()["target"], "Board");
        let both = call(
            &host,
            "storyboard_view",
            &json!({"frame": "F", "element": "E"}),
            None,
            &codex(),
        )
        .unwrap_err();
        assert!(
            both.message.contains("one of frame, element or region"),
            "{}",
            both.message
        );
        let empty = call(
            &host,
            "storyboard_view",
            &json!({"region": [0, 0, 0, 10]}),
            None,
            &codex(),
        )
        .unwrap_err();
        assert!(empty.message.contains("above 0"), "{}", empty.message);
    }

    #[test]
    fn comment_and_reply_ops_in_an_edit_are_always_signed_by_the_agent() {
        let host = Fake::default();
        call(
            &host,
            "storyboard_edit",
            &json!({"ops": [
                {"op": "comment", "on": {"x": 10, "y": 20}, "text": "Open on this?"},
                {"op": "reply", "comment": "C0mm3nt1", "text": "Yes.", "author": {"kind": "person", "name": "Jude"}},
                {"op": "rename", "name": "ENT"}
            ]}),
            None,
            &codex(),
        )
        .unwrap();
        assert_eq!(
            host.last()["ops"],
            json!([
                {"op": "comment", "on": {"x": 10, "y": 20}, "text": "Open on this?", "author": {"kind": "agent", "name": "Codex"}},
                {"op": "reply", "comment": "C0mm3nt1", "text": "Yes.", "author": {"kind": "agent", "name": "Codex"}},
                {"op": "rename", "name": "ENT"}
            ])
        );
    }

    #[test]
    fn edits_go_to_the_store_as_one_step_signed_by_the_agent_and_refusals_say_why() {
        let host = Fake::default();
        let ops = json!([{"op": "move", "ids": ["a1B2c3D4"], "dx": 40, "dy": 0}]);
        let done = call(
            &host,
            "storyboard_edit",
            &json!({"ops": ops}),
            linked(),
            &codex(),
        )
        .unwrap();
        assert_eq!(
            done,
            json!({"applied": 1, "touched": ["a1B2c3D4"], "undo": "Codex Edit"})
        );
        assert_eq!(
            host.last(),
            json!({"edit": {"linked": "Sb4k9QzX"}, "ops": ops, "author": "Codex"})
        );
        let refused = call(
            &host,
            "storyboard_edit",
            &json!({"ops": [{"op": "remove", "id": "missing"}]}),
            None,
            &codex(),
        )
        .unwrap_err();
        assert_eq!(refused.code, "storyboard_rejected");
        assert_eq!(
            refused.message,
            "There's no element “missing” on this storyboard."
        );
        assert!(
            call(
                &host,
                "storyboard_edit",
                &json!({"ops": []}),
                None,
                &codex()
            )
            .is_err()
        );
        assert!(writes("storyboard_edit") && writes("storyboard_comment"));
        assert!(!writes("storyboard_read") && !writes("storyboard_view"));
    }

    #[test]
    fn comments_start_reply_to_and_resolve_threads_through_the_op_vocabulary() {
        let host = Fake::default();
        call(
            &host,
            "storyboard_comment",
            &json!({"on": "a1B2c3D4", "text": "Is this the take?"}),
            linked(),
            &codex(),
        )
        .unwrap();
        assert_eq!(
            host.last()["ops"],
            json!([{"op": "comment", "on": {"element": "a1B2c3D4"}, "text": "Is this the take?", "author": {"kind": "agent", "name": "Codex"}}])
        );
        call(
            &host,
            "storyboard_comment",
            &json!({"on": {"x": 120, "y": -40}, "text": "Title card here?"}),
            None,
            &codex(),
        )
        .unwrap();
        assert_eq!(host.last()["ops"][0]["on"], json!({"x": 120, "y": -40}));
        call(
            &host,
            "storyboard_comment",
            &json!({"thread": "C0mm3nt1", "text": "Cut at 0:12."}),
            None,
            &codex(),
        )
        .unwrap();
        assert_eq!(
            host.last()["ops"],
            json!([{"op": "reply", "comment": "C0mm3nt1", "text": "Cut at 0:12.", "author": {"kind": "agent", "name": "Codex"}}])
        );
        call(
            &host,
            "storyboard_comment",
            &json!({"thread": "C0mm3nt1", "resolved": true}),
            None,
            &codex(),
        )
        .unwrap();
        assert_eq!(
            host.last()["ops"],
            json!([{"op": "resolve", "comment": "C0mm3nt1", "resolved": true}])
        );
        let both = call(
            &host,
            "storyboard_comment",
            &json!({"thread": "C", "text": "Done", "resolved": true}),
            None,
            &codex(),
        )
        .unwrap_err();
        assert!(
            both.message.starts_with("Reply and resolve in two calls"),
            "{}",
            both.message
        );
        let neither = call(
            &host,
            "storyboard_comment",
            &json!({"text": "Floating"}),
            None,
            &codex(),
        )
        .unwrap_err();
        assert!(
            neither.message.starts_with("Give on + text"),
            "{}",
            neither.message
        );
    }
}
