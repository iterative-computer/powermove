//! `pm.watch`: a span of footage seen and heard the way a person watches it.
//! Frames of the span in order, each with its time, and its sound: the sound
//! itself for a model that hears, else what was said (the transcript) and
//! what sounds where (sound facts). The engine renders, decodes and mixes;
//! this module plans the span, packs frames and sound for the model and
//! writes the digest the model reads beside them.
//!
//! Defaults follow how the models read video. OpenAI's own video reads hand
//! GPT-6.3 Astra 768 × 432 frames in increasing time order (about 404 image
//! tokens each) with one WAV clip of the same span; its audio guide converts
//! sound to 16 kHz mono (10 context tokens a second). Claude takes at most
//! 100 images a request, history included, and Aero opens at most 8 at once,
//! so a run on either gets its frames four to a contact sheet, each cell
//! stamped with its time.

use crate::media_tools::{self, Frame, FrameRequest, LayerTiming, MediaSource, SheetRequest, Sound, SoundRequest};
use crate::services::{FrozenProject, Image, MediaOperation, MediaRequest};
use crate::{CaptureRequest, EngineHook, Error, Result};
use serde_json::{Value, json};

/// Frames one watch hands back as single images.
pub const FRAMES_MAX: usize = 48;
/// Frames one watch hands back on contact sheets.
pub const SHEET_FRAMES_MAX: usize = 32;
/// Cells on one contact sheet.
pub const SHEET_CELLS: usize = 4;
/// Frame rates a watch picks from, fastest first: the fastest whose frames
/// fit (9 s at 3 fps is 27 frames; a minute at 0.75 fps is 45).
const RATES: [f64; 10] = [3., 2., 1.5, 1., 0.75, 0.5, 1. / 3., 0.25, 0.2, 0.1];
/// The fastest frame rate a watch takes.
pub const FPS_MAX: f64 = 8.;
/// A frame's long side unless a width is asked.
pub const LONG_SIDE: u32 = 768;
/// The frame widths a watch takes.
pub const WIDTH_MIN: u32 = 160;
pub const WIDTH_MAX: u32 = 1536;
/// JPEG quality of watched frames and sheets.
const JPEG_QUALITY: u8 = 82;
/// The sound handed to a model that hears: 16 kHz mono 16-bit WAV.
pub const SOUND_RATE: u32 = 16_000;
/// The longest sound one watch hands back (s): a longer span hands back its
/// first two minutes (its facts and transcript cover all of it).
pub const SOUND_SECONDS_MAX: f64 = 120.;
/// The longest span one watch reads (s).
pub const SPAN_MAX: f64 = 600.;
/// What one script's watches hand back at most: frames (a sheet counts its
/// cells), seconds of sound and bytes of image and sound data. Twelve sheets
/// (at most about 1,500 tokens each to Claude) keep a result inside Claude
/// Code's default 25,000-token tool output with room for its text; sixteen
/// upright ones didn't.
pub const SCRIPT_FRAMES_MAX: usize = 96;
pub const SCRIPT_SHEET_FRAMES_MAX: usize = 48;
pub const SCRIPT_SOUND_SECONDS_MAX: f64 = 240.;
pub const SCRIPT_BYTES_MAX: usize = 40 << 20;
/// The most sound one conversation's watches hand its model (s). OpenAI
/// refuses a request carrying more than 64 MiB of decoded sound, earlier
/// turns and tool results included, and Codex 0.169 doesn't recover from
/// that; twelve minutes, and one script past them, stay well inside it.
/// Later watches give what was said instead.
pub const CONVERSATION_SOUND_SECONDS_MAX: f64 = 720.;
/// Transcript lines the digest beside the frames quotes (all are in the
/// summary's `transcript`).
const DIGEST_LINES: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Composition,
    Clip,
    Media,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Composition => "composition",
            Self::Clip => "clip",
            Self::Media => "media",
        }
    }
    fn time_base(self) -> &'static str {
        if self == Self::Media { "source" } else { "composition" }
    }
}

/// How a watch's frames reach the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// One image a frame, its time in a line before it (GPT through Codex).
    Frames,
    /// Four frames to a contact sheet, each cell stamped with its time
    /// (Claude, Aero, a client Powermove doesn't know).
    Sheets,
}
impl Layout {
    /// The most frames one watch hands back.
    pub fn cap(self) -> usize {
        match self {
            Self::Frames => FRAMES_MAX,
            Self::Sheets => SHEET_FRAMES_MAX,
        }
    }
    /// The most frames one script's watches hand back.
    pub fn script_cap(self) -> usize {
        match self {
            Self::Frames => SCRIPT_FRAMES_MAX,
            Self::Sheets => SCRIPT_SHEET_FRAMES_MAX,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Frames => "frames",
            Self::Sheets => "sheets",
        }
    }
}

/// Who watches: how its frames reach it, whether it hears (`Ok` says how,
/// `Err` why not, each in a line the summary carries), and whether what was
/// said is worth waiting for (a model that doesn't hear, or may not).
#[derive(Clone, Debug, PartialEq)]
pub struct Viewer {
    pub layout: Layout,
    pub hears: std::result::Result<String, String>,
    pub reads: bool,
}

/// What one script's watches may still hand back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub frames: usize,
    pub sound: f64,
    pub bytes: usize,
}
impl Room {
    /// A script's whole room.
    pub fn script(layout: Layout) -> Self {
        Self { frames: layout.script_cap(), sound: SCRIPT_SOUND_SECONDS_MAX, bytes: SCRIPT_BYTES_MAX }
    }
    /// What is left after `spent`.
    pub fn less(self, spent: Room) -> Self {
        Self {
            frames: self.frames.saturating_sub(spent.frames),
            sound: (self.sound - spent.sound).max(0.),
            bytes: self.bytes.saturating_sub(spent.bytes),
        }
    }
    pub fn plus(self, more: Room) -> Self {
        Self { frames: self.frames + more.frames, sound: self.sound + more.sound, bytes: self.bytes + more.bytes }
    }
    pub const NONE: Self = Self { frames: 0, sound: 0., bytes: 0 };
}

/// What a watch was asked: `start`/`end` in the target's seconds
/// (composition time for the composition and a clip, source time for
/// media), `fps`, a frame `width` and whether to listen (`sound`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ask {
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub fps: Option<f64>,
    pub width: Option<u32>,
    pub sound: bool,
}
impl Ask {
    pub fn parse(args: &Value) -> Result<Self> {
        let seconds = |key: &str| -> Result<Option<f64>> {
            match &args[key] {
                Value::Null => Ok(None),
                v => v
                    .as_f64()
                    .filter(|t| t.is_finite() && *t >= 0.)
                    .map(Some)
                    .ok_or_else(|| Error::invalid(format!("pm.watch: {key} is seconds (0 or more); got {v}."))),
            }
        };
        let fps = match &args["fps"] {
            Value::Null => None,
            v => Some(
                v.as_f64()
                    .filter(|f| f.is_finite() && *f > 0. && *f <= FPS_MAX)
                    .ok_or_else(|| Error::invalid(format!("pm.watch: fps is frames a second, above 0 and at most {FPS_MAX}; got {v}.")))?,
            ),
        };
        let width = match &args["width"] {
            Value::Null => None,
            v => Some(
                v.as_f64()
                    .filter(|w| w.is_finite() && *w >= f64::from(WIDTH_MIN) && *w <= f64::from(WIDTH_MAX))
                    .map(|w| w.round() as u32)
                    .ok_or_else(|| Error::invalid(format!("pm.watch: width is a frame's width in pixels, {WIDTH_MIN}–{WIDTH_MAX}; got {v}.")))?,
            ),
        };
        let sound = match &args["sound"] {
            Value::Null => true,
            Value::Bool(b) => *b,
            v => return Err(Error::invalid(format!("pm.watch: sound is true or false; got {v}."))),
        };
        Ok(Self { start: seconds("start")?, end: seconds("end")?, fps, width, sound })
    }
}

/// What a watch reads: the open composition as it plays, one clip of it
/// (its own picture and sound, composition time), or a media file (source
/// time).
#[derive(Clone, Debug)]
pub struct Target {
    pub kind: Kind,
    pub id: String,
    pub name: String,
    pub request: MediaRequest,
    pub source: Option<MediaSource>,
    /// The span the target plays, in its own seconds.
    pub from: f64,
    pub to: f64,
    /// One frame of the footage (s).
    pub frame: f64,
    /// The picture's size, when it has one.
    pub picture: Option<(f64, f64)>,
    /// Whether it has sound to listen to (a stream, or a clip that plays one).
    pub has_sound: bool,
}

/// The target `args` names (`target: "composition"`, `layerId`, `assetId`
/// or `path`) in the frozen project.
pub fn target(engine: &dyn EngineHook, snapshot: &FrozenProject, args: &Value) -> Result<Target> {
    let p = &snapshot.project;
    if args["target"] == "composition" {
        let duration = p["dur"].as_f64().filter(|d| d.is_finite() && *d > 0.).unwrap_or(0.);
        if duration <= 0. {
            return Err(Error::invalid("pm.watch: the composition is empty: nothing plays."));
        }
        let fps = p["fps"].as_f64().filter(|f| *f > 0.).unwrap_or(30.);
        return Ok(Target {
            kind: Kind::Composition,
            id: p["compId"].as_str().or(p["id"].as_str()).unwrap_or_default().to_owned(),
            name: composition_name(p),
            request: MediaRequest {
                operation: MediaOperation::ContactSheet,
                snapshot: snapshot.clone(),
                arguments: json!({"target": "composition"}),
                asset: None,
                layer: None,
            },
            source: None,
            from: 0.,
            to: duration,
            frame: 1. / fps,
            picture: Some((p["w"].as_f64().unwrap_or(1920.), p["h"].as_f64().unwrap_or(1080.))),
            has_sound: p["layers"].as_array().into_iter().flatten().any(audible),
        });
    }
    let mut picked = json!({});
    for key in ["layerId", "assetId", "path"] {
        if args[key].is_string() {
            picked[key] = args[key].clone();
        }
    }
    let (asset, layer) = crate::services::media_target(p, &picked).map_err(|e| {
        Error::invalid(format!(
            "pm.watch: {} (it watches a clip's LayerId, a MediaId, or \"composition\").",
            e.message.trim_end_matches('.')
        ))
    })?;
    let request = MediaRequest {
        operation: MediaOperation::SampleFrames,
        snapshot: snapshot.clone(),
        arguments: picked,
        asset,
        layer: layer.clone(),
    };
    let mut source = engine.resolve_media(&request)?;
    source.layer = media_tools::evaluated_layer(&request, source.duration)?;
    let probe = engine.probe(&request, &source)?;
    let duration = media_tools::duration(&source, &probe)?;
    let frame = 1. / media_tools::rate(&probe);
    let picture = media_tools::size(&probe).ok();
    let asset_name = source.asset["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or(source.asset["id"].as_str())
        .or(request.arguments["path"].as_str().and_then(|p| p.rsplit('/').next()))
        .unwrap_or("the media")
        .to_owned();
    let streams = !probe.audio.is_empty();
    Ok(match (&source.layer, &layer) {
        (Some(l), Some(record)) => Target {
            kind: Kind::Clip,
            id: l.id.clone(),
            name: if l.name.is_empty() || l.name == l.id { asset_name } else { l.name.clone() },
            from: l.from,
            to: l.from + l.duration,
            frame,
            picture,
            has_sound: streams && audible(record),
            source: Some(source.clone()),
            request,
        },
        _ => Target {
            kind: Kind::Media,
            id: source.asset["id"].as_str().unwrap_or_default().to_owned(),
            name: asset_name,
            from: 0.,
            to: duration,
            frame,
            picture,
            has_sound: streams,
            source: Some(source.clone()),
            request,
        },
    })
}

/// Whether a layer plays sound in the mix: an audio clip or a video clip
/// with its own sound on, not muted, its gain above silence.
pub fn audible(l: &Value) -> bool {
    let kind = l["type"].as_str().unwrap_or("");
    if !l["d"]["asset"].is_string() || !(kind == "audio" || (kind == "video" && l["d"]["embeddedAudio"] != false)) {
        return false;
    }
    let gain = if kind == "audio" { &l["d"]["gain"] } else { &l["d"]["audioGain"] };
    let silent = gain
        .as_f64()
        .or_else(|| gain["v"].as_f64().filter(|_| gain["kf"].as_array().is_none_or(Vec::is_empty)))
        .is_some_and(|g| g <= 1e-3);
    let muted = l["d"]["audioMuted"] == true || l["d"]["muted"] == true || l["visible"] == false;
    !muted && !silent
}

fn composition_name(p: &Value) -> String {
    p["compId"]
        .as_str()
        .and_then(|id| p["comps"][id]["name"].as_str())
        .or(p["compName"].as_str())
        .or(p["name"].as_str())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or("the composition")
        .to_owned()
}

/// The span and the frames to take: `times` in the target's seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub start: f64,
    pub end: f64,
    pub fps: f64,
    pub times: Vec<f64>,
    /// Why fewer frames than asked (the cap).
    pub capped: Option<String>,
}

/// The span `ask` names within `from`–`to`, and its frames: the asked rate
/// or the fastest of [`RATES`] whose frames fit `cap`, from the span's start
/// in steps, the last one frame before its end.
pub fn plan(kind: Kind, name: &str, from: f64, to: f64, frame: f64, ask: &Ask, cap: usize) -> Result<Plan> {
    let r3 = |t: f64| (t * 1000.).round() / 1000.;
    let range = || match kind {
        Kind::Composition => format!("the composition runs 0–{} s", r3(to)),
        Kind::Clip => format!("“{name}” plays {}–{} s (composition time)", r3(from), r3(to)),
        Kind::Media => format!("“{name}” runs 0–{} s (source time)", r3(to)),
    };
    let start = ask.start.unwrap_or(from);
    let end = ask.end.unwrap_or(to);
    let eps = 1e-3;
    if start < from - eps || start >= to {
        return Err(Error::invalid(format!(
            "pm.watch: start {start} s is outside what it watches: {}. start and end are {} seconds.",
            range(),
            kind.time_base()
        )));
    }
    if end <= start || end > to + eps {
        return Err(Error::invalid(format!(
            "pm.watch: end {end} s {}: {}.",
            if end <= start { format!("is not after start {start} s") } else { "is past its end".into() },
            range()
        )));
    }
    let (start, end) = (start.max(from), end.min(to));
    let span = end - start;
    if span > SPAN_MAX + eps {
        return Err(Error::invalid(format!(
            "pm.watch: {} s is more than one watch reads (at most {SPAN_MAX} s): watch it in parts with start and end, or read what it says with pm.media.transcribe.",
            r3(span)
        )));
    }
    let frame = frame.clamp(1. / 240., 1.);
    let count = |fps: f64| ((span * fps) - 1e-6).ceil().max(1.) as usize;
    let cap = cap.max(1);
    let (fps, capped) = match ask.fps {
        Some(asked) if count(asked) > cap => {
            let fps = cap as f64 / span;
            (
                fps,
                Some(format!(
                    "{asked} fps would be {} frames; a watch hands back at most {cap}, so it took {} fps",
                    count(asked),
                    (fps * 100.).round() / 100.
                )),
            )
        }
        Some(asked) => (asked, None),
        None => (RATES.iter().copied().find(|r| count(*r) <= cap).unwrap_or(cap as f64 / span), None),
    };
    // The last frame starts a frame before the end (to the millisecond, down).
    let last = ((end - frame).max(start) * 1000.).floor() / 1000.;
    let mut times: Vec<f64> = vec![];
    for i in 0..count(fps).min(cap) {
        let t = r3(start + i as f64 / fps).min(last);
        if times.last().is_none_or(|p| t > *p) {
            times.push(t);
        }
    }
    Ok(Plan { start: r3(start), end: r3(end), fps: r3(fps), times, capped })
}

/// A frame's size: `width` wide when asked, else [`LONG_SIDE`] on its long
/// side, its height by the picture's aspect (even numbers).
pub fn frame_size(picture: (f64, f64), width: Option<u32>) -> (u32, u32) {
    let aspect = (picture.0 / picture.1.max(1.)).clamp(0.2, 5.);
    let even = |v: f64| ((v / 2.).round().max(1.) * 2.) as u32;
    let (w, h) = match width {
        Some(w) => (f64::from(w), f64::from(w) / aspect),
        None if aspect >= 1. => (f64::from(LONG_SIDE), f64::from(LONG_SIDE) / aspect),
        None => (f64::from(LONG_SIDE) * aspect, f64::from(LONG_SIDE)),
    };
    let fit = (f64::from(WIDTH_MAX) / h).min(1.);
    (even(w * fit), even(h * fit))
}

/// The columns of a four-cell sheet: a row for upright footage, two by two
/// for wide (each sheet near Claude's 1.15 megapixels, so cells keep detail).
pub fn sheet_columns(aspect: f64) -> usize {
    if aspect < 1. { SHEET_CELLS } else { 2 }
}

/// What the frames came to: images in order (JPEG), each with the frame
/// times it shows, and the size of a frame (a sheet's cell).
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub images: Vec<(Vec<f64>, Image)>,
    pub size: (u32, u32),
}

/// Renders (the composition) or decodes (a clip, media) the planned frames,
/// one image a frame or four to a sheet.
pub fn frames(engine: &dyn EngineHook, target: &Target, plan: &Plan, layout: Layout, width: Option<u32>) -> Result<Seen> {
    let Some(picture) = target.picture else {
        return Ok(Seen::default());
    };
    let snapshot = &target.request.snapshot;
    let cells = |times: &[f64]| -> Result<Vec<Frame>> {
        match (&target.kind, &target.source) {
            (Kind::Clip, Some(source)) => {
                let l = source
                    .layer
                    .as_ref()
                    .ok_or_else(|| Error::invalid("pm.watch: the clip's timing could not be read."))?;
                Ok(times
                    .iter()
                    .map(|t| Frame {
                        source: media_tools::to_source(&l.samples, *t).unwrap_or(l.source_start).max(0.),
                        composition: Some(*t),
                        since: None,
                    })
                    .collect())
            }
            _ => Ok(times.iter().map(|t| Frame { source: *t, composition: None, since: None }).collect()),
        }
    };
    let mut seen = Seen::default();
    match layout {
        Layout::Frames => {
            let (w, h) = frame_size(picture, width);
            let pngs: Vec<Image> = if target.kind == Kind::Composition {
                let out = engine.capture_snapshot(
                    &CaptureRequest {
                        project_id: snapshot.project_id.clone(),
                        revision: snapshot.revision,
                        times: plan.times.clone(),
                        width: w,
                    },
                    snapshot,
                )?;
                out["images"]
                    .as_array()
                    .filter(|a| a.len() == plan.times.len())
                    .ok_or_else(|| Error::invalid("The composition did not render every frame watched."))?
                    .iter()
                    .map(|url| data_url(url.as_str().unwrap_or_default()))
                    .collect::<Result<_>>()?
            } else {
                let source = target.source.clone().ok_or_else(|| Error::invalid("pm.watch: no media to read."))?;
                let images = engine.sample(&FrameRequest {
                    request: target.request.clone(),
                    source,
                    frames: cells(&plan.times)?,
                    width: w,
                    height: h,
                })?;
                if images.len() != plan.times.len() {
                    return Err(Error::invalid("The media did not decode every frame watched."));
                }
                images
            };
            for (t, png) in plan.times.iter().zip(pngs) {
                let (jpeg, size) = to_jpeg(&png)?;
                seen.size = size;
                seen.images.push((vec![*t], jpeg));
            }
        }
        Layout::Sheets => {
            let aspect = picture.0 / picture.1.max(1.);
            for chunk in plan.times.chunks(SHEET_CELLS) {
                let mut left: Vec<f64> = chunk.to_vec();
                // A composition sheet may come back with a finished prefix.
                while !left.is_empty() {
                    let mut sheet = media_tools::plan_sheet(left.len(), aspect, Some(sheet_columns(aspect).min(left.len())));
                    if let Some(w) = width.filter(|w| *w < sheet.cell_width) {
                        sheet.cell_height = ((f64::from(sheet.cell_height) * f64::from(w) / f64::from(sheet.cell_width) / 2.).round().max(1.) * 2.) as u32;
                        sheet.cell_width = w;
                    }
                    seen.size = (sheet.cell_width, sheet.cell_height);
                    let request = SheetRequest {
                        request: target.request.clone(),
                        source: target.source.clone(),
                        cells: cells(&left)?,
                        plan: sheet,
                    };
                    let (png, done) = if target.kind == Kind::Composition {
                        let out = engine.composition_sheet(&request)?;
                        (out.image, out.completed.clamp(1, left.len()))
                    } else {
                        (engine.sheet(&request)?, left.len())
                    };
                    let (jpeg, _) = to_jpeg(&png)?;
                    seen.images.push((left[..done].to_vec(), jpeg));
                    left.drain(..done);
                }
            }
        }
    }
    Ok(seen)
}

/// The image in a `data:image/…;base64,` URL.
fn data_url(url: &str) -> Result<Image> {
    let (header, data) = url.split_once(',').ok_or_else(|| Error::invalid("Invalid frame data URL"))?;
    let mime = header
        .strip_prefix("data:")
        .and_then(|v| v.strip_suffix(";base64"))
        .ok_or_else(|| Error::invalid("Invalid frame data URL"))?;
    Ok(Image { data: data.into(), mime_type: mime.into() })
}

/// An image as JPEG (the engine draws PNG; a photographic frame is about a
/// tenth the size as JPEG), with its size.
pub fn to_jpeg(image: &Image) -> Result<(Image, (u32, u32))> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&image.data)
        .map_err(|e| Error::invalid(format!("A watched frame was unreadable: {e}")))?;
    let decoded = image::load_from_memory(&bytes).map_err(|e| Error::invalid(format!("A watched frame was unreadable: {e}")))?;
    let rgb = decoded.to_rgb8();
    let size = (rgb.width(), rgb.height());
    if image.mime_type == "image/jpeg" {
        return Ok((image.clone(), size));
    }
    let mut out = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
        .encode(rgb.as_raw(), size.0, size.1, image::ExtendedColorType::Rgb8)
        .map_err(|e| Error::invalid(format!("A watched frame could not be encoded: {e}")))?;
    Ok((
        Image { data: base64::engine::general_purpose::STANDARD.encode(out), mime_type: "image/jpeg".into() },
        size,
    ))
}

/// The span's sound at [`SOUND_RATE`], with its facts.
pub fn listen(engine: &dyn EngineHook, target: &Target, plan: &Plan) -> Result<Sound> {
    let sound = engine.sound(&SoundRequest {
        request: target.request.clone(),
        start: plan.start,
        end: plan.end,
        rate: SOUND_RATE,
    })?;
    if sound.rate == 0 {
        return Err(Error::invalid("The engine returned sound without a sample rate."));
    }
    Ok(sound)
}

/// Mono samples as a 16-bit PCM WAV file (a standard 44-byte header that
/// every decoder, Codex's duration read included, takes).
pub fn wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1., 1.) * 32767.).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// One word heard: its text, start and end (the watch's seconds), speaker.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub speaker: Option<u64>,
}

/// The words of a `transcribe_media` page (`format: "words"`): each
/// segment's `[text, start, end]` (or `{text, start, end}`) words, the
/// segment's speaker on each.
pub fn page_words(page: &Value) -> Vec<Word> {
    let mut out = vec![];
    for segment in page["segments"].as_array().into_iter().flatten() {
        let speaker = segment["speaker"].as_u64();
        for w in segment["words"].as_array().into_iter().flatten() {
            let (text, start, end) = match w {
                Value::Array(a) => (
                    a.first().and_then(Value::as_str),
                    a.get(1).and_then(Value::as_f64),
                    a.get(2).and_then(Value::as_f64),
                ),
                _ => (w["text"].as_str(), w["start"].as_f64(), w["end"].as_f64()),
            };
            if let (Some(text), Some(start), Some(end)) = (text, start, end)
                && !text.trim().is_empty()
            {
                out.push(Word {
                    text: text.trim().to_owned(),
                    start,
                    end,
                    speaker: w.get(3).and_then(Value::as_u64).or(speaker),
                });
            }
        }
    }
    out
}

/// A clip's words on the composition timeline: the source words it plays
/// (within its source span), at the times it plays them.
pub fn clip_words(words: &[Word], timing: &LayerTiming) -> Vec<Word> {
    let (lo, hi) = (timing.source_start.min(timing.source_end), timing.source_start.max(timing.source_end));
    let (from, to) = (timing.from, timing.from + timing.duration);
    words
        .iter()
        .filter(|w| w.end > lo + 1e-3 && w.start < hi - 1e-3)
        .filter_map(|w| {
            let a = media_tools::to_comp(&timing.samples, w.start.max(lo))?;
            let b = media_tools::to_comp(&timing.samples, w.end.min(hi))?;
            let (a, b) = (a.min(b).max(from), a.max(b).min(to));
            (b > a).then(|| Word { start: a, end: b, ..w.clone() })
        })
        .collect()
}

/// Lines of what was said in `start`–`end`: words grouped at a sentence's
/// end, a pause over 0.7 s, a change of speaker or 14 words.
pub fn lines(words: &[Word], start: f64, end: f64) -> Vec<Value> {
    let r2 = |t: f64| (t * 100.).round() / 100.;
    let mut sorted: Vec<&Word> = words.iter().filter(|w| w.end > start && w.start < end).collect();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut out = vec![];
    let mut line: Vec<&Word> = vec![];
    let flush = |line: &mut Vec<&Word>, out: &mut Vec<Value>| {
        if let (Some(first), Some(last)) = (line.first(), line.last()) {
            let text = line.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            let mut v = json!({"start": r2(first.start), "end": r2(last.end), "text": text});
            if let Some(s) = first.speaker {
                v["speaker"] = json!(s);
            }
            out.push(v);
        }
        line.clear();
    };
    for w in sorted {
        if let Some(prev) = line.last() {
            let ends = prev.text.ends_with(['.', '?', '!', '…']);
            if ends || w.start - prev.end > 0.7 || w.speaker != prev.speaker || line.len() >= 14 {
                flush(&mut line, &mut out);
            }
        }
        line.push(w);
    }
    flush(&mut line, &mut out);
    out
}

/// A time as m:ss (whole seconds) or m:ss.cc.
pub fn clock(t: f64, centis: bool) -> String {
    let t = t.max(0.);
    if centis {
        let c = (t * 100.).round() as u64;
        format!("{}:{:02}.{:02}", c / 6000, c % 6000 / 100, c % 100)
    } else {
        let s = t.round() as u64;
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn spans_text(spans: &[[f64; 2]]) -> String {
    if spans.is_empty() {
        return "none".into();
    }
    let shown: Vec<String> = spans
        .iter()
        .take(8)
        .map(|[a, b]| format!("{}–{}", clock(*a, true), clock(*b, true)))
        .collect();
    let more = spans.len().saturating_sub(8);
    format!("{}{}", shown.join(", "), if more > 0 { format!(" (+{more} more)") } else { String::new() })
}

/// The sound facts as the summary carries them.
pub fn facts(sound: &Sound) -> Value {
    let r2 = |t: f64| (t * 100.).round() / 100.;
    let spans = |s: &[[f64; 2]]| s.iter().map(|[a, b]| json!([r2(*a), r2(*b)])).collect::<Vec<_>>();
    let mut out = json!({
        "speech": spans(&sound.speech),
        "music": spans(&sound.music),
        "silence": spans(&sound.silence),
        "loudness": {
            "integratedLufs": sound.integrated_lufs.map(|v| (v * 10.).round() / 10.),
            "peakDb": sound.peak_db.map(|v| (v * 10.).round() / 10.),
        },
    });
    if !sound.notes.is_empty() {
        out["notes"] = json!(sound.notes);
    }
    out
}

/// The lines the model reads with the frames: what was watched, how the
/// frames are laid out, what was heard and said, and what was left out.
pub fn digest(summary: &Value) -> String {
    let mut out = vec![format!("Watched {}", summary["watched"].as_str().unwrap_or_default())];
    let base = summary["span"]["timeBase"].as_str().unwrap_or("composition");
    let frames = summary["frames"].as_u64().unwrap_or(0);
    let fps = summary["fps"].as_f64().unwrap_or(0.);
    if frames > 0 {
        let size = format!("{}×{}", summary["size"]["width"], summary["size"]["height"]);
        out.push(if summary["layout"] == "sheets" {
            format!(
                "{frames} frames at {fps} fps ({base} time, seconds), four to a contact sheet read left to right, top to bottom; each cell {size}, stamped with its time."
            )
        } else {
            format!("{frames} frames at {fps} fps ({base} time, seconds), {size}, in order; each follows the line with its time.")
        });
    }
    let why = summary["why"].as_str().unwrap_or_default().trim_end_matches('.');
    out.push(match summary["heard"].as_str() {
        Some("sound") => format!(
            "Heard: its sound, after the frames (16 kHz mono WAV from {} s): {why}.",
            summary["span"]["start"].as_f64().unwrap_or(0.)
        ),
        Some("transcript") => format!("Heard: what was said, below ({why})."),
        _ => format!("Heard: nothing ({why})."),
    });
    if let Some(lines) = summary["transcript"].as_array().filter(|l| !l.is_empty()) {
        out.push("Said:".into());
        for line in lines.iter().take(DIGEST_LINES) {
            let speaker = line["speaker"].as_u64().map(|s| format!(" (speaker {s})")).unwrap_or_default();
            out.push(format!(
                "  {}–{}{speaker} “{}”",
                clock(line["start"].as_f64().unwrap_or(0.), true),
                clock(line["end"].as_f64().unwrap_or(0.), true),
                line["text"].as_str().unwrap_or_default()
            ));
        }
        if lines.len() > DIGEST_LINES {
            out.push(format!("  … {} more lines (the summary's transcript has them all)", lines.len() - DIGEST_LINES));
        }
    }
    let sound = &summary["sound"];
    if sound.is_object() {
        let spans = |key: &str| -> Vec<[f64; 2]> {
            sound[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| Some([s[0].as_f64()?, s[1].as_f64()?]))
                .collect()
        };
        let loud = match (sound["loudness"]["integratedLufs"].as_f64(), sound["loudness"]["peakDb"].as_f64()) {
            (Some(l), Some(p)) => format!("{l:.1} LUFS, peak {p:.1} dBFS"),
            (None, Some(p)) => format!("too quiet to measure, peak {p:.1} dBFS"),
            _ => "silent".into(),
        };
        out.push(format!(
            "Sound: speech {} · music {} · silence {} · {loud}.",
            spans_text(&spans("speech")),
            spans_text(&spans("music")),
            spans_text(&spans("silence"))
        ));
    }
    for left in summary["left"].as_array().into_iter().flatten() {
        out.push(format!("Left out: {}.", left.as_str().unwrap_or_default().trim_end_matches('.')));
    }
    out.join("\n")
}

/// The one line a watch is known by: the trace's row and the digest's
/// first line (`IMG_6476.MOV 0:00–0:09 · 27 frames · with sound`).
/// `frames` is none for what has no picture.
pub fn label(name: &str, start: f64, end: f64, frames: Option<usize>, heard: &str) -> String {
    let heard = match heard {
        "sound" => "with sound",
        "transcript" => "with transcript",
        _ => "no sound",
    };
    let frames = match frames {
        None => "no picture".to_owned(),
        Some(1) => "1 frame".to_owned(),
        Some(n) => format!("{n} frames"),
    };
    format!("{name} {}–{} · {frames} · {heard}", clock(start, false), clock(end, false))
}

/// Transcripts, read for a watch (kept per media file by the session).
pub trait Ears {
    /// Starts reading what `assets` say: a job that keeps going after the
    /// watch, so a later watch finds it done.
    fn start(&mut self, _assets: &[String]) {}
    /// What media `asset` says (source seconds); `Err` says why that isn't
    /// known yet.
    fn words(&mut self, asset: &str) -> std::result::Result<Vec<Word>, String>;
}

/// A watch: the summary the script gets and the content blocks the model
/// gets with the script's result (the digest, the frames, the sound), and
/// what it spent of the script's room.
#[derive(Clone, Debug)]
pub struct Watched {
    pub summary: Value,
    pub content: Vec<Value>,
    pub spent: Room,
}

/// Watches what `args` names for `viewer`, within `room`.
pub fn watch(
    engine: &dyn EngineHook,
    snapshot: &FrozenProject,
    args: &Value,
    viewer: &Viewer,
    room: Room,
    ears: &mut dyn Ears,
) -> Result<Watched> {
    use base64::Engine as _;
    let ask = Ask::parse(args)?;
    let target = target(engine, snapshot, args)?;
    let mut left: Vec<String> = vec![];
    let mut plan = plan(target.kind, &target.name, target.from, target.to, target.frame, &ask, viewer.layout.cap())?;
    if let Some(capped) = plan.capped.take() {
        left.push(capped);
    }
    if target.picture.is_none() {
        plan.times.clear();
    } else if plan.times.len() > room.frames {
        let asked = plan.times.len();
        if room.frames == 0 {
            plan.times.clear();
        } else {
            plan = self::plan(target.kind, &target.name, target.from, target.to, target.frame, &Ask { fps: None, ..ask.clone() }, room.frames)?;
        }
        left.push(format!(
            "{} of {asked} frames: one script's watches hand back at most {} (watch more in the next script)",
            asked - plan.times.len(),
            viewer.layout.script_cap()
        ));
    }
    let mut seen = if plan.times.is_empty() { Seen::default() } else { frames(engine, &target, &plan, viewer.layout, ask.width)? };
    let mut bytes: usize = seen.images.iter().map(|(_, i)| i.data.len()).sum();
    if bytes > room.bytes {
        let mut dropped = 0;
        while bytes > room.bytes
            && let Some((times, image)) = seen.images.pop()
        {
            bytes -= image.data.len();
            dropped += times.len();
        }
        left.push(format!("the last {dropped} frames: one script hands back at most {} MB of pictures and sound", SCRIPT_BYTES_MAX >> 20));
    }
    let shown: Vec<f64> = seen.images.iter().flat_map(|(t, _)| t.iter().copied()).collect();

    // Its sound: read once, for the facts and (for a model that hears) itself.
    let span = (plan.end - plan.start).max(0.);
    let mut sound: Option<Sound> = None;
    let mut no_sound: Option<String> = None;
    if !ask.sound {
        no_sound = Some("sound: false was asked".into());
    } else if !target.has_sound {
        no_sound = Some(
            match target.kind {
                Kind::Composition => "nothing in the composition plays sound",
                Kind::Clip => "the clip plays no sound of its own (its sound is off, muted, or on a separate audio layer)",
                Kind::Media => "the media has no sound",
            }
            .into(),
        );
    } else {
        match listen(engine, &target, &plan) {
            Ok(s) => sound = Some(s),
            Err(e) => no_sound = Some(format!("its sound couldn't be read ({})", e.message.trim_end_matches('.'))),
        }
    }
    let mut audio: Option<(Vec<u8>, f64)> = None;
    if let Some(s) = &sound {
        match &viewer.hears {
            Err(why) => no_sound = Some(why.clone()),
            Ok(_) if room.sound < 0.05 => {
                no_sound = Some(format!("this script already handed back {SCRIPT_SOUND_SECONDS_MAX} s of sound, the most one script does"))
            }
            Ok(_) => {
                let seconds = span.min(SOUND_SECONDS_MAX).min(room.sound);
                let n = ((seconds * f64::from(s.rate)).round() as usize).min(s.samples.len());
                let wav = wav(&s.samples[..n], s.rate);
                if bytes + wav.len() * 4 / 3 > room.bytes {
                    no_sound = Some(format!("one script hands back at most {} MB of pictures and sound", SCRIPT_BYTES_MAX >> 20));
                } else {
                    if seconds + 0.05 < span {
                        let most = if room.sound < span.min(SOUND_SECONDS_MAX) {
                            format!("one script's watches hand back at most {SCRIPT_SOUND_SECONDS_MAX} s of sound")
                        } else {
                            format!("a watch hands back at most {SOUND_SECONDS_MAX} s of sound")
                        };
                        left.push(format!(
                            "sound past {} s: {most} (its facts and transcript cover the whole span)",
                            ((plan.start + seconds) * 100.).round() / 100.
                        ));
                    }
                    audio = Some((wav, n as f64 / f64::from(s.rate)));
                }
            }
        }
    }

    // What was said: transcripts (kept per media file), on this span.
    let mut transcript: Vec<Value> = vec![];
    let mut transcript_note: Option<String> = None;
    if ask.sound && target.has_sound {
        if sound.as_ref().is_some_and(|s| s.speech.is_empty()) {
            transcript_note = Some("no speech heard".into());
        } else {
            match said(&target, &plan, ears) {
                Ok((words, note)) => {
                    transcript = lines(&words, plan.start, plan.end);
                    transcript_note = note.or_else(|| transcript.is_empty().then(|| "no words in this span".into()));
                }
                Err(note) => transcript_note = Some(note),
            }
        }
    }

    let heard = if audio.is_some() {
        "sound"
    } else if !transcript.is_empty() {
        "transcript"
    } else {
        "nothing"
    };
    let why = match heard {
        "sound" => viewer.hears.clone().unwrap_or_default(),
        "transcript" => no_sound.clone().unwrap_or_default(),
        _ => [no_sound.clone(), transcript_note.clone().filter(|_| target.has_sound && ask.sound)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("; "),
    };
    let watched = label(&target.name, plan.start, plan.end, target.picture.map(|_| shown.len()), heard);
    let mut summary = json!({
        "watched": watched,
        "of": {"kind": target.kind.name(), "id": target.id, "name": target.name},
        "span": {"start": plan.start, "end": plan.end, "timeBase": target.kind.time_base()},
        "frames": shown.len(),
        "times": shown,
        "fps": if shown.is_empty() { Value::Null } else { json!(plan.fps) },
        "size": if shown.is_empty() { Value::Null } else { json!({"width": seen.size.0, "height": seen.size.1}) },
        "layout": viewer.layout.name(),
        "heard": heard,
        "why": why,
        "transcript": transcript,
        "sound": sound.as_ref().map_or(Value::Null, facts),
    });
    if let Some(note) = &transcript_note {
        summary["transcriptNote"] = json!(note);
    }
    if let Some((_, seconds)) = &audio {
        summary["audio"] = json!({"seconds": (seconds * 1000.).round() / 1000., "rate": SOUND_RATE, "format": "wav"});
    }
    if target.picture.is_none() {
        left.push("pictures: it has none".into());
    }
    if !left.is_empty() {
        summary["left"] = json!(left);
    }

    let mut content = vec![json!({"type": "text", "text": digest(&summary)})];
    let r3 = |t: f64| (t * 1000.).round() / 1000.;
    for (times, image) in &seen.images {
        let line = match viewer.layout {
            Layout::Frames => format!("Frame at {} s", r3(times[0])),
            Layout::Sheets => format!(
                "Frames at {} s",
                times.iter().map(|t| r3(*t).to_string()).collect::<Vec<_>>().join(", ")
            ),
        };
        content.push(json!({"type": "text", "text": line}));
        content.push(json!({"type": "image", "data": image.data, "mimeType": image.mime_type}));
    }
    let mut spent = Room { frames: shown.len(), sound: 0., bytes };
    if let Some((wav, seconds)) = audio {
        let data = base64::engine::general_purpose::STANDARD.encode(&wav);
        spent.sound = seconds;
        spent.bytes += data.len();
        content.push(json!({"type": "audio", "data": data, "mimeType": "audio/wav"}));
    }
    Ok(Watched { summary, content, spent })
}

/// The words said in the watched span, in its seconds, and a note when some
/// of it isn't known (a clip whose transcript is still being read).
fn said(target: &Target, plan: &Plan, ears: &mut dyn Ears) -> std::result::Result<(Vec<Word>, Option<String>), String> {
    match target.kind {
        Kind::Media => {
            let asset = target
                .request
                .asset
                .as_ref()
                .and_then(|a| a["id"].as_str())
                .filter(|id| !id.starts_with("file:"))
                .ok_or_else(|| "a file read by path isn't transcribed (import it to read what it says)".to_owned())?;
            ears.start(&[asset.to_owned()]);
            Ok((ears.words(asset)?, None))
        }
        Kind::Clip => {
            let timing = target.source.as_ref().and_then(|s| s.layer.as_ref()).ok_or("the clip's timing could not be read")?;
            let asset = target.request.asset.as_ref().and_then(|a| a["id"].as_str()).ok_or("the clip plays no media")?;
            ears.start(&[asset.to_owned()]);
            Ok((clip_words(&ears.words(asset)?, timing), None))
        }
        Kind::Composition => {
            let p = &target.request.snapshot.project;
            let clips: Vec<(String, String, LayerTiming)> = p["layers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|l| audible(l))
                .filter_map(|l| {
                    let request = MediaRequest {
                        operation: MediaOperation::SampleFrames,
                        snapshot: target.request.snapshot.clone(),
                        arguments: json!({"layerId": l["id"]}),
                        asset: None,
                        layer: Some(l.clone()),
                    };
                    let timing = media_tools::evaluated_layer(&request, None).ok()??;
                    let plays = timing.from < plan.end && timing.from + timing.duration > plan.start;
                    plays.then(|| (l["d"]["asset"].as_str().unwrap_or_default().to_owned(), timing.name.clone(), timing))
                })
                .collect();
            if clips.is_empty() {
                return Err("no clip that plays sound in this span".into());
            }
            let mut assets: Vec<String> = clips.iter().map(|(a, ..)| a.clone()).collect();
            assets.dedup();
            ears.start(&assets);
            let mut words = vec![];
            let mut unknown: Vec<(String, String)> = vec![];
            let mut known: std::collections::HashMap<String, std::result::Result<Vec<Word>, String>> = Default::default();
            for (asset, name, timing) in &clips {
                let read = known.entry(asset.clone()).or_insert_with(|| ears.words(asset));
                match read {
                    Ok(said) => words.extend(clip_words(said, timing)),
                    Err(why) => unknown.push((name.clone(), why.clone())),
                }
            }
            if unknown.len() == clips.len() {
                return Err(unknown.remove(0).1);
            }
            let note = (!unknown.is_empty()).then(|| {
                format!(
                    "what {} say{} isn't known yet ({})",
                    unknown.iter().map(|(n, _)| format!("“{n}”")).collect::<Vec<_>>().join(", "),
                    if unknown.len() == 1 { "s" } else { "" },
                    unknown[0].1
                )
            });
            Ok((words, note))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask() -> Ask {
        Ask { sound: true, ..Default::default() }
    }

    #[test]
    fn a_nine_second_clip_is_watched_at_three_frames_a_second() {
        let p = plan(Kind::Clip, "x", 0., 9., 1. / 30., &ask(), FRAMES_MAX).unwrap();
        assert_eq!(p.fps, 3.);
        assert_eq!(p.times.len(), 27);
        assert_eq!(&p.times[..3], &[0., 0.333, 0.667]);
        assert!(p.times.windows(2).all(|w| w[1] > w[0]));
        let p = plan(Kind::Clip, "x", 0., 9.03, 1. / 30., &ask(), FRAMES_MAX).unwrap();
        assert_eq!(p.times.len(), 28);
        assert!(*p.times.last().unwrap() <= 9.03 - 1. / 30. + 1e-9);
    }

    #[test]
    fn longer_spans_take_slower_rates_within_the_cap() {
        for (span, fps, n) in [(16., 3., 48), (20., 2., 40), (43.5, 1., 44), (60., 0.75, 45), (120., 1. / 3., 40)] {
            let p = plan(Kind::Composition, "c", 0., span, 1. / 30., &ask(), FRAMES_MAX).unwrap();
            assert_eq!(p.fps, (fps * 1000_f64).round() / 1000., "{span}");
            assert_eq!(p.times.len(), n, "{span}");
        }
        let sheets = plan(Kind::Composition, "c", 0., 43.5, 1. / 30., &ask(), SHEET_FRAMES_MAX).unwrap();
        assert!(sheets.times.len() <= SHEET_FRAMES_MAX);
        assert_eq!(sheets.fps, 0.5);
    }

    #[test]
    fn an_asked_rate_over_the_cap_is_brought_down_and_said() {
        let a = Ask { fps: Some(8.), ..ask() };
        let p = plan(Kind::Media, "m", 0., 30., 1. / 25., &a, FRAMES_MAX).unwrap();
        assert_eq!(p.times.len(), FRAMES_MAX);
        assert!(p.capped.as_deref().unwrap().contains("8 fps would be 240 frames"), "{:?}", p.capped);
    }

    #[test]
    fn spans_outside_what_is_watched_say_its_range() {
        let a = Ask { start: Some(2.), end: Some(20.), ..ask() };
        let e = plan(Kind::Clip, "IMG_6476.MOV", 3.2, 12., 1. / 30., &a, FRAMES_MAX).unwrap_err();
        assert!(e.message.contains("“IMG_6476.MOV” plays 3.2–12 s (composition time)"), "{}", e.message);
        let a = Ask { start: Some(5.), end: Some(4.), ..ask() };
        assert!(plan(Kind::Media, "m", 0., 10., 0.04, &a, FRAMES_MAX).unwrap_err().message.contains("not after start"));
        let e = plan(Kind::Media, "m", 0., 3600., 0.04, &ask(), FRAMES_MAX).unwrap_err();
        assert!(e.message.contains("watch it in parts"), "{}", e.message);
    }

    #[test]
    fn options_are_checked_with_their_units() {
        assert_eq!(Ask::parse(&json!({})).unwrap(), Ask { sound: true, ..Default::default() });
        let a = Ask::parse(&json!({"start": 1.5, "end": 4, "fps": 2, "width": 1024, "sound": false})).unwrap();
        assert_eq!(a, Ask { start: Some(1.5), end: Some(4.), fps: Some(2.), width: Some(1024), sound: false });
        assert!(Ask::parse(&json!({"fps": 30})).unwrap_err().message.contains("at most 8"));
        assert!(Ask::parse(&json!({"width": 4000})).unwrap_err().message.contains("160–1536"));
        assert!(Ask::parse(&json!({"start": -1})).unwrap_err().message.contains("start is seconds"));
        assert!(Ask::parse(&json!({"sound": "yes"})).unwrap_err().message.contains("true or false"));
    }

    #[test]
    fn frames_keep_the_picture_shape() {
        assert_eq!(frame_size((1920., 1080.), None), (768, 432));
        assert_eq!(frame_size((1080., 1920.), None), (432, 768));
        assert_eq!(frame_size((1920., 1080.), Some(1024)), (1024, 576));
        assert_eq!(frame_size((1080., 1920.), Some(1536)), (864, 1536));
        assert_eq!(sheet_columns(9. / 16.), 4);
        assert_eq!(sheet_columns(16. / 9.), 2);
    }

    #[test]
    fn the_wav_is_standard_pcm() {
        let bytes = wav(&[0., 1., -1., 0.5], 16_000);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 8);
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), 1, "mono");
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 8);
        assert_eq!(i16::from_le_bytes(bytes[46..48].try_into().unwrap()), 32767);
        assert_eq!(i16::from_le_bytes(bytes[48..50].try_into().unwrap()), -32767);
    }

    #[test]
    fn words_become_lines_at_sentences_and_pauses() {
        let w = |t: &str, a: f64, b: f64| Word { text: t.into(), start: a, end: b, speaker: None };
        let words = [
            w("Can", 0.5, 0.7),
            w("I", 0.7, 0.8),
            w("borrow", 0.8, 1.1),
            w("it?", 1.1, 1.4),
            w("Sure.", 1.6, 1.9),
            w("Here", 3.0, 3.2),
            w("you", 3.2, 3.3),
            w("go", 3.3, 3.5),
        ];
        let l = lines(&words, 0., 10.);
        assert_eq!(l.len(), 3);
        assert_eq!(l[0]["text"], "Can I borrow it?");
        assert_eq!(l[2], json!({"start": 3.0, "end": 3.5, "text": "Here you go"}));
        assert_eq!(lines(&words, 1.5, 2.), vec![json!({"start": 1.6, "end": 1.9, "text": "Sure."})]);
    }

    #[test]
    fn a_clips_words_land_where_it_plays_them() {
        let w = |t: &str, a: f64, b: f64| Word { text: t.into(), start: a, end: b, speaker: None };
        // Source 10–14 s plays at composition 2–6 s.
        let timing = LayerTiming {
            id: "L1".into(),
            name: "IMG".into(),
            from: 2.,
            duration: 4.,
            constant: true,
            samples: vec![[2., 10.], [6., 14.]],
            source_start: 10.,
            source_end: 14.,
        };
        let words = [w("before", 8., 9.), w("hello", 10.5, 11.), w("edge", 13.8, 14.5), w("after", 15., 16.)];
        let got = clip_words(&words, &timing);
        assert_eq!(got.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["hello", "edge"]);
        assert_eq!((got[0].start, got[0].end), (2.5, 3.));
        assert!((got[1].start - 5.8).abs() < 1e-9 && (got[1].end - 6.).abs() < 1e-9);
    }

    #[test]
    fn a_label_names_the_span_its_frames_and_what_was_heard() {
        assert_eq!(label("IMG_6476.MOV", 0., 9.03, Some(27), "sound"), "IMG_6476.MOV 0:00–0:09 · 27 frames · with sound");
        assert_eq!(label("ENT", 0., 43.5, Some(22), "transcript"), "ENT 0:00–0:44 · 22 frames · with transcript");
        assert_eq!(label("bed.wav", 0., 30., None, "nothing"), "bed.wav 0:00–0:30 · no picture · no sound");
        assert_eq!(label("talk.mov", 200., 300., Some(0), "sound"), "talk.mov 3:20–5:00 · 0 frames · with sound");
        assert_eq!(clock(61.234, true), "1:01.23");
    }

    #[test]
    fn rooms_add_and_run_out() {
        let room = Room::script(Layout::Frames);
        let spent = Room { frames: 90, sound: 200., bytes: 1 << 20 };
        let left = room.less(spent);
        assert_eq!((left.frames, left.sound), (6, 40.));
        assert_eq!(left.less(spent).frames, 0);
        assert_eq!(Room::NONE.plus(spent), spent);
        assert_eq!(Room::script(Layout::Sheets).frames, SCRIPT_SHEET_FRAMES_MAX);
    }
}
