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

use crate::media_tools::{self, Frame, FrameRequest, MediaSource, SheetOutput, SheetRequest, Sound, SoundRequest, Stop, Voice};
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
/// cells), images (a sheet is one), seconds of sound and bytes of image and
/// sound data. Twelve sheets (at most about 1,500 tokens each to Claude)
/// keep a result inside Claude Code's default 25,000-token tool output with
/// room for its text; sixteen upright ones didn't. A composition sheet that
/// comes back with a finished prefix leaves the rest to another sheet, so
/// sheets are counted as well as frames.
pub const SCRIPT_FRAMES_MAX: usize = 96;
pub const SCRIPT_SHEET_FRAMES_MAX: usize = 48;
pub const SCRIPT_SHEETS_MAX: usize = 12;
pub const SCRIPT_SOUND_SECONDS_MAX: f64 = 240.;
pub const SCRIPT_BYTES_MAX: usize = 40 << 20;
/// The most sound one conversation's watches hand its model (s). OpenAI
/// refuses a request carrying more than 64 MiB of decoded sound, earlier
/// turns and tool results included, and Codex 0.169 doesn't recover from
/// that; twelve minutes stay well inside it. Each watch takes its sound
/// from the conversation's count before reading it, so two watches (in one
/// script, or on two connections) never pass it; past it, what was said.
pub const CONVERSATION_SOUND_SECONDS_MAX: f64 = 720.;
/// Sheets one watch hands back.
pub const SHEETS_MAX: usize = SHEET_FRAMES_MAX / SHEET_CELLS;
/// Frames rendered or decoded at a time: a watch stops between them when
/// its script is stopped or out of time.
const FRAME_BATCH: usize = 16;
/// The voice check's window (s): a span shorter than one is never called
/// speechless (no window of it can hold a word that short).
const VOICE_WINDOW: f64 = 1.6;
/// Transcriptions one watch starts (the media heard longest in its span);
/// any other media's words are read only when already kept.
pub const WATCH_TRANSCRIBES: usize = 3;
/// Media played faster than this says no words (a remap's jump, a whip).
const WORDS_SPEED_MAX: f64 = 8.;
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
    /// The most images one watch hands back.
    pub fn images_cap(self) -> usize {
        match self {
            Self::Frames => FRAMES_MAX,
            Self::Sheets => SHEETS_MAX,
        }
    }
    /// The most images one script's watches hand back.
    pub fn script_images(self) -> usize {
        match self {
            Self::Frames => SCRIPT_FRAMES_MAX,
            Self::Sheets => SCRIPT_SHEETS_MAX,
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
/// `Err` why not, each in a line the summary carries), whether what was
/// said is worth waiting for (a model that doesn't hear, or may not), and
/// the seconds of sound its conversation still takes for this watch.
#[derive(Clone, Debug, PartialEq)]
pub struct Viewer {
    pub layout: Layout,
    pub hears: std::result::Result<String, String>,
    pub reads: bool,
    pub sound_left: f64,
}

/// What one script's watches may still hand back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub frames: usize,
    pub images: usize,
    pub sound: f64,
    pub bytes: usize,
}
impl Room {
    /// A script's whole room.
    pub fn script(layout: Layout) -> Self {
        Self {
            frames: layout.script_cap(),
            images: layout.script_images(),
            sound: SCRIPT_SOUND_SECONDS_MAX,
            bytes: SCRIPT_BYTES_MAX,
        }
    }
    /// What is left after `spent`.
    pub fn less(self, spent: Room) -> Self {
        Self {
            frames: self.frames.saturating_sub(spent.frames),
            images: self.images.saturating_sub(spent.images),
            sound: (self.sound - spent.sound).max(0.),
            bytes: self.bytes.saturating_sub(spent.bytes),
        }
    }
    pub fn plus(self, more: Room) -> Self {
        Self {
            frames: self.frames + more.frames,
            images: self.images + more.images,
            sound: self.sound + more.sound,
            bytes: self.bytes + more.bytes,
        }
    }
    pub const NONE: Self = Self { frames: 0, images: 0, sound: 0., bytes: 0 };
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
            // Faster than it can watch is watched as fast as it can: the
            // result says the rate.
            v => Some(
                v.as_f64()
                    .filter(|f| f.is_finite() && *f > 0.)
                    .map(|f| f.min(FPS_MAX))
                    .ok_or_else(|| Error::invalid(format!("pm.watch: fps is frames a second, above 0; got {v}.")))?,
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
    /// Why it has no sound to listen to (none: listen; whether a clip or
    /// the composition plays any is the mix's to say).
    pub silent: Option<String>,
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
            silent: None,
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
    let probe = engine.probe(&request, &source)?;
    // A file Interpret Footage conforms to another rate plays faster or
    // slower: its seconds here are the ones it plays, as its frames and
    // sound are.
    let speed = conformed_speed(&source.asset, media_tools::rate(&probe));
    let duration = media_tools::duration(&source, &probe)? / speed;
    source.duration = source.duration.map(|d| d / speed);
    source.layer = media_tools::evaluated_layer(&request, source.duration)?;
    let frame = 1. / (media_tools::rate(&probe) * speed);
    let picture = media_tools::size(&probe).ok();
    let asset_name = source.asset["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or(source.asset["id"].as_str())
        .or(request.arguments["path"].as_str().and_then(|p| p.rsplit('/').next()))
        .unwrap_or("the media")
        .to_owned();
    let silent = if probe.audio.is_empty() {
        Some("the media has no sound".to_owned())
    } else {
        let asset = source.asset["id"].as_str().unwrap_or_default();
        (tracks(p, asset) == Tracks::Off).then(|| "its audio tracks are all off".to_owned())
    };
    Ok(match (&source.layer, &layer) {
        (Some(l), Some(_)) => Target {
            kind: Kind::Clip,
            id: l.id.clone(),
            name: if l.name.is_empty() || l.name == l.id { asset_name } else { l.name.clone() },
            from: l.from,
            to: l.from + l.duration,
            frame,
            picture,
            silent,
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
            silent,
            source: Some(source.clone()),
            request,
        },
    })
}

/// How many times its own speed Interpret Footage plays a file: the rate it
/// conforms the file to over the file's own (`native`), 1 without one.
fn conformed_speed(asset: &Value, native: f64) -> f64 {
    let interpret = &asset["interpret"];
    let pair = |v: &Value| Some(v.get(0)?.as_f64()? / v.get(1)?.as_f64()?);
    let conformed = pair(&interpret["frameRateRational"]).or(interpret["frameRate"].as_f64()).or_else(|| pair(&interpret["frameRate"]));
    match conformed {
        Some(c) if c.is_finite() && c > 0. && native > 0. && (c / native - 1.).abs() > 1e-6 => c / native,
        _ => 1.,
    }
}

/// Which of its audio tracks media plays: an asset listing them
/// (`audioStreams`) plays those not off; one without the list plays the
/// file's main track, the one its transcript reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tracks {
    All,
    Some,
    Off,
}
pub fn tracks(project: &Value, asset: &str) -> Tracks {
    let Some(list) = project["assets"][asset]["audioStreams"].as_array() else {
        return Tracks::All;
    };
    match list.iter().filter(|s| s["on"] != false).count() {
        0 => Tracks::Off,
        on if on == list.len() => Tracks::All,
        _ => Tracks::Some,
    }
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
    /// Stopped before every frame planned was drawn.
    pub stopped: bool,
    /// What the composition holds and the frames leave out, each named.
    pub left_out: Vec<String>,
}
impl Seen {
    fn leave_out(&mut self, named: impl IntoIterator<Item = String>) {
        for what in named {
            if !self.left_out.contains(&what) {
                self.left_out.push(what);
            }
        }
    }
}

/// Renders (the composition) or decodes (a clip, media) the planned frames,
/// one image a frame or four to a sheet, at most `images` of them; it stops
/// when `stop` says so, the engine's drawing too, with the frames drawn by
/// then.
pub fn frames(
    engine: &dyn EngineHook,
    target: &Target,
    plan: &Plan,
    layout: Layout,
    width: Option<u32>,
    images: usize,
    stop: &Stop,
) -> Result<Seen> {
    let Some(picture) = target.picture else {
        return Ok(Seen::default());
    };
    let snapshot = &target.request.snapshot;
    // A clip's frames read the source second the evaluator gives each
    // composition second (never one interpolated across a remap's jump).
    let sources = if target.kind == Kind::Clip { Some(clip_sources(target, &plan.times)?) } else { None };
    let cell = |i: usize| Frame {
        source: sources.as_ref().map_or(plan.times[i], |s| s[i]),
        composition: sources.as_ref().map(|_| plan.times[i]),
        since: None,
    };
    let mut seen = Seen::default();
    match layout {
        Layout::Frames => {
            let (w, h) = frame_size(picture, width);
            let count = plan.times.len().min(images);
            for batch in (0..count).collect::<Vec<_>>().chunks(FRAME_BATCH) {
                if stop.now() {
                    seen.stopped = true;
                    break;
                }
                let times: Vec<f64> = batch.iter().map(|i| plan.times[*i]).collect();
                // Stopped, an engine hands back the frames it finished (in
                // order), or fails.
                let drawn: Result<Vec<Image>> = if target.kind == Kind::Composition {
                    engine
                        .capture_snapshot_until(
                            &CaptureRequest {
                                project_id: snapshot.project_id.clone(),
                                revision: snapshot.revision,
                                times: times.clone(),
                                width: w,
                            },
                            snapshot,
                            stop,
                        )
                        .and_then(|out| {
                            seen.leave_out(out["leftOut"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
                            out["images"]
                                .as_array()
                                .filter(|a| a.len() == times.len() || (stop.now() && a.len() < times.len()))
                                .ok_or_else(|| Error::invalid("The composition did not render every frame watched."))?
                                .iter()
                                .map(|url| data_url(url.as_str().unwrap_or_default()))
                                .collect()
                        })
                } else {
                    let source = target.source.clone().ok_or_else(|| Error::invalid("pm.watch: no media to read."))?;
                    engine
                        .sample(&FrameRequest {
                            request: target.request.clone(),
                            source,
                            frames: batch.iter().map(|i| cell(*i)).collect(),
                            width: w,
                            height: h,
                            stop: stop.clone(),
                        })
                        .and_then(|images| {
                            if images.len() == times.len() || (stop.now() && images.len() < times.len()) {
                                Ok(images)
                            } else {
                                Err(Error::invalid("The media did not decode every frame watched."))
                            }
                        })
                };
                let cut = stop.now();
                let pngs = match drawn {
                    Ok(pngs) => pngs,
                    Err(_) if cut => vec![],
                    Err(e) => return Err(e),
                };
                for (t, png) in times.iter().zip(pngs) {
                    let (jpeg, size) = to_jpeg(&png)?;
                    seen.size = size;
                    seen.images.push((vec![*t], jpeg));
                }
                if cut {
                    seen.stopped = true;
                    break;
                }
            }
        }
        Layout::Sheets => {
            let aspect = picture.0 / picture.1.max(1.);
            let mut from = 0;
            while from < plan.times.len() && seen.images.len() < images && !seen.stopped {
                if stop.now() {
                    seen.stopped = true;
                    break;
                }
                let starts = (from..plan.times.len()).step_by(SHEET_CELLS).take(images - seen.images.len());
                let sheets: Vec<SheetRequest> = starts
                    .map(|first| {
                        let count = (plan.times.len() - first).min(SHEET_CELLS);
                        let mut sheet = media_tools::plan_sheet(count, aspect, Some(sheet_columns(aspect).min(count)));
                        if let Some(w) = width.filter(|w| *w < sheet.cell_width) {
                            sheet.cell_height = ((f64::from(sheet.cell_height) * f64::from(w) / f64::from(sheet.cell_width) / 2.).round().max(1.) * 2.) as u32;
                            sheet.cell_width = w;
                        }
                        SheetRequest {
                            request: target.request.clone(),
                            source: target.source.clone(),
                            cells: (first..first + count).map(cell).collect(),
                            plan: sheet,
                            stop: stop.clone(),
                        }
                    })
                    .collect();
                // The composition's sheets are one look; it may come back
                // with those finished, and the rest take another.
                let sheets = if target.kind == Kind::Composition { &sheets[..] } else { &sheets[..1] };
                let drawn = if target.kind == Kind::Composition {
                    engine.composition_sheets(sheets)
                } else {
                    engine.sheet(&sheets[0]).map(|image| vec![SheetOutput { image, completed: sheets[0].cells.len(), left_out: vec![] }])
                };
                let cut = stop.now();
                let drawn = match drawn {
                    Ok(drawn) if !drawn.is_empty() => drawn,
                    Err(_) if cut => vec![],
                    Ok(_) => return Err(Error::invalid("The composition did not render every frame watched.")),
                    Err(e) => return Err(e),
                };
                for (request, sheet) in sheets.iter().zip(drawn) {
                    let done = sheet.completed.clamp(1, request.cells.len());
                    seen.leave_out(sheet.left_out);
                    let (jpeg, _) = to_jpeg(&sheet.image)?;
                    seen.images.push((plan.times[from..from + done].to_vec(), jpeg));
                    seen.size = (request.plan.cell_width, request.plan.cell_height);
                    from += done;
                    if done < request.cells.len() {
                        break;
                    }
                }
                seen.stopped = cut;
            }
        }
    }
    Ok(seen)
}

/// The source second a clip shows at each composition second in `times`,
/// as the evaluator reads it there.
fn clip_sources(target: &Target, times: &[f64]) -> Result<Vec<f64>> {
    let p = &target.request.snapshot.project;
    let index = p["layers"]
        .as_array()
        .and_then(|layers| layers.iter().position(|l| l["id"] == target.id.as_str()))
        .ok_or_else(|| Error::invalid("pm.watch: the clip's timing could not be read."))?;
    let mut evaluation = crate::inspection::Evaluation::new(p);
    times
        .iter()
        .map(|t| {
            evaluation
                .query("sourceTime", index, *t, json!({"retiming": "legacy"}))?
                .as_f64()
                .filter(|s| s.is_finite())
                .map(|s| s.max(0.))
                .ok_or_else(|| Error::invalid("pm.watch: the clip's timing could not be read."))
        })
        .collect()
}

/// Why a watch stopped mid-way hands back no sound.
const STOPPED_SOUND: &str = "the watch was stopped (the script's Stop or its time) before it finished, so it hands back no sound";

/// An error when the script was stopped or ran out of time.
fn stopped(stop: &Stop) -> Result<()> {
    if stop.now() {
        return Err(Error::invalid("pm.watch stopped: the script was stopped or ran out of time."));
    }
    Ok(())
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

/// Whether a span's sound sounds anywhere: a sample at or over the level
/// its silence is measured under (−50 dBFS).
fn sounds(sound: &Sound) -> bool {
    let quiet = 10f32.powf(-50. / 20.);
    sound.samples.iter().any(|v| v.abs() >= quiet)
}

/// The span's sound at [`SOUND_RATE`], with its facts and the clips heard.
pub fn listen(engine: &dyn EngineHook, target: &Target, plan: &Plan, stop: &Stop) -> Result<Sound> {
    let sound = engine.sound(&SoundRequest {
        request: target.request.clone(),
        start: plan.start,
        end: plan.end,
        rate: SOUND_RATE,
        stop: stop.clone(),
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

/// The words a voice plays, at the span's seconds it plays them: each
/// stretch of its media it plays (forward, backward, again after a remap
/// goes back) gives its words there, a word cut by an edge in part. Media
/// it rushes past (a jump, faster than [`WORDS_SPEED_MAX`]) or holds still
/// says nothing.
pub fn voice_words(words: &[Word], voice: &Voice) -> Vec<Word> {
    let mut sorted: Vec<&Word> = words.iter().collect();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let longest = sorted.iter().map(|w| w.end - w.start).fold(0., f64::max);
    let mut out = vec![];
    for run in &voice.runs {
        // (word, start, end) in the span's seconds, a piece per stretch.
        let mut pieces: Vec<(usize, f64, f64)> = vec![];
        for pair in run.windows(2) {
            let ([t0, m0], [t1, m1]) = (pair[0], pair[1]);
            let speed = (m1 - m0) / (t1 - t0);
            if t1 - t0 <= 1e-9 || speed.abs() < 1e-6 || speed.abs() > WORDS_SPEED_MAX {
                continue;
            }
            let (lo, hi) = (m0.min(m1), m0.max(m1));
            let at = |m: f64| t0 + (m - m0) / speed;
            let past = sorted.partition_point(|w| w.start < hi);
            for i in (0..past).rev() {
                let w = sorted[i];
                if w.start + longest <= lo {
                    break;
                }
                let (a, b) = (w.start.max(lo), w.end.min(hi));
                if b > a {
                    let (x, y) = (at(a), at(b));
                    pieces.push((i, x.min(y), x.max(y)));
                }
            }
        }
        pieces.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut merged: Vec<(usize, f64, f64)> = vec![];
        for (i, a, b) in pieces {
            match merged.last_mut() {
                Some(last) if last.0 == i && a <= last.2 + 1e-6 => last.2 = last.2.max(b),
                _ => merged.push((i, a, b)),
            }
        }
        out.extend(
            merged
                .into_iter()
                .filter(|(_, a, b)| b - a > 1e-3)
                .map(|(i, a, b)| Word { start: a, end: b, ..sorted[i].clone() }),
        );
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// Seconds of `start`–`end` a voice sounds.
fn sounding(voice: &Voice, start: f64, end: f64) -> f64 {
    voice
        .runs
        .iter()
        .filter_map(|run| Some((run.first()?[0], run.last()?[0])))
        .map(|(a, b)| (b.min(end) - a.max(start)).max(0.))
        .sum()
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
    // What the transcript leaves out (with nothing heard, its why says so).
    if let Some(note) = summary["transcriptNote"].as_str().filter(|_| summary["heard"] != "nothing") {
        out.push(format!("Transcript: {}.", note.trim_end_matches('.')));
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
        "unheard" => "nothing heard",
        _ => "no sound",
    };
    let frames = match frames {
        None => "no picture".to_owned(),
        Some(1) => "1 frame".to_owned(),
        Some(n) => format!("{n} frames"),
    };
    format!("{name} {}–{} · {frames} · {heard}", clock(start, false), clock(end, false))
}

/// Transcripts, read for a watch (kept by the session): each a window of a
/// media file, `[start, end]` in its own seconds.
pub trait Ears {
    /// Starts reading what `reads` say: jobs that keep going after the
    /// watch, so a later watch finds them done.
    fn start(&mut self, _reads: &[(String, [f64; 2])]) {}
    /// What media `asset` says in `window` (its own seconds): waiting a
    /// while for it (`wait`), or only a read already kept. `Err` says why
    /// it isn't known.
    fn words(&mut self, asset: &str, window: [f64; 2], wait: bool) -> std::result::Result<Vec<Word>, String>;
    /// Takes up to `seconds` of the conversation's sound as the watch packs
    /// it: what it may hand back (all of it, with no count to keep).
    fn take_sound(&mut self, seconds: f64) -> f64 {
        seconds
    }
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

/// Watches what `args` names for `viewer`, within `room`; stops between
/// its steps when `stop` says so.
pub fn watch(
    engine: &dyn EngineHook,
    snapshot: &FrozenProject,
    args: &Value,
    viewer: &Viewer,
    room: Room,
    ears: &mut dyn Ears,
    stop: &Stop,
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
    let images = viewer.layout.images_cap().min(room.images);
    stopped(stop)?;
    // Its frames are drawn while its sound is read, and what was said starts
    // being transcribed as soon as the sound names the clips: the three take
    // as long as the slowest.
    let (seen, listened) = std::thread::scope(|threads| {
        let drawing = threads.spawn(|| {
            if plan.times.is_empty() || images == 0 {
                return Ok(Seen::default());
            }
            frames(engine, &target, &plan, viewer.layout, ask.width, images, stop)
        });
        let listened = (ask.sound && target.silent.is_none()).then(|| listen(engine, &target, &plan, stop));
        if let Some(Ok(sound)) = &listened
            && (viewer.reads || viewer.hears.is_err())
            && !(sound.speech.is_empty() && plan.end - plan.start >= VOICE_WINDOW)
            && !stop.now()
            && let Ok(asked) = Asked::of(&target, &plan, &sound.voices, true)
        {
            asked.start(ears);
        }
        (drawing.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)), listened)
    });
    let mut seen = seen?;
    left.append(&mut seen.left_out);
    // Stopped (the script's Stop, its time running out) after it began: it
    // hands back what it took by then, marked partial.
    let mut cut_off = seen.stopped;
    let drawn: usize = seen.images.iter().map(|(t, _)| t.len()).sum();
    if drawn < plan.times.len() {
        let whose = if seen.stopped {
            "the script was stopped or ran out of time while it watched".into()
        } else if room.images < viewer.layout.images_cap() {
            format!(
                "this script's result holds no more images (at most {SCRIPT_SHEETS_MAX} sheets from its watches and 16 images in all, pm.show's included); watch the rest in the next script"
            )
        } else {
            format!("a watch hands back at most {SHEETS_MAX} sheets; watch the rest with start and end")
        };
        left.push(format!("{} of {} frames: {whose}", plan.times.len() - drawn, plan.times.len()));
    }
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

    // Its sound: read once, for the facts, the clips it plays (what was
    // said comes from those) and, for a model that hears, itself.
    let span = (plan.end - plan.start).max(0.);
    let mut sound: Option<Sound> = None;
    let mut no_sound: Option<String> = None;
    let mut unread = false;
    let mut silent_clip = false;
    if !ask.sound {
        no_sound = Some("sound: false was asked".into());
    } else if let Some(why) = &target.silent {
        no_sound = Some(why.clone());
    } else if cut_off || stop.now() {
        cut_off = true;
        no_sound = Some(STOPPED_SOUND.into());
    } else {
        match listened.expect("read beside the frames") {
            // Whether there is sound is the mix's to say: one that sounds
            // where the mixer names none of its clips is still heard.
            Ok(s) if s.voices.is_empty() && target.kind != Kind::Media && !sounds(&s) => {
                no_sound = Some(
                    if target.kind == Kind::Composition {
                        "nothing in the composition plays sound here"
                    } else {
                        "the clip plays no sound of its own (its sound is off, muted, or on a separate audio layer)"
                    }
                    .into(),
                );
                silent_clip = target.kind == Kind::Clip;
            }
            Ok(s) => sound = Some(s),
            Err(e) => {
                unread = true;
                no_sound = Some(format!("its sound couldn't be read ({})", e.message.trim_end_matches('.')));
            }
        }
    }
    // A clip silent in the cut whose file sounds where it plays: what its
    // file holds there is said, its words too, unheard in the cut.
    let mut silent_file: Option<&str> = None;
    if silent_clip && !cut_off {
        let file = fallback_voices(&target, &plan);
        let window = file.iter().flat_map(|v| v.runs.iter().flatten()).fold(None, |w: Option<[f64; 2]>, [_, m]| {
            Some(w.map_or([*m, *m], |[a, b]| [a.min(*m), b.max(*m)]))
        });
        if let Some([a, b]) = window.filter(|[a, b]| b - a >= 0.05) {
            let request = MediaRequest { layer: None, arguments: json!({}), ..target.request.clone() };
            let read = engine.sound(&SoundRequest { request, start: a, end: b, rate: SOUND_RATE, stop: stop.clone() });
            cut_off |= stop.now();
            if let (Ok(f), false) = (read, cut_off) {
                silent_file = if !f.speech.is_empty() {
                    Some("speech")
                } else if sounds(&f) {
                    Some("sound")
                } else {
                    None
                };
            }
        }
        if let (Some(what), Some(why)) = (silent_file, no_sound.as_mut()) {
            why.push_str(&format!(
                "; its file has {what} where the clip plays, unheard in the cut{}",
                if what == "speech" { " (what it says is the transcript)" } else { "" }
            ));
        }
    }
    let mut audio: Option<(Vec<u8>, f64)> = None;
    let mut cut: Option<String> = None;
    if let Some(s) = &sound {
        match &viewer.hears {
            Err(why) => no_sound = Some(why.clone()),
            Ok(_) => {
                // The tightest of what a watch, the script and the
                // conversation still hand back.
                let limits = [
                    (SOUND_SECONDS_MAX, format!("a watch hands back at most {SOUND_SECONDS_MAX} s of sound")),
                    (room.sound, format!("one script's watches hand back at most {SCRIPT_SOUND_SECONDS_MAX} s of sound")),
                    (
                        viewer.sound_left,
                        format!(
                            "this conversation hears at most {} minutes of sound before its requests fail (a new thread hears again)",
                            CONVERSATION_SOUND_SECONDS_MAX / 60.
                        ),
                    ),
                ];
                let (most, why) = limits.iter().fold((f64::INFINITY, ""), |(m, w), (limit, why)| if *limit < m { (*limit, why.as_str()) } else { (m, w) });
                let seconds = span.min(most.max(0.));
                let n = ((seconds * f64::from(s.rate)).round() as usize).min(s.samples.len());
                let heard_all = || {
                    format!(
                        "this conversation already heard {} minutes of sound, the most one holds before its requests fail; a new thread hears again",
                        CONVERSATION_SOUND_SECONDS_MAX / 60.
                    )
                };
                if seconds < 0.05 || n == 0 {
                    no_sound = Some(if viewer.sound_left < room.sound.min(SOUND_SECONDS_MAX) {
                        heard_all()
                    } else {
                        format!("this script already handed back {SCRIPT_SOUND_SECONDS_MAX} s of sound, the most one script does")
                    });
                } else if bytes + (44 + 2 * n) * 4 / 3 > room.bytes {
                    no_sound = Some(format!("one script hands back at most {} MB of pictures and sound", SCRIPT_BYTES_MAX >> 20));
                } else {
                    // Taken from the conversation's count as it is packed: a
                    // watch of another of its connections may have taken
                    // some since this one began.
                    let wanted = n as f64 / f64::from(s.rate);
                    let granted = ears.take_sound(wanted);
                    let (n, why) = if granted + 1e-9 < wanted {
                        (((granted * f64::from(s.rate)).floor() as usize).min(n), limits[2].1.as_str())
                    } else {
                        (n, why)
                    };
                    if n == 0 {
                        no_sound = Some(heard_all());
                    } else {
                        let seconds = n as f64 / f64::from(s.rate);
                        if seconds + 0.05 < span {
                            cut = Some(format!("sound past {} s: {why}", ((plan.start + seconds) * 100.).round() / 100.));
                        }
                        audio = Some((wav(&s.samples[..n], s.rate), seconds));
                    }
                }
            }
        }
    }
    let heard_whole = audio.as_ref().is_some_and(|(_, seconds)| seconds + 0.05 >= span);

    // What was said: the transcripts (kept per media file) of the clips it
    // plays, where it plays them. Waited for when the model won't hear the
    // whole span itself, unless the span holds no speech.
    let mut transcript: Vec<Value> = vec![];
    let mut transcript_note: Option<String> = None;
    let voices: Vec<Voice> = match &sound {
        Some(s) if !s.voices.is_empty() => s.voices.clone(),
        Some(_) => fallback_voices(&target, &plan),
        None if unread && target.kind != Kind::Composition => fallback_voices(&target, &plan),
        None if silent_file == Some("speech") => fallback_voices(&target, &plan),
        None => vec![],
    };
    if cut_off {
        transcript_note = Some("what was said wasn't read: the watch was stopped".into());
    } else if !voices.is_empty() {
        let speechless = sound.as_ref().is_some_and(|s| s.speech.is_empty()) && span >= VOICE_WINDOW;
        let wait = (viewer.reads || !heard_whole) && !speechless;
        let heard = said(&target, &plan, &voices, ears, wait);
        cut_off |= stop.now();
        match heard {
            Ok((words, note)) => {
                transcript = lines(&words, plan.start, plan.end);
                transcript_note = note.or_else(|| {
                    transcript.is_empty().then(|| if speechless { "no speech heard" } else { "no words in this span" }.into())
                });
            }
            Err(_) if speechless => transcript_note = Some("no speech heard".into()),
            Err(note) => transcript_note = Some(note),
        }
    } else if unread {
        transcript_note = Some("what was said isn't known: its sound couldn't be read".into());
    } else if sound.is_some() {
        // A mix that sounds where the mixer names none of its clips.
        transcript_note = Some("what was said isn't known: which clips sound here couldn't be told".into());
    }
    if let Some(cut) = cut {
        left.push(format!(
            "{cut} (its facts cover the whole span{})",
            if transcript.is_empty() { "" } else { ", and the transcript what was said" }
        ));
    }

    if cut_off && audio.take().is_some() {
        no_sound = Some(STOPPED_SOUND.into());
    }
    let heard = if audio.is_some() {
        "sound"
    } else if !transcript.is_empty() {
        "transcript"
    } else {
        "nothing"
    };
    let listened = ask.sound && target.silent.is_none();
    let why = match heard {
        "sound" => viewer.hears.clone().unwrap_or_default(),
        "transcript" => no_sound.clone().unwrap_or_default(),
        _ => [no_sound.clone(), transcript_note.clone().filter(|_| listened)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("; "),
    };
    // Its words may still be on their way: that is not a clip with no sound.
    let row = if heard == "nothing" && listened { "unheard" } else { heard };
    let watched = label(&target.name, plan.start, plan.end, target.picture.map(|_| shown.len()), row);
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
    if cut_off {
        summary["partial"] = json!(true);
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
    let mut spent = Room { frames: shown.len(), images: seen.images.len(), sound: 0., bytes };
    if let Some((wav, seconds)) = audio {
        let data = base64::engine::general_purpose::STANDARD.encode(&wav);
        spent.sound = seconds;
        spent.bytes += data.len();
        content.push(json!({"type": "audio", "data": data, "mimeType": "audio/wav"}));
    }
    Ok(Watched { summary, content, spent })
}

/// Which media an asset record names: its file's fingerprint, else its
/// path (a relink changes it).
pub fn media_identity(asset: &Value) -> Option<String> {
    asset["fingerprint"].as_str().or_else(|| asset["sourcePath"].as_str()).map(str::to_owned)
}

/// What plays when the engine names nothing: media plays its own seconds,
/// a clip its timing's (what its sound would be, read when its sound
/// couldn't be): its samples inside the span, and where it plays at the
/// span's ends, read between the samples either side.
fn fallback_voices(target: &Target, plan: &Plan) -> Vec<Voice> {
    let asset = target.request.asset.as_ref().and_then(|a| a["id"].as_str()).unwrap_or_default().to_owned();
    let runs = match (target.kind, target.source.as_ref().and_then(|s| s.layer.as_ref())) {
        (Kind::Media, _) => vec![vec![[plan.start, plan.start], [plan.end, plan.end]]],
        (Kind::Clip, Some(timing)) => {
            let at = |t: f64| {
                timing.samples.windows(2).find(|p| p[0][0] <= t && t <= p[1][0]).map(|p| {
                    let ([t0, m0], [t1, m1]) = (p[0], p[1]);
                    [t, if t1 - t0 > 1e-9 { m0 + (m1 - m0) * (t - t0) / (t1 - t0) } else { m1 }]
                })
            };
            let inside = timing.samples.iter().copied().filter(|[t, _]| *t > plan.start + 1e-6 && *t < plan.end - 1e-6);
            vec![at(plan.start).into_iter().chain(inside).chain(at(plan.end)).collect()]
        }
        _ => return vec![],
    };
    vec![Voice { clip: (target.kind == Kind::Clip).then(|| target.id.clone()), name: target.name.clone(), asset, runs }]
}

/// The media a voice plays where it can say words, in its own seconds: a
/// window for each stretch it plays on at a speed words are read at (a
/// remap's jump or a hold ends one), with a second either side (a word over
/// an edge is read whole), to the tenth, the seconds it plays there, and
/// when it plays them.
fn media_windows(voice: &Voice) -> Vec<([f64; 2], f64, [f64; 2])> {
    let window = |(lo, hi, seconds, played): (f64, f64, f64, [f64; 2])| {
        ([((lo - 1.).max(0.) * 10.).floor() / 10., ((hi + 1.) * 10.).ceil() / 10.], seconds, played)
    };
    let mut out = vec![];
    for run in &voice.runs {
        let mut stretch: Option<(f64, f64, f64, [f64; 2])> = None;
        for pair in run.windows(2) {
            let ([t0, m0], [t1, m1]) = (pair[0], pair[1]);
            let speed = (m1 - m0) / (t1 - t0);
            if t1 - t0 <= 1e-9 || !speed.is_finite() || speed.abs() < 1e-6 || speed.abs() > WORDS_SPEED_MAX {
                out.extend(stretch.take().map(window));
                continue;
            }
            let (lo, hi, seconds, played) = stretch.get_or_insert((m0.min(m1), m0.max(m1), 0., [t0, t1]));
            (*lo, *hi, *seconds, played[1]) = (lo.min(m0.min(m1)), hi.max(m0.max(m1)), *seconds + t1 - t0, t1);
        }
        out.extend(stretch.take().map(window));
    }
    out
}

/// The most of their media a watch's transcriptions read: as much as three
/// voices playing its whole `span` at their own speed, a minute at least.
fn read_seconds_max(span: f64) -> f64 {
    (span * WATCH_TRANSCRIBES as f64).max(60.)
}

/// Whether what `asset` says can be read, or why not.
fn readable(project: &Value, asset: &str) -> std::result::Result<(), String> {
    if asset.is_empty() || asset.starts_with("file:") {
        return Err("a file read by path isn't transcribed (import it to read what it says)".into());
    }
    if tracks(project, asset) == Tracks::Some {
        return Err("it plays only some of its audio tracks and its transcript reads the file's main one (pm.media.transcribe)".into());
    }
    Ok(())
}

/// The reads that say what `voices` say in the watched span: only what they
/// play (windows of each file, those within 30 s of each other as one); a
/// watch that waits starts at most [`WATCH_TRANSCRIBES`] of them, those
/// heard longest first, reading at most [`read_seconds_max`] of their media.
struct Asked<'v> {
    /// The voices heard, and for how long.
    heard: Vec<(&'v Voice, f64)>,
    /// (asset, window, seconds heard).
    reads: Vec<(String, [f64; 2], f64)>,
    /// Each voice's reads, and when it plays what each of them holds.
    read_of: Vec<Vec<usize>>,
    plays: Vec<Vec<(usize, [f64; 2])>>,
    started: Vec<usize>,
    /// Those past `most` seconds of media.
    over: Vec<usize>,
    most: f64,
}
impl<'v> Asked<'v> {
    fn of(target: &Target, plan: &Plan, voices: &'v [Voice], wait: bool) -> std::result::Result<Self, String> {
        let project = &target.request.snapshot.project;
        // A clip whose file plays more than one audio stream is a voice for
        // each, on one time map: its words are said once.
        let mut heard: Vec<(&Voice, f64)> = vec![];
        for v in voices {
            let d = sounding(v, plan.start, plan.end);
            if d > 1e-3 && !heard.iter().any(|(h, _)| h.asset == v.asset && h.runs == v.runs) {
                heard.push((v, d));
            }
        }
        if heard.is_empty() {
            return Err(if target.kind == Kind::Composition { "no clip plays sound in this span" } else { "nothing plays sound in this span" }.into());
        }
        // The windows read, (asset, window, seconds heard), each file's in
        // order and those within 30 s of each other as one; and each voice's.
        let mut stretches: Vec<(usize, [f64; 2], f64, [f64; 2])> = vec![];
        for (i, (v, _)) in heard.iter().enumerate() {
            stretches.extend(media_windows(v).into_iter().map(|(window, seconds, played)| (i, window, seconds, played)));
        }
        stretches.sort_by(|a, b| heard[a.0].0.asset.cmp(&heard[b.0].0.asset).then(a.1[0].total_cmp(&b.1[0])));
        let mut reads: Vec<(String, [f64; 2], f64)> = vec![];
        let mut read_of: Vec<Vec<usize>> = vec![vec![]; heard.len()];
        // When each voice plays what each of its reads holds.
        let mut plays: Vec<Vec<(usize, [f64; 2])>> = vec![vec![]; heard.len()];
        for (i, window, seconds, played) in stretches {
            let asset = &heard[i].0.asset;
            if reads.last().is_some_and(|(a, w, _)| a == asset && window[0] <= w[1] + 30.) {
                let (_, w, total) = reads.last_mut().unwrap();
                w[1] = w[1].max(window[1]);
                *total += seconds;
            } else {
                reads.push((asset.clone(), window, seconds));
            }
            let k = reads.len() - 1;
            if !read_of[i].contains(&k) {
                read_of[i].push(k);
            }
            plays[i].push((k, played));
        }
        let mut longest: Vec<usize> = (0..reads.len()).filter(|k| readable(project, &reads[*k].0).is_ok()).collect();
        longest.sort_by(|a, b| reads[*b].2.total_cmp(&reads[*a].2));
        let most = read_seconds_max(plan.end - plan.start);
        let (mut started, mut over, mut left) = (vec![], vec![], most);
        for k in longest.into_iter().filter(|_| wait) {
            let seconds = reads[k].1[1] - reads[k].1[0];
            if started.len() == WATCH_TRANSCRIBES {
                break;
            } else if seconds > left {
                over.push(k);
            } else {
                left -= seconds;
                started.push(k);
            }
        }
        Ok(Self { heard, reads, read_of, plays, started, over, most })
    }
    /// Starts the transcriptions, those already running or kept left alone.
    fn start(&self, ears: &mut dyn Ears) {
        if !self.started.is_empty() {
            ears.start(&self.started.iter().map(|k| (self.reads[*k].0.clone(), self.reads[*k].1)).collect::<Vec<_>>());
        }
    }
}

/// The words said in the watched span, in its seconds: each voice's media's
/// words where it plays them, and a note when some of it isn't known. Only
/// what the voices play is read (windows of each file, those within 30 s of
/// each other read as one); a watch that waits (`wait`) starts at most
/// [`WATCH_TRANSCRIBES`] of them, those heard longest first, reading at most
/// [`read_seconds_max`] of their media.
fn said(target: &Target, plan: &Plan, voices: &[Voice], ears: &mut dyn Ears, wait: bool) -> std::result::Result<(Vec<Word>, Option<String>), String> {
    let asked = Asked::of(target, plan, voices, wait)?;
    asked.start(ears);
    let readable = |asset: &str| readable(&target.request.snapshot.project, asset);
    let Asked { heard, reads, read_of, plays, started, over, most } = asked;
    let mut known: std::collections::HashMap<usize, std::result::Result<Vec<Word>, String>> = Default::default();
    let mut words = vec![];
    let mut read_any = false;
    let mut unknown: Vec<(String, String)> = vec![];
    let mut gaps: Vec<[f64; 2]> = vec![];
    for (i, ((voice, _), ks)) in heard.iter().zip(&read_of).enumerate() {
        // One that plays too fast for words, or holds a frame, says none.
        read_any |= ks.is_empty();
        for k in ks {
            let read = known.entry(*k).or_insert_with(|| {
                readable(&voice.asset)?;
                let waits = started.contains(k);
                ears.words(&voice.asset, reads[*k].1, waits).map_err(|why| {
                    if !wait || waits {
                        why
                    } else if over.contains(k) {
                        format!("{why}; a watch transcribes at most {most:.0} s of its media")
                    } else {
                        format!("{why}; a watch starts at most {WATCH_TRANSCRIBES} transcriptions")
                    }
                })
            });
            match read {
                Ok(said) => {
                    read_any = true;
                    words.extend(voice_words(said, voice));
                }
                Err(why) => {
                    if !unknown.iter().any(|(n, _)| *n == voice.name) {
                        unknown.push((voice.name.clone(), why.clone()));
                    }
                    gaps.extend(plays[i].iter().filter(|(of, _)| of == k).map(|(_, [a, b])| [a.max(plan.start), b.min(plan.end)]));
                }
            }
        }
    }
    if !read_any {
        return Err(unknown.remove(0).1);
    }
    // Where it isn't known, each span once.
    gaps.retain(|[a, b]| b > a);
    gaps.sort_by(|p, q| p[0].total_cmp(&q[0]));
    let mut uncovered: Vec<[f64; 2]> = vec![];
    for [a, b] in gaps {
        match uncovered.last_mut() {
            Some(last) if a <= last[1] + 0.05 => last[1] = last[1].max(b),
            _ => uncovered.push([a, b]),
        }
    }
    let note = (!unknown.is_empty()).then(|| {
        format!(
            "what {} say{}{} isn't known yet ({})",
            unknown.iter().map(|(n, _)| format!("“{n}”")).collect::<Vec<_>>().join(", "),
            if unknown.len() == 1 { "s" } else { "" },
            if uncovered.is_empty() { String::new() } else { format!(" at {}", spans_text(&uncovered)) },
            unknown[0].1
        )
    });
    Ok((words, note))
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
        assert_eq!(Ask::parse(&json!({"fps": 30})).unwrap().fps, Some(FPS_MAX));
        assert!(Ask::parse(&json!({"fps": 0})).unwrap_err().message.contains("above 0"));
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

    fn voice(runs: Vec<Vec<[f64; 2]>>) -> Voice {
        Voice { clip: Some("L1".into()), name: "IMG".into(), asset: "a".into(), runs }
    }
    fn w(t: &str, a: f64, b: f64) -> Word {
        Word { text: t.into(), start: a, end: b, speaker: None }
    }
    fn said(got: &[Word]) -> Vec<(&str, f64, f64)> {
        let r3 = |t: f64| (t * 1000.).round() / 1000.;
        got.iter().map(|w| (w.text.as_str(), r3(w.start), r3(w.end))).collect()
    }

    #[test]
    fn a_clips_words_land_where_it_plays_them() {
        // Source 10–14 s plays at composition 2–6 s.
        let words = [w("before", 8., 9.), w("hello", 10.5, 11.), w("edge", 13.8, 14.5), w("after", 15., 16.)];
        let got = voice_words(&words, &voice(vec![vec![[2., 10.], [6., 14.]]]));
        assert_eq!(said(&got), [("hello", 2.5, 3.), ("edge", 5.8, 6.)]);
    }

    /// A remap that plays 10–12 s twice says its words twice, where each
    /// play has them; the jump back between the plays says nothing, and
    /// a hold says nothing either.
    #[test]
    fn words_a_remap_plays_twice_are_said_twice() {
        let words = [w("hello", 10.5, 11.), w("there", 11.2, 11.6)];
        // 20 samples a second, as the mix reads a remapped clip.
        let mut run = vec![];
        for k in 0..=80 {
            let t = k as f64 * 0.05;
            let m = if t <= 2. { 10. + t } else if t <= 2.05 { 12. - (t - 2.) / 0.05 * 2. } else if t < 3. { 10. + (t - 2.05) } else { 10.95 };
            run.push([t, m]);
        }
        let got = voice_words(&words, &voice(vec![run]));
        assert_eq!(said(&got), [("hello", 0.5, 1.), ("there", 1.2, 1.6), ("hello", 2.55, 3.)], "{got:?}");
    }

    /// Two clips of one take: each play of a word is its own, in span order.
    #[test]
    fn each_run_says_its_own_words() {
        let words = [w("one", 1., 1.4), w("two", 2., 2.4)];
        let got = voice_words(&words, &voice(vec![vec![[5., 2.], [6., 3.]], vec![[0., 0.], [3., 3.]]]));
        assert_eq!(said(&got), [("one", 1., 1.4), ("two", 2., 2.4), ("two", 5., 5.4)]);
    }

    fn composition() -> Target {
        Target {
            kind: Kind::Composition,
            id: "c".into(),
            name: "Main".into(),
            request: MediaRequest {
                operation: MediaOperation::ContactSheet,
                snapshot: FrozenProject { project_id: "p".into(), document_id: 1, revision: 1, project: std::sync::Arc::new(json!({"assets": {}})) },
                arguments: json!({"target": "composition"}),
                asset: None,
                layer: None,
            },
            source: None,
            from: 0.,
            to: 60.,
            frame: 1. / 30.,
            picture: Some((1920., 1080.)),
            silent: None,
        }
    }

    /// A remap that jumps from a file's first seconds to its hour mark
    /// reads the seconds it plays either side of the jump, not the hour
    /// between. A watch reads at most three times its span of media: a clip
    /// at 8x over a minute isn't transcribed, and the note says why, while
    /// another clip of that minute is.
    #[test]
    fn a_watch_reads_only_the_media_it_plays_and_a_bounded_amount() {
        #[derive(Default)]
        struct Asked {
            started: Vec<(String, [f64; 2])>,
        }
        impl Ears for Asked {
            fn start(&mut self, reads: &[(String, [f64; 2])]) {
                self.started.extend(reads.iter().cloned());
            }
            fn words(&mut self, asset: &str, window: [f64; 2], wait: bool) -> std::result::Result<Vec<Word>, String> {
                if wait { Ok(vec![w(asset, window[0] + 1., window[0] + 1.2)]) } else { Err("not transcribed yet".into()) }
            }
        }
        let target = composition();
        let voice = |name: &str, asset: &str, run: &[[f64; 2]]| Voice { clip: Some(name.into()), name: name.into(), asset: asset.into(), runs: vec![run.to_vec()] };
        let jump = voice("talk", "m", &[[0., 1.], [2.5, 3.5], [2.75, 3600.], [5., 3602.25]]);
        let mut ears = Asked::default();
        let plan = Plan { start: 0., end: 5., fps: 1., times: vec![], capped: None };
        let (words, note) = super::said(&target, &plan, &[jump], &mut ears, true).unwrap();
        assert_eq!(ears.started, [("m".into(), [0., 4.5]), ("m".into(), [3599., 3603.3])]);
        assert_eq!((said(&words), note), (vec![("m", 0., 0.2), ("m", 2.75, 2.95)], None));
        let fast = voice("fast", "f", &[[0., 0.], [60., 480.]]);
        let calm = voice("calm", "n", &[[0., 100.], [60., 160.]]);
        let mut ears = Asked::default();
        let plan = Plan { start: 0., end: 60., fps: 1., times: vec![], capped: None };
        let (words, note) = super::said(&target, &plan, &[fast, calm], &mut ears, true).unwrap();
        assert_eq!(ears.started, [("n".into(), [99., 161.])]);
        assert_eq!(said(&words), [("n", 0., 0.2)]);
        assert_eq!(
            note.as_deref(),
            Some("what “fast” says at 0:00.00–1:00.00 isn't known yet (not transcribed yet; a watch transcribes at most 180 s of its media)")
        );
    }

    /// A clip whose sound couldn't be read is read by its timing: a clip
    /// playing seconds 5–15 of its file at 0–10 s, its timing sampled only
    /// at its ends, watched 2–3 s, reads seconds 7–8 there.
    #[test]
    fn a_clip_read_by_its_timing_plays_between_its_samples() {
        let mut target = composition();
        (target.kind, target.id, target.name) = (Kind::Clip, "L1".into(), "Video".into());
        target.request.asset = Some(json!({"id": "m"}));
        let timing = media_tools::LayerTiming {
            id: "L1".into(),
            name: "Video".into(),
            from: 0.,
            duration: 10.,
            constant: true,
            samples: vec![[0., 5.], [10., 15.]],
            source_start: 5.,
            source_end: 15.,
        };
        target.source = Some(MediaSource { asset: json!({"id": "m"}), duration: Some(20.), proxy: false, layer: Some(timing) });
        let plan = Plan { start: 2., end: 3., fps: 1., times: vec![], capped: None };
        let voices = fallback_voices(&target, &plan);
        assert_eq!(voices.iter().map(|v| (v.asset.as_str(), v.runs.clone())).collect::<Vec<_>>(), [("m", vec![vec![[2., 7.], [3., 8.]]])]);
    }

    /// A transcript that is only part of what was said says so in the
    /// digest the model reads, beside its lines: where and why it isn't
    /// known.
    #[test]
    fn the_digest_says_what_the_transcript_leaves_out() {
        let summary = json!({"watched": "Main 0:00–0:20 · 20 frames · transcript",
            "span": {"start": 0., "end": 20., "timeBase": "composition"}, "frames": 0,
            "heard": "transcript", "why": "this model doesn't hear sound",
            "transcript": [{"start": 1., "end": 1.4, "text": "hello"}],
            "transcriptNote": "what “Video” says at 0:10.00–0:15.00 isn't known yet (transcription failed: the cloud was busy)"});
        let digest = super::digest(&summary);
        assert!(
            digest.ends_with(
                "Said:\n  0:01.00–0:01.40 “hello”\nTranscript: what “Video” says at 0:10.00–0:15.00 isn't known yet (transcription failed: the cloud was busy)."
            ),
            "{digest}"
        );
    }

    /// Two clips of different files, both named “Video”: one's read fails,
    /// and what the other says is still said (the note names what isn't
    /// known) rather than dropped for sharing its name.
    #[test]
    fn a_failed_read_keeps_what_another_clip_of_its_name_says() {
        struct Half;
        impl Ears for Half {
            fn words(&mut self, asset: &str, window: [f64; 2], _: bool) -> std::result::Result<Vec<Word>, String> {
                if asset == "v1" { Ok(vec![w("hello", window[0] + 1., window[0] + 1.4)]) } else { Err("transcription failed: the cloud was busy".into()) }
            }
        }
        let plan = Plan { start: 0., end: 20., fps: 1., times: vec![], capped: None };
        let video = |clip: &str, asset: &str, at: f64| Voice { clip: Some(clip.into()), name: "Video".into(), asset: asset.into(), runs: vec![vec![[at, 0.], [at + 5., 5.]]] };
        let (words, note) = super::said(&composition(), &plan, &[video("L1", "v1", 0.), video("L2", "v2", 10.)], &mut Half, true).unwrap();
        assert_eq!(said(&words), [("hello", 1., 1.4)]);
        assert_eq!(note.as_deref(), Some("what “Video” says at 0:10.00–0:15.00 isn't known yet (transcription failed: the cloud was busy)"));
    }

    /// A clip whose file plays two audio streams is a voice for each, on
    /// one time map: what the clip says is said once. Another clip of the
    /// take, or the same clip played again, says it again.
    #[test]
    fn a_clips_streams_say_its_words_once() {
        struct Take;
        impl Ears for Take {
            fn words(&mut self, _: &str, _: [f64; 2], _: bool) -> std::result::Result<Vec<Word>, String> {
                Ok(vec![w("hello", 10.5, 11.)])
            }
        }
        let plan = Plan { start: 0., end: 20., fps: 1., times: vec![], capped: None };
        let stream = |clip: &str, runs: Vec<Vec<[f64; 2]>>| Voice { clip: Some(clip.into()), name: "IMG".into(), asset: "a".into(), runs };
        let voices = [
            stream("L1", vec![vec![[2., 10.], [6., 14.]]]),
            stream("L1", vec![vec![[2., 10.], [6., 14.]]]),
            stream("L2", vec![vec![[12., 10.], [16., 14.]]]),
            stream("L2", vec![vec![[12., 10.], [16., 14.]]]),
        ];
        let (words, _) = super::said(&composition(), &plan, &voices, &mut Take, true).unwrap();
        assert_eq!(said(&words), [("hello", 2.5, 3.), ("hello", 12.5, 13.)]);
    }

    /// A watch reads only what its voices play (a window of each file) and
    /// starts at most three reads, those heard longest first; the rest it
    /// takes only when already kept, and says so.
    #[test]
    fn a_watch_reads_what_it_plays_and_starts_three_reads_at_most() {
        #[derive(Default)]
        struct Asked {
            started: Vec<(String, [f64; 2])>,
            read: Vec<(String, [f64; 2], bool)>,
        }
        impl Ears for Asked {
            fn start(&mut self, reads: &[(String, [f64; 2])]) {
                self.started.extend(reads.iter().cloned());
            }
            fn words(&mut self, asset: &str, window: [f64; 2], wait: bool) -> std::result::Result<Vec<Word>, String> {
                self.read.push((asset.into(), window, wait));
                if wait { Ok(vec![w(asset, window[0] + 1., window[0] + 1.2)]) } else { Err("not transcribed yet".into()) }
            }
        }
        let target = Target {
            kind: Kind::Composition,
            id: "c".into(),
            name: "Main".into(),
            request: MediaRequest {
                operation: MediaOperation::ContactSheet,
                snapshot: FrozenProject { project_id: "p".into(), document_id: 1, revision: 1, project: std::sync::Arc::new(json!({"assets": {}})) },
                arguments: json!({"target": "composition"}),
                asset: None,
                layer: None,
            },
            source: None,
            from: 0.,
            to: 60.,
            frame: 1. / 30.,
            picture: Some((1920., 1080.)),
            silent: None,
        };
        let plan = Plan { start: 0., end: 50., fps: 1., times: vec![], capped: None };
        // Five files, each played from 1,000 s in: m4 longest, then m0, m1.
        let voices: Vec<Voice> = (0..5)
            .map(|k| {
                let a = k as f64 * 10.;
                let b = a + if k == 4 { 10. } else { 9. - k as f64 };
                Voice { clip: Some(format!("c{k}")), name: format!("clip {k}"), asset: format!("m{k}"), runs: vec![vec![[a, 1000. + a], [b, 1000. + b]]] }
            })
            .collect();
        let mut ears = Asked::default();
        let (words, note) = super::said(&target, &plan, &voices, &mut ears, true).unwrap();
        assert_eq!(ears.started, [("m4".into(), [1039., 1051.]), ("m0".into(), [999., 1010.]), ("m1".into(), [1009., 1019.])]);
        assert!(ears.read.iter().all(|(a, _, wait)| *wait == ["m4", "m0", "m1"].contains(&a.as_str())), "{:?}", ears.read);
        assert_eq!(said(&words), [("m0", 0., 0.2), ("m1", 10., 10.2), ("m4", 40., 40.2)]);
        assert_eq!(
            note.as_deref(),
            Some(
                "what “clip 2”, “clip 3” say at 0:20.00–0:27.00, 0:30.00–0:36.00 isn't known yet (not transcribed yet; a watch starts at most 3 transcriptions)"
            )
        );
    }

    /// A model that hears but is handed only part of the span's sound (the
    /// script's 240 s ran low) gets what was said in the rest, and `left`
    /// says the transcript covers it.
    #[test]
    fn a_model_that_hears_part_of_a_span_reads_the_rest() {
        struct Talk;
        impl EngineHook for Talk {
            fn capture(&self, _: &CaptureRequest) -> Result<Value> {
                unreachable!()
            }
            fn resolve_media(&self, r: &MediaRequest) -> Result<MediaSource> {
                Ok(MediaSource { asset: r.asset.clone().unwrap(), duration: Some(300.), proxy: false, layer: None })
            }
            fn probe(&self, _: &MediaRequest, _: &MediaSource) -> Result<media_tools::Probe> {
                Ok(media_tools::Probe {
                    format: None,
                    duration: Some(300.),
                    start: 0.,
                    bitrate_kbps: None,
                    video: vec![],
                    audio: vec![json!({"index": 0, "codec": "aac", "sampleRate": 48000, "channels": 1})],
                    other_streams: 0,
                })
            }
            fn sound(&self, r: &SoundRequest) -> Result<Sound> {
                let n = ((r.end - r.start) * f64::from(r.rate)).round() as usize;
                let voice = Voice { clip: None, name: "talk.mov".into(), asset: "talk".into(), runs: vec![vec![[r.start, r.start], [r.end, r.end]]] };
                Ok(Sound {
                    samples: vec![0.1; n],
                    rate: r.rate,
                    speech: vec![[r.start, r.end]],
                    music: vec![],
                    silence: vec![],
                    integrated_lufs: Some(-20.),
                    peak_db: Some(-6.),
                    notes: vec![],
                    voices: vec![voice],
                })
            }
        }
        struct Read(Vec<bool>);
        impl Ears for Read {
            fn words(&mut self, _: &str, _: [f64; 2], wait: bool) -> std::result::Result<Vec<Word>, String> {
                self.0.push(wait);
                Ok(vec![w("later.", 50., 50.4)])
            }
        }
        let frozen = FrozenProject {
            project_id: "p".into(),
            document_id: 1,
            revision: 1,
            project: std::sync::Arc::new(json!({"assets": {"talk": {"id": "talk", "name": "talk.mov", "kind": "video", "dur": 300}}, "layers": []})),
        };
        let viewer = Viewer { layout: Layout::Frames, hears: Ok("GPT-6.3 Astra hears it".into()), reads: false, sound_left: CONVERSATION_SOUND_SECONDS_MAX };
        let room = Room { sound: 40., ..Room::script(Layout::Frames) };
        let mut ears = Read(vec![]);
        let watched = watch(&Talk, &frozen, &json!({"assetId": "talk", "end": 100}), &viewer, room, &mut ears, &Stop::default()).unwrap();
        let s = &watched.summary;
        assert_eq!((&s["heard"], &s["audio"]["seconds"]), (&json!("sound"), &json!(40.)), "{s}");
        assert_eq!(ears.0, [true], "what was said is waited for: it won't hear it all");
        assert_eq!(s["transcript"], json!([{"start": 50., "end": 50.4, "text": "later."}]));
        assert!(
            s["left"].as_array().unwrap().contains(&json!(
                "sound past 40 s: one script's watches hand back at most 240 s of sound (its facts cover the whole span, and the transcript what was said)"
            )),
            "{s}"
        );
        // Heard whole and read for itself: what was said isn't waited for.
        let mut ears = Read(vec![]);
        let room = Room::script(Layout::Frames);
        watch(&Talk, &frozen, &json!({"assetId": "talk", "end": 100}), &viewer, room, &mut ears, &Stop::default()).unwrap();
        assert_eq!(ears.0, [false]);
    }

    /// Stop while a watch listens: it ends there, and no transcription is
    /// started or read after it (nothing goes to a cloud model once Stop
    /// is pressed).
    #[test]
    fn a_watch_stopped_while_it_listens_reads_no_words() {
        struct Talk(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl EngineHook for Talk {
            fn capture(&self, _: &CaptureRequest) -> Result<Value> {
                unreachable!()
            }
            fn resolve_media(&self, r: &MediaRequest) -> Result<MediaSource> {
                Ok(MediaSource { asset: r.asset.clone().unwrap(), duration: Some(30.), proxy: false, layer: None })
            }
            fn probe(&self, _: &MediaRequest, _: &MediaSource) -> Result<media_tools::Probe> {
                Ok(media_tools::Probe {
                    format: None,
                    duration: Some(30.),
                    start: 0.,
                    bitrate_kbps: None,
                    video: vec![],
                    audio: vec![json!({"index": 0, "codec": "aac", "sampleRate": 48000, "channels": 1})],
                    other_streams: 0,
                })
            }
            fn sound(&self, r: &SoundRequest) -> Result<Sound> {
                // Stop is pressed once the sound is read.
                self.0.store(true, std::sync::atomic::Ordering::Release);
                let n = ((r.end - r.start) * f64::from(r.rate)).round() as usize;
                let voice = Voice { clip: None, name: "talk.mov".into(), asset: "talk".into(), runs: vec![vec![[r.start, r.start], [r.end, r.end]]] };
                Ok(Sound { samples: vec![0.1; n], rate: r.rate, speech: vec![[r.start, r.end]], voices: vec![voice], ..Default::default() })
            }
        }
        #[derive(Default)]
        struct Asked(usize);
        impl Ears for Asked {
            fn start(&mut self, reads: &[(String, [f64; 2])]) {
                self.0 += reads.len();
            }
            fn words(&mut self, _: &str, _: [f64; 2], _: bool) -> std::result::Result<Vec<Word>, String> {
                self.0 += 1;
                Ok(vec![w("hello", 1., 1.4)])
            }
        }
        let frozen = FrozenProject {
            project_id: "p".into(),
            document_id: 1,
            revision: 1,
            project: std::sync::Arc::new(json!({"assets": {"talk": {"id": "talk", "name": "talk.mov", "kind": "video", "dur": 30}}, "layers": []})),
        };
        let viewer = Viewer { layout: Layout::Sheets, hears: Err("Claude reads sheets".into()), reads: true, sound_left: CONVERSATION_SOUND_SECONDS_MAX };
        let halt = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = {
            let halt = halt.clone();
            Stop::new(move || halt.load(std::sync::atomic::Ordering::Acquire))
        };
        let mut ears = Asked::default();
        let watched = watch(&Talk(halt), &frozen, &json!({"assetId": "talk", "end": 10}), &viewer, Room::script(Layout::Sheets), &mut ears, &stop).unwrap();
        assert_eq!(watched.summary["partial"], true, "{}", watched.summary);
        assert_eq!(watched.summary["heard"], "nothing", "{}", watched.summary);
        assert_eq!(ears.0, 0, "no transcription started or read after Stop");
    }

    #[test]
    fn a_label_names_the_span_its_frames_and_what_was_heard() {
        assert_eq!(label("IMG_6476.MOV", 0., 9.03, Some(27), "sound"), "IMG_6476.MOV 0:00–0:09 · 27 frames · with sound");
        assert_eq!(label("ENT", 0., 43.5, Some(22), "transcript"), "ENT 0:00–0:44 · 22 frames · with transcript");
        assert_eq!(label("bed.wav", 0., 30., None, "nothing"), "bed.wav 0:00–0:30 · no picture · no sound");
        assert_eq!(label("talk.mov", 0., 90., Some(30), "unheard"), "talk.mov 0:00–1:30 · 30 frames · nothing heard");
        assert_eq!(label("talk.mov", 200., 300., Some(0), "sound"), "talk.mov 3:20–5:00 · 0 frames · with sound");
        assert_eq!(clock(61.234, true), "1:01.23");
    }

    #[test]
    fn rooms_add_and_run_out() {
        let room = Room::script(Layout::Frames);
        let spent = Room { frames: 90, images: 90, sound: 200., bytes: 1 << 20 };
        let left = room.less(spent);
        assert_eq!((left.frames, left.images, left.sound), (6, 6, 40.));
        assert_eq!(left.less(spent).frames, 0);
        assert_eq!(Room::NONE.plus(spent), spent);
        let sheets = Room::script(Layout::Sheets);
        assert_eq!((sheets.frames, sheets.images), (SCRIPT_SHEET_FRAMES_MAX, SCRIPT_SHEETS_MAX));
        assert_eq!(Layout::Sheets.images_cap(), 8);
    }
}
