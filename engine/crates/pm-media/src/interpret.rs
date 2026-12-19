//! Per-source interpretation (plan section 9, "Per-source interpretation";
//! appendix D "Interpret Footage…").
//!
//! An asset's `interpret` member (an additive, native-only document field,
//! section 6) holds the overrides a user chose. Every absent member means
//! "as the file says, or section 9's default when it says nothing". This
//! module parses and validates that member, and resolves the reading the
//! renderer uses together with the origin of every value, so the sheet can
//! show each value with where it came from.
//!
//! The stored shape (all members optional):
//!
//! ```json
//! {
//!   "primaries": "bt709" | "bt601_625" | "bt601_525" | "bt2020" | "displayP3" | "bt470M" |
//!     "genericFilm" | "dciP3" | "ebu3213" | "sGamut3" | "sGamut3Cine" | "vGamut" | "awgGen3" | "awgGen4" |
//!     "appleWideGamut",
//!   "transfer": "displayE" | "bt1886" | "sceneReferredBt709" | "linear" | "gamma22" | "pq" | "hlg" |
//!     "appleLog" | "sLog3" | "vLog" | "logC3" | "logC4",
//!   "matrix": "bt709" | "bt601" | "bt2020Ncl" | "identity",
//!   "range": "limited" | "full",
//!   "siting": "left" | "center" | "topLeft" | "top" | "bottomLeft" | "bottom",
//!   "alpha": "ignore" | "straight" | "premultiplied" | "premultipliedWithColor",
//!   "alphaMatte": "#RRGGBB",
//!   "frameRate": 23.976, "frameRateRational": [24000, 1001],  (or "frameRate": [24000, 1001])
//!   "fieldOrder": "topFirst" | "bottomFirst" | "progressive",
//!   "toneMapping": "none" | "bt2390" | "bt2390Luminance" | "bt2390Saturation" | "bt2446a" | "bt2446c" |
//!     "perceptual" | "appleLogRec709" | "reference",
//!   "pixelAspect": [10, 11],
//!   "cleanAperture": true,
//!   "gainMap": "hdr" | "sdrBase"
//! }
//! ```

use crate::interlace::FieldOverride;
use crate::probe::camera_log::CameraLog;
use crate::probe::color::{
    ColorInfo, HdrFormat, SequenceFrames, electron_frame_reading, frame_reading,
};
use crate::probe::{CleanAperture, FieldOrder, VideoProbe};
use pm_protocol::color::{
    AlphaMode, ChromaSiting, ColorDescription, MatrixCoefficients, Primaries, Range, Transfer,
};
use pm_time::Rate;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Where a value of the reading came from.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum Origin {
    /// Read from the file; `source` names the tag ("colr nclx", "pasp",
    /// "fiel", "bitstream or container", "ICC profile", ...).
    File { source: String },
    /// The file says nothing: the default rule that applied (section 9).
    Default { rule: String },
    /// Set in Interpret Footage.
    Override,
    /// As Powermove 1 showed it: kept for the asset of a v1 project
    /// (`videoColor`); `file` names the file's own reading when it differs.
    PowermoveOne { file: Option<String> },
}

impl Origin {
    pub fn is_override(&self) -> bool {
        matches!(self, Origin::Override)
    }
}

/// Interpret Footage's alpha choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AlphaChoice {
    /// Treat the source as opaque.
    Ignore,
    Straight,
    Premultiplied,
    /// Premultiplied against `alphaMatte`.
    PremultipliedWithColor,
}

/// The asset's `videoColor` value for new native imports.
pub const CAMERA_LOG_VIDEO_COLOR: &str = "nativeCameraLog";

/// The asset's `cameraLog` member for a camera log the import detected:
/// `{ primaries, transfer }`, in `interpret`'s names. That is camera
/// metadata ([`ColorInfo::camera_log`]) or a QuickTime `logs` tag (Apple Log,
/// Apple Log 2), which the probe reads into the file's own reading: a copy's
/// standard tags can say neither.
pub fn camera_log_record(color: &ColorInfo) -> Option<Value> {
    let (primaries, transfer) = match color.camera_log {
        Some(log) => (log.primaries, log.transfer),
        None if color.tagged.source.iter().any(|s| s == "logs") => {
            (color.interpreted.primaries, color.interpreted.transfer)
        }
        None => return None,
    };
    Some(serde_json::json!({
        "primaries": serde_json::to_value(primaries).ok()?,
        "transfer": serde_json::to_value(transfer).ok()?,
    }))
}

/// Reads a `cameraLog` member ([`camera_log_record`]).
pub fn parse_camera_log(record: &Value) -> Option<(Primaries, Transfer)> {
    Some((
        serde_json::from_value(record.get("primaries")?.clone()).ok()?,
        serde_json::from_value(record.get("transfer")?.clone()).ok()?,
    ))
}

/// The parsed `interpret` member. `None` (or `Auto`) is "as the file says".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Interpretation {
    /// Persisted on an imported asset, outside the user's `interpret` choices.
    /// Reproduce the Electron preview's colour reading for legacy projects.
    pub electron_color: bool,
    /// Only assets imported with the new camera-log reading use it.
    pub auto_camera_log: bool,
    /// The camera log the import detected, as the asset keeps it
    /// (`cameraLog`): the reading without the original file, so a proxy or
    /// optimized copy still reads as its original once that is offline.
    pub saved_camera_log: Option<(Primaries, Transfer)>,
    pub primaries: Option<Primaries>,
    pub transfer: Option<Transfer>,
    pub matrix: Option<MatrixCoefficients>,
    pub range: Option<Range>,
    pub siting: Option<ChromaSiting>,
    pub alpha: Option<AlphaChoice>,
    /// The matte of "premultiplied with color", in the source encoding
    /// (default black).
    pub alpha_matte: [f64; 3],
    /// Conform the source to this rate: presented frame n shows at n / rate.
    pub frame_rate: Option<Rate>,
    pub field_order: FieldOverride,
    /// Pixel aspect ratio (width : height of one pixel).
    pub pixel_aspect: Option<(i64, i64)>,
    /// Crop to the file's clean aperture (`clap`). The default is the full
    /// encoded frame, as today's viewer shows it.
    pub clean_aperture: Option<bool>,
    /// Which reading of the file's timestamps the asset's stored times
    /// address: the asset's own `timing` member, not part of `interpret`.
    pub clip: crate::clip::ClipTiming,
    /// Which picture of a still with a gain map is read: the HDR picture
    /// (the default) or its SDR base only.
    pub gain_map: Option<crate::image::Rendition>,
    /// How an HDR or camera log source is tone mapped into an SDR project
    /// (an index of [`TONE_MAPPING`]: `pm_color::cst::TONE_MAPPING`'s, then
    /// [`REFERENCE_TONE_MAPPING`]); `None` is the source's default
    /// ([`ToneMap::automatic`]).
    pub tone_mapping: Option<u32>,
    /// Set when the frames come from a converted copy of the asset's
    /// original (a proxy or optimized media): the original's own reading,
    /// which the copy's codes hold, so the copy reads as the original does
    /// whatever the copy's tags say.
    pub original: Option<OriginalReading>,
}

/// The reading of a converted copy's original that the copy is read with:
/// primaries and transfer, and the matrix when the original stores Y′CbCr
/// (the copy of an R′G′B′ original keeps the matrix its maker encoded it
/// with). Range and siting stay the copy's: its maker rescaled and resampled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OriginalReading {
    pub primaries: Primaries,
    pub transfer: Transfer,
    pub matrix: Option<MatrixCoefficients>,
}

/// A member of `interpret` that cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterpretIssue {
    pub member: String,
    pub message: String,
}

impl std::fmt::Display for InterpretIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "interpret.{}: {}", self.member, self.message)
    }
}

fn parse_enum<T: for<'de> Deserialize<'de>>(
    obj: &Map<String, Value>,
    key: &str,
    issues: &mut Vec<InterpretIssue>,
) -> Option<T> {
    let v = obj.get(key)?;
    if v.is_null() || v.as_str() == Some("auto") {
        return None;
    }
    match serde_json::from_value::<T>(v.clone()) {
        Ok(t) => Some(t),
        Err(_) => {
            issues.push(InterpretIssue {
                member: key.into(),
                message: format!("{v} is not a known value"),
            });
            None
        }
    }
}

/// Parses `#RRGGBB` into source-encoded values 0..1.
pub fn parse_matte(s: &str) -> Option<[f64; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let c = |i: usize| {
        u8::from_str_radix(&h[i..i + 2], 16)
            .ok()
            .map(|v| f64::from(v) / 255.0)
    };
    Some([c(0)?, c(2)?, c(4)?])
}

impl Interpretation {
    /// Parses an asset's `interpret` member. Unusable members are reported
    /// and read as "as the file says"; the rest still apply.
    pub fn from_json(value: &Value) -> (Interpretation, Vec<InterpretIssue>) {
        let mut issues = Vec::new();
        let mut out = Interpretation::default();
        let Some(obj) = value.as_object() else {
            if !value.is_null() {
                issues.push(InterpretIssue {
                    member: String::new(),
                    message: "is not an object".into(),
                });
            }
            return (out, issues);
        };
        out.primaries = parse_enum::<Primaries>(obj, "primaries", &mut issues)
            .filter(|p| *p != Primaries::Unspecified);
        out.transfer = parse_enum(obj, "transfer", &mut issues);
        out.matrix = parse_enum(obj, "matrix", &mut issues);
        out.range = parse_enum(obj, "range", &mut issues);
        out.siting = parse_enum(obj, "siting", &mut issues);
        out.alpha = parse_enum(obj, "alpha", &mut issues);
        if let Some(m) = obj.get("alphaMatte").filter(|v| !v.is_null()) {
            match m.as_str().and_then(parse_matte) {
                Some(c) => out.alpha_matte = c,
                None => issues.push(InterpretIssue {
                    member: "alphaMatte".into(),
                    message: format!("{m} is not a #RRGGBB color"),
                }),
            }
        }
        let rational = obj.get("frameRateRational").and_then(|v| {
            let a = v.as_array()?;
            Some([a.first()?.as_i64()?, a.get(1)?.as_i64()?])
        });
        if let Some(f) = obj.get("frameRate").filter(|v| !v.is_null()) {
            // A number (with `frameRateRational` beside it, as the sheet
            // writes) or an exact `[num, den]` of positive integers.
            let rate = match f.as_array() {
                Some(pair) => match pair.as_slice() {
                    [num, den] => num
                        .as_u64()
                        .zip(den.as_u64())
                        .filter(|&(n, d)| n >= 1 && d >= 1)
                        .and_then(|(n, d)| Some((u32::try_from(n).ok()?, u32::try_from(d).ok()?)))
                        .and_then(|(n, d)| Rate::new(i64::from(n), i64::from(d)).ok()),
                    _ => None,
                },
                None => f
                    .as_f64()
                    .and_then(|fps| pm_time::rate_from_document(rational, fps).ok())
                    .map(|r| r.rate),
            };
            match rate {
                Some(r) => out.frame_rate = Some(r),
                None => issues.push(InterpretIssue {
                    member: "frameRate".into(),
                    message: format!("{f} is not a frame rate"),
                }),
            }
        }
        if let Some(v) = obj.get("toneMapping").filter(|v| !v.is_null()) {
            match v
                .as_str()
                .and_then(|n| TONE_MAPPING.iter().position(|t| *t == n))
            {
                Some(i) => out.tone_mapping = Some(i as u32),
                None => issues.push(InterpretIssue {
                    member: "toneMapping".into(),
                    message: format!("{v} is not a tone mapping"),
                }),
            }
        }
        out.field_order = match obj.get("fieldOrder").and_then(Value::as_str) {
            None | Some("auto") => FieldOverride::Auto,
            Some("topFirst") => FieldOverride::TopFirst,
            Some("bottomFirst") => FieldOverride::BottomFirst,
            Some("progressive") => FieldOverride::Progressive,
            Some(other) => {
                issues.push(InterpretIssue {
                    member: "fieldOrder".into(),
                    message: format!("{other:?} is not a field order"),
                });
                FieldOverride::Auto
            }
        };
        if let Some(p) = obj.get("pixelAspect").filter(|v| !v.is_null()) {
            let pair = p.as_array().and_then(|a| {
                let (n, d) = (a.first()?.as_i64()?, a.get(1)?.as_i64()?);
                (a.len() == 2 && n > 0 && d > 0 && n <= 1 << 20 && d <= 1 << 20).then_some((n, d))
            });
            match pair {
                Some((n, d)) => {
                    let g = gcd(n, d);
                    out.pixel_aspect = Some((n / g, d / g));
                }
                None => issues.push(InterpretIssue {
                    member: "pixelAspect".into(),
                    message: format!("{p} is not [width, height] of positive integers"),
                }),
            }
        }
        if let Some(c) = obj.get("cleanAperture").filter(|v| !v.is_null()) {
            match c.as_bool() {
                Some(b) => out.clean_aperture = Some(b),
                None => issues.push(InterpretIssue {
                    member: "cleanAperture".into(),
                    message: format!("{c} is not true or false"),
                }),
            }
        }
        if let Some(g) = obj.get("gainMap").filter(|v| !v.is_null()) {
            match g.as_str() {
                Some("hdr") => out.gain_map = Some(crate::image::Rendition::Hdr),
                Some("sdrBase") => out.gain_map = Some(crate::image::Rendition::SdrBase),
                _ => issues.push(InterpretIssue {
                    member: "gainMap".into(),
                    message: format!("{g} is not \"hdr\" or \"sdrBase\""),
                }),
            }
        }
        for key in obj.keys() {
            if !KNOWN.contains(&key.as_str()) {
                issues.push(InterpretIssue {
                    member: key.clone(),
                    message: "is not an interpretation setting".into(),
                });
            }
        }
        (out, issues)
    }

    /// The stored form (only overridden members).
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        let mut put = |k: &str, v: Value| {
            m.insert(k.into(), v);
        };
        if let Some(p) = self.primaries {
            put("primaries", serde_json::to_value(p).unwrap());
        }
        if let Some(t) = self.transfer {
            put("transfer", serde_json::to_value(t).unwrap());
        }
        if let Some(x) = self.matrix {
            put("matrix", serde_json::to_value(x).unwrap());
        }
        if let Some(r) = self.range {
            put("range", serde_json::to_value(r).unwrap());
        }
        if let Some(s) = self.siting {
            put("siting", serde_json::to_value(s).unwrap());
        }
        if let Some(a) = self.alpha {
            put("alpha", serde_json::to_value(a).unwrap());
            if a == AlphaChoice::PremultipliedWithColor {
                let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                let [r, g, b] = self.alpha_matte;
                put(
                    "alphaMatte",
                    Value::String(format!("#{:02X}{:02X}{:02X}", c(r), c(g), c(b))),
                );
            }
        }
        if let Some(r) = self.frame_rate {
            put("frameRate", serde_json::json!(r.to_f64()));
            put("frameRateRational", serde_json::json!([r.num(), r.den()]));
        }
        match self.field_order {
            FieldOverride::Auto => {}
            FieldOverride::TopFirst => put("fieldOrder", "topFirst".into()),
            FieldOverride::BottomFirst => put("fieldOrder", "bottomFirst".into()),
            FieldOverride::Progressive => put("fieldOrder", "progressive".into()),
        }
        if let Some((n, d)) = self.pixel_aspect {
            put("pixelAspect", serde_json::json!([n, d]));
        }
        if let Some(c) = self.clean_aperture {
            put("cleanAperture", Value::Bool(c));
        }
        match self.gain_map {
            Some(crate::image::Rendition::Hdr) => put("gainMap", "hdr".into()),
            Some(crate::image::Rendition::SdrBase) => put("gainMap", "sdrBase".into()),
            None => {}
        }
        Value::Object(m)
    }

    pub fn is_empty(&self) -> bool {
        *self == Interpretation::default()
    }

    fn camera_log(&self, color: &ColorInfo) -> Option<CameraLog> {
        if !self.auto_camera_log || self.electron_color {
            return None;
        }
        match self.saved_camera_log {
            Some((primaries, transfer)) => Some(CameraLog {
                primaries,
                transfer,
                gamut: crate::probe::camera_log::Gamut::Named,
                source: "camera log read at import",
            }),
            None => color.camera_log,
        }
    }

    /// The asset's automatic frame reading, before manual overrides.
    pub fn file_color(&self, color: &ColorInfo, codec: &str, sequence: bool) -> ColorDescription {
        if self.electron_color {
            return electron_frame_reading(color, codec, sequence);
        }
        let mut reading = frame_reading(color, sequence);
        if let Some(log) = self.camera_log(color) {
            reading.primaries = log.primaries;
            reading.transfer = log.transfer;
        }
        reading
    }
}

/// The stored names of the tone mappings, in
/// `pm_color::cst::TONE_MAPPING`'s order, then `reference`
/// (`pm_color::reference`), the default for PQ and HLG video (owner
/// decision 2026-12-02: as professional editors convert it). `perceptual`
/// is the default for PQ and HLG stills (owner decision HDR-2) and for
/// S-Log3, V-Log, LogC3 and LogC4 (as a colour space transform tone maps a
/// camera log), `appleLogRec709` for Apple Log and Apple Log 2. A project
/// that stored a choice keeps it; `none` keeps a log's scene light.
pub const TONE_MAPPING: [&str; 9] = [
    "none",
    "bt2390",
    "bt2390Luminance",
    "bt2390Saturation",
    "bt2446a",
    "bt2446c",
    "perceptual",
    "appleLogRec709",
    "reference",
];

/// Perceptual: the tone mapping an HDR still or a camera log other than
/// Apple's takes when Interpret Footage chose none.
pub const DEFAULT_TONE_MAPPING: u32 = 6;
/// The look an Apple Log source takes in an SDR project when Interpret
/// Footage chose none: Apple's Rec.709 conversion (`pm_color::apple_log`).
pub const APPLE_LOG_TONE_MAPPING: u32 = 7;
/// The reference conversion (`pm_color::reference`): what PQ and HLG video
/// takes in an SDR project when Interpret Footage chose none.
pub const REFERENCE_TONE_MAPPING: u32 = 8;

/// The tone mapping a source with `transfer` takes in an SDR project when
/// Interpret Footage chose none; `None` when it draws as it reads. `still`:
/// its pictures are stills (an image, an image sequence's frames, or the
/// movie made of them), which keep perceptual where video takes the
/// reference conversion.
fn default_tone_mapping(transfer: Transfer, still: bool) -> Option<u32> {
    match transfer {
        Transfer::Pq | Transfer::Hlg if still => Some(DEFAULT_TONE_MAPPING),
        Transfer::Pq | Transfer::Hlg => Some(REFERENCE_TONE_MAPPING),
        Transfer::SLog3 | Transfer::VLog | Transfer::LogC3 | Transfer::LogC4 => {
            Some(DEFAULT_TONE_MAPPING)
        }
        Transfer::AppleLog => Some(APPLE_LOG_TONE_MAPPING),
        _ => None,
    }
}

/// A camera log's content peak in cd/m²: the scene light of its top code
/// (1.0) over SDR white (Apple Log: 12 × 203), at most PQ's 10,000.
pub fn camera_log_peak(transfer: Transfer) -> Option<f64> {
    let top = pm_color::camera_log::decode(transfer, 1.0)?;
    Some((top * pm_color::tonemap::SDR_WHITE).min(10000.0))
}

const KNOWN: [&str; 14] = [
    "toneMapping",
    "primaries",
    "transfer",
    "matrix",
    "range",
    "siting",
    "alpha",
    "alphaMatte",
    "frameRate",
    "frameRateRational",
    "fieldOrder",
    "pixelAspect",
    "cleanAperture",
    "gainMap",
];

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 {
        a.abs().max(1)
    } else {
        gcd(b, a % b)
    }
}

/// One value of the reading with its origin.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Field<T> {
    pub value: T,
    pub origin: Origin,
    /// The value without the override (what the file or the default rule
    /// gives), so the sheet can show what "Automatic" means.
    pub automatic: T,
}

fn field<T: Clone>(automatic: T, origin: Origin, over: Option<T>) -> Field<T> {
    match over {
        Some(v) => Field {
            value: v,
            origin: Origin::Override,
            automatic,
        },
        None => Field {
            value: automatic.clone(),
            origin,
            automatic,
        },
    }
}

/// Input tone mapping for Standard projects (section 9): from the source's
/// HDR signal, or an Apple Log source's scene light, to SDR.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToneMap {
    /// The HDR signal (PQ or HLG).
    pub transfer: Transfer,
    /// Peak luminance of the HDR content in cd/m² (L_HDR): 1000 for HLG;
    /// for PQ the mastering display's maximum when tagged, else 1000.
    pub peak_nits: f64,
    /// The [`TONE_MAPPING`] index the source takes by itself:
    /// [`REFERENCE_TONE_MAPPING`] for PQ and HLG video,
    /// [`DEFAULT_TONE_MAPPING`] (perceptual) for HDR stills and the camera
    /// logs other than Apple's.
    pub automatic: u32,
    /// The index in use: `automatic`, unless Interpret Footage chose another.
    pub method: u32,
}

/// The reading of a video source: its color, timing, fields, and geometry.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoReading {
    pub primaries: Field<Primaries>,
    pub transfer: Field<Transfer>,
    pub matrix: Field<MatrixCoefficients>,
    pub range: Field<Range>,
    pub siting: Field<ChromaSiting>,
    pub alpha: Field<AlphaMode>,
    #[serde(serialize_with = "rate_field")]
    pub frame_rate: Field<Rate>,
    pub field_order: Field<FieldOrder>,
    pub pixel_aspect: Field<(i64, i64)>,
    /// The clean aperture in use (None: the full encoded frame).
    pub clean_aperture: Field<Option<CleanAperture>>,
    /// Display rotation in degrees, counterclockwise (from the display
    /// matrix), applied as today's viewer applies it.
    pub rotation: f64,
    pub hdr: Option<HdrFormat>,
    pub tone_map: Option<ToneMap>,
    /// The color description the source pass reads with.
    pub color: ColorDescription,
    /// The asset's reading of the file's timestamps.
    #[serde(skip)]
    pub clip: crate::clip::ClipTiming,
}

fn rate_field<S: serde::Serializer>(f: &Field<Rate>, s: S) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct R<'a> {
        value: [i64; 2],
        origin: &'a Origin,
        automatic: [i64; 2],
    }
    R {
        value: [f.value.num(), f.value.den()],
        origin: &f.origin,
        automatic: [f.automatic.num(), f.automatic.den()],
    }
    .serialize(s)
}

impl VideoReading {
    /// Encoded width and height after pixel aspect, clean aperture, and
    /// rotation: the size the frame is shown at (width rounded to pixels).
    pub fn display_size(&self, coded: (u32, u32)) -> (u32, u32) {
        let (w, h) = match self.clean_aperture.value {
            Some(c) => (c.rect.2.max(1), c.rect.3.max(1)),
            None => coded,
        };
        let (n, d) = self.pixel_aspect.value;
        let dw = ((f64::from(w) * n as f64 / d as f64).round() as u32).max(1);
        if self.quarter_turns() % 2 == 1 {
            (h, dw)
        } else {
            (dw, h)
        }
    }

    /// Rotation in quarter turns counterclockwise (0 to 3). Display
    /// matrices other than multiples of 90° are read to the nearest.
    pub fn quarter_turns(&self) -> u32 {
        ((self.rotation / 90.0).round() as i64).rem_euclid(4) as u32
    }

    /// The frame time grid when the rate is conformed (an override):
    /// presented frame n shows from n / rate.
    pub fn conformed(&self) -> Option<Rate> {
        self.frame_rate
            .origin
            .is_override()
            .then_some(self.frame_rate.value)
    }
}

/// A source's tone map into an SDR project: from its signal, its content's
/// peak (a PQ source's, when it states one), whether its pictures are stills,
/// and the method Interpret Footage chose.
fn tone_map(
    transfer: Transfer,
    peak_nits: Option<f64>,
    still: bool,
    interp: &Interpretation,
) -> Option<ToneMap> {
    let automatic = default_tone_mapping(transfer, still)?;
    Some(ToneMap {
        transfer,
        peak_nits: match transfer {
            Transfer::Pq => peak_nits.unwrap_or(1000.0),
            Transfer::Hlg => 1000.0,
            camera => camera_log_peak(camera)?,
        },
        automatic,
        method: interp.tone_mapping.unwrap_or(automatic),
    })
}

/// The tone map of a video source read with `transfer` in an SDR project.
/// An image sequence's movie takes its frames' ([`SequenceFrames`]).
pub fn video_tone_map(
    color: &ColorInfo,
    transfer: Transfer,
    interp: &Interpretation,
) -> Option<ToneMap> {
    let stated = match color.sequence_frames {
        Some(SequenceFrames::Light) => return None,
        Some(SequenceFrames::Hdr { peak_nits, .. }) => Some(peak_nits),
        _ => color
            .mastering
            .as_ref()
            .and_then(|m| m.max_luminance)
            .filter(|l| l.is_finite() && *l >= 100.0)
            .map(|l| l.min(10000.0)),
    };
    tone_map(transfer, stated, color.sequence_frames.is_some(), interp)
}

/// Resolves a video source's reading: the probe's (file tags and section 9
/// defaults) with `interp`'s overrides.
pub fn resolve_video(v: &VideoProbe, interp: &Interpretation) -> VideoReading {
    let c: &ColorInfo = &v.color;
    let o = &c.origins;
    let auto = c.interpreted;
    let log = interp.camera_log(c);
    let log_origin = || {
        log.map(|log| Origin::File {
            source: log.source.into(),
        })
    };
    // Primaries the file declares, kept by a log known by its curve alone,
    // still come from the file's tags.
    let log_gamut = log.filter(|log| log.primaries != auto.primaries).map(|_| ());
    let primaries = field(
        log.map_or(auto.primaries, |log| log.primaries),
        log_gamut
            .and_then(|()| log_origin())
            .unwrap_or_else(|| o.primaries.clone()),
        interp.primaries,
    );
    let transfer = field(
        log.map_or(auto.transfer, |log| log.transfer),
        log_origin().unwrap_or_else(|| o.transfer.clone()),
        interp.transfer,
    );
    let matrix = field(auto.matrix, o.matrix.clone(), interp.matrix);
    let range = field(auto.range, o.range.clone(), interp.range);
    let siting = field(auto.siting, o.siting.clone(), interp.siting);
    let has_alpha = v.alpha.is_some();
    let alpha_over = interp.alpha.map(|a| match a {
        AlphaChoice::Ignore => AlphaMode::Opaque,
        AlphaChoice::Straight => AlphaMode::Straight,
        AlphaChoice::Premultiplied => AlphaMode::Premultiplied,
        AlphaChoice::PremultipliedWithColor => AlphaMode::PremultipliedWithColor {
            matte: interp.alpha_matte,
        },
    });
    // A source without alpha stays opaque whatever the override says.
    let alpha = field(
        auto.alpha,
        o.alpha.clone(),
        alpha_over.filter(|_| has_alpha),
    );
    let (rate_auto, rate_origin) = match &v.nominal_rate {
        Some(n) => (
            n.rate,
            Origin::File {
                source: if v.variable_rate {
                    "timestamps (variable frame rate)".into()
                } else {
                    "timestamps".into()
                },
            },
        ),
        None => (
            Rate::FPS_30,
            Origin::Default {
                rule: "A single frame has no rate".into(),
            },
        ),
    };
    let frame_rate = field(rate_auto, rate_origin, interp.frame_rate);
    let field_origin = match v.fields.source.as_str() {
        "unknown" => Origin::Default {
            rule: "No field order in the file: progressive".into(),
        },
        s => Origin::File { source: s.into() },
    };
    let field_auto = match v.fields.order {
        FieldOrder::Unknown => FieldOrder::Progressive,
        o => o,
    };
    let field_order = field(
        field_auto,
        field_origin,
        match interp.field_order {
            FieldOverride::Auto => None,
            FieldOverride::TopFirst => Some(FieldOrder::TopFirst),
            FieldOverride::BottomFirst => Some(FieldOrder::BottomFirst),
            FieldOverride::Progressive => Some(FieldOrder::Progressive),
        },
    );
    let pasp_origin = match &v.pixel_aspect_source {
        Some(s) => Origin::File { source: s.clone() },
        None => Origin::Default {
            rule: "No pixel aspect in the file: square pixels".into(),
        },
    };
    let pixel_aspect = field(v.pixel_aspect, pasp_origin, interp.pixel_aspect);
    let clean_aperture = match (interp.clean_aperture, v.clean_aperture) {
        (Some(true), Some(c)) => Field {
            value: Some(c),
            origin: Origin::Override,
            automatic: None,
        },
        (Some(false), _) | (Some(true), None) => Field {
            value: None,
            origin: Origin::Override,
            automatic: None,
        },
        (None, Some(_)) => Field {
            value: None,
            origin: Origin::Default {
                rule: "The full encoded frame is shown; the clean aperture is a choice".into(),
            },
            automatic: None,
        },
        (None, None) => Field {
            value: None,
            origin: Origin::Default {
                rule: "No clean aperture in the file".into(),
            },
            automatic: None,
        },
    };
    let color = ColorDescription {
        primaries: primaries.value,
        transfer: transfer.value,
        matrix: matrix.value,
        range: range.value,
        subsampling: auto.subsampling,
        siting: siting.value,
        alpha: alpha.value,
        bit_depth: auto.bit_depth,
    };
    VideoReading {
        tone_map: video_tone_map(c, transfer.value, interp),
        primaries,
        transfer,
        matrix,
        range,
        siting,
        alpha,
        frame_rate,
        field_order,
        pixel_aspect,
        clean_aperture,
        rotation: v.rotation.unwrap_or(0.0),
        hdr: c.hdr,
        color,
        clip: interp.clip,
    }
}

/// The reading of a still image (or image sequence or animation frame).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StillReading {
    pub primaries: Field<Primaries>,
    pub transfer: Field<Transfer>,
    pub alpha: Field<AlphaMode>,
    pub tone_map: Option<ToneMap>,
}

/// Resolves a still's reading. `primaries`, `transfer` and a PQ still's
/// content peak come from the reader (ICC profile class, EXR
/// chromaticities, PNG chunks); stills without any read as sRGB, as today.
fn resolve_still(
    primaries: (Primaries, Origin),
    transfer: (Transfer, Origin),
    alpha: (AlphaMode, Origin),
    has_alpha: bool,
    peak_nits: Option<f64>,
    interp: &Interpretation,
) -> StillReading {
    let alpha_over = interp.alpha.map(|a| match a {
        AlphaChoice::Ignore => AlphaMode::Opaque,
        AlphaChoice::Straight => AlphaMode::Straight,
        AlphaChoice::Premultiplied => AlphaMode::Premultiplied,
        AlphaChoice::PremultipliedWithColor => AlphaMode::PremultipliedWithColor {
            matte: interp.alpha_matte,
        },
    });
    let transfer = field(transfer.0, transfer.1, interp.transfer);
    StillReading {
        primaries: field(primaries.0, primaries.1, interp.primaries),
        tone_map: tone_map(transfer.value, peak_nits, true, interp),
        transfer,
        alpha: field(alpha.0, alpha.1, alpha_over.filter(|_| has_alpha)),
    }
}

/// How the engine reads a still's H.273 code points (PNG `cICP`, AVIF
/// `colr nclx`): primaries, transfer and matrix, or `None` for a code point
/// outside the still classes. Unspecified primaries read as BT.709 and an
/// unspecified transfer as sRGB (MIAF's defaults); the BT.709 transfer family
/// reads as the display encoding, as video's does; an unspecified matrix is
/// BT.601 (MIAF).
pub fn still_cicp(cicp: [u8; 4]) -> Option<(Primaries, Transfer, MatrixCoefficients)> {
    let primaries = match cicp[0] {
        1 | 2 => Primaries::Bt709,
        9 => Primaries::Bt2020,
        12 => Primaries::DisplayP3,
        _ => return None,
    };
    let transfer = match cicp[1] {
        1 | 2 | 6 | 13 | 14 | 15 => Transfer::DisplayE,
        4 => Transfer::Gamma22,
        8 => Transfer::Linear,
        9 => Transfer::Log100,
        10 => Transfer::Log316,
        16 => Transfer::Pq,
        18 => Transfer::Hlg,
        _ => return None,
    };
    let matrix = match cicp[2] {
        0 => MatrixCoefficients::Identity,
        1 => MatrixCoefficients::Bt709,
        2 | 5 | 6 => MatrixCoefficients::Bt601,
        9 => MatrixCoefficients::Bt2020Ncl,
        10 => MatrixCoefficients::Bt2020Cl,
        _ => return None,
    };
    Some((primaries, transfer, matrix))
}

/// A still's reading under an interpretation, and how its samples get there.
#[derive(Clone, Debug, PartialEq)]
pub struct StillInterpretation {
    pub reading: StillReading,
    /// The embedded ICC profile (neither sRGB nor Display P3) is the
    /// reading: ColorSync converts the samples, read with `reading.alpha`,
    /// to premultiplied linear Rec.709
    /// ([`crate::image::imageio::convert_to_linear_srgb`]) before the source
    /// pass.
    pub colorsync: bool,
}

/// Resolves a still's reading from its reader's color facts and the
/// asset's overrides.
///
/// A primaries or transfer override replaces the embedded profile's reading
/// of that value, for every still class. A profile that is neither sRGB nor
/// Display P3 describes primaries and curve together and cannot be split, so
/// either override sets it aside as a whole: the samples are read as stored
/// with the overrides, and the value not overridden takes the default of a
/// still without a profile (Rec.709 primaries; the display encoding for
/// integer stills, linear for float). A still ImageIO already converted to
/// sRGB (CMYK, Lab, indexed: [`IccClass::ConvertedToSrgb`]) reads as sRGB,
/// and its overrides reinterpret those converted samples; its profile is
/// never applied again. Alpha overrides replace the file's alpha reading of
/// the stored samples in every case.
///
/// [`IccClass::ConvertedToSrgb`]: crate::image::icc::IccClass::ConvertedToSrgb
pub fn interpret_still(
    color: &crate::image::ImageColor,
    float: bool,
    interp: &Interpretation,
) -> StillInterpretation {
    use crate::image::icc::IccClass;
    let other = color.icc_class == Some(IccClass::Other);
    let colorsync = other && interp.primaries.is_none() && interp.transfer.is_none();
    let set_aside = other && !colorsync;
    let file = |source: &str| Origin::File {
        source: source.into(),
    };
    let default = |rule: &str| Origin::Default { rule: rule.into() };
    // H.273 code points when no profile overrides them.
    let cicp = color
        .cicp
        .filter(|_| color.icc_class.is_none())
        .and_then(still_cicp);
    let primaries = match color.icc_class {
        None if cicp.is_some() => (
            cicp.map(|c| c.0).unwrap(),
            file("H.273 colour primaries (PNG cICP, AVIF colr)"),
        ),
        None if color.chromaticities.is_some() => (
            Primaries::Bt709,
            file("Chromaticities (PNG cHRM, OpenEXR), converted to Rec.709"),
        ),
        None => (
            Primaries::Bt709,
            default("Stills without a profile read as sRGB"),
        ),
        Some(IccClass::Srgb | IccClass::GraySrgb) => (
            Primaries::Bt709,
            file("ICC profile equivalent to sRGB (passed through)"),
        ),
        Some(IccClass::DisplayP3) => (Primaries::DisplayP3, file("ICC profile (Display P3)")),
        Some(IccClass::Other) if colorsync => (
            Primaries::Bt709,
            file("ICC profile, converted by ColorSync to Rec.709"),
        ),
        Some(IccClass::Other) => (
            Primaries::Bt709,
            default(
                "The ICC profile is set aside by the override; stills without a profile read as sRGB",
            ),
        ),
        Some(IccClass::ConvertedToSrgb) => (
            Primaries::Bt709,
            file("Converted to sRGB by ImageIO from the file's color model and profile"),
        ),
    };
    let transfer = if colorsync {
        (
            Transfer::Linear,
            file("ICC profile, converted by ColorSync to linear light"),
        )
    } else if let (false, Some(class)) = (float, color.icc_class.filter(|c| *c != IccClass::Other))
    {
        // Integer stills whose profile (or conversion) defines the sRGB curve.
        let source = match class {
            IccClass::ConvertedToSrgb => {
                "Converted to sRGB by ImageIO from the file's color model and profile (sRGB curve)"
            }
            IccClass::DisplayP3 => "ICC profile (Display P3, sRGB curve)",
            _ => "ICC profile equivalent to sRGB (sRGB curve)",
        };
        (color.transfer, file(source))
    } else if let Some((_, transfer, _)) = cicp {
        (
            transfer,
            file("H.273 transfer characteristics (PNG cICP, AVIF colr)"),
        )
    } else if color.gamma.is_some() {
        (
            color.transfer,
            file("PNG gAMA: a pure power curve, decoded with 1 / gamma"),
        )
    } else {
        let rule = match (set_aside, float) {
            (false, true) => "Floating-point stills are linear",
            (false, false) => "Integer stills read with the display encoding (sRGB curve)",
            (true, true) => {
                "The ICC profile is set aside by the override; floating-point stills are linear"
            }
            (true, false) => {
                "The ICC profile is set aside by the override; integer stills read with the display encoding (sRGB curve)"
            }
        };
        (color.transfer, default(rule))
    };
    let has_alpha = color.alpha != AlphaMode::Opaque;
    let alpha_origin = if has_alpha {
        file("alpha channel")
    } else {
        default("No alpha channel")
    };
    let reading = resolve_still(
        primaries,
        transfer,
        (color.alpha, alpha_origin),
        has_alpha,
        color.mastering_peak,
        interp,
    );
    StillInterpretation { reading, colorsync }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_every_member_and_round_trips() {
        let v = json!({
            "primaries": "displayP3",
            "transfer": "bt1886",
            "matrix": "bt601",
            "range": "full",
            "siting": "topLeft",
            "alpha": "premultipliedWithColor",
            "alphaMatte": "#FF8000",
            "frameRate": 23.976,
            "fieldOrder": "bottomFirst",
            "pixelAspect": [20, 22],
            "cleanAperture": true,
            "gainMap": "sdrBase"
        });
        let (i, issues) = Interpretation::from_json(&v);
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(i.primaries, Some(Primaries::DisplayP3));
        assert_eq!(i.transfer, Some(Transfer::Bt1886));
        assert_eq!(i.matrix, Some(MatrixCoefficients::Bt601));
        assert_eq!(i.range, Some(Range::Full));
        assert_eq!(i.siting, Some(ChromaSiting::TopLeft));
        assert_eq!(i.alpha, Some(AlphaChoice::PremultipliedWithColor));
        assert_eq!(i.alpha_matte, [1.0, 128.0 / 255.0, 0.0]);
        assert_eq!(i.frame_rate, Some(Rate::FPS_23_976));
        assert_eq!(i.field_order, FieldOverride::BottomFirst);
        assert_eq!(i.pixel_aspect, Some((10, 11)));
        assert_eq!(i.clean_aperture, Some(true));
        assert_eq!(i.gain_map, Some(crate::image::Rendition::SdrBase));
        let (back, issues) = Interpretation::from_json(&i.to_json());
        assert!(issues.is_empty());
        assert_eq!(back, i);
    }

    #[test]
    fn auto_and_null_mean_as_the_file_says() {
        let (i, issues) = Interpretation::from_json(&json!({
            "primaries": "auto", "transfer": null, "fieldOrder": "auto"
        }));
        assert!(issues.is_empty());
        assert!(i.is_empty());
        assert_eq!(i.to_json(), json!({}));
        let (i, issues) = Interpretation::from_json(&Value::Null);
        assert!(issues.is_empty() && i.is_empty());
    }

    #[test]
    fn bad_members_are_reported_and_ignored() {
        let (i, issues) = Interpretation::from_json(&json!({
            "primaries": "bt9999",
            "range": "full",
            "frameRate": -3,
            "pixelAspect": [0, 1],
            "alphaMatte": "red",
            "fieldOrder": "sideways",
            "cleanAperture": "yes",
            "gainMap": "both",
            "colour": 1
        }));
        assert_eq!(i.range, Some(Range::Full));
        assert_eq!(i.primaries, None);
        let members: Vec<&str> = issues.iter().map(|i| i.member.as_str()).collect();
        assert_eq!(
            members,
            [
                "primaries",
                "alphaMatte",
                "frameRate",
                "fieldOrder",
                "pixelAspect",
                "cleanAperture",
                "gainMap",
                "colour"
            ]
        );
    }

    #[test]
    fn exact_rates_win_over_the_float() {
        let (i, _) = Interpretation::from_json(&json!({
            "frameRate": 29.97, "frameRateRational": [30000, 1001]
        }));
        assert_eq!(i.frame_rate, Some(Rate::FPS_29_97));
        let (i, _) = Interpretation::from_json(&json!({ "frameRate": 25 }));
        assert_eq!(i.frame_rate, Some(Rate::FPS_25));
        // The exact pair form (`[num, den]` of positive integers).
        let (i, issues) = Interpretation::from_json(&json!({ "frameRate": [24000, 1001] }));
        assert_eq!(i.frame_rate, Some(Rate::FPS_23_976));
        assert!(issues.is_empty());
        for bad in [json!([0, 1]), json!([24.5, 1]), json!([24]), json!("24")] {
            let (i, issues) = Interpretation::from_json(&json!({ "frameRate": bad }));
            assert_eq!(i.frame_rate, None, "{bad}");
            assert_eq!(issues.len(), 1, "{bad}");
        }
    }

    #[test]
    fn a_tone_map_follows_the_signal_its_peak_and_a_choice() {
        let auto = Interpretation::default();
        let chosen = Interpretation {
            tone_mapping: Some(4),
            ..Default::default()
        };
        for still in [false, true] {
            let map = |t, peak, i| tone_map(t, peak, still, i).unwrap();
            assert_eq!(map(Transfer::Pq, Some(4000.0), &auto).peak_nits, 4000.0);
            assert_eq!(map(Transfer::Pq, None, &auto).peak_nits, 1000.0);
            assert_eq!(map(Transfer::Hlg, Some(4000.0), &auto).peak_nits, 1000.0);
            assert_eq!(tone_map(Transfer::DisplayE, None, still, &chosen), None);
            let automatic = if still {
                DEFAULT_TONE_MAPPING
            } else {
                REFERENCE_TONE_MAPPING
            };
            for signal in [Transfer::Pq, Transfer::Hlg] {
                let (a, c) = (map(signal, None, &auto), map(signal, None, &chosen));
                assert_eq!((a.automatic, a.method), (automatic, automatic));
                assert_eq!((c.automatic, c.method), (automatic, 4));
            }
        }
    }

    /// Every camera log takes a tone map in an SDR project: Apple's look
    /// for Apple Log, perceptual for the others, each from its curve's top.
    #[test]
    fn camera_logs_tone_map_from_the_top_of_their_curve() {
        let expect = [
            (Transfer::AppleLog, APPLE_LOG_TONE_MAPPING, 12.0 * 203.0),
            (Transfer::SLog3, DEFAULT_TONE_MAPPING, 38.42 * 203.0),
            (Transfer::VLog, DEFAULT_TONE_MAPPING, 46.08 * 203.0),
            (Transfer::LogC3, DEFAULT_TONE_MAPPING, 10000.0),
            (Transfer::LogC4, DEFAULT_TONE_MAPPING, 10000.0),
        ];
        for (transfer, method, peak) in expect {
            let t = tone_map(transfer, None, false, &Interpretation::default()).unwrap();
            assert_eq!(t.method, method, "{transfer:?}");
            assert!(
                (t.peak_nits - peak).abs() < 0.01 * peak,
                "{transfer:?} {}",
                t.peak_nits
            );
        }
    }

    fn other_profile(alpha: AlphaMode) -> crate::image::ImageColor {
        crate::image::ImageColor {
            icc: Some(vec![0; 4]),
            icc_bytes: Some(4),
            icc_class: Some(crate::image::icc::IccClass::Other),
            ..crate::image::ImageColor::plain(Transfer::DisplayE, alpha)
        }
    }

    #[test]
    fn other_profiles_convert_through_colorsync_with_the_alpha_reading() {
        let color = other_profile(AlphaMode::Straight);
        let si = interpret_still(&color, false, &Interpretation::default());
        assert!(si.colorsync);
        assert_eq!(si.reading.transfer.value, Transfer::Linear);
        assert!(matches!(si.reading.transfer.origin, Origin::File { .. }));
        assert_eq!(si.reading.primaries.value, Primaries::Bt709);
        assert_eq!(si.reading.alpha.value, AlphaMode::Straight);
        // An alpha override keeps the conversion and changes how its input
        // is read.
        let (i, _) = Interpretation::from_json(&serde_json::json!({ "alpha": "premultiplied" }));
        let si = interpret_still(&color, false, &i);
        assert!(si.colorsync);
        assert_eq!(si.reading.alpha.value, AlphaMode::Premultiplied);
        assert_eq!(si.reading.alpha.origin, Origin::Override);
        assert_eq!(si.reading.alpha.automatic, AlphaMode::Straight);
    }

    #[test]
    fn primaries_or_transfer_overrides_set_other_profiles_aside() {
        let color = other_profile(AlphaMode::Opaque);
        let (i, _) = Interpretation::from_json(&serde_json::json!({ "transfer": "gamma22" }));
        let si = interpret_still(&color, false, &i);
        assert!(!si.colorsync);
        assert_eq!(si.reading.transfer.value, Transfer::Gamma22);
        assert_eq!(si.reading.transfer.origin, Origin::Override);
        // What Automatic means: the profile, through ColorSync.
        assert_eq!(si.reading.transfer.automatic, Transfer::DisplayE);
        assert_eq!(si.reading.primaries.value, Primaries::Bt709);
        let Origin::Default { rule } = &si.reading.primaries.origin else {
            panic!("{:?}", si.reading.primaries.origin);
        };
        assert!(rule.contains("set aside"), "{rule}");
        let (i, _) = Interpretation::from_json(&serde_json::json!({ "primaries": "displayP3" }));
        let si = interpret_still(&color, true, &i);
        assert!(!si.colorsync);
        assert_eq!(si.reading.primaries.value, Primaries::DisplayP3);
        assert_eq!(si.reading.transfer.value, Transfer::DisplayE);
        let Origin::Default { rule } = &si.reading.transfer.origin else {
            panic!("{:?}", si.reading.transfer.origin);
        };
        assert!(
            rule.contains("set aside") && rule.contains("floating-point"),
            "{rule}"
        );
        // sRGB and Display P3 profiles: an override replaces that value and
        // the profile keeps the other.
        let mut p3 = other_profile(AlphaMode::Opaque);
        p3.icc_class = Some(crate::image::icc::IccClass::DisplayP3);
        let (i, _) = Interpretation::from_json(&serde_json::json!({ "transfer": "gamma22" }));
        let si = interpret_still(&p3, false, &i);
        assert!(!si.colorsync);
        assert_eq!(si.reading.primaries.value, Primaries::DisplayP3);
        assert_eq!(si.reading.transfer.value, Transfer::Gamma22);
    }

    #[test]
    fn converted_stills_read_as_srgb_and_never_reapply_their_profile() {
        let mut cmyk = other_profile(AlphaMode::Opaque);
        cmyk.icc_class = Some(crate::image::icc::IccClass::ConvertedToSrgb);
        let source = |o: &Origin| match o {
            Origin::File { source } => source.clone(),
            o => panic!("{o:?}"),
        };
        for json in [
            serde_json::json!({}),
            serde_json::json!({ "alpha": "ignore" }),
            serde_json::json!({ "range": "full" }),
        ] {
            let (i, _) = Interpretation::from_json(&json);
            let si = interpret_still(&cmyk, false, &i);
            assert!(!si.colorsync, "{json}");
            assert_eq!(si.reading.primaries.value, Primaries::Bt709);
            assert_eq!(si.reading.transfer.value, Transfer::DisplayE);
            assert!(source(&si.reading.primaries.origin).contains("Converted to sRGB by ImageIO"));
            assert!(source(&si.reading.transfer.origin).contains("sRGB curve"));
        }
        // Overrides reinterpret the converted samples.
        let (i, _) = Interpretation::from_json(&serde_json::json!({ "primaries": "displayP3" }));
        let si = interpret_still(&cmyk, false, &i);
        assert!(!si.colorsync);
        assert_eq!(si.reading.primaries.value, Primaries::DisplayP3);
        assert_eq!(si.reading.primaries.automatic, Primaries::Bt709);
        assert_eq!(si.reading.transfer.value, Transfer::DisplayE);
        assert!(matches!(si.reading.transfer.origin, Origin::File { .. }));
    }

    #[test]
    fn srgb_and_p3_profiles_define_the_transfer_of_integer_stills() {
        use crate::image::icc::IccClass;
        let none = |o: &Origin| matches!(o, Origin::Default { .. });
        for (class, want) in [
            (IccClass::Srgb, "equivalent to sRGB (sRGB curve)"),
            (IccClass::GraySrgb, "equivalent to sRGB (sRGB curve)"),
            (IccClass::DisplayP3, "Display P3, sRGB curve"),
        ] {
            let mut c = other_profile(AlphaMode::Opaque);
            c.icc_class = Some(class);
            let si = interpret_still(&c, false, &Interpretation::default());
            let Origin::File { source } = &si.reading.transfer.origin else {
                panic!("{class:?}: {:?}", si.reading.transfer.origin);
            };
            assert!(source.contains(want), "{class:?}: {source}");
            // Float stills are linear by convention whatever the profile.
            c.transfer = Transfer::Linear;
            let si = interpret_still(&c, true, &Interpretation::default());
            assert!(none(&si.reading.transfer.origin), "{class:?}");
        }
        let mut c = other_profile(AlphaMode::Opaque);
        c.icc_class = None;
        let si = interpret_still(&c, false, &Interpretation::default());
        assert!(none(&si.reading.transfer.origin));
    }
}
