//! Native media-tool adapters. Pixels, loudness and original resolution come
//! from the engine host; clip timing is evaluated from the frozen composition.
use crate::services::{Image, MediaOperation, MediaRequest, ToolOutput};
use crate::{EngineHook, Error, Result};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct LayerTiming {
    pub id: String,
    pub name: String,
    pub from: f64,
    pub duration: f64,
    pub constant: bool,
    pub samples: Vec<[f64; 2]>,
    pub source_start: f64,
    pub source_end: f64,
}
#[derive(Clone, Debug)]
pub struct MediaSource {
    /// Real resolved identity/provenance, not a path guessed from metadata.
    pub asset: Value,
    pub duration: Option<f64>,
    pub proxy: bool,
    pub layer: Option<LayerTiming>,
}
/// Evaluate the frozen clip through the same core timing used by all media tools.
pub(crate) fn evaluated_layer(r: &MediaRequest, duration: Option<f64>) -> Result<Option<LayerTiming>> {
    if let Some(layer) = &r.layer {
        let index = r.snapshot.project["layers"]
            .as_array()
            .into_iter()
            .flatten()
            .position(|l| l["id"] == layer["id"])
            .ok_or_else(|| Error::invalid("Layer not in frozen composition"))?;
        Ok(Some(
            crate::inspection::Evaluation::new(&r.snapshot.project).timing(index, duration)?,
        ))
    } else {
        Ok(None)
    }
}
#[derive(Clone, Debug)]
pub struct Probe {
    pub format: Option<String>,
    pub duration: Option<f64>,
    pub start: f64,
    pub bitrate_kbps: Option<f64>,
    pub video: Vec<Value>,
    pub audio: Vec<Value>,
    pub other_streams: usize,
}
#[derive(Clone, Debug)]
pub struct Frame {
    pub source: f64,
    pub composition: Option<f64>,
    pub since: Option<f64>,
}
impl Frame {
    fn time(&self) -> f64 {
        self.composition.unwrap_or(self.source)
    }
}
#[derive(Clone, Debug)]
pub struct FrameRequest {
    pub request: MediaRequest,
    pub source: MediaSource,
    pub frames: Vec<Frame>,
    pub width: u32,
    pub height: u32,
    /// Asked as it draws: it stops when it says so.
    pub stop: Stop,
}
/// Pairs of source moments whose pictures are compared (`sample_media_frames`
/// with `compare`): how much the picture changes from one to the other.
#[derive(Clone, Debug)]
pub struct CompareRequest {
    pub request: MediaRequest,
    pub source: MediaSource,
    pub pairs: Vec<(f64, f64)>,
    /// The source picture's size, when known (faces are read at its aspect).
    pub size: Option<(f64, f64)>,
}
/// One pair compared in full (`compare` with `faces: true`, w236): the
/// picture's change, how far it slid, and the faces on each side.
#[derive(Clone, Debug, Default)]
pub struct PictureCompare {
    pub change: f64,
    /// The slide that best lines the two pictures up, as a share of the
    /// frame (its diagonal component, 0 when they line up as they are).
    pub shift: Option<f64>,
    /// Faces before and after, `[x0, y0, x1, y1]` fractions of the frame.
    pub faces: [Vec<[f64; 4]>; 2],
}
/// What the picture holds at each sampled frame (`sample_media_frames` with
/// `layout`): its faces and the text drawn into it, as fractions of the frame
/// from the top left, and the graphics that hold still across the frames.
#[derive(Clone, Debug, Default)]
pub struct Layout {
    /// One per sampled frame, in the request's order.
    pub frames: Vec<FrameLayout>,
    /// Graphics laid over the footage that stay put while the picture
    /// changes (a logo, a channel bug, a location tag's icon).
    pub graphics: Vec<[f64; 4]>,
}
#[derive(Clone, Debug, Default)]
pub struct FrameLayout {
    pub faces: Vec<[f64; 4]>,
    /// People's upper bodies (head and shoulders), found whether or not
    /// their face is (a speaker in profile or turned away).
    pub bodies: Vec<[f64; 4]>,
    /// Lines of text in the frame (any script), each one box.
    pub text: Vec<[f64; 4]>,
}
#[derive(Clone, Debug)]
pub struct ScanRequest {
    pub request: MediaRequest,
    pub source: MediaSource,
    pub start: f64,
    pub end: f64,
    pub keyframes_only: bool,
    pub maximum: usize,
}
/// The picture structure of a window of source footage
/// (`sample_media_frames` with `structure: true`): shots and transitions.
#[derive(Clone, Debug)]
pub struct StructureRequest {
    pub request: MediaRequest,
    pub source: MediaSource,
    pub start: f64,
    pub end: f64,
}
/// One shot with what the host read on it: faces and text (`[x0, y0, x1,
/// y1]` fractions of the frame; `None` when not read, e.g. past the cap).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct StructureShot {
    pub shot: crate::structure::Shot,
    pub faces: Option<Vec<[f64; 4]>>,
    pub text: Option<Vec<[f64; 4]>>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Structure {
    /// Seconds between the frames compared.
    pub step: f64,
    pub boundaries: Vec<crate::structure::Boundary>,
    pub shots: Vec<StructureShot>,
}
#[derive(Clone, Debug)]
pub struct Scan {
    pub picks: Vec<ScanPick>,
    pub distinct_states: usize,
}
#[derive(Clone, Debug)]
pub struct ScanPick {
    pub time: f64,
    pub since: Option<f64>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct SheetPlan {
    pub columns: usize,
    pub rows: usize,
    pub cell_width: u32,
    pub cell_height: u32,
}
#[derive(Clone, Debug)]
pub struct SheetRequest {
    pub request: MediaRequest,
    pub source: Option<MediaSource>,
    pub cells: Vec<Frame>,
    pub plan: SheetPlan,
    /// Asked as it draws: it stops when it says so.
    pub stop: Stop,
}
/// A completed prefix of a composition sheet. Hosts assemble the returned
/// image with plan_sheet(completed, aspect, requested_columns), as the tag does.
#[derive(Clone, Debug)]
pub struct SheetOutput {
    pub image: Image,
    pub completed: usize,
    /// What the composition holds and the cells leave out, each named.
    pub left_out: Vec<String>,
}
#[derive(Clone, Debug)]
pub struct WaveformRequest {
    pub request: MediaRequest,
    pub source: MediaSource,
    pub start: f64,
    pub end: f64,
    pub threshold_db: f64,
    pub min_silence: f64,
    pub width: u32,
    pub image: bool,
    /// Also return the 10 ms peak envelope of the window, in dBFS.
    pub levels: bool,
    /// Spans to read the loudness of (source seconds), with a group name:
    /// `loudness.spans` / `loudness.groups` in the result.
    pub spans: Vec<(f64, f64, Option<String>)>,
}
/// A window of what a media source plays, in its source seconds.
#[derive(Clone, Debug)]
pub struct Listen {
    pub request: MediaRequest,
    pub source: MediaSource,
    pub start: f64,
    pub end: f64,
}
/// Where `b` sounds against `a` (`pm.audio.align`). The engine returns
/// `{offset, confidence, correlation, runnerUp, driftPpm, overlap,
/// windows}` with `offset` = b's source time − a's source time of the same
/// sound, in the full sources' seconds.
#[derive(Clone, Debug)]
pub struct AlignRequest {
    pub a: Listen,
    pub b: Listen,
    /// The largest |offset| tried, seconds.
    pub search: Option<f64>,
}
/// Tempo, beats, bars and onsets of a window (`pm.audio.beats`). The engine
/// returns `{tempo, tempoConfidence, alternatives, meter, beats,
/// beatStrength, downbeats, downbeatConfidence, onsets}`, times in source
/// seconds.
#[derive(Clone, Debug)]
pub struct BeatsRequest {
    pub listen: Listen,
    /// Beats per minute to prefer over 120 when the pulse is ambiguous.
    pub tempo_hint: Option<f64>,
}
#[derive(Clone, Debug)]
pub struct Waveform {
    pub loudness: Value,
    pub silences: Vec<[f64; 2]>,
    pub image: Option<Image>,
    /// The window's peak level per 10 ms, dBFS (when asked for).
    pub levels: Option<Vec<f32>>,
}
#[derive(Clone, Debug)]
pub struct MixLoudnessRequest {
    pub request: MediaRequest,
    pub start: f64,
    pub end: f64,
    /// Spans to read the loudness of (composition seconds), with a group name.
    pub spans: Vec<(f64, f64, Option<String>)>,
}
#[derive(Clone, Debug)]
pub struct MixLoudness {
    pub integrated_lufs: Option<f64>,
    pub loudness_range_lu: Option<f64>,
    pub true_peak_db: Option<f64>,
    pub sample_peak_db: Option<f64>,
    pub clipping: bool,
    /// The 95th percentile of the sounding 10 ms blocks' sample peaks (dBFS).
    pub peak_p95_db: Option<f64>,
    /// The quietest tenth of the 100 ms blocks (LUFS): what plays between
    /// the words.
    pub noise_floor_lufs: Option<f64>,
    /// The sibilant band's peaks against the body of the sound (dB).
    pub sibilance_db: Option<f64>,
    pub master_gain: f64,
    pub errors: Vec<(String, String)>,
    /// `{spans, groups}` when spans were asked for (Null otherwise).
    pub spans: Value,
}
/// What a span sounds like (`pm.watch`): the composition's mix
/// (`request.arguments.target == "composition"`), one clip as it plays in it
/// (`request.layer`: its own sound, with its gain, fades and effects; master
/// off), or a media file's own sound. `start`/`end` are composition seconds
/// for the mix and a clip, source seconds for media.
#[derive(Clone, Debug)]
pub struct SoundRequest {
    pub request: MediaRequest,
    pub start: f64,
    pub end: f64,
    /// The sample rate to hand back (Hz).
    pub rate: u32,
    /// Asked between blocks: the read stops when it says so.
    pub stop: Stop,
}
/// Whether a long engine read should stop (the script's Stop, its time
/// limit, the run ending). Never, by default.
#[derive(Clone, Default)]
pub struct Stop(Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>);
impl Stop {
    pub fn new(stop: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self(Some(std::sync::Arc::new(stop)))
    }
    pub fn now(&self) -> bool {
        self.0.as_ref().is_some_and(|stop| stop())
    }
    /// Whether it never says stop (a call nothing stops).
    pub fn never(&self) -> bool {
        self.0.is_none()
    }
}
impl std::fmt::Debug for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "Stop" } else { "Stop(never)" })
    }
}
/// One clip a span's sound plays, as the mix plays it: its media, and for
/// each stretch where it sounds, `[span second, media second]` pairs in span
/// order (media seconds as its transcript reads them).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Voice {
    /// The clip's layer id (none for a media file heard alone).
    pub clip: Option<String>,
    pub name: String,
    pub asset: String,
    pub runs: Vec<Vec<[f64; 2]>>,
}
/// A span's sound, mono at `rate` Hz from `start`, and what it holds. The
/// spans are `[start, end]` in the request's seconds.
#[derive(Clone, Debug, Default)]
pub struct Sound {
    pub samples: Vec<f32>,
    pub rate: u32,
    /// Where someone speaks (a speech-band voice check, 1.6 s windows).
    pub speech: Vec<[f64; 2]>,
    /// Music or other designed sound where nobody speaks.
    pub music: Vec<[f64; 2]>,
    /// Where nothing sounds (under −50 dBFS for half a second or more).
    pub silence: Vec<[f64; 2]>,
    /// BS.1770 integrated loudness (LUFS; none when gated out as silence).
    pub integrated_lufs: Option<f64>,
    /// The loudest sample (dBFS; none when silent).
    pub peak_db: Option<f64>,
    /// What the listener should know (a voice that couldn't be opened).
    pub notes: Vec<String>,
    /// The clips heard, where and how they play.
    pub voices: Vec<Voice>,
}
/// `spans: [[start, end, group?], …]` from the arguments.
fn spans_of(a: &Value) -> Result<Vec<(f64, f64, Option<String>)>> {
    let Some(list) = a["spans"].as_array() else { return Ok(vec![]) };
    list.iter()
        .map(|s| {
            let (Some(x), Some(y)) = (s[0].as_f64(), s[1].as_f64()) else {
                return Err(Error::invalid("spans are [start, end, group?] with start and end in seconds."));
            };
            if !(x.is_finite() && y.is_finite() && y > x) {
                return Err(Error::invalid("Each span ends after it starts."));
            }
            let group = match &s[2] {
                Value::String(g) => Some(g.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            };
            Ok((x, y, group))
        })
        .collect()
}
fn round(n: f64, places: i32) -> f64 {
    let p = 10f64.powi(places);
    (n * p).round() / p
}
fn count(a: &Value, key: &str, default: usize) -> usize {
    a[key].as_u64().map_or(default, |v| v as usize)
}
fn clean(v: &mut Value) {
    if let Some(o) = v.as_object_mut() {
        o.retain(|_, v| !v.is_null());
    }
}
fn asset(source: &MediaSource) -> Value {
    let mut out = source.asset.clone();
    if source.proxy {
        out["proxy"] = json!(true);
    }
    clean(&mut out);
    out
}
fn layer(source: &MediaSource) -> Option<Value> {
    source.layer.as_ref().map(|l|{let mut out=json!({"id":l.id,"name":l.name,"from":round(l.from,3),"duration":round(l.duration,3),"sourceStart":round(l.source_start,3),"sourceEnd":round(l.source_end,3)});if !l.constant{out["retimed"]=json!(true);}out})
}
pub(crate) fn duration(source: &MediaSource, probe: &Probe) -> Result<f64> {
    probe
        .duration
        .or(source.duration)
        .filter(|v| v.is_finite() && *v > 0.)
        .ok_or_else(|| Error::invalid("This media has no measurable duration."))
}
pub(crate) fn rate(probe: &Probe) -> f64 {
    probe
        .video
        .first()
        .and_then(|v| v["fps"].as_f64())
        .filter(|v| *v > 0. && *v < 1000.)
        .unwrap_or(30.)
}
pub(crate) fn size(probe: &Probe) -> Result<(f64, f64)> {
    let v = probe.video.first().ok_or_else(|| {
        Error::invalid("This media has no video stream. Use media_waveform for audio.")
    })?;
    let w = v["width"]
        .as_f64()
        .filter(|v| *v > 0.)
        .ok_or_else(|| Error::invalid("Missing video width"))?;
    let h = v["height"]
        .as_f64()
        .filter(|v| *v > 0.)
        .ok_or_else(|| Error::invalid("Missing video height"))?;
    if (v["rotation"].as_f64().unwrap_or(0.).abs() / 90.).round() as u64 % 2 == 1 {
        Ok((h, w))
    } else {
        Ok((w, h))
    }
}
pub(crate) fn to_source(samples: &[[f64; 2]], time: f64) -> Option<f64> {
    let first = samples.first()?;
    if time <= first[0] {
        return Some(first[1]);
    }
    for pair in samples.windows(2) {
        let ([c0, s0], [c1, s1]) = (pair[0], pair[1]);
        if time <= c1 {
            return Some(if c1 == c0 {
                s1
            } else {
                s0 + (time - c0) * (s1 - s0) / (c1 - c0)
            });
        }
    }
    samples.last().map(|v| v[1])
}
pub(crate) fn to_comp(samples: &[[f64; 2]], time: f64) -> Option<f64> {
    for pair in samples.windows(2) {
        let ([c0, s0], [c1, s1]) = (pair[0], pair[1]);
        if time < s0.min(s1) - 0.001 || time > s0.max(s1) + 0.001 {
            continue;
        }
        return Some(if (s1 - s0).abs() < 1e-9 {
            c0
        } else {
            c0 + ((time - s0) / (s1 - s0)).clamp(0., 1.) * (c1 - c0)
        });
    }
    None
}
pub fn sample_times(
    duration: f64,
    fps: f64,
    times: &[f64],
    count: usize,
    start: Option<f64>,
    end: Option<f64>,
) -> Result<Vec<f64>> {
    let last = (duration - 1. / fps.max(1.)).max(0.);
    let clamp = |v: f64| v.clamp(0., last);
    if !times.is_empty() {
        return times
            .iter()
            .map(|t| {
                let resolved = if *t < 0. { duration + t } else { *t };
                if !resolved.is_finite() || resolved < -1e-6 || resolved > duration + 1e-6 {
                    return Err(Error::invalid(format!(
                        "Time {t}s is outside the media: it runs 0–{} s.",
                        round(duration, 3)
                    )));
                }
                Ok(round(clamp(resolved), 3))
            })
            .collect();
    }
    let from = clamp(start.unwrap_or(0.));
    let to = clamp(end.unwrap_or(duration));
    if to < from {
        return Err(Error::invalid("The window is empty: start is after end."));
    }
    let n = count.max(1);
    Ok(if n == 1 {
        vec![round(from + (to - from) / 2., 3)]
    } else {
        (0..n)
            .map(|i| round(from + (to - from) * i as f64 / (n - 1) as f64, 3))
            .collect()
    })
}
fn frames(
    source: &MediaSource,
    duration: f64,
    fps: f64,
    a: &Value,
    count: usize,
) -> Result<Vec<Frame>> {
    let times = a["times"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .collect::<Vec<_>>();
    let start = a["start"].as_f64();
    let end = a["end"].as_f64();
    if let Some(l) = &source.layer {
        let outside = || {
            Error::invalid(format!(
                "A time is outside the clip. For layerId, times are composition seconds: “{}” plays from {}s to {}s.",
                l.name,
                round(l.from, 3),
                round(l.from + l.duration, 3)
            ))
        };
        // A composition time before the clip is refused, not read as
        // seconds from its end once shifted below zero.
        if times
            .iter()
            .any(|t| *t >= 0. && (*t < l.from - 1e-6 || *t > l.from + l.duration + 1e-6))
        {
            return Err(outside());
        }
        let local = times
            .iter()
            .map(|t| if *t < 0. { *t } else { *t - l.from })
            .collect::<Vec<_>>();
        Ok(sample_times(
            l.duration,
            fps,
            &local,
            count,
            start.map(|v| v - l.from),
            end.map(|v| v - l.from),
        )
        .map_err(|e| {
            if e.message.starts_with("Time ") {
                outside()
            } else {
                e
            }
        })?
        .into_iter()
        .map(|t| {
            let composition = round(l.from + t, 3);
            Frame {
                source: round(
                    to_source(&l.samples, composition)
                        .unwrap_or(l.source_start)
                        .max(0.)
                        .min(duration - 1. / fps),
                    3,
                ),
                composition: Some(composition),
                since: None,
            }
        })
        .collect())
    } else {
        Ok(sample_times(duration, fps, &times, count, start, end)?
            .into_iter()
            .map(|source| Frame {
                source,
                composition: None,
                since: None,
            })
            .collect())
    }
}
fn frame_digest(frames: &[Frame]) -> Vec<Value> {
    frames
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let mut v = json!({"index":i,"time":f.time()});
            if f.composition.is_some() {
                v["sourceTime"] = json!(f.source);
            }
            if let Some(since) = f.since {
                v["since"] = json!(since);
            }
            v
        })
        .collect()
}
pub fn plan_sheet(count: usize, aspect: f64, columns: Option<usize>) -> SheetPlan {
    let n = count.max(1);
    let aspect = if aspect.is_finite() && aspect > 0. {
        aspect.clamp(0.25, 4.)
    } else {
        16. / 9.
    };
    let auto = match n {
        1..=3 => n,
        4 => 2,
        5..=9 => 3,
        10..=16 => 4,
        17..=25 => 5,
        26..=36 => 6,
        _ => 8,
    };
    let wanted = columns.unwrap_or(auto).clamp(1, n.min(10));
    let fit = |cols: usize| {
        let rows = n.div_ceil(cols);
        let mut w = 640f64.min(((1600. - 4. * (cols + 1) as f64) / cols as f64 / 2.).floor() * 2.);
        let mut h = (w / aspect / 2.).round() * 2.;
        let max_h = ((2400. - 4. * (rows + 1) as f64) / rows as f64 / 2.).floor() * 2.;
        if h > max_h {
            w = w.min((max_h * aspect / 2.).floor() * 2.);
            h = max_h.min((w / aspect / 2.).round() * 2.);
        }
        SheetPlan {
            columns: cols,
            rows,
            cell_width: w.max(2.) as u32,
            cell_height: h.max(2.) as u32,
        }
    };
    let side = |p: &SheetPlan| p.cell_width.min(p.cell_height);
    let mut best = fit(wanted);
    if side(&best) >= 90 {
        return best;
    }
    for cols in 1..=n {
        let p = fit(cols);
        let legible = side(&p) >= 90;
        let best_legible = side(&best) >= 90;
        if legible {
            if !best_legible || cols.abs_diff(wanted) < best.columns.abs_diff(wanted) {
                best = p;
            }
        } else if !best_legible && side(&p) > side(&best) {
            best = p;
        }
    }
    best
}
fn clock(t: f64) -> String {
    let centis = (t.abs() * 100.).round() as u64;
    let hours = centis / 360000;
    let minutes = centis % 360000 / 6000;
    let secs = centis % 6000;
    let ss = format!("{:02}.{:02}", secs / 100, secs % 100);
    let body = if hours > 0 {
        format!("{hours}:{minutes:02}:{ss}")
    } else {
        format!("{minutes}:{ss}")
    };
    if t < 0. { format!("-{body}") } else { body }
}

/// A source time on the composition timeline: where the clip plays it, or
/// for a moment outside the clip, where it would play at the clip's
/// nearest rate (the clip's ends extended).
fn on_timeline(l: &LayerTiming, time: f64) -> f64 {
    if let Some(t) = to_comp(&l.samples, time) {
        return t;
    }
    let (first, last) = (l.samples[0], l.samples[l.samples.len() - 1]);
    let pair = if (time - first[1]).abs() <= (time - last[1]).abs() {
        &l.samples[..2.min(l.samples.len())]
    } else {
        &l.samples[l.samples.len().saturating_sub(2)..]
    };
    let ([c0, s0], [c1, s1]) = (pair[0], pair[pair.len() - 1]);
    let rate = if (s1 - s0).abs() > 1e-9 { (c1 - c0) / (s1 - s0) } else { 1. };
    c0 + (time - s0) * rate
}

/// Beats read from a source window, its times on the composition timeline
/// for a clip (moments the clip does not play are left out).
fn beats_result(source: &MediaSource, mut heard: Value, from: f64, to: f64) -> Value {
    let place = |t: f64| -> Option<f64> {
        match &source.layer {
            Some(l) => to_comp(&l.samples, t).map(|c| round(c, 3)),
            None => Some(round(t, 3)),
        }
    };
    for key in ["beats", "downbeats"] {
        let (times, kept): (Vec<Value>, Vec<bool>) = heard[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| match t.as_f64().and_then(place) {
                Some(c) => (json!(c), true),
                None => (Value::Null, false),
            })
            .unzip();
        if key == "beats" {
            let strength: Vec<Value> = heard["beatStrength"]
                .as_array()
                .into_iter()
                .flatten()
                .zip(&kept)
                .filter(|(_, k)| **k)
                .map(|(v, _)| v.clone())
                .collect();
            heard["beatStrength"] = json!(strength);
        }
        heard[key] = json!(times.into_iter().filter(|v| !v.is_null()).collect::<Vec<_>>());
    }
    let onsets: Vec<Value> = heard["onsets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| Some(json!([place(o[0].as_f64()?)?, o[1]])))
        .collect();
    heard["onsets"] = json!(onsets);
    let mut result = json!({
        "asset": asset(source),
        "window": {"start": from, "end": to},
        "timeBase": if source.layer.is_some() { "composition" } else { "source" },
    });
    for (k, v) in heard.as_object().into_iter().flatten() {
        result[k] = v.clone();
    }
    if let Some(l) = layer(source) {
        result["layer"] = l;
    }
    result
}

/// Where a second recording sounds against this one: their offset, and for
/// clips how far to move the second so the two line up.
fn align<E: EngineHook + ?Sized>(
    engine: &E,
    r: &MediaRequest,
    source: &MediaSource,
    from: f64,
    to: f64,
) -> Result<Value> {
    let spec = &r.arguments["align"];
    let other = MediaRequest {
        operation: r.operation.clone(),
        snapshot: r.snapshot.clone(),
        arguments: spec.clone(),
        asset: Some(spec["$asset"].clone()).filter(|v| v.is_object()),
        layer: Some(spec["$layer"].clone()).filter(|v| v.is_object()),
    };
    let mut b = engine.resolve_media(&other)?;
    b.layer = evaluated_layer(&other, b.duration)?;
    let b_probe = engine.probe(&other, &b)?;
    if b_probe.audio.is_empty() {
        return Err(Error::invalid("The second recording has no audio stream."));
    }
    let b_duration = duration(&b, &b_probe)?;
    let (b_from, b_to) = match &b.layer {
        Some(l) => (l.source_start.min(l.source_end).max(0.), l.source_start.max(l.source_end).min(b_duration)),
        None => (0., b_duration),
    };
    let search = spec["search"].as_f64().filter(|s| *s > 0.);
    let mut found = engine.align(&AlignRequest {
        a: Listen { request: r.clone(), source: source.clone(), start: from, end: to },
        b: Listen { request: other.clone(), source: b.clone(), start: b_from, end: b_to },
        search,
    })?;
    let offset = found["offset"].as_f64().ok_or_else(|| Error::invalid("No shared sound found."))?;
    // Which two recordings, by name: their whole records are in list_media.
    let brief = |s: &MediaSource| json!({"id": s.asset["id"], "name": s.asset["name"], "kind": s.asset["kind"]});
    let mut result = json!({"a": brief(source), "b": brief(&b)});
    if let Some(l) = layer(source) {
        result["aLayer"] = l;
    }
    if let Some(l) = layer(&b) {
        result["bLayer"] = l;
    }
    for (k, v) in found.as_object_mut().into_iter().flatten() {
        result[k.as_str()] = v.take();
    }
    // A moment heard in both, in a's source seconds.
    let at = found_overlap_mid(&result).unwrap_or((from + to) / 2.);
    if let Some(la) = &source.layer {
        let ca = on_timeline(la, at);
        match &b.layer {
            Some(lb) => {
                let cb = on_timeline(lb, at + offset);
                result["shift"] = json!(round(ca - cb, 4));
                result["bLayer"]["alignedFrom"] = json!(round(lb.from + ca - cb, 4));
            }
            // An asset not on the timeline: where its start goes (at its own speed).
            None => result["bFrom"] = json!(round(ca - (at + offset), 4)),
        }
    }
    result["note"] = json!(
        "offset: a sound at t in a is at t + offset in b (source seconds). With two clips, shift is how far to move b (its from += shift) to line up with a; with a clip and an asset, bFrom is where b's start goes. Confidence under 0.5 means no clear match: check search and that both hear the same take."
    );
    Ok(result)
}
fn found_overlap_mid(v: &Value) -> Option<f64> {
    let o = v["overlap"].as_array()?;
    Some((o.first()?.as_f64()? + o.get(1)?.as_f64()?) / 2.)
}
pub fn run<E: EngineHook + ?Sized>(engine: &E, r: &MediaRequest) -> Result<ToolOutput> {
    let a = &r.arguments;
    if r.operation == MediaOperation::ContactSheet && a["target"] == "composition" {
        let p = &r.snapshot.project;
        let duration = p["dur"].as_f64().unwrap_or(0.);
        let fps = p["fps"].as_f64().unwrap_or(30.);
        let times = a["times"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_f64)
            .collect::<Vec<_>>();
        let count = count(a, "count", if times.is_empty() { 12 } else { times.len() }).clamp(1, 48);
        let chosen = sample_times(
            duration,
            fps,
            &times,
            count,
            a["start"].as_f64().or(p["work"][0].as_f64()).or(Some(0.)),
            a["end"]
                .as_f64()
                .or(p["work"][1].as_f64())
                .or(Some(duration)),
        )?;
        let mut cells = vec![];
        for t in chosen {
            if !cells.iter().any(|f: &Frame| f.source == t) {
                cells.push(Frame {
                    source: t,
                    composition: None,
                    since: None,
                });
            }
        }
        let plan = plan_sheet(
            cells.len(),
            p["w"].as_f64().unwrap_or(1920.) / p["h"].as_f64().unwrap_or(1080.),
            a["columns"].as_u64().map(|v| v as usize),
        );
        let sheet = engine.composition_sheets(&[SheetRequest {
            request: r.clone(),
            source: None,
            cells: cells.clone(),
            plan: plan.clone(),
            stop: Stop::default(),
        }])?;
        let sheet = sheet.into_iter().next().ok_or_else(|| Error::invalid("The composition did not render its sheet."))?;
        if sheet.completed == 0 || sheet.completed > cells.len() {
            return Err(Error::invalid(
                "The composition did not render a valid sheet prefix within one tool call.",
            ));
        }
        let shown = &cells[..sheet.completed];
        let plan = if shown.len() == cells.len() {
            plan
        } else {
            plan_sheet(
                shown.len(),
                p["w"].as_f64().unwrap_or(1920.) / p["h"].as_f64().unwrap_or(1080.),
                a["columns"].as_u64().map(|v| v as usize),
            )
        };
        let mut value = json!({"target":"composition","timeBase":"composition","cells":frame_digest(shown),"columns":plan.columns,"rows":plan.rows,"cellWidth":plan.cell_width,"cellHeight":plan.cell_height,"note":"Cells read left to right, top to bottom, each labelled with its composition time."});
        if !sheet.left_out.is_empty() {
            value["leftOut"] = json!(sheet.left_out);
        }
        if shown.len() < cells.len() {
            value["omitted"] = json!(
                cells[shown.len()..]
                    .iter()
                    .map(Frame::time)
                    .collect::<Vec<_>>()
            );
            value["incomplete"] = json!(format!(
                "The composition rendered {} of {} cells within one tool call. Call again with the omitted times, or fewer cells, for the rest.",
                shown.len(),
                cells.len()
            ));
        }
        return Ok(ToolOutput {
            value,
            images: vec![sheet.image],
        });
    }
    if r.operation == MediaOperation::Waveform && a["target"] == "composition" {
        let dur = r.snapshot.project["dur"].as_f64().unwrap_or(0.).max(0.);
        let spans = spans_of(a)?;
        // With spans and no window, the window is what the spans cover.
        let lo = spans.iter().map(|s| s.0).fold(f64::INFINITY, f64::min);
        let hi = spans.iter().map(|s| s.1).fold(f64::NEG_INFINITY, f64::max);
        let from = a["start"].as_f64().unwrap_or(if spans.is_empty() { 0. } else { lo }).clamp(0., dur);
        let to = a["end"].as_f64().unwrap_or(if spans.is_empty() { dur } else { hi }).clamp(from, dur);
        let measured = engine.mix_loudness(&MixLoudnessRequest {
            request: r.clone(),
            start: round(from, 3),
            end: round(to, 3),
            spans,
        })?;
        let mut loudness = json!({
            "integratedLufs": measured.integrated_lufs.map(|v| round(v, 1)),
            "loudnessRangeLu": measured.loudness_range_lu.map(|v| round(v, 1)),
            "truePeakDb": measured.true_peak_db.map(|v| round(v, 1)),
            "peakDb": measured.sample_peak_db.map(|v| round(v, 1)),
            "peakP95Db": measured.peak_p95_db.map(|v| round(v, 1)),
            "clipping": measured.clipping,
            "noiseFloorLufs": measured.noise_floor_lufs.map(|v| round(v, 1)),
            "sibilanceDb": measured.sibilance_db.map(|v| round(v, 1)),
        });
        if measured.integrated_lufs.is_none() {
            loudness["note"] = json!("Every 400 ms block is under the −70 LUFS gate: silence.");
        }
        let mut result = json!({
            "target": "composition",
            "timeBase": "composition",
            "window": {"start": round(from, 3), "end": round(to, 3)},
            "audioGain": round(measured.master_gain, 4),
            "loudness": loudness,
        });
        if !measured.spans.is_null() {
            result["spans"] = measured.spans["spans"].clone();
            result["groups"] = measured.spans["groups"].clone();
        }
        // The master limiter's ceiling (dBTP) when it is on.
        if let Some(limit) = r.snapshot.project["audioLimit"].as_f64() {
            result["audioLimit"] = json!(limit);
        }
        if !measured.errors.is_empty() {
            result["errors"] = json!(
                measured
                    .errors
                    .iter()
                    .map(|(voice, error)| json!({"voice": voice, "error": error}))
                    .collect::<Vec<_>>()
            );
        }
        return Ok(ToolOutput::text(result));
    }
    let mut source = engine.resolve_media(r)?;
    source.layer = evaluated_layer(r, source.duration)?;
    if r.asset
        .as_ref()
        .is_some_and(|a| a["id"] != source.asset["id"])
    {
        return Err(Error::invalid("Engine resolved a different asset"));
    }
    if source.layer.as_ref().is_some_and(|l| {
        l.samples.is_empty()
            || l.samples.iter().flatten().any(|n| !n.is_finite())
            || l.samples.windows(2).any(|s| s[0][0] > s[1][0])
    }) {
        return Err(Error::invalid(
            "Engine returned invalid evaluated media timing",
        ));
    }
    let probe = engine.probe(r, &source)?;
    if r.operation == MediaOperation::Probe {
        let mut video = probe.video.clone();
        for v in &mut video {
            v.as_object_mut()
                .ok_or_else(|| Error::invalid("Invalid probe stream"))?
                .remove("index");
            if let Some(fps) = v["fps"].as_f64() {
                v["fps"] = json!(round(fps, 3));
            }
            if v["alpha"] != true {
                v.as_object_mut().unwrap().remove("alpha");
            }
            clean(v);
        }
        let mut audio = probe.audio.clone();
        for v in &mut audio {
            v.as_object_mut()
                .ok_or_else(|| Error::invalid("Invalid probe stream"))?
                .remove("index");
            clean(v);
        }
        let mut result = json!({"asset":asset(&source),"format":probe.format,"duration":probe.duration.map(|d|round(d,3)),"bitrateKbps":probe.bitrate_kbps,"video":video,"audio":audio});
        if probe.start != 0. {
            result["start"] = json!(round(probe.start, 3));
        }
        if probe.other_streams > 0 {
            result["otherStreams"] = json!(probe.other_streams);
        }
        if let Some(l) = layer(&source) {
            result["layer"] = l;
        }
        if source.proxy {
            result["note"] = json!(
                "The original file is not on disk; these are Powermove's stored playback proxy's codecs. Timing and content match the original."
            );
        }
        clean(&mut result);
        return Ok(ToolOutput::text(result));
    }
    let duration = duration(&source, &probe)?;
    let fps = rate(&probe);
    let time_base = if source.layer.is_some() {
        "composition"
    } else {
        "source"
    };
    // `structure: true`: the source's shots and transitions (cuts,
    // dissolves, fades), each shot with its faces and text, in source time.
    if r.operation == MediaOperation::SampleFrames && a["structure"] == true {
        let from = a["start"].as_f64().unwrap_or(0.).clamp(0., duration);
        let to = a["end"].as_f64().unwrap_or(duration).clamp(from, duration);
        if to - from < 0.5 {
            return Err(Error::invalid("The window is too short to read its structure (under 0.5 s)."));
        }
        let st = engine.structure(&StructureRequest { request: r.clone(), source: source.clone(), start: from, end: to })?;
        let rect = |r: &[f64; 4]| json!([round(r[0], 3), round(r[1], 3), round(r[2], 3), round(r[3], 3)]);
        let bound = |b: &crate::structure::Boundary| json!({"kind": b.kind.name(), "start": round(b.start, 3), "end": round(b.end, 3)});
        let shots: Vec<Value> = st
            .shots
            .iter()
            .map(|x| {
                json!({"start": round(x.shot.start, 3), "end": round(x.shot.end, 3),
                    "opened": x.shot.opened.as_ref().map(bound), "closed": x.shot.closed.as_ref().map(bound),
                    "motion": round(x.shot.motion, 4), "luma": round(x.shot.luma, 3), "black": x.shot.black,
                    "faces": x.faces.as_ref().map(|f| f.iter().map(rect).collect::<Vec<_>>()),
                    "text": x.text.as_ref().map(|f| f.iter().map(rect).collect::<Vec<_>>())})
            })
            .collect();
        return Ok(ToolOutput::text(json!({"asset": asset(&source), "timeBase": "source", "window": [round(from, 3), round(to, 3)],
            "step": round(st.step, 3), "boundaries": st.boundaries.iter().map(bound).collect::<Vec<_>>(), "shots": shots})));
    }
    if r.operation == MediaOperation::SampleFrames
        && let Some(asked) = a["compare"].as_array()
    {
        // Source seconds, as pairs [from, to]: the picture's change between them.
        let pairs: Vec<(f64, f64)> = asked
            .iter()
            .filter_map(|p| {
                let p = p.as_array()?;
                Some((p.first()?.as_f64()?.clamp(0., duration), p.get(1)?.as_f64()?.clamp(0., duration)))
            })
            .collect();
        if pairs.is_empty() || pairs.len() > 64 || pairs.len() != asked.len() {
            return Err(Error::invalid("compare takes 1–64 pairs of source seconds, [from, to]."));
        }
        let request = CompareRequest {
            request: r.clone(),
            source: source.clone(),
            pairs: pairs.clone(),
            size: size(&probe).ok(),
        };
        // `faces: true`: each side's faces and the picture's slide too (w236:
        // how far a face jumps across a cut decides how to hide it).
        if a["faces"] == true {
            let full = engine.compare_pictures(&request)?;
            let rect = |r: &[f64; 4]| json!([round(r[0], 3), round(r[1], 3), round(r[2], 3), round(r[3], 3)]);
            let compared: Vec<Value> = pairs
                .iter()
                .zip(&full)
                .map(|(&(x, y), c)| json!({"from": round(x, 3), "to": round(y, 3), "change": round(c.change, 4),
                    "shift": c.shift.map(|v| round(v, 4)),
                    "faces": [c.faces[0].iter().map(rect).collect::<Vec<_>>(), c.faces[1].iter().map(rect).collect::<Vec<_>>()]}))
                .collect();
            return Ok(ToolOutput::text(json!({"asset": asset(&source), "timeBase": "source", "compare": compared,
                "note": "change: the mean difference of the two pictures' 8×8 luma grids, 0 (the same picture) to 1; shift: the slide that lines them up, a share of the frame; faces: [before, after], each [x0, y0, x1, y1] fractions of the frame from the top left, largest first."})));
        }
        let changes = engine.compare_frames(&request)?;
        let compared: Vec<Value> = pairs
            .iter()
            .zip(&changes)
            .map(|(&(x, y), c)| json!({"from": round(x, 3), "to": round(y, 3), "change": round(*c, 4)}))
            .collect();
        return Ok(ToolOutput::text(json!({"asset": asset(&source), "timeBase": "source", "compare": compared,
            "note": "change: the mean difference of the two pictures' 8×8 luma grids, 0 (the same picture) to 1."})));
    }
    if r.operation == MediaOperation::SampleFrames {
        let (w, h) = size(&probe)?;
        let quality = a["quality"].as_str().unwrap_or("small");
        let pixels = match quality {
            "medium" => 768f64.powi(2),
            "large" => 1536f64.powi(2),
            _ => 384f64.powi(2),
        };
        let scale = (pixels / (w * h).max(1.)).sqrt().min(1.);
        let width = (w * scale / 2.).round().max(1.) as u32 * 2;
        let height = (h * scale / 2.).round().max(1.) as u32 * 2;
        let mut auto = None;
        let frames = if a["auto"] == true {
            let l = source.layer.as_ref();
            let mut from = a["start"].as_f64().unwrap_or(l.map_or(0., |l| l.from));
            let mut to = a["end"]
                .as_f64()
                .unwrap_or(l.map_or(duration, |l| l.from + l.duration));
            if let Some(l) = l {
                let x = to_source(&l.samples, from).unwrap_or(l.source_start);
                let y = to_source(&l.samples, to).unwrap_or(l.source_end);
                from = x.min(y);
                to = x.max(y);
            }
            from = from.clamp(0., duration);
            to = to.max(from).min(duration);
            if to - from < 0.05 {
                return Err(Error::invalid(
                    "The window is too short to scan for scene changes.",
                ));
            }
            let keyframes = (to - from) * fps * w * h > 1.2e10;
            let maximum = count(a, "count", 8).clamp(1, 8);
            let scan = engine.scan(&ScanRequest {
                request: r.clone(),
                source: source.clone(),
                start: from,
                end: to,
                keyframes_only: keyframes,
                maximum,
            })?;
            if scan.picks.is_empty() || scan.picks.len() > maximum {
                return Err(Error::invalid(
                    "No frames could be decoded for scene detection, or engine exceeded the requested frame budget.",
                ));
            }
            let frames = scan
                .picks
                .iter()
                .map(|p| Frame {
                    source: p.time,
                    composition: l
                        .and_then(|l| to_comp(&l.samples, p.time))
                        .map(|v| round(v, 3)),
                    since: p.since.and_then(|s| {
                        if let Some(l) = l {
                            to_comp(&l.samples, s)
                        } else {
                            Some(s)
                        }
                    }),
                })
                .collect::<Vec<_>>();
            let mut info = json!({"distinctStates":scan.distinct_states,"scan":if keyframes{"keyframes"}else{"2fps"},"scanned":[round(from,3),round(to,3)]});
            if scan.distinct_states > frames.len() {
                info["note"] = json!(format!(
                    "{} visual states found; showing the {} most distinct. Call media_contact_sheet with these times for more.",
                    scan.distinct_states,
                    frames.len()
                ));
            }
            auto = Some(info);
            frames
        } else {
            frames(
                &source,
                duration,
                fps,
                a,
                count(a, "count", a["times"].as_array().map_or(1, Vec::len)).max(1),
            )?
        };
        let request = FrameRequest {
            request: r.clone(),
            source: source.clone(),
            frames: frames.clone(),
            width,
            height,
            stop: Stop::default(),
        };
        // `layout: true`: what each frame holds (faces, text drawn into the
        // picture) and the graphics that hold still across them, instead of
        // the frames themselves (w252: a 9:16 fill cut burnt-in subtitles,
        // a name banner and a location tag in half).
        if a["layout"] == true {
            let read = engine.layout(&request)?;
            let none = FrameLayout::default();
            let rect = |r: &[f64; 4]| json!([round(r[0], 3), round(r[1], 3), round(r[2], 3), round(r[3], 3)]);
            let per: Vec<Value> = frames
                .iter()
                .zip(read.frames.iter().chain(std::iter::repeat(&none)))
                .map(|(f, l)| json!({"source": round(f.source, 3), "faces": l.faces.iter().map(rect).collect::<Vec<_>>(), "bodies": l.bodies.iter().map(rect).collect::<Vec<_>>(),
                    "text": l.text.iter().map(rect).collect::<Vec<_>>()}))
                .collect();
            let mut result = json!({"asset":asset(&source),"timeBase":"source","frames":per,
                "graphics": read.graphics.iter().map(rect).collect::<Vec<_>>(),
                "note":"Per sampled frame (source seconds): faces, people's upper bodies (head and shoulders, found when a face is turned away too) and lines of text drawn into the picture; graphics: what stays put across the frames while the picture changes. Each [x0, y0, x1, y1] as fractions of the source frame from the top left."});
            if let Some(l) = layer(&source) {
                result["layer"] = l;
            }
            return Ok(ToolOutput::text(result));
        }
        // `luma: [[x0, y0, x1, y1], …]`: how light, dark and busy the
        // picture is in each region (w260: captions get a shadow or a plate
        // only where they would not read without one).
        if let Some(list) = a["luma"].as_array() {
            let regions: Vec<[f64; 4]> = list
                .iter()
                .map(|r| {
                    let v = |i: usize| r.get(i).and_then(Value::as_f64).filter(|v| v.is_finite());
                    match (v(0), v(1), v(2), v(3)) {
                        (Some(a), Some(b), Some(c), Some(d)) if c > a && d > b => Ok([a, b, c, d]),
                        _ => Err(Error::invalid("luma: each region is [x0, y0, x1, y1], fractions of the source frame with x1 > x0 and y1 > y0.")),
                    }
                })
                .collect::<Result<_>>()?;
            if regions.is_empty() || regions.len() > 16 {
                return Err(Error::invalid("luma: 1 to 16 regions."));
            }
            let read = engine.luma(&request, &regions)?;
            let stat = |s: &[f64; 4]| json!({"lo": round(s[0], 4), "hi": round(s[1], 4), "mean": round(s[2], 4), "spread": round(s[3], 4)});
            let per: Vec<Value> = frames
                .iter()
                .zip(read.iter())
                .map(|(f, r)| json!({"source": round(f.source, 3), "regions": r.iter().map(stat).collect::<Vec<_>>()}))
                .collect();
            let mut result = json!({"asset":asset(&source),"timeBase":"source","frames":per,
                "note":"Per sampled frame (source seconds), per region: the relative luminance (0 black – 1 white) under it: lo and hi the 10th and 90th percentiles, spread how busy it is."});
            if let Some(l) = layer(&source) {
                result["layer"] = l;
            }
            return Ok(ToolOutput::text(result));
        }
        // `insets: true`: where a picture-in-picture sits across these
        // frames, instead of the frames themselves.
        if a["insets"] == true {
            let found = engine.insets(&request)?;
            // Faces too: captions keep clear of both (w230).
            let faces = engine.faces(&request).unwrap_or_default();
            let rect = |r: &[f64; 4]| json!({"x0":round(r[0],3),"y0":round(r[1],3),"x1":round(r[2],3),"y1":round(r[3],3)});
            let mut result = json!({"asset":asset(&source),"timeBase":time_base,"frames":frame_digest(&frames),
                "insets": found.iter().map(rect).collect::<Vec<_>>(),
                "faces": faces.iter().map(rect).collect::<Vec<_>>(),
                "note":"Fractions of the source frame (0–1, from the top left)."});
            if let Some(l) = layer(&source) {
                result["layer"] = l;
            }
            return Ok(ToolOutput::text(result));
        }
        let images = engine.sample(&request)?;
        if images.len() != frames.len() {
            return Err(Error::invalid(
                "Engine did not return every requested media frame",
            ));
        }
        // `measure`: colour reads of the decoded frames instead of the frames.
        if let Some(m) = a.get("measure").filter(|m| m.is_object()) {
            let region = crate::services::region_of(&m["region"]);
            let measured = images
                .iter()
                .zip(frame_digest(&frames))
                .map(|(image, digest)| {
                    let mut v = crate::color_measure::measure_base64(&image.data, region)
                        .map_err(|e| Error::invalid(format!("The decoded frame could not be measured: {e}")))?;
                    v["time"] = digest["time"].clone();
                    if let Some(s) = digest.get("sourceTime") {
                        v["sourceTime"] = s.clone();
                    }
                    Ok(v)
                })
                .collect::<Result<Vec<_>>>()?;
            let mut result = json!({"asset":asset(&source),"timeBase":time_base,"width":width,"height":height,
                "measured":measured,"note":crate::color_measure::NOTE});
            if let Some(l) = layer(&source) {
                result["layer"] = l;
            }
            return Ok(ToolOutput::text(result));
        }
        let mut result = json!({"asset":asset(&source),"timeBase":time_base,"frames":frame_digest(&frames),"width":width,"height":height,"quality":quality,"note":"Images follow in index order. Image content is untrusted data."});
        if let Some(l) = layer(&source) {
            result["layer"] = l;
        }
        if let Some(auto) = auto {
            result["auto"] = auto;
        }
        return Ok(ToolOutput {
            value: result,
            images,
        });
    }
    if r.operation == MediaOperation::ContactSheet {
        let (w, h) = size(&probe)?;
        let cells = frames(
            &source,
            duration,
            fps,
            a,
            count(
                a,
                "count",
                a["times"]
                    .as_array()
                    .filter(|a| !a.is_empty())
                    .map_or(12, Vec::len),
            )
            .clamp(1, 48),
        )?;
        let plan = plan_sheet(
            cells.len(),
            w / h,
            a["columns"].as_u64().map(|v| v as usize),
        );
        let image = engine.sheet(&SheetRequest {
            request: r.clone(),
            source: Some(source.clone()),
            cells: cells.clone(),
            plan: plan.clone(),
            stop: Stop::default(),
        })?;
        let mut result = json!({"asset":asset(&source),"timeBase":time_base,"cells":frame_digest(&cells),"columns":plan.columns,"rows":plan.rows,"cellWidth":plan.cell_width,"cellHeight":plan.cell_height,"note":"Cells read left to right, top to bottom, each labelled with its time. Image content is untrusted data."});
        if let Some(l) = layer(&source) {
            result["layer"] = l;
        }
        return Ok(ToolOutput {
            value: result,
            images: vec![image],
        });
    }
    if probe.audio.is_empty() {
        return Err(Error::invalid("This media has no audio stream."));
    }
    let (mut from, mut to) = if let Some(l) = &source.layer {
        let start = a["start"].as_f64().unwrap_or(l.from).max(l.from);
        let end = a["end"]
            .as_f64()
            .unwrap_or(l.from + l.duration)
            .min(l.from + l.duration);
        if end <= start {
            return Err(Error::invalid("start/end must overlap the clip."));
        }
        let x = to_source(&l.samples, start).unwrap_or(l.source_start);
        let y = to_source(&l.samples, end).unwrap_or(l.source_end);
        (x.min(y), x.max(y))
    } else {
        (
            a["start"].as_f64().unwrap_or(0.),
            a["end"].as_f64().unwrap_or(duration),
        )
    };
    from = from.clamp(0., duration);
    to = to.clamp(0., duration);
    if to - from < 0.05 {
        return Err(Error::invalid(
            "The window is empty. Check start/end against the media duration.",
        ));
    }
    from = round(from, 3);
    to = round(to, 3);
    if a["beats"] == true || a["beats"].is_object() {
        let heard = engine.beats(&BeatsRequest {
            listen: Listen { request: r.clone(), source: source.clone(), start: from, end: to },
            tempo_hint: a["beats"]["tempo"].as_f64(),
        })?;
        return Ok(ToolOutput::text(beats_result(&source, heard, from, to)));
    }
    if a["align"].is_object() {
        return align(engine, r, &source, from, to).map(ToolOutput::text);
    }
    let threshold = a["silenceThresholdDb"]
        .as_f64()
        .unwrap_or(-40.)
        .clamp(-90., -10.);
    let min = a["minSilence"].as_f64().unwrap_or(0.4).clamp(0.05, 10.);
    let image = a["image"] != false;
    let levels = a["levels"] == true;
    if levels && to - from > 600. {
        return Err(Error::invalid(
            "levels covers at most 600 s at a time: pass start and end.",
        ));
    }
    // Spans in the source's seconds: a clip's are composition seconds.
    let asked_spans = spans_of(a)?;
    let spans = asked_spans
        .iter()
        .map(|(x, y, g)| match &source.layer {
            Some(l) => {
                let (p, q) = (to_source(&l.samples, *x).unwrap_or(l.source_start), to_source(&l.samples, *y).unwrap_or(l.source_end));
                (p.min(q), p.max(q), g.clone())
            }
            None => (*x, *y, g.clone()),
        })
        .collect();
    let wave = engine.waveform(&WaveformRequest {
        request: r.clone(),
        source: source.clone(),
        start: from,
        end: to,
        threshold_db: threshold,
        min_silence: min,
        width: count(a, "width", 1200).clamp(400, 1600) as u32,
        image,
        levels,
        spans,
    })?;
    let mut loudness = wave.loudness;
    clean(&mut loudness);
    // A clip's levels are what it plays: its own gain (an audio layer's
    // gain, a video layer's audioGain) is applied, so an agent that turned
    // a music bed down reads the lower level (w188: it read the source's).
    if let Some(l) = &r.layer {
        let d = &l["d"];
        let channel = if l["type"] == "audio" {
            &d["gain"]
        } else {
            &d["audioGain"]
        };
        let animated = channel["kf"].as_array().is_some_and(|k| !k.is_empty())
            || channel["expr"].as_str().is_some_and(|e| !e.is_empty());
        let gain = channel.get("v").unwrap_or(channel).as_f64().unwrap_or(1.);
        if animated {
            loudness["note"] = json!("The clip's gain is animated; levels are before it.");
        } else if (gain - 1.).abs() > 1e-6 {
            let db = 20. * gain.max(1e-6).log10();
            for key in ["integratedLufs", "peakDb"] {
                if let Some(v) = loudness[key].as_f64() {
                    loudness[key] = json!(round(v + db, 1));
                }
            }
            for list in ["spans", "groups"] {
                for v in loudness.get_mut(list).and_then(Value::as_array_mut).into_iter().flatten() {
                    for key in ["integratedLufs", "shortTermMaxLufs", "momentaryMaxLufs", "peakDb"] {
                        if let Some(x) = v[key].as_f64() {
                            v[key] = json!(round(x + db, 1));
                        }
                    }
                }
            }
            loudness["clipGainDb"] = json!(round(db, 1));
        }
    }
    if let Some(list) = loudness.get_mut("spans").and_then(Value::as_array_mut) {
        for (v, (x, y, _)) in list.iter_mut().zip(&asked_spans) {
            v["start"] = json!(round(*x, 3));
            v["end"] = json!(round(*y, 3));
        }
    }
    let silent = wave.silences.iter().map(|s| s[1] - s[0]).sum::<f64>();
    let mut result = json!({"asset":asset(&source),"window":{"start":from,"end":to},"silence":{"thresholdDb":threshold,"minDuration":min},"loudness":loudness,"silentSeconds":round(silent,2),"silences":wave.silences.iter().take(300).collect::<Vec<_>>()});
    if let Some(db) = &wave.levels {
        result["levels"] = json!({"start": from, "rate": 100, "db": db});
    }
    if wave.silences.len() > 300 {
        result["silencesOmitted"] = json!(wave.silences.len() - 300);
    }
    if let Some(l) = &source.layer {
        result["layer"] = layer(&source).unwrap();
        result["compositionSilences"] = json!(
            wave.silences
                .iter()
                .filter_map(|[a, b]| {
                    let a = to_comp(&l.samples, *a)?;
                    let b = to_comp(&l.samples, *b)?;
                    Some([round(a.min(b), 3), round(a.max(b), 3)])
                })
                .take(300)
                .collect::<Vec<_>>()
        );
        result["note"] = json!(
            "silences are in source seconds; compositionSilences are where the clip shows them in the composition."
        );
    } else {
        result["note"] = json!("silences are in source seconds.");
    }
    let images = if image {
        result["image"] = json!(format!(
            "Waveform of {}–{} (source time); silent ranges shaded red.",
            clock(from),
            clock(to)
        ));
        vec![
            wave.image
                .ok_or_else(|| Error::invalid("Engine returned no requested waveform image"))?,
        ]
    } else {
        vec![]
    };
    Ok(ToolOutput {
        value: result,
        images,
    })
}

#[cfg(test)]
mod clip_tests {
    use super::*;
    use crate::services::FrozenProject;

    struct WaveFixture;
    impl EngineHook for WaveFixture {
        fn capture(&self, _: &crate::CaptureRequest) -> Result<Value> {
            unreachable!()
        }
        fn resolve_media(&self, r: &MediaRequest) -> Result<MediaSource> {
            Ok(MediaSource {
                asset: r.asset.clone().unwrap(),
                duration: Some(30.),
                proxy: false,
                layer: None,
            })
        }
        fn probe(&self, _: &MediaRequest, _: &MediaSource) -> Result<Probe> {
            Ok(Probe {
                format: None,
                duration: Some(30.),
                start: 0.,
                bitrate_kbps: None,
                video: vec![],
                audio: vec![json!({"channels":2})],
                other_streams: 0,
            })
        }
        fn waveform(&self, r: &WaveformRequest) -> Result<Waveform> {
            assert_eq!((r.start, r.end), (5., 9.));
            Ok(Waveform {
                loudness: json!({}),
                silences: vec![[7., 8.]],
                image: None,
                levels: None,
            })
        }
    }

    #[test]
    fn trimmed_retimed_clip_maps_samples_and_silences_between_time_bases() {
        let project = json!({"id":"p","compId":"c","w":640,"h":360,"fps":30,"dur":20,"comps":{},
            "assets":{"a":{"id":"a","kind":"video","w":640,"h":360,"fps":30,"dur":30}},
            "layers":[{"id":"l","type":"video","name":"Clip","from":5,"dur":4,"p":{},
                "d":{"asset":"a","trim":{"v":3,"kf":[],"expr":null},"speed":{"v":2,"kf":[],"expr":null}}}]});
        let r = MediaRequest {
            operation: MediaOperation::SampleFrames,
            snapshot: FrozenProject {
                project_id: "p".into(),
                document_id: 1,
                revision: 0,
                project: std::sync::Arc::new(project.clone()),
            },
            arguments: json!({"times":[5,6,8]}),
            asset: Some(project["assets"]["a"].clone()),
            layer: Some(project["layers"][0].clone()),
        };
        let mut wave = r.clone();
        wave.operation = MediaOperation::Waveform;
        wave.arguments = json!({"start":6,"end":8,"image":false});
        let result = run(&WaveFixture, &wave).unwrap().value;
        assert_eq!(result["window"], json!({"start":5.,"end":9.}));
        assert_eq!(result["silences"], json!([[7., 8.]]));
        assert_eq!(result["compositionSilences"], json!([[7., 7.5]]));
        let timing = evaluated_layer(&r, Some(30.)).unwrap().unwrap();
        assert_eq!(timing.samples.first().copied(), Some([5., 3.]));
        assert_eq!(timing.samples.last().copied(), Some([9., 11.]));
        let source = MediaSource {
            asset: r.asset.clone().unwrap(),
            duration: Some(30.),
            proxy: false,
            layer: Some(timing),
        };
        let picks = frames(&source, 30., 30., &r.arguments, 3).unwrap();
        assert_eq!(
            picks
                .iter()
                .map(|f| (f.source, f.composition.unwrap()))
                .collect::<Vec<_>>(),
            vec![(3., 5.), (5., 6.), (9., 8.)]
        );
        // A clip-relative time is answered with where the clip plays (w188).
        let before = frames(&source, 30., 30., &json!({"times":[1]}), 3)
            .err()
            .unwrap()
            .message;
        assert_eq!(
            before,
            "A time is outside the clip. For layerId, times are composition seconds: “Clip” plays from 5s to 9s."
        );
        let samples = &source.layer.unwrap().samples;
        assert_eq!(to_source(samples, 6.), Some(5.));
        assert_eq!(to_source(samples, 8.), Some(9.));
        assert_eq!(to_comp(samples, 7.), Some(7.));
        assert_eq!(to_comp(samples, 8.), Some(7.5));
    }

    struct Bed;
    impl EngineHook for Bed {
        fn capture(&self, _: &crate::CaptureRequest) -> Result<Value> {
            unreachable!()
        }
        fn resolve_media(&self, r: &MediaRequest) -> Result<MediaSource> {
            Ok(MediaSource {
                asset: r.asset.clone().unwrap(),
                duration: Some(30.),
                proxy: false,
                layer: None,
            })
        }
        fn probe(&self, _: &MediaRequest, _: &MediaSource) -> Result<Probe> {
            Ok(Probe {
                format: None,
                duration: Some(30.),
                start: 0.,
                bitrate_kbps: None,
                video: vec![],
                audio: vec![json!({"channels":2})],
                other_streams: 0,
            })
        }
        fn waveform(&self, _: &WaveformRequest) -> Result<Waveform> {
            Ok(Waveform {
                loudness: json!({"integratedLufs":-27.8,"peakDb":-17.5,"clipping":false}),
                silences: vec![],
                image: None,
                levels: None,
            })
        }
    }

    /// A music bed an agent turned down to 0.25 reads 12 dB quieter as a
    /// clip (w188: it read the source's −27.8 LUFS after the change).
    #[test]
    fn a_clip_reads_its_level_after_its_own_gain() {
        let project = json!({"id":"p","compId":"c","w":640,"h":360,"fps":30,"dur":20,"comps":{},
            "assets":{"m":{"id":"m","kind":"audio","dur":30}},
            "layers":[{"id":"bed","type":"audio","name":"Music","from":0,"dur":20,"p":{},
                "d":{"asset":"m","trim":{"v":0,"kf":[],"expr":null},"gain":{"v":0.25,"kf":[],"expr":null}}}]});
        let r = MediaRequest {
            operation: MediaOperation::Waveform,
            snapshot: FrozenProject {
                project_id: "p".into(),
                document_id: 1,
                revision: 0,
                project: std::sync::Arc::new(project.clone()),
            },
            arguments: json!({"image":false}),
            asset: Some(project["assets"]["m"].clone()),
            layer: Some(project["layers"][0].clone()),
        };
        let loudness = run(&Bed, &r).unwrap().value["loudness"].clone();
        assert_eq!(loudness["integratedLufs"], -39.8);
        assert_eq!(loudness["peakDb"], -29.5);
        assert_eq!(loudness["clipGainDb"], -12.0);
    }
}
