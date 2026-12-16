//! The document model: a storyboard, its elements back to front, its comment
//! threads, and the AI it carries into projects. The JSON shape of every type
//! here is the file format (docs/native/storyboard.md); unknown fields at every
//! level are kept in `extra` and written back after the known ones.
use std::collections::HashMap;

use kurbo::{Point, Rect};
use serde::de::{self, Deserializer};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::Id;
use crate::num::{self, Num};

/// The `format` every storyboard names.
pub const FORMAT: &str = "powermove.storyboard";
/// The format version this crate reads and writes. Files with a higher one
/// are refused, never overwritten.
pub const VERSION: u64 = 1;
/// The file extension, without its dot.
pub const EXTENSION: &str = "pmstoryboard";
/// The file's uniform type identifier. It conforms to `public.json`.
pub const UTI: &str = "com.zellzoi.powermove.storyboard";
/// The kind of file Finder names.
pub const KIND: &str = "Powermove Storyboard";

/// A storyboard: an infinite canvas of elements (back to front) with comment
/// threads, and the AI its projects start with.
///
/// Read freely; change elements and comments only through
/// [`apply`](Document::apply), which validates, keeps arrows attached and
/// returns what undoes the change.
#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    pub id: Id,
    pub name: String,
    /// When the storyboard was created, as an ISO-8601 instant.
    pub created: String,
    /// When it was last saved, as an ISO-8601 instant.
    pub modified: String,
    /// The storyboard's AI: the model a project created from it runs.
    pub model: Option<ModelChoice>,
    /// The viewport when the storyboard was last closed.
    pub view: View,
    pub(crate) elements: Vec<Element>,
    pub(crate) comments: Vec<Comment>,
    /// Fields this version does not know, written back after the known ones.
    pub extra: Map<String, Value>,
    /// Element id → position in `elements`.
    pub(crate) index: HashMap<Id, usize>,
}

impl Document {
    /// An empty storyboard named `name`, created now.
    pub fn new(name: impl Into<String>) -> Document {
        let now = crate::time::now();
        Document {
            id: Id::random(),
            name: name.into(),
            created: now.clone(),
            modified: now,
            model: None,
            view: View::default(),
            elements: Vec::new(),
            comments: Vec::new(),
            extra: Map::new(),
            index: HashMap::new(),
        }
    }

    /// The elements, back to front.
    pub fn elements(&self) -> &[Element] {
        &self.elements
    }

    pub fn element(&self, id: Id) -> Option<&Element> {
        self.index.get(&id).map(|&i| &self.elements[i])
    }

    /// Where an element sits in the stacking order (0 is the back).
    pub fn position(&self, id: Id) -> Option<usize> {
        self.index.get(&id).copied()
    }

    /// A frame's elements, back to front.
    pub fn children(&self, frame: Id) -> impl Iterator<Item = &Element> {
        self.elements.iter().filter(move |e| e.frame == Some(frame))
    }

    /// The comment threads, oldest first.
    pub fn comments(&self) -> &[Comment] {
        &self.comments
    }

    pub fn comment(&self, id: Id) -> Option<&Comment> {
        self.comments.iter().find(|c| c.id == id)
    }

    /// The thread holding message `id`, and the message's position in it.
    pub fn message(&self, id: Id) -> Option<(&Comment, usize)> {
        self.comments
            .iter()
            .find_map(|c| c.messages.iter().position(|m| m.id == id).map(|i| (c, i)))
    }

    /// Whether an element, comment thread or message has this id.
    pub fn uses(&self, id: Id) -> bool {
        self.index.contains_key(&id)
            || self
                .comments
                .iter()
                .any(|c| c.id == id || c.messages.iter().any(|m| m.id == id))
    }

    /// A random id no element, thread or message uses.
    pub fn fresh_id(&self) -> Id {
        loop {
            let id = Id::random();
            if !self.uses(id) {
                return id;
            }
        }
    }

    pub(crate) fn reindex(&mut self) {
        self.index.clear();
        for (i, e) in self.elements.iter().enumerate() {
            self.index.insert(e.id, i);
        }
    }
}

/// One thing on the canvas. `x`, `y`, `w` and `h` are its box in canvas
/// units (points at zoom 1, y down); an arrow's box follows its path.
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub id: Id,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// The frame the element sits in. Frames move their elements with them.
    pub frame: Option<Id>,
    pub name: Option<String>,
    /// Locked elements still hit and select; the canvas does not drag them.
    pub locked: bool,
    pub kind: Kind,
    /// Fields this version does not know, written back after the known ones.
    pub extra: Map<String, Value>,
}

/// The fields every element has, in the order they are written.
pub(crate) const COMMON: [&str; 9] = ["id", "type", "x", "y", "w", "h", "frame", "name", "locked"];

impl Element {
    /// An element of `kind` at `x`, `y`, sized `w` × `h`.
    pub fn new(id: Id, x: f64, y: f64, w: f64, h: f64, kind: Kind) -> Element {
        Element {
            id,
            x,
            y,
            w,
            h,
            frame: None,
            name: None,
            locked: false,
            kind,
            extra: Map::new(),
        }
    }

    /// The element's box.
    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.x + self.w, self.y + self.h)
    }

    pub fn center(&self) -> Point {
        Point::new(self.x + self.w / 2., self.y + self.h / 2.)
    }

    /// The element's type as the file names it (`footage`, `frame` …).
    pub fn type_name(&self) -> &'static str {
        self.kind.name()
    }

    pub fn is_frame(&self) -> bool {
        matches!(self.kind, Kind::Frame(_))
    }

    pub fn is_arrow(&self) -> bool {
        matches!(self.kind, Kind::Arrow(_))
    }

    /// How an element names itself to a person or an agent: its name, else
    /// its title, text or file name.
    pub fn label(&self) -> String {
        if let Some(name) = self.name.as_deref().filter(|n| !n.trim().is_empty()) {
            return name.to_string();
        }
        let file_name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
        match &self.kind {
            Kind::Footage(k) => file_name(&k.media.path),
            Kind::Image(k) => file_name(&k.media.path),
            Kind::Html(k) => file_name(&k.media.path),
            Kind::File(k) => file_name(&k.media.path),
            Kind::Youtube(k) => k.title.clone().unwrap_or_else(|| k.url.clone()),
            Kind::Text(k) => k.text.clone(),
            Kind::Note(k) => k.text.clone(),
            Kind::Shape(k) => k.text.clone().unwrap_or_default(),
            Kind::Frame(k) => k.title.clone(),
            Kind::Arrow(k) => k.label.clone().unwrap_or_default(),
            Kind::Sketch(_) => String::new(),
        }
    }

    /// Decodes an element from its JSON object. Missing `id`s get a random
    /// one and missing sizes the type's default; unknown fields land in
    /// `extra`. The error is a sentence naming the element.
    pub fn from_value(value: Value) -> Result<Element, String> {
        let Value::Object(map) = value else {
            return Err("An element must be a JSON object.".into());
        };
        Element::from_map(map)
    }

    pub(crate) fn from_map(mut map: Map<String, Value>) -> Result<Element, String> {
        let id = match map.shift_remove("id") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(
                Id::parse(&s).ok_or_else(|| format!("Element: {}.", crate::id::not_an_id(&s)))?,
            ),
            Some(_) => return Err("Element: id must be a string.".into()),
        };
        let subject = |kind: Option<&str>| match (id, kind) {
            (Some(id), Some(kind)) => format!("Element {id} ({kind})"),
            (Some(id), None) => format!("Element {id}"),
            (None, Some(kind)) => format!("Element ({kind})"),
            (None, None) => "Element".to_string(),
        };
        let type_name = match map.shift_remove("type") {
            Some(Value::String(s)) => s,
            None | Some(Value::Null) => return Err(format!("{}: type is missing.", subject(None))),
            Some(_) => return Err(format!("{}: type must be a string.", subject(None))),
        };
        let Some(fields) = Kind::fields(&type_name) else {
            return Err(format!(
                "{}: “{type_name}” is not an element type (one of {}).",
                subject(None),
                Kind::TYPES.join(", ")
            ));
        };
        let subject = subject(Some(&type_name));
        let fail = |problem: String| format!("{subject}: {problem}.");
        let arrow = type_name == "arrow";
        let x = number(&mut map, "x", arrow).map_err(fail)?;
        let y = number(&mut map, "y", arrow).map_err(fail)?;
        let w = number(&mut map, "w", true).map_err(fail)?;
        let h = number(&mut map, "h", true).map_err(fail)?;
        let frame = match map.shift_remove("frame") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(
                Id::parse(&s)
                    .ok_or_else(|| fail(format!("frame: {}", crate::id::not_an_id(&s))))?,
            ),
            Some(_) => return Err(fail("frame must be an id or null".into())),
        };
        let name = match map.shift_remove("name") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s),
            Some(_) => return Err(fail("name must be a string".into())),
        };
        let locked = match map.shift_remove("locked") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => b,
            Some(_) => return Err(fail("locked must be true or false".into())),
        };
        let mut own = Map::new();
        for key in fields {
            if let Some(value) = map.shift_remove(*key) {
                own.insert((*key).to_string(), value);
            }
        }
        let kind = Kind::from_map(&type_name, own).map_err(fail)?;
        let (dw, dh) = kind.default_size();
        Ok(Element {
            id: id.unwrap_or_else(Id::random),
            x: x.unwrap_or(0.),
            y: y.unwrap_or(0.),
            w: w.unwrap_or(dw),
            h: h.unwrap_or(dh),
            frame,
            name,
            locked,
            kind,
            extra: map,
        })
    }

    /// The element as its JSON object.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// A number field: absent (`None`) only when `optional`; null is never a number.
fn number(map: &mut Map<String, Value>, key: &str, optional: bool) -> Result<Option<f64>, String> {
    match map.shift_remove(key) {
        Some(Value::Number(n)) => Ok(n.as_f64()),
        None if optional => Ok(None),
        None => Err(format!("{key} is missing")),
        Some(_) => Err(format!("{key} must be a number")),
    }
}

impl Serialize for Element {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("type", self.kind.name())?;
        map.serialize_entry("x", &Num(self.x))?;
        map.serialize_entry("y", &Num(self.y))?;
        map.serialize_entry("w", &Num(self.w))?;
        map.serialize_entry("h", &Num(self.h))?;
        if let Some(frame) = &self.frame {
            map.serialize_entry("frame", frame)?;
        }
        if let Some(name) = &self.name {
            map.serialize_entry("name", name)?;
        }
        if self.locked {
            map.serialize_entry("locked", &true)?;
        }
        let fields = self.kind.fields_map().map_err(serde::ser::Error::custom)?;
        for (key, value) in &fields {
            map.serialize_entry(key, value)?;
        }
        let own = Kind::fields(self.kind.name()).unwrap_or(&[]);
        for (key, value) in &self.extra {
            if !COMMON.contains(&key.as_str()) && !own.contains(&key.as_str()) {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Element {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Element, D::Error> {
        let map = Map::deserialize(deserializer)?;
        Element::from_map(map).map_err(de::Error::custom)
    }
}

/// What an element is, with the fields its type adds.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Footage(Footage),
    Image(Image),
    Youtube(Youtube),
    Html(Html),
    File(File),
    Text(Text),
    Note(Note),
    Shape(Shape),
    Frame(Frame),
    Sketch(Sketch),
    Arrow(Arrow),
}

impl Kind {
    /// Every element type, as the file names it.
    pub const TYPES: [&str; 11] = [
        "footage", "image", "youtube", "html", "file", "text", "note", "shape", "frame", "sketch",
        "arrow",
    ];

    pub fn name(&self) -> &'static str {
        match self {
            Kind::Footage(_) => "footage",
            Kind::Image(_) => "image",
            Kind::Youtube(_) => "youtube",
            Kind::Html(_) => "html",
            Kind::File(_) => "file",
            Kind::Text(_) => "text",
            Kind::Note(_) => "note",
            Kind::Shape(_) => "shape",
            Kind::Frame(_) => "frame",
            Kind::Sketch(_) => "sketch",
            Kind::Arrow(_) => "arrow",
        }
    }

    /// The fields a type adds to the common ones, in the order they are written.
    pub fn fields(type_name: &str) -> Option<&'static [&'static str]> {
        Some(match type_name {
            "footage" => &["media", "in", "out", "poster", "muted"],
            "image" => &["media", "generated"],
            "youtube" => &[
                "url",
                "video",
                "title",
                "channel",
                "duration",
                "thumbnail",
                "media",
                "download",
            ],
            "html" => &["media", "viewport", "snapshot"],
            "file" => &["media"],
            "text" => &["text", "size", "weight", "color", "align", "hug"],
            "note" => &["text", "color"],
            "shape" => &["shape", "fill", "stroke", "strokeWidth", "text"],
            "frame" => &["title", "fill"],
            "sketch" => &["strokes"],
            "arrow" => &["from", "to", "style", "label", "color"],
            _ => return None,
        })
    }

    fn from_map(type_name: &str, map: Map<String, Value>) -> Result<Kind, String> {
        fn decode<T: serde::de::DeserializeOwned>(map: Map<String, Value>) -> Result<T, String> {
            serde_json::from_value(Value::Object(map)).map_err(|e| e.to_string())
        }
        Ok(match type_name {
            "footage" => Kind::Footage(decode(map)?),
            "image" => Kind::Image(decode(map)?),
            "youtube" => {
                let mut youtube: Youtube = decode(map)?;
                if youtube.video.is_empty() {
                    youtube.video = video_id(&youtube.url)
                        .ok_or("video is missing and url is not a YouTube link")?
                        .to_string();
                }
                Kind::Youtube(youtube)
            }
            "html" => Kind::Html(decode(map)?),
            "file" => Kind::File(decode(map)?),
            "text" => Kind::Text(decode(map)?),
            "note" => Kind::Note(decode(map)?),
            "shape" => Kind::Shape(decode(map)?),
            "frame" => Kind::Frame(decode(map)?),
            "sketch" => Kind::Sketch(decode(map)?),
            "arrow" => Kind::Arrow(decode(map)?),
            _ => return Err(format!("“{type_name}” is not an element type")),
        })
    }

    fn fields_map(&self) -> Result<Map<String, Value>, serde_json::Error> {
        let value = match self {
            Kind::Footage(k) => serde_json::to_value(k),
            Kind::Image(k) => serde_json::to_value(k),
            Kind::Youtube(k) => serde_json::to_value(k),
            Kind::Html(k) => serde_json::to_value(k),
            Kind::File(k) => serde_json::to_value(k),
            Kind::Text(k) => serde_json::to_value(k),
            Kind::Note(k) => serde_json::to_value(k),
            Kind::Shape(k) => serde_json::to_value(k),
            Kind::Frame(k) => serde_json::to_value(k),
            Kind::Sketch(k) => serde_json::to_value(k),
            Kind::Arrow(k) => serde_json::to_value(k),
        }?;
        Ok(match value {
            Value::Object(map) => map,
            _ => Map::new(),
        })
    }

    /// The size an element of this kind takes when it is added without one:
    /// 480 wide for pictures (at their aspect when it is known).
    pub fn default_size(&self) -> (f64, f64) {
        let aspect = |media: &Media, fallback: f64| match (media.width, media.height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => {
                (480., (480. * f64::from(h) / f64::from(w)).max(1.))
            }
            _ => (480., fallback),
        };
        match self {
            Kind::Footage(k) => aspect(&k.media, 270.),
            Kind::Image(k) => aspect(&k.media, 480.),
            Kind::Youtube(_) => (480., 270.),
            Kind::Html(k) if k.viewport.w >= 1. && k.viewport.h >= 1. => {
                (480., (480. * k.viewport.h / k.viewport.w).max(1.))
            }
            Kind::Html(_) => (480., 300.),
            Kind::File(_) => (240., 240.),
            Kind::Text(_) => (320., 40.),
            Kind::Note(_) => (240., 240.),
            Kind::Shape(_) => (240., 160.),
            Kind::Frame(_) => (960., 540.),
            Kind::Sketch(k) => {
                let (mut w, mut h) = (1f64, 1f64);
                for stroke in &k.strokes {
                    for p in &stroke.points {
                        w = w.max(p[0] + stroke.width / 2.);
                        h = h.max(p[1] + stroke.width / 2.);
                    }
                }
                (w, h)
            }
            Kind::Arrow(_) => (0., 0.),
        }
    }
}

/// The 11-character video id in a YouTube link (`watch?v=`, `youtu.be/`,
/// `/shorts/`, `/embed/`, `/live/`).
pub fn video_id(url: &str) -> Option<&str> {
    let rest = url
        .trim()
        .split_once("://")
        .map_or(url.trim(), |(_, rest)| rest);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host
        .trim_start_matches("www.")
        .trim_start_matches("m.")
        .trim_start_matches("music.");
    let candidate = match host {
        "youtu.be" => path.split(['?', '#', '/']).next(),
        "youtube.com" | "youtube-nocookie.com" => {
            let (path, query) = path.split_once('?').unwrap_or((path, ""));
            if path == "watch" {
                query
                    .split(['&', '#'])
                    .find_map(|pair| pair.strip_prefix("v="))
            } else {
                ["shorts/", "embed/", "live/", "v/"]
                    .iter()
                    .find_map(|prefix| path.strip_prefix(prefix))
                    .and_then(|id| id.split(['?', '#', '/']).next())
            }
        }
        _ => None,
    }?;
    let valid = candidate.len() == 11
        && candidate
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    valid.then_some(candidate)
}

/// A media file and the facts the app found when it was added.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Media {
    /// The file's absolute path.
    pub path: String,
    /// Seconds.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "num::opt_f64"
    )]
    pub duration: Option<f64>,
    /// Pixels, as displayed (rotation applied).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "num::opt_u32"
    )]
    pub width: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "num::opt_u32"
    )]
    pub height: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "num::opt_f64"
    )]
    pub fps: Option<f64>,
    /// Whether the file has an audio track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<bool>,
    /// The file's kind as Finder names it (`PDF document`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Bytes.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "num::opt_u64"
    )]
    pub size: Option<u64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Media {
    pub fn new(path: impl Into<String>) -> Media {
        Media {
            path: path.into(),
            ..Media::default()
        }
    }

    /// The file name, without its folder.
    pub fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// A clip that plays inline. `in` and `out` trim it, in seconds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Footage {
    pub media: Media,
    #[serde(
        rename = "in",
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "num::opt_f64"
    )]
    pub in_point: Option<f64>,
    #[serde(
        rename = "out",
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "num::opt_f64"
    )]
    pub out_point: Option<f64>,
    /// The time of the frame shown while the clip is not playing.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "num::opt_f64"
    )]
    pub poster: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
}

/// A still image, and how it was made when an AI made it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Image {
    pub media: Media,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated: Option<Generated>,
}

/// How an image was generated.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Generated {
    pub prompt: String,
    /// The image model (`gpt-image-2.6-sunburst`, `nano-banana-pro`, `chatgpt`).
    pub model: String,
    pub provider: Provider,
    /// The frame it redrew.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Id>,
    pub at: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// A YouTube video, with its downloaded file once it is ready.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Youtube {
    pub url: String,
    /// The 11-character video id; taken from `url` when it is missing.
    #[serde(default)]
    pub video: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// Seconds.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "num::opt_f64"
    )]
    pub duration: Option<f64>,
    /// The thumbnail's absolute path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Media>,
    #[serde(default)]
    pub download: Download,
}

/// An HTML file, rendered at `viewport` size; double-click to use it live.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Html {
    pub media: Media,
    #[serde(default)]
    pub viewport: Viewport,
    /// The last rendered snapshot's absolute path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
}

/// The CSS viewport an HTML element renders at.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    #[serde(serialize_with = "num::f64")]
    pub w: f64,
    #[serde(serialize_with = "num::f64")]
    pub h: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Viewport {
    fn default() -> Viewport {
        Viewport {
            w: 1440.,
            h: 900.,
            extra: Map::new(),
        }
    }
}

/// Any other file, attached as inspiration (Quick Look shows it).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub media: Media,
}

/// A line or block of type on the canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Text {
    #[serde(default)]
    pub text: String,
    /// Points at zoom 1.
    #[serde(default = "Text::default_size", serialize_with = "num::f64")]
    pub size: f64,
    #[serde(default)]
    pub weight: Weight,
    #[serde(default = "Text::default_color")]
    pub color: Color,
    #[serde(default)]
    pub align: Align,
    /// The box hugs the words (the text tool's click): no wrapping, and its
    /// width follows them. Otherwise the words wrap at the element's width.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hug: bool,
}

impl Text {
    fn default_size() -> f64 {
        24.
    }

    fn default_color() -> Color {
        Color(0xF2F2F2)
    }
}

impl Default for Text {
    fn default() -> Text {
        Text {
            text: String::new(),
            size: Text::default_size(),
            weight: Weight::default(),
            color: Text::default_color(),
            align: Align::default(),
            hug: false,
        }
    }
}

/// A sticky note.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Note {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub color: NoteColor,
}

/// A rectangle, ellipse or diamond, with optional text inside.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Shape {
    #[serde(default)]
    pub shape: ShapeKind,
    #[serde(default, skip_serializing_if = "Fill::is_default")]
    pub fill: Fill,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Color>,
    #[serde(
        rename = "strokeWidth",
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "num::opt_f64"
    )]
    pub stroke_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// A titled region that holds elements: a scene, a shot, a board.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Fill::is_default")]
    pub fill: Fill,
}

/// Freehand strokes, in element-local canvas units.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sketch {
    #[serde(default)]
    pub strokes: Vec<Stroke>,
}

/// One freehand stroke: its points (`[x, y, pressure]`, element-local), its
/// colour and its base width. [`crate::freehand`] outlines it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    #[serde(serialize_with = "num::points", deserialize_with = "num::de_points")]
    pub points: Vec<[f64; 3]>,
    pub color: Color,
    #[serde(serialize_with = "num::f64")]
    pub width: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// An arrow, attached to elements or free at either end. Its box follows its
/// path and is rewritten whenever an end moves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Arrow {
    pub from: End,
    pub to: End,
    #[serde(default)]
    pub style: ArrowStyle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
}

/// One end of an arrow: attached to an element (at the midpoint of a side, or
/// the side facing the other end when `auto`) or free at a canvas point.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    Element {
        element: Id,
        side: Side,
        extra: Map<String, Value>,
    },
    Point {
        x: f64,
        y: f64,
        extra: Map<String, Value>,
    },
}

impl End {
    /// An end attached to `element` on the side facing the other end.
    pub fn element(element: Id) -> End {
        End::Element {
            element,
            side: Side::Auto,
            extra: Map::new(),
        }
    }

    pub fn side(element: Id, side: Side) -> End {
        End::Element {
            element,
            side,
            extra: Map::new(),
        }
    }

    pub fn point(x: f64, y: f64) -> End {
        End::Point {
            x,
            y,
            extra: Map::new(),
        }
    }

    /// The element the end is attached to.
    pub fn attached(&self) -> Option<Id> {
        match self {
            End::Element { element, .. } => Some(*element),
            End::Point { .. } => None,
        }
    }
}

#[derive(Deserialize)]
struct EndRepr {
    #[serde(default)]
    element: Option<Id>,
    #[serde(default)]
    side: Option<Side>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl Serialize for End {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        match self {
            End::Element {
                element,
                side,
                extra,
            } => {
                map.serialize_entry("element", element)?;
                if *side != Side::Auto {
                    map.serialize_entry("side", side)?;
                }
                write_extra(&mut map, extra, &["element", "side"])?;
            }
            End::Point { x, y, extra } => {
                map.serialize_entry("x", &Num(*x))?;
                map.serialize_entry("y", &Num(*y))?;
                write_extra(&mut map, extra, &["x", "y"])?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for End {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<End, D::Error> {
        let repr = EndRepr::deserialize(deserializer)?;
        let mut extra = repr.extra;
        match (repr.element, repr.x, repr.y) {
            (Some(element), x, y) => {
                for (key, value) in [("x", x), ("y", y)] {
                    if let Some(value) = value.and_then(serde_json::Number::from_f64) {
                        extra.insert(key.into(), Value::Number(value));
                    }
                }
                Ok(End::Element {
                    element,
                    side: repr.side.unwrap_or_default(),
                    extra,
                })
            }
            (None, Some(x), Some(y)) if repr.side.is_none() => Ok(End::Point { x, y, extra }),
            _ => Err(de::Error::custom(
                "an arrow end is {\"element\": id, \"side\"?: side} or {\"x\": number, \"y\": number}",
            )),
        }
    }
}

fn write_extra<M: SerializeMap>(
    map: &mut M,
    extra: &Map<String, Value>,
    known: &[&str],
) -> Result<(), M::Error> {
    for (key, value) in extra {
        if !known.contains(&key.as_str()) {
            map.serialize_entry(key, value)?;
        }
    }
    Ok(())
}

/// A comment thread on the canvas or on an element.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub id: Id,
    pub on: Anchor,
    #[serde(default)]
    pub resolved: bool,
    pub messages: Vec<Message>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Where a comment thread is pinned.
#[derive(Clone, Debug, PartialEq)]
pub enum Anchor {
    /// On an element, at a fraction of its box (`x` 0 → 1 across, `y` 0 → 1
    /// down), so the pin moves and scales with it.
    Element {
        element: Id,
        x: f64,
        y: f64,
        extra: Map<String, Value>,
    },
    /// On the canvas, in canvas units.
    Canvas {
        x: f64,
        y: f64,
        extra: Map<String, Value>,
    },
}

impl Anchor {
    /// Pinned to `element` at its top-right corner.
    pub fn element(element: Id) -> Anchor {
        Anchor::Element {
            element,
            x: 1.,
            y: 0.,
            extra: Map::new(),
        }
    }

    pub fn canvas(x: f64, y: f64) -> Anchor {
        Anchor::Canvas {
            x,
            y,
            extra: Map::new(),
        }
    }

    /// The element the thread is pinned to.
    pub fn attached(&self) -> Option<Id> {
        match self {
            Anchor::Element { element, .. } => Some(*element),
            Anchor::Canvas { .. } => None,
        }
    }
}

#[derive(Deserialize)]
struct AnchorRepr {
    #[serde(default)]
    element: Option<Id>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl Serialize for Anchor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        match self {
            Anchor::Element {
                element,
                x,
                y,
                extra,
            } => {
                map.serialize_entry("element", element)?;
                map.serialize_entry("x", &Num(*x))?;
                map.serialize_entry("y", &Num(*y))?;
                write_extra(&mut map, extra, &["element", "x", "y"])?;
            }
            Anchor::Canvas { x, y, extra } => {
                map.serialize_entry("x", &Num(*x))?;
                map.serialize_entry("y", &Num(*y))?;
                write_extra(&mut map, extra, &["x", "y"])?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Anchor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Anchor, D::Error> {
        let repr = AnchorRepr::deserialize(deserializer)?;
        match (repr.element, repr.x, repr.y) {
            (Some(element), x, y) => Ok(Anchor::Element {
                element,
                x: x.unwrap_or(1.),
                y: y.unwrap_or(0.),
                extra: repr.extra,
            }),
            (None, Some(x), Some(y)) => Ok(Anchor::Canvas {
                x,
                y,
                extra: repr.extra,
            }),
            _ => Err(de::Error::custom(
                "a comment is on {\"element\": id, \"x\"?: 0–1, \"y\"?: 0–1} or {\"x\": number, \"y\": number}",
            )),
        }
    }
}

/// One message in a comment thread.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: Id,
    pub author: Author,
    pub text: String,
    pub at: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Who wrote a message: a person or the agent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Author {
    pub kind: AuthorKind,
    pub name: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Author {
    pub fn person(name: impl Into<String>) -> Author {
        Author {
            kind: AuthorKind::Person,
            name: name.into(),
            extra: Map::new(),
        }
    }

    pub fn agent(name: impl Into<String>) -> Author {
        Author {
            kind: AuthorKind::Agent,
            name: name.into(),
            extra: Map::new(),
        }
    }
}

/// The storyboard's AI: provider, model and effort for its projects' agent,
/// and the image model that redraws frames.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub provider: Provider,
    pub model: String,
    /// The model's display name (`GPT-6.3 Astra`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The image model for AI redraw (`gpt-image-2.6-sunburst`, `nano-banana-pro`,
    /// `chatgpt` for Codex); [`DEFAULT_IMAGE_MODEL`] when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The image model a storyboard redraws frames with when it names none.
pub const DEFAULT_IMAGE_MODEL: &str = "gpt-image-2.6-sunburst";

impl ModelChoice {
    /// The image model for AI redraw: the one the storyboard names, else
    /// [`DEFAULT_IMAGE_MODEL`].
    pub fn image_model(&self) -> &str {
        self.image.as_deref().unwrap_or(DEFAULT_IMAGE_MODEL)
    }
}

/// The viewport: the canvas point at its centre and the zoom.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct View {
    #[serde(serialize_with = "num::f64")]
    pub x: f64,
    #[serde(serialize_with = "num::f64")]
    pub y: f64,
    #[serde(default = "View::default_zoom", serialize_with = "num::f64")]
    pub zoom: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl View {
    fn default_zoom() -> f64 {
        1.
    }
}

impl Default for View {
    fn default() -> View {
        View {
            x: 0.,
            y: 0.,
            zoom: 1.,
            extra: Map::new(),
        }
    }
}

/// An opaque sRGB colour, `#RRGGBB` in the file.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color(pub u32);

impl Color {
    /// The colour `#RRGGBB` names (either case).
    pub fn parse(text: &str) -> Option<Color> {
        let hex = text.strip_prefix('#')?;
        (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| u32::from_str_radix(hex, 16).ok().map(Color))
            .flatten()
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color((r as u32) << 16 | (g as u32) << 8 | b as u32)
    }
}

impl std::fmt::Display for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{:06X}", self.0 & 0xFF_FFFF)
    }
}

impl std::fmt::Debug for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Color, D::Error> {
        let text = String::deserialize(deserializer)?;
        Color::parse(&text).ok_or_else(|| {
            de::Error::custom(format!("“{text}” is not a colour: colours are #RRGGBB"))
        })
    }
}

/// A fill the canvas chooses (absent from the file), none (`null`) or a colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fill {
    #[default]
    Default,
    None,
    Color(Color),
}

impl Fill {
    pub fn is_default(&self) -> bool {
        *self == Fill::Default
    }
}

impl Serialize for Fill {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Fill::Color(color) => color.serialize(serializer),
            Fill::Default | Fill::None => serializer.serialize_none(),
        }
    }
}

impl<'de> Deserialize<'de> for Fill {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Fill, D::Error> {
        Ok(Option::<Color>::deserialize(deserializer)?.map_or(Fill::None, Fill::Color))
    }
}

macro_rules! names {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$vmeta])* #[serde(rename = $text)] $variant),+
        }

        impl $name {
            /// Every value, in the order the format lists them.
            pub const ALL: &[$name] = &[$($name::$variant),+];

            /// The value as the file names it.
            pub fn name(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }
        }
    };
}

names!(
    /// Who runs a storyboard's AI.
    Provider { #[default] Aero = "aero", Chatgpt = "chatgpt", Claude = "claude" }
);
names!(Weight { #[default] Regular = "regular", Medium = "medium", Semibold = "semibold", Bold = "bold" });
names!(Align { #[default] Left = "left", Center = "center", Right = "right" });
names!(
    /// A sticky note's paper.
    NoteColor {
        Yellow = "yellow",
        Orange = "orange",
        Pink = "pink",
        Violet = "violet",
        Blue = "blue",
        Green = "green",
        #[default]
        Gray = "gray",
    }
);
names!(ShapeKind { #[default] Rectangle = "rectangle", Ellipse = "ellipse", Diamond = "diamond" });
names!(
    /// The side of an element an arrow end attaches to; `auto` faces the other end.
    Side { Top = "top", Right = "right", Bottom = "bottom", Left = "left", #[default] Auto = "auto" }
);
names!(ArrowStyle { #[default] Curved = "curved", Straight = "straight" });
names!(
    /// Where a YouTube element's download stands.
    Download { #[default] None = "none", Downloading = "downloading", Ready = "ready", Failed = "failed" }
);
names!(AuthorKind { #[default] Person = "person", Agent = "agent" });
