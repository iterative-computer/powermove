//! Comments in the viewer: the pins, the areas they mark, and the card a
//! thread is written, read, answered and resolved in.
//!
//! The Comment tool's click or drag is the gizmos' (`gizmo::Tool::Comment`);
//! they hand the marked area here. While the comment is written the picture
//! is its paper: a drag draws on it, a click puts an empty one away. Files go with it,
//! and a recording of the viewer with the person's voice
//! (`comment_recording`). Threads are the document's
//! (`pm_kernel::CommentCommand`), so they save, sync and undo with it, and
//! agents read and resolve them through `pm.comments`.
//!
//! The same surface, over the whole window in a layer of its own
//! (`comment_layer`), takes comments on the interface: pinned to a panel and
//! the control under them instead of the picture.
use crate::comment_attach::{self, Folder, PEN, PEN_WIDTH};
use crate::comment_recording::{self as film, Recorder, Shot, View};
use crate::gizmo::{Host, Still, Tool, ViewFrame};
use crate::platform::{AttachmentPaste, PastedMedia};
use gpui::{prelude::*, *};
use pm_design::{Elevation, Text, Tokens};
use pm_kernel::{
    Call, Caller, CommentAuthor, CommentCommand, CommentFile, CommentPlace, KernelHandle, NewComment, Published,
    Reply, Request, WriteBody, project_files::Sources,
};
use pm_shell::kit::{Kit, Recipes, ink};
use pm_shell::motion::Motion;
use pm_shell::symbol::Weight;
use pm_shell::text::{TextEvent, TextField, TextKind};
use std::path::{Path, PathBuf};
use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

/// The preference View ▸ Show Comments sets, on until it is turned off.
pub(crate) const SHOWN: &str = "PowermoveShowComments";
pub(crate) fn shown() -> bool {
    pm_shell::viewer_preference(SHOWN, true)
}
/// A thread shows while the playhead is this near its moment (seconds).
/// With the Comment tool every open thread shows.
const NEAR: f64 = 0.5;
const PIN: f32 = 24.;
const CARD: f32 = 292.;
const CARD_PADDING: f32 = 10.;
const CARD_RADIUS: f32 = 24.;
/// A composer grows to this many lines before it scrolls.
const LINES: f32 = 8.;
/// Reserve a file slot for the annotated frame.
const FILES: usize = pm_kernel::commands::comments::FILES_MAX - 1;
/// The largest file a message takes.
const LARGEST: u64 = 20 * 1024 * 1024;
/// The most points a comment's drawing keeps (two numbers each).
const POINTS: usize = pm_kernel::commands::comments::INK_MAX / 2;
/// A press that moved less than this (points) is a click.
const SLOP: f32 = 3.;
/// What another comment would take away is still being written.
const UNFINISHED: &str = "Add or close the comment you are writing first.";
/// How often a recording looks at the playhead, the view and the microphone.
const TICK: Duration = Duration::from_millis(66);

/// A line drawn on the picture, in composition pixels.
pub(crate) type Stroke = Vec<[f64; 2]>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Message {
    pub agent: bool,
    pub name: String,
    pub text: String,
    pub at: f64,
    pub files: Vec<CommentFile>,
}
/// One thread of the open composition.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Thread {
    pub id: String,
    /// Its place among the project's threads, from 1: the pin's label and
    /// the list's.
    pub number: usize,
    pub resolved: bool,
    pub time: f64,
    pub layer: Option<String>,
    pub layer_name: Option<String>,
    /// `[x, y, w, h]` in composition pixels, where the layer has it now.
    pub area: [f64; 4],
    pub messages: Vec<Message>,
    /// What was drawn, moved with `area`.
    pub ink: Vec<Stroke>,
    /// Where in the interface it is: `area` and `ink` are then in points from
    /// the panel's top left until the panel is found on screen.
    pub place: Option<CommentPlace>,
}
impl Thread {
    fn pin_rect(&self) -> pm_shell::layout::Rect {
        let [x, y, ..] = self.area;
        pm_shell::layout::Rect { x: x as f32, y: pin_top(y) as f32, w: PIN, h: PIN }
    }
    /// Moved to where its place is now.
    fn at(mut self, area: [f64; 4]) -> Self {
        let (dx, dy) = (area[0] - self.area[0], area[1] - self.area[1]);
        for point in self.ink.iter_mut().flatten() {
            *point = [point[0] + dx, point[1] + dy];
        }
        self.area = area;
        self
    }
}

/// The place a thread on the interface is at.
fn place_of(node: &pm_model::Node) -> Option<CommentPlace> {
    let on = node.get("interface")?;
    let area = numbers(on.get("box"), 4)?;
    let size = numbers(on.get("size"), 2)?;
    Some(CommentPlace {
        panel: string(on, "panel")?,
        panel_name: string(on, "name").unwrap_or_default(),
        control: string(on, "control"),
        control_name: string(on, "label"),
        area: [area[0], area[1], area[2], area[3]],
        size: [size[0], size[1]],
    })
}
/// What a comment on the interface is about: `Timeline · Add Keyframe`.
fn place_name(place: &CommentPlace) -> String {
    match &place.control_name {
        Some(control) => format!("{} · {control}", place.panel_name),
        None => place.panel_name.clone(),
    }
}
/// Where `place` is in its panel, now at `panel` (window points): as far
/// from the nearer edges as it was.
pub(crate) fn kept_place(place: &CommentPlace, panel: [f64; 4]) -> [f64; 4] {
    let axis = |at: f64, length: f64, was: f64, now: f64| {
        let near = at + length / 2. <= was / 2.;
        (if near { at } else { at + now - was }).clamp(0., (now - length).max(0.))
    };
    let [x, y, w, h] = place.area;
    [
        panel[0] + axis(x, w, place.size[0], panel[2]),
        panel[1] + axis(y, h, place.size[1], panel[3]),
        w,
        h,
    ]
}

/// Whose comments a surface shows and takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Scope {
    Picture,
    Interface,
}

fn millis() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or_default()
}
fn numbers(node: Option<&pm_model::Node>, want: usize) -> Option<Vec<f64>> {
    let value = node?.to_value();
    let all: Vec<f64> = value.as_array()?.iter().filter_map(pm_model::Value::as_f64).collect();
    (all.len() == want && all.iter().all(|v| v.is_finite())).then_some(all)
}
fn number(node: &pm_model::Node, key: &str) -> f64 {
    node.get(key).and_then(|n| n.to_value().as_f64()).filter(|v| v.is_finite()).unwrap_or(0.)
}
fn string(node: &pm_model::Node, key: &str) -> Option<String> {
    node.get(key).and_then(crate::node_string).map(str::to_owned)
}
fn array(node: Option<&pm_model::Node>) -> &[pm_model::Node] {
    match node.map(pm_model::Node::kind) {
        Some(pm_model::NodeKind::Array(items)) => items.as_slice(),
        _ => &[],
    }
}

/// The interface's threads, each at its place in its panel.
pub(crate) fn read_interface(p: &Published) -> Vec<Thread> {
    let Some(root) = p.snapshot.root() else { return vec![] };
    array(root.get("comments"))
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let place = place_of(t)?;
            let area = place.area;
            Some(Thread { place: Some(place), ..thread(t, i, area, [0.; 2])? })
        })
        .collect()
}
/// What a stored thread says, wherever it is: `area`, and its drawing moved
/// by `by`.
fn thread(t: &pm_model::Node, i: usize, area: [f64; 4], by: [f64; 2]) -> Option<Thread> {
    let entries = array(t.get("messages"));
    let mut messages: Vec<_> = entries.iter().map(|m| Message {
        agent: string(m, "author").as_deref() == Some("agent"),
        name: string(m, "name").unwrap_or_default(),
        text: string(m, "text").unwrap_or_default(),
        at: number(m, "at"),
        files: vec![],
    }).collect();
    // Files without a messageId belong to the opening comment.
    let mut indices = std::collections::HashMap::new();
    let files = array(t.get("files"));
    if files.iter().any(|f| f.get("messageId").is_some()) {
        for (i, m) in entries.iter().enumerate() {
            if let Some(id) = m.get("id").and_then(crate::node_string) {
                indices.insert(id, i);
            }
        }
    }
    for f in files {
        let Some(name) = string(f, "name") else { continue };
        let index = f.get("messageId").and_then(crate::node_string)
            .and_then(|id| indices.get(id).copied()).unwrap_or(0);
        if let Some(message) = messages.get_mut(index) {
            message.files.push(CommentFile {
                name,
                // One of someone else's may not be here yet.
                path: string(f, "path").unwrap_or_default(),
                mime: string(f, "type").unwrap_or_default(),
                note: string(f, "note"),
            });
        }
    }
    Some(Thread {
        id: string(t, "id")?,
        number: i + 1,
        resolved: string(t, "status").as_deref() == Some("resolved"),
        time: number(t, "t"),
        layer: None,
        layer_name: None,
        area,
        messages,
        ink: array(t.get("ink"))
            .iter()
            .filter_map(|s| {
                let flat = s.to_value();
                let flat: Vec<f64> = flat.as_array()?.iter().filter_map(pm_model::Value::as_f64).collect();
                Some(flat.chunks_exact(2).map(|p| [p[0] + by[0], p[1] + by[1]]).collect())
            })
            .collect(),
        place: None,
    })
}

/// The open composition's threads, each area moved with the layer it was
/// pinned to.
pub(crate) fn read(p: &Published, time: f64) -> Vec<Thread> {
    let Some(root) = p.snapshot.root() else { return vec![] };
    let all = array(root.get("comments"));
    if all.is_empty() {
        return vec![];
    }
    let open = p.snapshot.open_comp();
    let comp = pm_kernel::model::comp_node(root, open.as_deref());
    let mut mirror: Option<pm_kernel::QueryMirror> = None;
    all.iter()
        .enumerate()
        .filter(|(_, t)| string(t, "comp").as_deref().filter(|c| !c.is_empty()) == open.as_deref())
        .filter_map(|(i, t)| {
            let area = numbers(t.get("box"), 4)?;
            let mut area = [area[0], area[1], area[2], area[3]];
            let marked = area;
            let layer = string(t, "layer");
            if let (Some(layer), Some(anchor)) = (&layer, numbers(t.get("anchor"), 2)) {
                let mirror = mirror.get_or_insert_with(|| pm_kernel::QueryMirror::new(p));
                if let Ok(m) = mirror.queries().world_matrix(None, layer, time) {
                    let at = [
                        m[0] * anchor[0] + m[2] * anchor[1] + m[4],
                        m[1] * anchor[0] + m[3] * anchor[1] + m[5],
                    ];
                    if at.iter().all(|v| v.is_finite()) {
                        (area[0], area[1]) = (at[0], at[1]);
                    }
                }
            }
            let layer_name = layer.as_ref().and_then(|id| {
                pm_kernel::model::layers_of(comp?)
                    .find(|l| string(l, "id").as_deref() == Some(id))
                    .and_then(|l| string(l, "name"))
            });
            let by = [area[0] - marked[0], area[1] - marked[1]];
            Some(Thread { layer, layer_name, ..thread(t, i, area, by)? })
        })
        .collect()
}

/// The layer under the middle of `area`, and `area`'s origin in its own
/// space (`None` for a 3D layer: its place on screen is not one matrix).
pub(crate) fn pinned_to(p: &Published, area: [f64; 4], time: f64) -> (Option<String>, Option<[f64; 2]>) {
    let mut mirror = pm_kernel::QueryMirror::new(p);
    let options = pm_kernel::PickOptions { include_locked: true, focus_group: None };
    let at = [area[0] + area[2] / 2., area[1] + area[3] / 2.];
    let pick = |q: &mut pm_kernel::QueryContext| q.pick(None, at[0], at[1], time, &options);
    let hit = match pick(mirror.queries()) {
        Err(pm_kernel::QueryError::NeedsFonts | pm_kernel::QueryError::NeedsInk) => {
            crate::text_host::query(p, pick)
        }
        hit => hit,
    };
    let Some(layer) = hit.ok().and_then(|h| h.layer_id) else {
        return (None, None);
    };
    let flat = !crate::gizmo::is_studio(p, &layer)
        && !mirror.queries().is_3d_layer(None, &layer, time).unwrap_or(true);
    let anchor = flat
        .then(|| mirror.queries().world_matrix(None, &layer, time).ok())
        .flatten()
        .and_then(|m| crate::gizmo::inverse_point(&m, [area[0], area[1]]));
    (Some(layer), anchor)
}

/// `Just now`, `5m`, `3h`, `2d`: how long ago a message was written.
pub(crate) fn ago(at: f64, now: f64) -> String {
    let minutes = ((now - at) / 60_000.).max(0.) as u64;
    match minutes {
        0 => "Just now".into(),
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}
/// `0:02.4`: where in the composition a thread is.
fn moment(time: f64) -> String {
    let tenths = (time.max(0.) * 10.).round() as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

fn card_width(view: [f32; 2], gap: f32) -> f32 {
    (view[0] - 2. * gap).clamp(0., CARD)
}

/// Where a card goes beside `area` (surface points): right of
/// it, else left of it, else over its right end; from its top edge down, or
/// from its bottom edge up in the lower half. `(left, top, bottom)`.
pub(crate) fn beside(area: [f32; 4], view: [f32; 2], gap: f32) -> (f32, Option<f32>, Option<f32>) {
    let [x, y, w, h] = area;
    let width = card_width(view, gap);
    let most = (view[0] - width - gap).max(gap);
    let left = if x + w + gap <= most {
        x + w + gap
    } else if x - gap - width >= gap {
        x - gap - width
    } else {
        most
    };
    // In a short viewer, slide the card along the pin to leave room for a
    // message and the composer on the same side of the frame.
    let limit = (view[1] / 2.).min(view[1] - 200. - gap).max(gap);
    if y + h / 2. <= view[1] / 2. {
        (left.max(gap), Some(y.clamp(gap, limit)), None)
    } else {
        let up = view[1] - (y + h);
        (left.max(gap), None, Some(up.clamp(gap, limit)))
    }
}

/// `03:12.450`: the playhead, as a recording shows it.
fn timecode(time: f64) -> String {
    let ms = (time.max(0.) * 1000.).round() as u64;
    format!("{:02}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
}
/// What a file is, by its extension.
fn mime(path: &Path) -> &'static str {
    let extension = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
    match extension.as_deref().unwrap_or_default() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "txt" | "md" | "csv" | "json" | "srt" => "text/plain",
        _ => "application/octet-stream",
    }
}
/// The symbol a file's chip shows.
fn file_symbol(file: &CommentFile) -> &'static str {
    match file.mime.split('/').next().unwrap_or_default() {
        "image" => "photo",
        "video" => "film",
        "audio" => "waveform",
        _ => "doc",
    }
}
/// Copy files and pasted pictures into the draft's folder. Blocking.
fn bring(media: PastedMedia, folder: &Path, room: usize) -> Result<Vec<CommentFile>, String> {
    let count = match &media {
        PastedMedia::Files(paths) => paths.len(),
        PastedMedia::Image { .. } => 1,
    };
    if count > room {
        return Err(format!("A comment carries at most {FILES} files."));
    }
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let save = |from: &Path, bytes: Option<&[u8]>| -> Result<CommentFile, String> {
        let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let unreadable = |e: std::io::Error| format!("“{name}” can’t be read: {e}");
        let size = match bytes {
            Some(data) => data.len() as u64,
            None => std::fs::metadata(from).map_err(unreadable)?.len(),
        };
        if size > LARGEST {
            return Err(format!("“{name}” is larger than 20 MB, too large to attach."));
        }
        let stem = from.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let tail = from.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        // The annotated frame and the recording are written beside these.
        let own = |n: &String| [FRAME, RECORDING].iter().any(|own| n.eq_ignore_ascii_case(own));
        let free = |n: &String| !own(n) && !folder.join(n).exists();
        let kept = std::iter::once(name.clone())
            .chain((2..).map(|i| format!("{stem} {i}{tail}")))
            .find(free)
            .unwrap_or_else(|| name.clone());
        let to = folder.join(&kept);
        match bytes {
            Some(data) => std::fs::write(&to, data).map_err(|e| e.to_string())?,
            None => {
                std::fs::copy(from, &to).map_err(unreadable)?;
            }
        }
        Ok(CommentFile {
            name: kept,
            mime: mime(&to).into(),
            path: to.to_string_lossy().into_owned(),
            note: None,
        })
    };
    match media {
        PastedMedia::Files(paths) => paths.iter().map(|path| save(path, None)).collect(),
        PastedMedia::Image { data, png } => {
            let bytes = if png {
                data
            } else {
                crate::platform::tiff_to_png(&data).ok_or("The pasted image could not be converted.")?
            };
            Ok(vec![save(Path::new("Pasted image.png"), Some(&bytes))?])
        }
    }
}

/// Each message owns its unsent files, even within the same thread.
#[derive(Clone)]
struct Attachments {
    id: String,
    files: Vec<CommentFile>,
    folder: Option<Arc<Folder>>,
}
impl Attachments {
    fn reply() -> Self {
        Self { id: pm_kernel::new_id("message"), files: vec![], folder: None }
    }
}

/// A comment being written.
#[derive(Clone)]
struct Draft {
    attachments: Attachments,
    /// The composition it was started in: the comment stays there when
    /// another one is opened meanwhile.
    comp: Option<String>,
    area: [f64; 4],
    time: f64,
    /// The composition's size in pixels.
    size: [f64; 2],
    ink: Vec<Stroke>,
    /// What they recorded, and how many seconds it runs.
    take: Option<(CommentFile, f64)>,
    still: Option<Still>,
    /// On the interface: where. `area` and `ink` are window points.
    place: Option<CommentPlace>,
}
impl Draft {
    /// It holds something a stray click must not lose.
    fn worked(&self) -> bool {
        !self.ink.is_empty() || self.carries()
    }
    fn carries(&self) -> bool {
        !self.attachments.files.is_empty() || self.take.is_some()
    }
    /// The words of a comment posted without any.
    fn wordless(&self) -> Option<&'static str> {
        if self.take.is_some() {
            Some("Apply the changes in my recording.")
        } else if !self.ink.is_empty() {
            Some("See my drawing.")
        } else if !self.attachments.files.is_empty() {
            Some("See the attached files.")
        } else {
            None
        }
    }
}
/// A recording under way.
struct Film {
    recorder: Recorder,
    window: Option<pm_shell::OsWindow>,
    /// Drawn while recording: in the movie, not on the comment's frame. It
    /// goes when the playhead moves on.
    ink: Vec<Stroke>,
    position: f64,
    _tick: Task<()>,
}
/// The press on the picture: where it went down, and what it has drawn.
struct Pressed {
    at: Point<Pixels>,
    stroke: Stroke,
    drawing: bool,
}
/// Where `bounds` (window points) of `window` is on screen, for the camera.
/// The comments' own layer is filmed with the window under it.
#[cfg(target_os = "macos")]
fn shot_of(window: &pm_shell::OsWindowRef, bounds: Bounds<Pixels>, scope: Scope) -> Option<Shot> {
    let under = (scope == Scope::Interface).then(|| window.parentWindow()).flatten();
    let mtm = objc2::MainThreadMarker::new()?;
    // Global top-left points: AppKit counts up from the first screen's foot.
    let top = objc2_app_kit::NSScreen::screens(mtm).firstObject()?.frame().size.height;
    let frame = window.frame();
    Some(Shot {
        window: u32::try_from(under.as_ref().map_or(window.windowNumber(), |w| w.windowNumber())).ok()?,
        area: pm_shell::window_capture::Area {
            x: (frame.origin.x + f64::from(f32::from(bounds.origin.x))).round(),
            y: (top - frame.origin.y - frame.size.height + f64::from(f32::from(bounds.origin.y))).round(),
            w: f64::from(f32::from(bounds.size.width)),
            h: f64::from(f32::from(bounds.size.height)),
        },
    })
}
#[cfg(not(target_os = "macos"))]
fn shot_of(_: &pm_shell::OsWindowRef, bounds: Bounds<Pixels>, _: Scope) -> Option<Shot> {
    let area = pm_shell::window_capture::Area {
        x: f32::from(bounds.origin.x) as f64,
        y: f32::from(bounds.origin.y) as f64,
        w: f32::from(bounds.size.width) as f64,
        h: f32::from(bounds.size.height) as f64,
    };
    (area.w >= 2. && area.h >= 2.).then_some(Shot { window: 0, area })
}
/// What the card's field writes.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    New,
    Reply(String),
}

pub struct CommentsSurface {
    scope: Scope,
    kernel: KernelHandle,
    project: String,
    tokens: Tokens,
    host: Rc<dyn Host>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    motion: Motion<u64>,
    /// View ▸ Show Comments.
    shown: bool,
    threads: Vec<Thread>,
    draft: Option<Draft>,
    reply: Option<Attachments>,
    /// The area the Comment tool is dragging out.
    marking: Option<[f64; 4]>,
    open: Option<String>,
    /// The open thread was asked for by name (the list): the playhead goes
    /// to its moment once its composition's threads are here.
    seek: bool,
    field: Option<(Target, Entity<TextField>, Subscription)>,
    /// The card, with its field, is in what was last drawn.
    carded: bool,
    /// The words the next field starts with: of a comment that couldn't be
    /// added.
    words: String,
    pressed: Option<Pressed>,
    film: Option<Film>,
    /// Waiting for a recording or an attachment to finish.
    busy: Option<&'static str>,
    asking: bool,
    reading: bool,
    again: bool,
}

impl CommentsSurface {
    pub fn new(kernel: KernelHandle, project: String, tokens: Tokens, host: Rc<dyn Host>) -> Self {
        Self {
            scope: Scope::Picture,
            kernel,
            project,
            tokens,
            host,
            bounds: Rc::default(),
            motion: Motion::default(),
            shown: shown(),
            threads: vec![],
            draft: None,
            reply: None,
            marking: None,
            open: None,
            seek: false,
            field: None,
            words: String::new(),
            carded: false,
            pressed: None,
            film: None,
            busy: None,
            asking: false,
            reading: false,
            again: false,
        }
    }
    /// The interface's comments, over the whole window.
    pub fn over_interface(mut self) -> Self {
        self.scope = Scope::Interface;
        self
    }
    pub(crate) fn set_tokens(&mut self, tokens: Tokens, cx: &mut Context<Self>) {
        if self.tokens != tokens {
            self.tokens = tokens;
            cx.notify();
        }
    }
    /// It holds a card, a recording or a question: its layer stays, and takes
    /// the pointer unless the person is recording what they do.
    pub(crate) fn engaged(&self) -> bool {
        self.draft.is_some() || self.open.is_some() || self.film.is_some() || self.busy.is_some()
    }
    /// The person works in the window under the layer.
    pub(crate) fn lets_through(&self) -> bool {
        !self.engaged() || self.film.is_some()
    }
    /// What is being written here would be lost to another comment.
    pub(crate) fn writing(&self, cx: &App) -> bool {
        self.film.is_some()
            || self.busy.is_some()
            || self.draft.as_ref().is_some_and(Draft::worked)
            || self.has_reply_files()
            || self.typed(cx)
    }
    pub(crate) fn unfinished(&self, cx: &mut Context<Self>) {
        self.host.report(UNFINISHED.into(), cx);
    }
    /// The layer went: its field was that window's.
    pub(crate) fn layer_closed(&mut self) {
        self.field = None;
        self.carded = false;
        self.marking = None;
    }
    /// The interface's thread pinned at `at` (window points).
    pub(crate) fn pin_at(&self, at: [f64; 2], cx: &App) -> Option<String> {
        self.visible(cx)
            .into_iter()
            .rev()
            .find(|t| t.pin_rect().contains(at[0] as f32, at[1] as f32))
            .map(|t| t.id)
    }
    /// The composition's pixels in window points: for the interface they are
    /// the window's own points.
    fn frame(&self, cx: &App) -> Option<ViewFrame> {
        let bounds = self.bounds.get();
        match self.scope {
            Scope::Picture => self.host.frame(bounds, cx),
            Scope::Interface => Some(ViewFrame {
                origin: bounds.origin,
                scale: 1.,
                size: [f64::from(f32::from(bounds.size.width)), f64::from(f32::from(bounds.size.height))],
            }),
        }
    }
    fn motion(&mut self) -> &mut Motion<u64> {
        &mut self.motion
    }
    /// The window drew again and reused this drawing: the card's field is
    /// AppKit's, and would go without being asked to stay.
    pub(crate) fn keep_native_slots(&self, cx: &App) {
        if let Some((_, field, _)) = self.field.as_ref().filter(|_| self.carded) {
            field.read(cx).keep();
        }
    }
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        if !shown {
            self.close(cx);
        }
        cx.notify();
    }
    /// The document or the playhead moved. The read runs off the main
    /// thread, one at a time; a call meanwhile reads once more after it.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.reading, true) {
            self.again = true;
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                let Ok((published, time, scope)) = this.update(cx, |s, cx| {
                    s.again = false;
                    s.hold_still(cx);
                    (s.kernel.published(&s.project), s.host.time(cx), s.scope)
                }) else {
                    return;
                };
                let threads = match published {
                    Some(p) if p.snapshot.root().is_some_and(|r| r.get("comments").is_some()) => {
                        cx.background_executor()
                            .spawn(async move {
                                match scope {
                                    Scope::Picture => read(&p, time),
                                    Scope::Interface => read_interface(&p),
                                }
                            })
                            .await
                    }
                    _ => vec![],
                };
                let more = this.update(cx, |s, cx| {
                    s.accept(threads, cx);
                    s.reading = s.again;
                    s.again
                });
                if !more.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }
    fn accept(&mut self, threads: Vec<Thread>, cx: &mut Context<Self>) {
        let had = std::mem::replace(&mut self.threads, threads);
        if let Some(open) = &self.open {
            match self.threads.iter().find(|t| &t.id == open) {
                Some(thread) if std::mem::take(&mut self.seek) => {
                    let time = thread.time;
                    if self.scope == Scope::Picture {
                        self.host.vector_seek(time, cx);
                    }
                }
                Some(_) => {}
                // The thread can disappear while another composition is open.
                // Keep unsent replies and their temporary files until it returns.
                None if self.seek || self.writing(cx) => {}
                None => {
                    self.open = None;
                    self.reply = None;
                    self.field = None;
                }
            }
        }
        if had != self.threads {
            cx.notify();
        }
    }
    #[cfg(test)]
    pub(crate) fn threads(&self) -> &[Thread] {
        &self.threads
    }
    #[cfg(test)]
    pub(crate) fn idle(&self) -> bool {
        !self.reading && self.busy.is_none()
    }
    #[cfg(test)]
    pub fn opened(&self) -> Option<&str> {
        self.open.as_deref()
    }
    #[cfg(test)]
    pub(crate) fn drafting(&self) -> bool {
        self.draft.is_some()
    }

    /// The area being dragged out, shown as it grows.
    pub(crate) fn mark(&mut self, area: Option<[f64; 4]>, cx: &mut Context<Self>) {
        if self.marking != area {
            self.marking = area;
            cx.notify();
        }
    }
    /// Another tool was picked up: a comment nothing was put in goes with the
    /// Comment tool, and that tool shows every open thread.
    pub(crate) fn tool_changed(&mut self, cx: &mut Context<Self>) {
        if self.host.tool(cx) != Tool::Comment && self.blank(cx) {
            self.discard(cx);
        }
        cx.notify();
    }
    fn typed(&self, cx: &App) -> bool {
        self.field
            .as_ref()
            .is_some_and(|(_, field, _)| !field.read(cx).editing_text().trim().is_empty())
    }
    /// A comment is open for writing and has nothing in it.
    fn blank(&self, cx: &App) -> bool {
        self.busy.is_none()
            && self.film.is_none()
            && self.draft.as_ref().is_some_and(|d| !d.worked())
            && !self.typed(cx)
    }

    /// The Comment tool marked `area` (its size zero for a click): the card
    /// opens beside it. A comment already being written moves there.
    pub fn begin(&mut self, area: [f64; 4], cx: &mut Context<Self>) {
        self.begin_at(area, None, cx);
    }
    /// `native`: AppKit's own control there, by its name and bounds.
    pub(crate) fn begin_at(
        &mut self,
        mut area: [f64; 4],
        native: Option<(String, [f64; 4])>,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() || (self.open.is_some() && self.writing(cx)) {
            self.host.report(UNFINISHED.into(), cx);
            return;
        }
        self.open = None;
        self.reply = None;
        let mut place = None;
        if self.scope == Scope::Interface {
            let Some((at, marked)) = self.host.place_at(area, native, cx) else { return };
            (place, area) = (Some(at), marked);
        }
        self.marking = None;
        let (time, comp) = (self.host.time(cx), self.open_comp());
        let size = self.frame(cx).map_or([0.; 2], |f| f.size);
        if let Some(draft) = &mut self.draft {
            draft.area = area;
            draft.place = place;
            if draft.comp != comp {
                // Marked in another composition: what was drawn on the first
                // one's frame goes with it.
                draft.comp = comp;
                draft.size = size;
                draft.ink.clear();
                draft.still = None;
            }
            self.move_to(time);
        } else {
            let id = pm_kernel::new_id("comment");
            self.draft = Some(Draft {
                attachments: Attachments {
                    folder: self.host.comment_folder(&id, cx).map(Folder::new),
                    id,
                    files: vec![],
                },
                comp,
                area,
                time,
                size,
                ink: vec![],
                take: None,
                still: None,
                place,
            });
        }
        self.host.pause(cx);
        self.hold_still(cx);
        // The field takes the keyboard a frame later: letters typed at once
        // wait for it, they are no shortcuts.
        pm_shell::typing::expect();
        cx.notify();
    }
    /// The comment is about another moment now: what was drawn on the frame
    /// it had goes with that frame.
    fn move_to(&mut self, time: f64) {
        if self.scope == Scope::Picture
            && let Some(draft) = &mut self.draft
            && (draft.time - time).abs() > 1e-3
        {
            draft.time = time;
            draft.ink.clear();
            draft.still = None;
        }
    }
    fn open_comp(&self) -> Option<String> {
        self.kernel.published(&self.project).and_then(|p| p.snapshot.open_comp())
    }
    /// The comment being written is about the composition on screen.
    fn draft_here(&self) -> bool {
        self.draft.as_ref().is_some_and(|d| d.place.is_some() || d.comp == self.open_comp())
    }
    /// Keeps the frame the comment is about, once the viewer has settled on
    /// it.
    fn hold_still(&mut self, cx: &mut Context<Self>) {
        if !self.draft_here() {
            return;
        }
        if let Some(draft) = &mut self.draft
            && draft.still.is_none()
            && draft.place.is_some()
        {
            // As they saw it when they marked it.
            draft.still = self.host.window_still(cx);
        } else if let Some(draft) = &mut self.draft
            && draft.still.is_none()
            && (self.host.time(cx) - draft.time).abs() < 0.02
        {
            draft.still = self.host.still(draft.time, cx);
        }
    }
    /// Shows a thread: its pin's click, or its row in the list.
    pub fn show(&mut self, id: String, cx: &mut Context<Self>) {
        let elsewhere = self.open.as_ref() != Some(&id);
        if self.film.is_some()
            || self.busy.is_some()
            || self.draft.as_ref().is_some_and(Draft::worked)
            || elsewhere && (self.typed(cx) || self.has_reply_files())
        {
            self.host.report(UNFINISHED.into(), cx);
            return;
        }
        self.draft = None;
        if elsewhere {
            self.reply = Some(Attachments::reply());
            self.field = None;
        }
        self.open = Some(id);
        self.seek = true;
        self.host.pause(cx);
        self.refresh(cx);
        cx.notify();
    }
    /// Puts the card away; true when there was one. Escape and the like: a
    /// recording ends and is kept, and files or a recording are given up
    /// only once asked. (Called while the controller is busy: nothing here
    /// reads it.)
    pub fn close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.film.is_some() {
            self.finish_recording(cx);
            return true;
        }
        if self.busy.is_some() {
            return true;
        }
        if self.has_reply_files() {
            self.ask("Discard this reply and its files?", "Discard", Self::discard, cx);
            return true;
        }
        if self.open.is_some() && self.typed(cx) {
            self.ask("Discard this reply?", "Discard", Self::discard, cx);
            return true;
        }
        if self.draft.as_ref().is_some_and(Draft::carries) {
            self.ask("Discard this comment and its files?", "Discard", Self::discard, cx);
            return true;
        }
        let had = self.draft.is_some() || self.open.is_some();
        self.discard(cx);
        had
    }
    fn discard(&mut self, cx: &mut Context<Self>) {
        self.seek = false;
        self.pressed = None;
        self.reply = None;
        if self.draft.take().is_some() | self.open.take().is_some() {
            self.field = None;
            cx.notify();
        }
    }
    /// Runs `then` once the person confirms `question`; one question at a
    /// time.
    fn ask(
        &mut self,
        question: &'static str,
        confirm: &'static str,
        then: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        if std::mem::replace(&mut self.asking, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let Ok(answer) = this.update(cx, |s, cx| s.host.confirm(question, confirm, cx)) else {
                return;
            };
            let yes = match answer {
                Some(answer) => answer.recv().await.ok().flatten() == Some(true),
                None => true,
            };
            let _ = this.update(cx, |s, cx| {
                s.asking = false;
                if yes {
                    then(s, cx);
                }
            });
        })
        .detach();
    }

    /// The recording's seconds, microphone levels and whether something is
    /// drawn, for its controls.
    pub(crate) fn recording(&self) -> Option<(f64, &[f32], bool)> {
        let film = self.film.as_ref()?;
        Some((film.recorder.seconds(), &film.recorder.levels, !film.ink.is_empty()))
    }
    /// The card's record button: asks for the microphone the first time,
    /// then films the viewer until Done.
    fn record(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.film.is_some() || self.busy.is_some() || self.draft.is_none() {
            return;
        }
        let (Some(native), Some((ffmpeg, _))) =
            (pm_shell::os_window(window), crate::pro_media::ffmpeg())
        else {
            self.host.report("Recording isn’t available in this copy of Powermove.".into(), cx);
            return;
        };
        let (parent, origin) = (window.window_handle(), window.bounds().origin);
        self.busy = Some("Starting…");
        cx.notify();
        #[cfg(target_os = "macos")]
        let allowed = film::ask_microphone();
        #[cfg(target_os = "linux")]
        let (tokens, profile, shot) = (
            self.tokens.clone(), crate::cloud::profile(cx), shot_of(&native, self.bounds.get(), self.scope),
        );
        let draft = self.draft.as_ref().unwrap().attachments.id.clone();
        cx.spawn(async move |this, cx| {
            #[cfg(target_os = "macos")]
            let allowed = allowed.recv().await.unwrap_or_else(|_| Err("The microphone isn’t available.".into())).map(Some);
            #[cfg(target_os = "linux")]
            let allowed = film::linux::prepare(
                profile, shot, &native, &tokens, cx.background_executor().clone(),
            ).await;
            let _ = this.update(cx, |s, cx| {
                s.busy = None;
                cx.notify();
                if s.draft.as_ref().is_none_or(|d| d.attachments.id != draft) {
                    return;
                }
                let Some(ready) = allowed.transpose() else { return };
                let started = ready.and_then(|input| {
                    let shot = shot_of(&native, s.bounds.get(), s.scope).ok_or("The viewer isn’t on screen.")?;
                    #[cfg(target_os = "macos")]
                    let () = input;
                    #[cfg(target_os = "macos")]
                    return Recorder::start(ffmpeg, shot);
                    #[cfg(target_os = "linux")]
                    Recorder::start(ffmpeg, shot, input)
                });
                match started {
                    Ok(recorder) => {
                        s.roll(recorder, Some(native), cx);
                        let viewer = Bounds::new(origin + s.bounds.get().origin, s.bounds.get().size);
                        crate::comment_controls::open(&cx.entity(), parent, viewer, s.tokens.clone(), cx);
                    }
                    Err(error) => s.host.report(error, cx),
                }
            });
        })
        .detach();
    }
    /// `recorder` is running: it hears where the viewer is and what it shows
    /// until it is finished or discarded.
    pub(crate) fn roll(
        &mut self,
        recorder: Recorder,
        window: Option<pm_shell::OsWindow>,
        cx: &mut Context<Self>,
    ) {
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if !this.update(cx, |s, cx| s.follow(cx)).unwrap_or(false) {
                    return;
                }
            }
        });
        // What is already drawn on this frame is where the take starts.
        let position = self.host.time(cx);
        let ink = self
            .draft
            .as_ref()
            .filter(|d| (d.time - position).abs() < 0.02)
            .map_or(vec![], |d| d.ink.clone());
        self.pressed = None;
        self.film = Some(Film { recorder, window, ink, position, _tick: tick });
        cx.notify();
    }
    /// A recording's tick; false once it is over.
    fn follow(&mut self, cx: &mut Context<Self>) -> bool {
        let (bounds, position) = (self.bounds.get(), self.host.time(cx));
        let (frame, scope) = (self.frame(cx), self.scope);
        let Some(film) = &mut self.film else { return false };
        if (position - film.position).abs() > 0.025 {
            film.position = position;
            if !self.pressed.as_ref().is_some_and(|p| p.drawing) {
                film.ink.clear();
            }
        }
        let (mut zoom, mut center) = (1., [0.5, 0.5]);
        if let Some(ViewFrame { origin, scale, size }) = frame {
            let (w, h) = (f64::from(f32::from(bounds.size.width)), f64::from(f32::from(bounds.size.height)));
            let shown = [size[0] * scale, size[1] * scale];
            zoom = (shown[0] / w.max(1.)).max(shown[1] / h.max(1.));
            let middle = bounds.center() - origin;
            center = [
                f64::from(f32::from(middle.x)) / shown[0].max(1.),
                f64::from(f32::from(middle.y)) / shown[1].max(1.),
            ];
        }
        let shot = film.window.as_ref().and_then(|w| shot_of(w, bounds, scope));
        #[cfg(target_os = "linux")]
        if let (Some(window), Some(shot)) = (&film.window, shot) {
            let _ = window.handle().update(cx, |_, window, _| film.recorder.capture(window, shot.area));
        }
        let running = film.recorder.tick(shot, View { position, zoom, center });
        if !running {
            self.finish_recording(cx);
        }
        cx.notify();
        running
    }
    /// Done: the recording is written and goes with the comment.
    pub(crate) fn finish_recording(&mut self, cx: &mut Context<Self>) {
        let Some(film) = self.film.take() else { return };
        self.pressed = None;
        cx.notify();
        let Some(draft) = &self.draft else { return };
        let Some(folder) = draft.attachments.folder.clone() else { return };
        let (id, time, scope) = (draft.attachments.id.clone(), draft.time, self.scope);
        let write = film.recorder.finish(folder.path.join(RECORDING));
        self.busy = Some("Saving the recording…");
        self.write_on(cx);
        cx.spawn(async move |this, cx| {
            // Back to the moment the comment is about.
            let _ = this.update(cx, |s, cx| {
                if scope == Scope::Picture {
                    s.host.pause(cx);
                    s.host.vector_seek(time, cx);
                }
            });
            let taken = cx.background_executor().spawn(async move { write() }).await;
            let _ = this.update(cx, |s, cx| {
                s.busy = None;
                match (taken, s.draft.as_mut().filter(|d| d.attachments.id == id)) {
                    (Ok(take), Some(draft)) => {
                        let file = CommentFile {
                            name: RECORDING.into(),
                            mime: "video/mp4".into(),
                            path: take.path.to_string_lossy().into_owned(),
                            note: Some(match scope {
                                Scope::Picture => format!(
                                    "This recording combines the person’s microphone, the viewer as they \
                                     scrubbed it, their pointer and what they drew. View cues show zoom and normalized \
                                     center from top left. Recording seconds → project seconds: {}",
                                    take.cues
                                ),
                                Scope::Interface => format!(
                                    "This recording combines the person’s microphone, Powermove’s whole window \
                                     as they used it and their pointer. Recording seconds → project seconds: {}",
                                    take.cues
                                ),
                            }),
                        };
                        draft.take = Some((file, take.seconds));
                    }
                    (Err(error), _) => s.host.report(error, cx),
                    _ => {}
                }
                cx.notify();
            });
            drop(folder);
        })
        .detach();
    }
    /// The card is back after a recording: typing goes on in it.
    fn write_on(&self, cx: &mut Context<Self>) {
        pm_shell::typing::expect();
        if let Some((_, field, _)) = &self.field {
            field.update(cx, |field, cx| field.begin_editing(cx));
        }
    }
    pub(crate) fn ask_discard_recording(&mut self, cx: &mut Context<Self>) {
        self.ask("Discard this recording?", "Discard", |s, cx| {
            s.film = None;
            s.pressed = None;
            s.write_on(cx);
            cx.notify();
        }, cx);
    }
    /// Takes away what is drawn: in the recording, else on the comment.
    pub(crate) fn clear_ink(&mut self, cx: &mut Context<Self>) {
        match (&mut self.film, &mut self.draft) {
            (Some(film), _) => film.ink.clear(),
            (None, Some(draft)) => draft.ink.clear(),
            _ => {}
        }
        cx.notify();
    }
    fn attachments(&self) -> Option<&Attachments> {
        self.draft.as_ref().map(|d| &d.attachments).or(self.reply.as_ref())
    }
    fn attachments_mut(&mut self) -> Option<&mut Attachments> {
        self.draft.as_mut().map(|d| &mut d.attachments).or(self.reply.as_mut())
    }
    fn has_reply_files(&self) -> bool {
        self.reply.as_ref().is_some_and(|a| !a.files.is_empty())
    }
    fn slots_left(&self) -> usize {
        let taken = self.draft.as_ref().is_some_and(|d| d.take.is_some());
        self.attachments().map_or(0, |a| FILES.saturating_sub(a.files.len() + usize::from(taken)))
    }

    /// The card's paperclip.
    fn choose(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.attachments().map(|a| a.id.clone()) else { return };
        let Some(chosen) = self.host.choose_files(cx) else { return };
        cx.spawn(async move |this, cx| {
            if let Ok(paths) = chosen.recv().await
                && !paths.is_empty()
            {
                let _ = this.update(cx, |s, cx| {
                    if s.attachments().is_some_and(|a| a.id == id) {
                        s.attach(paths, cx);
                    }
                });
            }
        })
        .detach();
    }
    pub(crate) fn attach(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if let Some(task) = self.attach_media(AttachmentPaste::Files(paths), cx) {
            task.detach();
        }
    }

    /// Keep pastes bound to this draft. Finish each copy before checking
    /// the available slots and choosing file names for the next paste.
    pub(crate) fn paste_queue(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<async_channel::Sender<AttachmentPaste>> {
        let id = self.attachments()?.id.clone();
        let (tx, rx) = async_channel::unbounded();
        cx.spawn(async move |this, cx| {
            while let Ok(media) = rx.recv().await {
                let Ok(task) = this.update(cx, |s, cx| {
                    if s.attachments()?.id != id {
                        return None;
                    }
                    s.attach_media(media, cx)
                }) else { break };
                if let Some(task) = task {
                    task.await;
                }
            }
        })
        .detach();
        Some(tx)
    }

    fn attach_media(
        &mut self,
        source: AttachmentPaste,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        let attachments = self.attachments()?;
        if self.busy.is_some() || self.film.is_some() {
            self.host.report("Wait for the current operation to finish before attaching files.".into(), cx);
            return None;
        }
        let id = attachments.id.clone();
        let folder = match attachments.folder.clone() {
            Some(folder) => folder,
            None => {
                let Some(folder) = self.host.comment_folder(&id, cx).map(Folder::new) else {
                    self.host.report("This comment has no folder for attachments.".into(), cx);
                    return None;
                };
                self.attachments_mut()?.folder = Some(folder.clone());
                folder
            }
        };
        let room = self.slots_left();
        self.busy = Some("Attaching…");
        cx.notify();
        Some(cx.spawn(async move |this, cx| {
            let brought = cx
                .background_executor()
                .spawn(async move { bring(source.into_media()?, &folder.path, room) })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.busy = None;
                match (brought, s.attachments_mut().filter(|a| a.id == id)) {
                    (Ok(files), Some(a)) => a.files.extend(files),
                    (Err(error), Some(_)) => s.host.report(error, cx),
                    _ => {}
                }
                cx.notify();
            });
        }))
    }

    /// Where `at` (window points) is on the picture, kept on it.
    fn on_picture(&self, at: Point<Pixels>, cx: &App) -> Option<([f64; 2], f64)> {
        let ViewFrame { origin, scale, size } = self.frame(cx)?;
        let to = |at: Pixels, from: Pixels, most: f64| {
            (f64::from(f32::from(at - from)) / scale).clamp(0., most.max(0.))
        };
        Some(([to(at.x, origin.x, size[0]), to(at.y, origin.y, size[1])], scale))
    }
    fn press(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let stroke = self.on_picture(at, cx).map_or(vec![], |(p, _)| vec![p]);
        self.pressed = Some(Pressed { at, stroke, drawing: false });
    }
    fn draw_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((point, scale)) = self.on_picture(at, cx) else { return };
        let drawn = |ink: &[Stroke]| ink.iter().map(Vec::len).sum::<usize>();
        let used = drawn(self.draft.as_ref().map_or(&[], |d| &d.ink));
        let time = self.host.time(cx);
        let Some(pressed) = &mut self.pressed else { return };
        if !pressed.drawing {
            let moved = at - pressed.at;
            if f32::from(moved.x).hypot(f32::from(moved.y)) < SLOP {
                return;
            }
            pressed.drawing = true;
            match &mut self.film {
                Some(film) => film.recorder.ink(time),
                None => self.move_to(time),
            }
        }
        let Some(pressed) = &mut self.pressed else { return };
        let far = pressed.stroke.last().is_none_or(|l| {
            (l[0] - point[0]).hypot(l[1] - point[1]) * scale >= 1.5
        });
        if far && used + pressed.stroke.len() < POINTS {
            pressed.stroke.push(point);
            cx.notify();
        }
    }
    /// The press ends: a line drawn, or a click, which puts an empty comment
    /// away, or while recording plays and pauses.
    fn release(&mut self, cx: &mut Context<Self>) {
        let Some(pressed) = self.pressed.take() else { return };
        let blank = self.blank(cx);
        match (&mut self.film, &mut self.draft) {
            (Some(film), _) if pressed.drawing => film.ink.push(pressed.stroke),
            (Some(_), _) => self.host.command("play", cx),
            (None, Some(draft)) if pressed.drawing => draft.ink.push(pressed.stroke),
            // A click away closes a comment with nothing in it.
            (None, Some(_)) if blank => {
                self.discard(cx);
                return;
            }
            _ => {}
        }
        self.hold_still(cx);
        self.keep_writing(cx);
        cx.notify();
    }
    /// A press on the card gave the keyboard to the canvas: a comment being
    /// written takes it back, so its next letters are no shortcuts.
    fn keep_writing(&mut self, cx: &mut Context<Self>) {
        if self.film.is_none()
            && let Some((target, field, _)) = &self.field
        {
            let writing = *target == Target::New || !field.read(cx).editing_text().trim().is_empty();
            if writing {
                pm_shell::typing::expect();
                let field = field.clone();
                cx.defer(move |cx| field.update(cx, |f, cx| f.begin_editing(cx)));
            }
        }
    }
    /// A press outside the card: it goes, unless something would be lost. On
    /// the picture it may be the start of a line: `release` decides.
    fn dismiss(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let typed = self.typed(cx);
        let writing = self.draft.as_ref().is_some_and(|d| d.worked() || self.bounds.get().contains(&at));
        if !typed && !writing && !self.has_reply_files() && self.busy.is_none() {
            self.close(cx);
        }
    }

    /// Writes the draft as a new thread, or a reply to the open one.
    pub(crate) fn submit(&mut self, text: &str, cx: &mut Context<Self>) {
        let entered = text.trim();
        let mut text = entered.to_owned();
        if self.film.is_some() || self.busy.is_some() {
            return;
        }
        if text.is_empty() {
            match self.draft.as_ref().and_then(Draft::wordless) {
                Some(words) => text = words.into(),
                None if self.has_reply_files() => text = "See the attached files.".into(),
                None => return,
            }
        }
        self.hold_still(cx);
        if let Some(draft) = self.draft.take() {
            self.field = None;
            self.busy = Some("Sending…");
            let (kept, words, accent) = (draft.clone(), text.clone(), self.tokens.colors.accent);
            self.write(
                move |p| {
                    let (layer, anchor) = if draft.place.is_none() && p.snapshot.open_comp() == draft.comp {
                        pinned_to(p, draft.area, draft.time)
                    } else {
                        (None, None)
                    };
                    // The picture can be looked at again; the window can't.
                    let still =
                        if draft.ink.is_empty() && draft.place.is_none() { None } else { frame_of(&draft, accent) };
                    // Its drawing is kept from the panel's corner, as its place is.
                    let ink = match &draft.place {
                        Some(place) => {
                            let by = [draft.area[0] - place.area[0], draft.area[1] - place.area[1]];
                            draft.ink.iter().map(|s| s.iter().map(|p| [p[0] - by[0], p[1] - by[1]]).collect()).collect()
                        }
                        None => draft.ink,
                    };
                    let mut files = draft.attachments.files;
                    files.extend(draft.take.map(|(file, _)| file));
                    if let Some(still) = still {
                        files.insert(0, CommentFile {
                            name: FRAME.into(),
                            mime: "image/png".into(),
                            path: still.to_string_lossy().into_owned(),
                            note: None,
                        });
                    }
                    let folder = if files.is_empty() { None } else { draft.attachments.folder };
                    let command = CommentCommand::Add(Box::new(NewComment {
                        id: draft.attachments.id,
                        message_id: pm_kernel::new_id("message"),
                        comp: draft.comp,
                        time: draft.time,
                        area: draft.area,
                        layer,
                        anchor,
                        place: draft.place,
                        text,
                        author: CommentAuthor::person(),
                        at: millis(),
                        ink,
                        files,
                    }));
                    (command, folder)
                },
                move |s, ok, cx| {
                    s.busy = None;
                    if ok {
                        s.host.comment_posted(cx);
                    } else {
                        s.field = None;
                        (s.draft, s.words) = (Some(kept), words);
                    }
                    cx.notify();
                },
                cx,
            );
        } else if let (Some(id), Some(reply)) = (self.open.clone(), self.reply.clone()) {
            // Keep the field and copies intact until the write succeeds.
            self.busy = Some("Sending…");
            let sent = entered.to_owned();
            self.write(
                move |_| {
                    let Attachments { id: message_id, files, folder } = reply;
                    let folder = folder.filter(|_| !files.is_empty());
                    let (author, at) = (CommentAuthor::person(), millis());
                    (CommentCommand::Reply { id, message_id, text, files, author, at }, folder)
                },
                move |s, ok, cx| {
                    s.busy = None;
                    if ok && s.reply.is_some() {
                        s.reply = Some(Attachments::reply());
                        if let Some((_, field, _)) = &s.field {
                            field.update(cx, |f, cx| {
                                if f.editing_text().trim() == sent {
                                    f.replace_text("", cx);
                                }
                            });
                            s.bind_paste(field, cx);
                        }
                    }
                    cx.notify();
                },
                cx,
            );
        }
        cx.notify();
    }
    fn ask_agent(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.threads.iter().find(|t| self.open.as_ref() == Some(&t.id) && !t.resolved) else {
            return;
        };
        if self.writing(cx) {
            self.host.report("Send or clear your reply before asking the Agent.".into(), cx);
            return;
        }
        // Pin numbers can change. The id keeps the request tied to this thread
        // even when the Agent has to leave it in the composer until sign-in.
        let prompt = format!(
            "Work on comment #{} only. Read pm.comments.get({}) and its attachments. \
             If it is still open, address the request, check the result and reply in that thread. \
             Resolve it only if complete. Otherwise leave it open and ask what you need.",
            thread.number, serde_json::json!(thread.id),
        );
        self.close(cx);
        self.host.ask_agent(prompt, cx);
    }
    pub fn resolve(&mut self, id: String, resolved: bool, cx: &mut Context<Self>) {
        if resolved && self.open.as_ref() == Some(&id) {
            if self.writing(cx) {
                self.unfinished(cx);
                return;
            }
            self.close(cx);
        }
        let author = CommentAuthor::person();
        self.write(
            move |_| (CommentCommand::SetResolved { id, resolved, author, at: millis() }, None),
            |_, _, _| {},
            cx,
        );
    }
    pub fn delete(&mut self, id: String, cx: &mut Context<Self>) {
        if self.open.as_ref() == Some(&id) {
            if self.writing(cx) {
                self.unfinished(cx);
                return;
            }
            self.close(cx);
        }
        self.write(move |_| (CommentCommand::Remove { id }, None), |_, _, _| {}, cx);
    }
    /// Keep attachment files only after the project accepts the comment.
    /// Restore the draft and its words on failure.
    fn write(
        &mut self,
        plan: impl FnOnce(&Published) -> (CommentCommand, Option<Arc<Folder>>) + Send + 'static,
        finish: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let (kernel, project) = (self.kernel.clone(), self.project.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let published = kernel.published(&project).ok_or("No open project")?;
                    let (command, folder) = plan(&published);
                    if let CommentCommand::Add(new) = &command
                        && !new.files.is_empty()
                    {
                        let links = new.files.iter().map(|file| PathBuf::from(&file.path)).collect();
                        kernel.brought(&project, &Sources { links, ..Sources::default() });
                    }
                    let call = Call::Transact {
                        label: Some(command.label()),
                        body: WriteBody::Commands(vec![command.into()]),
                        expected_revision: None,
                    };
                    let ack = kernel
                        .call(&project, Request::new(Caller::native(), call))
                        .await
                        .ok_or("Kernel closed")?
                        .map_err(|e| e.to_string())?;
                    match ack.reply {
                        Reply::Throw(error) => Err(error.to_string()),
                        _ => {
                            if let Some(folder) = folder {
                                folder.keep();
                            }
                            Ok::<(), String>(())
                        }
                    }
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                finish(s, result.is_ok(), cx);
                if let Err(error) = result {
                    s.host.report(error, cx);
                }
                s.refresh(cx);
            });
        })
        .detach();
    }

    /// The threads on screen now.
    fn visible(&self, cx: &App) -> Vec<Thread> {
        let (tool, time) = (self.host.tool(cx), self.host.time(cx));
        if self.scope == Scope::Interface {
            return self
                .threads
                .iter()
                .filter(|t| {
                    self.open.as_ref() == Some(&t.id) || self.shown && !t.resolved && tool == Tool::Comment
                })
                .filter_map(|t| {
                    let area = self.host.placed(t.place.as_ref()?, cx)?;
                    Some(t.clone().at(area))
                })
                .collect();
        }
        self.threads
            .iter()
            .filter(|t| {
                self.open.as_ref() == Some(&t.id)
                    || self.shown
                        && !t.resolved
                        && (tool == Tool::Comment || (t.time - time).abs() <= NEAR)
            })
            .cloned()
            .collect()
    }
    fn bind_paste(&self, field: &Entity<TextField>, cx: &mut Context<Self>) {
        if let Some(tx) = self.paste_queue(cx) {
            field.update(cx, |f, _| {
                f.set_paste_handler(Rc::new(move || {
                    crate::platform::comment_pasteboard().is_some_and(|media| tx.try_send(media).is_ok())
                }));
            });
        }
    }

    /// The card's field, made anew when what it writes changes.
    fn field(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TextField>> {
        if let Some((held, field, _)) = &self.field
            && *held == target
        {
            return Some(field.clone());
        }
        if !pm_shell::text::available(window) {
            return None;
        }
        let new = target == Target::New;
        let (label, hint) = if new {
            ("Comment", "Comment, or drag to draw")
        } else {
            ("Reply", "Reply…")
        };
        let tokens = self.tokens.clone();
        let words = std::mem::take(&mut self.words);
        let field = cx.new(|cx| {
            let mut field = TextField::new(TextKind::Composer, label, &words, tokens, window, cx);
            field.set_bare(true);
            field.set_placeholder(hint);
            field
        });
        self.bind_paste(&field, cx);
        let events = cx.subscribe(&field, |s: &mut Self, _, event: &TextEvent, cx| match event {
            TextEvent::Submitted(text) => s.submit(text, cx),
            TextEvent::Key("escape") | TextEvent::Cancelled => {
                s.close(cx);
            }
            TextEvent::Changed(_) => cx.notify(),
            _ => {}
        });
        // A new comment is written at once; a thread is read first.
        if new {
            let focus = field.clone();
            window.defer(cx, move |_, cx| focus.update(cx, |f, cx| f.begin_editing(cx)));
        }
        self.field = Some((target, field.clone(), events));
        Some(field)
    }

    /// The box around what a comment is about, in the opposite of the app's
    /// ground (white on dark, black on light), with a hairline of that ground
    /// around it so it reads on any picture.
    fn outline(&self, area: [f32; 4], strong: bool) -> AnyElement {
        let t = &self.tokens;
        let [x, y, w, h] = area;
        let line = if strong { 2. } else { 1. };
        div()
            .absolute()
            .left(px(x - 1.))
            .top(px(y - 1.))
            .w(px(w + 2.))
            .h(px(h + 2.))
            .rounded(px(t.radius.xs + 1.))
            .border(px(1.))
            .border_color(ink(t.colors.floating, 0.7))
            .child(
                div()
                    .debug_selector(|| "comment.area".into())
                    .size_full()
                    .rounded(px(t.radius.xs))
                    .border(px(line))
                    .border_color(ink(t.colors.text, if strong { 1. } else { 0.7 })),
            )
            .into_any_element()
    }
    /// The marked area, with the rest of the viewer dimmed around it.
    fn spotlight(&self, area: [f32; 4], view: [f32; 2]) -> Vec<AnyElement> {
        let [x, y, w, h] = area;
        let (left, top) = (x.clamp(0., view[0]), y.clamp(0., view[1]));
        let (right, bottom) = ((x + w).clamp(left, view[0]), (y + h).clamp(top, view[1]));
        [
            [0., 0., view[0], top],
            [0., bottom, view[0], view[1] - bottom],
            [0., top, left, bottom - top],
            [right, top, view[0] - right, bottom - top],
        ]
        .into_iter()
        .map(|[x, y, w, h]| {
            div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h)).bg(rgba(DIM)).into_any_element()
        })
        .chain([self.outline(area, true)])
        .collect()
    }
    fn pin(&self, thread: &Thread, at: [f32; 2], away: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.tokens;
        let open = self.open.as_ref() == Some(&thread.id);
        let id = thread.id.clone();
        let r = px(PIN / 2.);
        let fill = if thread.resolved { t.colors.success } else { t.colors.accent };
        let label = if thread.resolved { "✓".to_owned() } else { thread.number.to_string() };
        div()
            .id(("comment-pin", thread.number))
            .debug_selector(|| format!("comment.pin.{}", thread.id))
            .absolute()
            // The square corner points at the marked place.
            .left(px(at[0]))
            .top(px(pin_top(f64::from(at[1])) as f32))
            .size(px(PIN))
            .occlude()
            .rounded_tl(r)
            .rounded_tr(r)
            .rounded_br(r)
            .rounded_bl(px(t.radius.xs / 2.))
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(fill))
            .border(px(if open { 2. } else { 1.5 }))
            .border_color(rgb(0xffffff))
            .shadow(pm_shell::kit::shadows(t, Elevation::Raised))
            .when(away && !open, |d| d.opacity(0.55))
            .text_role(t, Text::Caption)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(t.colors.selected_text))
            .role(Role::Button)
            .aria_label(format!("Comment {}", thread.number))
            .child(label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |s, _, _, cx| {
                if s.open.as_ref() == Some(&id) {
                    s.close(cx);
                } else {
                    s.show(id.clone(), cx);
                }
            }))
            .into_any_element()
    }
    /// The card's field in its well, with the button that sends it.
    fn composer(
        &mut self,
        target: Target,
        kit: &Kit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.tokens.clone();
        let new = target == Target::New;
        let send = if new { "Comment" } else { "Reply" };
        let field = self.field(target, window, cx);
        let typed = field.as_ref().is_some_and(|f| !f.read(cx).value().trim().is_empty());
        let ready = self.busy.is_none()
            && (typed || self.has_reply_files() || new && self.draft.as_ref().is_some_and(|d| d.wordless().is_some()));
        let height = field.as_ref().map_or(t.metrics.hit, |f| {
            f.read(cx).composer_height_capped(window, LINES)
        });
        let button = if new { t.metrics.control } else { t.metrics.hit };
        let reply_radius = t.radius.nested(CARD_RADIUS, CARD_PADDING);
        let send_radius = if new { button / 2. } else { t.radius.nested(reply_radius, t.space.xs) };
        let (fill, glyph) = match (ready, new) {
            (false, _) => (t.colors.composer_send_idle, t.colors.muted),
            (true, true) => (t.colors.text, t.colors.floating),
            (true, false) => (t.colors.accent, t.colors.selected_text),
        };
        let send = kit.wash(
            div()
                .id("comment-send")
                .debug_selector(|| "comment.send".into())
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(button))
                .rounded(px(send_radius))
                .bg(rgb(fill))
                .role(Role::Button)
                .aria_label(send)
                .tooltip(kit.tooltip(send))
                .child(kit.symbol(
                    "composer.send",
                    t.metrics.symbol_panel,
                    Weight::Medium,
                    glyph,
                ))
                .on_click(cx.listener(|s, _, _, cx| {
                    let text = s.field.as_ref().and_then(|(_, field, _)| {
                        field.clone().update(cx, |f, _| f.composer_submission())
                    });
                    if let Some(text) = text {
                        s.submit(&text, cx);
                    }
                })),
            pm_shell::kit::key("comment-send"),
            send_radius,
        );
        let words = div().h(px(height)).children(field);
        let chips = self.draft_chips(kit, cx);
        let [attach, clear, record] = self.draft_tools(kit, cx);
        if !new {
            // The native composer pads its own text. Inset just the buttons
            // so they stay centered on the last line as the reply grows.
            let row = div()
                .debug_selector(|| "comment.reply".into())
                .flex()
                .items_end()
                .px(px(t.space.xs))
                .rounded(px(reply_radius))
                .bg(ink(t.colors.text, 0.065))
                .child(div().py(px(t.space.xs)).children(attach))
                .child(words.flex_1().min_w_0())
                .child(div().py(px(t.space.xs)).child(send));
            return div()
                .flex()
                .flex_col()
                .gap(px(t.space.sm))
                .children(chips)
                .children(self.busy.map(|status| {
                    div().text_role(&t, Text::Caption).text_color(rgb(t.colors.muted)).child(status)
                }))
                .child(row);
        }
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.sm))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(t.space.xs))
                    .child(words.flex_1().min_w_0())
                    .child(kit.icon_button("comment-close", "xmark", "Close", false).on_click(
                        cx.listener(|s, _, _, cx| {
                            s.close(cx);
                        }),
                    )),
            )
            .children(chips)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.sm))
                    .children(attach)
                    .children(clear)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_role(&t, Text::Caption)
                            .text_color(rgb(t.colors.muted))
                            .children(self.busy),
                    )
                    .children(record)
                    .child(send),
            )
    }
    /// Attach, Clear Drawing once something is drawn, and Record.
    fn draft_tools(&self, kit: &Kit, cx: &mut Context<Self>) -> [Option<AnyElement>; 3] {
        let t = &self.tokens;
        let idle = self.busy.is_none();
        let full = self.slots_left() == 0;
        let clip = kit
            .icon_button("comment-attach", "paperclip", "Attach Files", false)
            .debug_selector(|| "comment.attach".into())
            .when(self.draft.is_none(), |d| d.size(px(t.metrics.hit)))
            .when(full || !idle, |d| d.opacity(0.4))
            .when(!full && idle, |d| d.on_click(cx.listener(|s, _, _, cx| s.choose(cx))))
            .into_any_element();
        let Some(draft) = &self.draft else { return [Some(clip), None, None] };
        let taken = draft.take.is_some();
        // Powermove mobile's record button: an accent waveform on a raised
        // disc.
        let record = kit.wash(
            div()
                .id("comment-record")
                .debug_selector(|| "comment.record".into())
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(t.metrics.control))
                .rounded_full()
                .bg(rgb(t.colors.raised))
                .elevated(t, Elevation::Raised)
                .role(Role::Button)
                .aria_label("Record")
                .tooltip(kit.tooltip("Record the viewer and your voice"))
                .child(kit.symbol("waveform", t.metrics.symbol_panel, Weight::Medium, t.colors.accent_text))
                .when(taken || full || !idle, |d| d.opacity(0.4))
                .when(!taken && !full && idle, |d| {
                    d.on_click(cx.listener(|s, _, window, cx| s.record(window, cx)))
                }),
            pm_shell::kit::key("comment-record"),
            t.metrics.control / 2.,
        );
        let clear = (!draft.ink.is_empty()).then(|| {
            kit.icon_button("comment-clear", "eraser", "Clear Drawing", false)
                .on_click(cx.listener(|s, _, _, cx| s.clear_ink(cx)))
                .into_any_element()
        });
        [Some(clip), clear, Some(record.into_any_element())]
    }
    /// What goes with the comment being written, each with its remove.
    fn draft_chips(&self, kit: &Kit, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(attachments) = self.attachments() else { return vec![] };
        let mut chips = vec![];
        if let Some((file, seconds)) = self.draft.as_ref().and_then(|d| d.take.as_ref()) {
            let label = format!("Recording · {}", crate::comment_controls::clock(*seconds));
            let remove = kit.icon_button("comment-take-remove", "xmark", "Remove Recording", false).on_click(
                cx.listener(|s, _, _, cx| {
                    s.ask("Discard this recording?", "Discard", |s, cx| {
                        if let Some((file, _)) = s.draft.as_mut().and_then(|d| d.take.take()) {
                            let _ = std::fs::remove_file(file.path);
                        }
                        cx.notify();
                    }, cx);
                }),
            );
            chips.push(self.chip("comment-take".into(), "waveform", label, file, Some(remove.into_any_element()), kit));
        }
        for (i, file) in attachments.files.iter().enumerate() {
            let path = file.path.clone();
            let remove = kit
                .icon_button(format!("comment-file-remove-{i}"), "xmark", format!("Remove {}", file.name), false)
                .debug_selector(move || format!("comment.remove.{i}").into())
                .on_click(cx.listener(move |s, _, _, cx| {
                    if s.busy.is_none()
                        && let Some(a) = s.attachments_mut()
                        && let Some(index) = a.files.iter().position(|f| f.path == path)
                    {
                        a.files.remove(index);
                        // The copy, never the file it was made of.
                        let _ = std::fs::remove_file(&path);
                    }
                    cx.notify();
                }));
            let (id, symbol) = (format!("comment-file-{i}"), file_symbol(file));
            chips.push(self.chip(id, symbol, file.name.clone(), file, Some(remove.into_any_element()), kit));
        }
        chips
    }
    /// A file's row; a click shows it in Quick Look, once it is here.
    fn chip(
        &self,
        id: String,
        symbol: &'static str,
        label: String,
        file: &CommentFile,
        remove: Option<AnyElement>,
        kit: &Kit,
    ) -> AnyElement {
        let t = &self.tokens;
        let (path, name) = (PathBuf::from(&file.path), file.name.clone());
        let here = path.is_file();
        let says = match here {
            true => format!("Preview {label}"),
            false => format!("{label}, not here yet"),
        };
        div()
            .flex()
            .items_center()
            .h(px(t.metrics.control))
            .well(t, t.radius.nested(t.metrics.popover_radius, CARD_PADDING))
            .child(
                div()
                    .id(SharedString::from(id))
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .gap(px(t.space.sm))
                    .px(px(t.space.sm))
                    .aria_label(says)
                    .child(kit.symbol(symbol, t.metrics.symbol_inline, Weight::Regular, t.colors.secondary))
                    .child(crate::timeline_surface::faded_on(t.colors.field, label).flex_1().min_w_0().text_role(t, Text::Caption))
                    .when(!here, |d| {
                        let coming = div().flex_none().text_role(t, Text::Caption);
                        d.child(coming.text_color(rgb(t.colors.muted)).child("Not here yet"))
                    })
                    .when(here, |d| {
                        d.role(Role::Button).on_click(move |_, _, _| {
                            crate::quick_look::show_at(vec![(path.clone(), name.clone())], 0)
                        })
                    }),
            )
            .children(remove)
            .into_any_element()
    }
    fn author(&self, m: &Message, me: Option<&str>, now: f64) -> Div {
        let t = &self.tokens;
        let who = match (m.agent, m.name.as_str()) {
            (true, "") => "Agent",
            (_, "") => "You",
            (false, name) if Some(name) == me => "You",
            (_, name) => name,
        };
        div()
            .flex()
            .min_w_0()
            .items_baseline()
            .gap(px(t.space.sm))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_role(t, Text::Title)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(who.to_owned()),
            )
            .child(
                div()
                    .flex_none()
                    .text_role(t, Text::Body)
                    .text_color(rgb(t.colors.muted))
                    .child(ago(m.at, now)),
            )
    }

    fn more(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.open.clone() else { return };
        let this = cx.entity().downgrade();
        let options = [serde_json::json!({"label": "Delete Comment"})];
        crate::v4_native::menu(window, &options, cx, move |choice, cx| {
            if choice == Some(0) {
                let _ = this.update(cx, |s, cx| s.delete(id, cx));
            }
        });
    }

    fn thread_action(&self, thread: &Thread, kit: &Kit, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = &self.tokens;
        let (id, label, symbol, color) = if thread.resolved {
            ("comment-reopen", "Resolved", "checkmark.circle", t.colors.success)
        } else {
            ("comment-agent", "Ask Agent", "sparkles", t.colors.accent_text)
        };
        let action = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.xs))
            .px(px(t.space.md))
            .h(px(t.metrics.control))
            .rounded(px(t.radius.md))
            .text_role(t, Text::Label)
            .text_color(rgb(color))
            .role(Role::Button)
            .child(kit.symbol(symbol, t.metrics.symbol_panel, Weight::Medium, color))
            .child(label);
        let action = if thread.resolved {
            let reopen = thread.id.clone();
            action
                .debug_selector(|| "comment.reopen".into())
                .aria_label("Reopen comment")
                .tooltip(kit.tooltip("Reopen"))
                .on_click(cx.listener(move |s, _, _, cx| s.resolve(reopen.clone(), false, cx)))
        } else {
            action
                .debug_selector(|| "comment.agent".into())
                .aria_label(label)
                .bg(ink(t.colors.accent, 0.12))
                .tooltip(kit.tooltip("Ask the Agent to work on this comment"))
                .on_click(cx.listener(|s, _, _, cx| s.ask_agent(cx)))
        };
        kit.wash(action, pm_shell::kit::key(id), t.radius.md)
    }

    fn card(
        &mut self,
        view: [f32; 2],
        frame: impl Fn([f64; 4]) -> [f32; 4],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = self.tokens.clone();
        let kit = Kit::new(&t, &self.motion, Self::motion, window, cx);
        let thread = self.open.as_ref().and_then(|id| self.threads.iter().find(|t| &t.id == id)).cloned();
        // Its panel may be closed: then the card stands in the middle.
        let thread = thread.map(|thread| match &thread.place {
            Some(place) => {
                let middle = [f64::from(view[0] - CARD) / 2., f64::from(view[1]) / 3., 0., 0.];
                let area = self.host.placed(place, cx).unwrap_or(middle);
                thread.at(area)
            }
            None => thread,
        });
        let area = self.draft.as_ref().map(|d| d.area).or(thread.as_ref().map(|t| t.area))?;
        let gap = t.space.md;
        let mut anchor = frame(area);
        if thread.is_some() {
            // The pin extends right of the marked point and usually above it.
            // Clear it horizontally and line a point pin up with the header.
            anchor[2] = anchor[2].max(PIN);
            if anchor[3] == 0. {
                anchor[1] = pin_top(f64::from(anchor[1])) as f32 - CARD_PADDING;
                anchor[3] = PIN + 2. * CARD_PADDING;
            }
        }
        let (left, top, bottom) = beside(anchor, view, gap);
        // From its edge to the far side of the viewer, less the gap.
        let room = view[1] - top.or(bottom).unwrap_or(0.) - gap;
        let body = match (&self.draft, thread) {
            (Some(_), _) => self.composer(Target::New, &kit, window, cx).into_any_element(),
            (None, Some(thread)) => {
                let place = match (&thread.place, &thread.layer_name) {
                    (Some(place), _) => place_name(place),
                    (None, Some(name)) => format!("{} · {name}", moment(thread.time)),
                    (None, None) => moment(thread.time),
                };
                let now = millis();
                let me = crate::cloud::shared_account(cx).map(|me| me.name);
                let mark = thread.id.clone();
                let head = div()
                    .flex()
                    .items_center()
                    .pl(px(t.space.xs))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .children(thread.messages.first().map(|m| self.author(m, me.as_deref(), now))),
                    )
                    .when(!thread.resolved, |head| {
                        head.child(
                            kit.icon_button("comment-resolve", "checkmark.circle", "Resolve", false)
                                .debug_selector(|| "comment.resolve".into())
                                .on_click(cx.listener(move |s, _, _, cx| s.resolve(mark.clone(), true, cx))),
                        )
                    })
                    .child(
                        kit.icon_button("comment-more", "ellipsis", "More options", false)
                            .debug_selector(|| "comment.more".into())
                            .on_click(cx.listener(|s, _, window, cx| s.more(window, cx))),
                    )
                    .child(
                        kit.icon_button("comment-close", "xmark", "Close", false)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.close(cx);
                            })),
                    );
                let rows = self.reply.as_ref().map_or(0, |a| a.files.len());
                let height = rows as f32 * (t.metrics.control + t.space.sm);
                let reading = t.typography.reading + 1.;
                let messages = div()
                    .id("comment-messages")
                    .flex()
                    .flex_col()
                    .gap(px(t.space.md))
                    .px(px(t.space.xs))
                    .max_h(px((room - 140. - height).clamp(48., 280.)))
                    .overflow_y_scroll()
                    .children(thread.messages.iter().enumerate().map(|(i, m)| {
                        div()
                            .flex()
                            .flex_none()
                            .flex_col()
                            .gap(px(t.space.xs))
                            .when(i > 0, |row| {
                                row.border_t_1()
                                    .border_color(ink(t.colors.text, 0.08))
                                    .pt(px(t.space.md))
                                    .child(self.author(m, me.as_deref(), now))
                            })
                            .child(
                                div()
                                    .text_size(px(reading))
                                    .line_height(px((reading * t.typography.reading_leading).round()))
                                    .child(m.text.clone()),
                            )
                            .children(m.files.iter().enumerate().map(|(j, f)| {
                                let id = format!("comment-kept-{i}-{j}");
                                self.chip(id, file_symbol(f), f.name.clone(), f, None, &kit)
                            }))
                    }));
                let context = div()
                    .flex()
                    .items_center()
                    .pl(px(t.space.xs))
                    .gap(px(t.space.sm))
                    .child(kit.symbol(
                        if thread.place.is_some() { "cursorarrow" } else { "clock.fill" },
                        t.metrics.symbol_inline,
                        Weight::Regular,
                        t.colors.muted,
                    ))
                    .child(
                        div()
                            .id("comment-place")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_role(&t, Text::Body)
                            .text_color(rgb(t.colors.muted))
                            .tooltip(kit.tooltip(format!("#{} · {place}", thread.number)))
                            .child(place),
                    )
                    .child(self.thread_action(&thread, &kit, cx));
                div()
                    .flex()
                    .flex_col()
                    .gap(px(CARD_PADDING))
                    .child(div().flex().flex_col().gap(px(t.space.xs)).child(head).child(messages))
                    .child(context)
                    // Preserve a reply in progress if someone else resolved the thread.
                    .map(|body| {
                        if thread.resolved && !self.writing(cx) {
                            self.field = None;
                            body
                        } else {
                            body.child(self.composer(Target::Reply(thread.id), &kit, window, cx))
                        }
                    })
                    .into_any_element()
            }
            _ => return None,
        };
        Some(
            div()
                .id("comment-card")
                .debug_selector(|| "comment.card".into())
                .role(Role::Dialog)
                .aria_label("Comment")
                .absolute()
                .left(px(left))
                .map(|d| match (top, bottom) {
                    (Some(top), _) => d.top(px(top)),
                    (_, bottom) => d.bottom(px(bottom.unwrap_or(0.))),
                })
                .w(px(card_width(view, gap)))
                .max_h(px(room.max(0.)))
                .overflow_y_scroll()
                .p(px(CARD_PADDING))
                .occlude()
                .cursor(CursorStyle::Arrow)
                .bg(rgb(t.colors.floating))
                .text_color(rgb(t.colors.text))
                .corner(&t, CARD_RADIUS)
                .elevated(&t, Elevation::Menu)
                .on_mouse_down(MouseButton::Left, cx.listener(|s, _, _, cx| {
                    cx.stop_propagation();
                    s.keep_writing(cx);
                }))
                .on_mouse_down_out(cx.listener(|s, e: &MouseDownEvent, _, cx| s.dismiss(e.position, cx)))
                .on_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| {
                    if e.keystroke.key == "escape" && s.close(cx) {
                        cx.stop_propagation();
                    }
                }))
                .child(body)
                .into_any_element(),
        )
    }
}

/// Where a pin whose corner points at `y` starts: at the top of the window it
/// hangs below its place rather than out of sight.
fn pin_top(y: f64) -> f64 {
    if y < f64::from(PIN) { y } else { y - f64::from(PIN) }
}
/// The annotated frame's name among a comment's files.
const FRAME: &str = "Annotated frame.png";
/// And the recording's.
const RECORDING: &str = "Recording.mp4";
/// Writes the frame `draft` is about, marked up; `None` when the viewer
/// never settled on it. Blocking.
fn frame_of(draft: &Draft, accent: u32) -> Option<PathBuf> {
    let folder = &draft.attachments.folder.as_ref()?.path;
    let mut picture = draft.still.as_ref()?()?;
    comment_attach::mark_up(&mut picture, draft.size, draft.area, &draft.ink, accent);
    let png = comment_attach::encode_png(picture.width(), picture.height(), picture.as_raw()).ok()?;
    std::fs::create_dir_all(folder).ok()?;
    let to = folder.join(FRAME);
    std::fs::write(&to, png).ok()?;
    Some(to)
}
/// Over what a marked area leaves out.
const DIM: u32 = 0x00000066;
/// Lines on the picture, in the surface's points.
fn paint(strokes: Vec<Vec<Point<Pixels>>>) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for stroke in &strokes {
                let mut path = PathBuilder::stroke(px(PEN_WIDTH as f32));
                for (i, p) in stroke.iter().enumerate() {
                    let p = bounds.origin + *p;
                    if i == 0 { path.move_to(p) } else { path.line_to(p) }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(PEN));
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

impl Render for CommentsSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.frame(window);
        self.carded = false;
        let (cell, this) = (self.bounds.clone(), cx.entity().downgrade());
        // Laid out somewhere new: what is drawn from the old place follows.
        let place = canvas(
            move |bounds, _, cx| {
                if cell.replace(bounds) != bounds {
                    cx.defer(move |cx| {
                        let _ = this.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let root = div()
            .id(if self.scope == Scope::Picture { "viewer-comments" } else { "interface-comments" })
            .size_full()
            .relative()
            .overflow_hidden()
            .font_family(pm_design::TEXT_FONT)
            .child(place);
        let bounds = self.bounds.get();
        let interface = self.scope == Scope::Interface;
        let frame = self.frame(cx).filter(|_| {
            (interface
                || (self.film.is_some() || !self.host.playing(cx)) && !self.host.free_view(cx))
                && bounds.size.width > px(0.)
        });
        let Some(ViewFrame { origin, scale, .. }) = frame else {
            return root;
        };
        let to = move |[x, y, w, h]: [f64; 4]| {
            [
                f32::from(origin.x - bounds.origin.x) + (x * scale) as f32,
                f32::from(origin.y - bounds.origin.y) + (y * scale) as f32,
                (w * scale) as f32,
                (h * scale) as f32,
            ]
        };
        let view = [f32::from(bounds.size.width), f32::from(bounds.size.height)];
        let (time, commenting) = (self.host.time(cx), self.host.tool(cx) == Tool::Comment);
        let filming = self.film.is_some();
        let mut threads: Vec<Thread> =
            if filming { vec![] } else { self.visible(cx) };
        if interface {
            self.host.comment_pins(threads.iter().map(Thread::pin_rect).collect(), cx);
        }
        // The open one over the others.
        threads.sort_by_key(|t| self.open.as_ref() == Some(&t.id));
        let mut layers = vec![];
        for t in &threads {
            let (area, open) = (to(t.area), self.open.as_ref() == Some(&t.id));
            let now = !interface && commenting && (t.time - time).abs() <= NEAR;
            if t.area[2] > 0. && t.area[3] > 0. && (open || now) {
                layers.push(self.outline(area, open));
            }
        }
        for t in &threads {
            let [x, y, ..] = to(t.area);
            layers.push(self.pin(t, [x, y], !interface && (t.time - time).abs() > NEAR, cx));
        }
        // The picture is the paper while a comment is written: over the other
        // pins, under the card.
        let here = self.draft_here();
        if here && !(interface && filming) {
            layers.push(
                div()
                    .id("comment-paper")
                    .absolute()
                    .inset_0()
                    .block_mouse_except_scroll()
                    .cursor(CursorStyle::Crosshair)
                    .on_mouse_down(MouseButton::Left, cx.listener(|s, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        s.press(e.position, cx);
                    }))
                    .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                        if e.pressed_button == Some(MouseButton::Left) {
                            s.draw_to(e.position, cx);
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|s, _, _, cx| s.release(cx)))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|s, _, _, cx| s.release(cx)))
                    .into_any_element(),
            );
        }
        let near = |at: f64| interface || (at - time).abs() < 0.02;
        let mut ink: Vec<&Stroke> = match (&self.film, &self.draft) {
            (Some(film), _) => film.ink.iter().collect(),
            (None, Some(draft)) if here && near(draft.time) => draft.ink.iter().collect(),
            (None, Some(_)) => vec![],
            (None, None) => threads
                .iter()
                .filter(|t| self.open.as_ref() == Some(&t.id) && (interface || (t.time - time).abs() <= NEAR))
                .flat_map(|t| &t.ink)
                .collect(),
        };
        ink.extend(self.pressed.iter().filter(|p| p.drawing).map(|p| &p.stroke));
        if !ink.is_empty() {
            let strokes = ink.into_iter().map(|s| {
                s.iter()
                    .map(|[x, y]| {
                        let [x, y, ..] = to([*x, *y, 0., 0.]);
                        point(px(x), px(y))
                    })
                    .collect()
            });
            layers.push(paint(strokes.collect()));
        }
        if filming {
            // In the recording: which moment each of its frames shows.
            let t = &self.tokens;
            layers.push(
                div()
                    .absolute()
                    .left(px(t.space.sm))
                    .bottom(px(t.space.sm))
                    .px(px(t.space.sm))
                    .py(px(t.space.xs))
                    .rounded(px(t.radius.xs))
                    .bg(rgba(0x000000b0))
                    .text_color(rgb(0xffffff))
                    .font_family(pm_design::MONO_FONT)
                    .text_size(px(12.))
                    .child(timecode(time))
                    .into_any_element(),
            );
            return root.children(layers);
        }
        if let Some(draft) = self.draft.as_ref().filter(|_| here) {
            let area = to(draft.area);
            if area[2] > 0. && area[3] > 0. {
                // Under the pins and the lines drawn.
                layers.splice(0..0, self.spotlight(area, view));
            } else {
                // The point clicked, until it has a pin.
                let t = &self.tokens;
                layers.push(
                    div()
                    .absolute()
                    .left(px(area[0] - 5.))
                    .top(px(area[1] - 5.))
                    .size(px(10.))
                    .rounded_full()
                    .bg(rgb(t.colors.accent))
                    .border(px(1.5))
                    .border_color(rgb(0xffffff))
                    .into_any_element(),
                );
            }
        } else if let Some(area) = self.marking {
            layers.extend(self.spotlight(to(area), view));
        }
        // A comment begun in another composition waits there with its words.
        let card = if self.draft.is_none() || here { self.card(view, to, window, cx) } else { None };
        self.carded = card.is_some();
        root.children(layers).children(card)
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's own `test` would come with it.
    use super::{PastedMedia, ago, beside, bring, kept_place, moment, pin_top, timecode};

    #[test]
    fn a_comment_on_the_interface_stays_by_the_edge_it_was_nearer() {
        let place = |x: f64, y: f64| pm_kernel::CommentPlace {
            panel: "timeline".into(),
            panel_name: "Timeline".into(),
            control: None,
            control_name: None,
            area: [x, y, 20., 20.],
            size: [400., 200.],
        };
        // The panel grew by 100 and 50, and moved.
        let now = [10., 30., 500., 250.];
        assert_eq!(kept_place(&place(8., 4.), now), [18., 34., 20., 20.]);
        assert_eq!(kept_place(&place(370., 170.), now), [480., 250., 20., 20.]);
        // Smaller than the place: still in it.
        assert_eq!(kept_place(&place(370., 4.), [0., 0., 10., 10.]), [0., 0., 20., 20.]);
        assert_eq!([4., 100.].map(pin_top), [4., 76.]);
    }

    #[test]
    fn a_card_stays_in_the_viewer_beside_what_it_is_about() {
        let view = [1000., 600.];
        assert_eq!(beside([100., 50., 200., 80.], view, 8.), (308., Some(50.), None));
        // No room on the right: the left. Low in the view: up from its foot.
        assert_eq!(beside([700., 400., 280., 100.], view, 8.), (400., None, Some(100.)));
        // The whole frame: over its right end.
        assert_eq!(beside([0., 0., 1000., 600.], view, 8.), (700., Some(8.), None));
        // A viewer narrower than the card.
        assert_eq!(super::card_width([200., 100.], 8.), 184.);
        assert_eq!(beside([50., 0., 0., 0.], [200., 100.], 8.).0, 8.);
    }
    #[test]
    fn times_are_short() {
        assert_eq!([0., 59., 60., 1441.].map(|m| ago(0., m * 60_000.)), ["Just now", "59m", "1h", "1d"]);
        assert_eq!([0., 2.44, 59.96, 75.].map(moment), ["0:00.0", "0:02.4", "1:00.0", "1:15.0"]);
        assert_eq!([0., 192.45].map(timecode), ["00:00.000", "03:12.450"]);
    }
    #[test]
    fn pasted_pictures_obey_comment_limits() {
        let kept = tempfile::tempdir().unwrap();
        let image = |size| PastedMedia::Image { data: vec![0; size], png: true };
        assert!(bring(image(1), kept.path(), 0).unwrap_err().contains("at most"));
        assert!(bring(image(super::LARGEST as usize + 1), kept.path(), 1).unwrap_err().contains("20 MB"));
        assert_eq!(std::fs::read_dir(kept.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_comments_files_are_copies_with_names_of_their_own() {
        let (from, kept) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = kept.path().join("comment");
        let logo = from.path().join("logo.png");
        std::fs::write(&logo, b"one").unwrap();
        let files = bring(PastedMedia::Files(vec![logo.clone(), logo.clone()]), &folder, 5).unwrap();
        assert_eq!(files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["logo.png", "logo 2.png"]);
        assert!(files.iter().all(|f| f.mime == "image/png" && std::path::Path::new(&f.path).starts_with(&folder)));
        std::fs::remove_file(&logo).unwrap();
        assert_eq!(std::fs::read(&files[0].path).unwrap(), b"one");
        // The names the comment writes itself are never an attachment's.
        for name in ["Annotated frame.png", "recording.mp4"] {
            let file = from.path().join(name);
            std::fs::write(&file, b"mine").unwrap();
            let kept = bring(PastedMedia::Files(vec![file]), &folder, 5).unwrap();
            assert!(!kept[0].name.eq_ignore_ascii_case(name), "{}", kept[0].name);
        }
        assert!(bring(PastedMedia::Files(vec![logo.clone()]), &folder, 5).unwrap_err().contains("logo.png"));
        assert!(bring(PastedMedia::Files(vec![logo.clone(), logo]), &folder, 1).unwrap_err().contains("at most"));
    }
}
